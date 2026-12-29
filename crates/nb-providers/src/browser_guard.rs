//! Holds back what an agent's action sends to a site that knows the person, until they allowed it. It looks at the
//! requests themselves, so it doesn't matter whether a click, a key or a script sends them, nor from where: the page,
//! another site's frame in it, a page it opens, or a worker.

use crate::browser::{
    ALL_HEARD, AskFirst, CdpClient, ConsoleEntry, Desks, extract_domain, is_local, looks_like_login, message, note, owner_url,
};
use crate::browser_desk::{Desk, HAS_IT, opened_by};
use crate::browser_pipe::{Chrome, Message};
use crate::browser_places::without_password;
use crate::browser_save::GUARDED_WITHIN;
use anyhow::{Context, Result, bail};
use futures::future::join_all;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::time::timeout;

/// How long the requests of an action wait for the person's answer, and for someone to ask about them at all.
const HELD_FOR: Duration = Duration::from_secs(610);
const FORGOTTEN_AFTER: Duration = Duration::from_secs(3);
/// How long the frames and workers of a page may take until they show what they send.
const ALL_HOLD_WITHIN: Duration = Duration::from_secs(10);
/// How long each of them may take to say whether it has an open connection.
const TELLS_WITHIN: Duration = Duration::from_secs(2);
/// How long a page may take to go, and what it sent last to be seen.
const EMPTY_WITHIN: Duration = Duration::from_secs(3);
const STARTS_WITHIN: Duration = Duration::from_secs(1);
const SEEN_WITHIN: Duration = Duration::from_millis(100);
/// How long a service worker may take to end. Chrome stops one that is busy only after some seconds.
const ENDS_WITHIN: Duration = Duration::from_secs(8);
/// How long a page that was left can still send something. Chrome runs its last scripts after the next one has opened.
const LAST_WORDS: Duration = Duration::from_secs(2);
/// How long a page has to say what it sent before the guard ends. A busy one says nothing.
const SAYS_WITHIN: Duration = Duration::from_secs(1);
/// How long the one browser-level request watcher has to start and to answer a liveness check.
const WATCH_START_WITHIN: Duration = Duration::from_secs(10);
const WATCH_HEALTH_WITHIN: Duration = Duration::from_secs(5);
/// How long a closing/closed scripted session's site stays blocked for waking service workers after its Gate is gone.
const RETIRED_SITE_FOR: Duration = Duration::from_secs(5);
/// How long a closed owner page/frame stays remembered so its `pagehide` beacons and keepalive fetches pass.
const OWNER_GONE_FOR: Duration = Duration::from_secs(30);
/// How long a retired agent target stays cached before eviction (well past any browser teardown).
const RETIRED_TARGET_FOR: Duration = Duration::from_secs(60);
/// Maximum number of per-request network IDs kept in the browser-level watcher's lookup sets.
const BOUNDED_IDS: usize = 4096;
/// Maximum number of frame/target entries retained in `WatchInner` maps (bounds long-lived sessions with many ad frames).
const MAX_TRACKED_FRAMES: usize = 2048;
/// How long an on-demand `Page.getFrameTree` lookup may take to resolve an unknown frame's parent page.
const FRAME_TREE_WITHIN: Duration = Duration::from_secs(2);

/// What the agent does, which decides what needs a question.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) enum By {
    /// A click or a key.
    #[default]
    Hand,
    /// A click on a link to this address, which only looks around. Many sites ask for what they show with POST.
    Link(String),
    /// A script of its own. Then nothing passes as the site's usual traffic.
    Script,
}

/// What an agent is about to do, and what the person has said about it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Action {
    pub(crate) by: By,
    /// The person allowed the action itself, so what it sends may go.
    pub(crate) passes: bool,
    /// It goes to another site's frame.
    pub(crate) in_frame: bool,
    /// The page doesn't know the person, or may do everything. Then only what it sends to other sites that know them waits.
    pub(crate) elsewhere_only: bool,
    /// The sites on which the person allowed everything.
    pub(crate) free: HashSet<String>,
}

/// Whether an agent can have written the page at this address: it is all in the address, or runs on this computer.
pub(crate) fn can_be_written(url: &str) -> bool {
    url.starts_with("data:") || is_local(&extract_domain(url.strip_prefix("blob:").unwrap_or(url)))
}

/// One persistent browser-level `Fetch.enable` watcher per `Chrome`, shared by all `Gate`s.
/// Chrome 151 orphans in-flight navigations when stacked browser-level `Fetch.enable` sessions are detached mid-chain;
/// keeping exactly one watcher for the lifetime of the `Chrome` eliminates that race and cuts N-way round-trips to 1.
pub(crate) struct ChromeWatch {
    start_lock: tokio::sync::Mutex<()>,
    discover_lock: Arc<tokio::sync::Mutex<()>>,
    inner: Arc<Mutex<WatchInner>>,
}

impl Default for ChromeWatch {
    fn default() -> Self {
        Self { start_lock: tokio::sync::Mutex::new(()), discover_lock: Arc::new(tokio::sync::Mutex::new(())), inner: Arc::default() }
    }
}

#[derive(Default)]
struct WatchInner {
    phase: WatchPhase,
    headed: bool,
    creating_agent_pages: usize,
    targets: HashMap<String, TargetOwner>,
    /// Child frame ID -> parent frame ID, discovered via `Page.frameAttached` and on-demand `Page.getFrameTree`.
    frame_parents: HashMap<String, String>,
    /// Insertion order for bounding non-root frame/target map entries.
    frame_order: VecDeque<String>,
    gates: HashMap<u64, GateRef>,
    workers: HashMap<String, WorkerInfo>,
    target_origins: HashMap<String, String>,
    retired_sites: HashMap<String, Instant>,
    let_go: BoundedSet,
    stopped: BoundedSet,
    #[cfg(test)]
    panic_on_request: bool,
    #[cfg(test)]
    lag_ping: Option<Duration>,
    #[cfg(test)]
    health_timeout: Option<Duration>,
}

#[derive(Default)]
enum WatchPhase {
    #[default]
    Idle,
    Running {
        line: Arc<CdpClient>,
        ping: mpsc::UnboundedSender<oneshot::Sender<()>>,
    },
    Failed(String),
}

#[derive(Clone)]
struct GateRef {
    gate: Weak<Gate>,
    console: Arc<tokio::sync::Mutex<VecDeque<ConsoleEntry>>>,
}

#[derive(Clone)]
enum TargetOwner {
    /// A tab or frame belonging to the person in a headed window, with no agent guard active on it.
    Owner,
    /// A person's tab or frame that just closed; remembered briefly so its `pagehide` beacons/keepalive pass.
    OwnerGone(Instant),
    /// An agent page created by NB Code whose `Gate` has not connected yet.
    Pending,
    /// Owned by a live agent `Gate`.
    Agent(GateRef),
    /// Belonged to an agent session that closed or whose `Gate` is gone (timestamped for expiry and bounding).
    Retired(Instant),
}

#[derive(Clone)]
struct WorkerInfo {
    origin: String,
    url: String,
}

#[derive(Default)]
struct BoundedSet {
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl BoundedSet {
    fn insert(&mut self, value: String) {
        if self.set.insert(value.clone()) {
            self.order.push_back(value);
            while self.order.len() > BOUNDED_IDS {
                if let Some(old) = self.order.pop_front() {
                    self.set.remove(&old);
                }
            }
        }
    }

    fn remove(&mut self, value: &str) {
        self.set.remove(value);
    }

    fn contains(&self, value: &str) -> bool {
        self.set.contains(value)
    }
}

/// Keeps `creating_agent_pages` incremented while NB Code is creating a new agent tab in Chrome.
pub(crate) struct CreatingAgentPage {
    inner: Arc<Mutex<WatchInner>>,
}

impl Drop for CreatingAgentPage {
    fn drop(&mut self) {
        let mut inner = self.inner.lock().expect("watch lock");
        inner.creating_agent_pages = inner.creating_agent_pages.saturating_sub(1);
    }
}

struct WatchDrop {
    chrome: Arc<Chrome>,
    inner: Arc<Mutex<WatchInner>>,
    disarmed: bool,
}

impl Drop for WatchDrop {
    fn drop(&mut self) {
        if self.disarmed || self.chrome.is_closed() {
            return;
        }
        let reason = if std::thread::panicking() {
            "NB Code's browser request watcher failed, so the browser was closed for safety. Open the page again."
        } else {
            "NB Code's browser request watcher stopped, so the browser was closed for safety. Open the page again."
        };
        fail_watch(&self.inner, &self.chrome, reason);
    }
}

fn fail_watch(inner: &Arc<Mutex<WatchInner>>, chrome: &Arc<Chrome>, reason: &str) {
    {
        let mut state = inner.lock().expect("watch lock");
        if !matches!(state.phase, WatchPhase::Failed(_)) {
            state.phase = WatchPhase::Failed(reason.into());
        }
    }
    chrome.end_for_safety(reason);
}

impl ChromeWatch {
    /// Starts the single persistent browser-level watcher before any page can send a request.
    /// Safe to call repeatedly; if already running, verifies the watcher is alive and responsive.
    pub(crate) async fn start(&self, chrome: &Arc<Chrome>, headed: bool) -> Result<()> {
        let _guard = self.start_lock.lock().await;
        let existing_ping = {
            let mut inner = self.inner.lock().expect("watch lock");
            if headed {
                inner.headed = true;
            }
            match &inner.phase {
                WatchPhase::Failed(why) => bail!("{why}"),
                WatchPhase::Running { ping, .. } => Some(ping.clone()),
                WatchPhase::Idle => None,
            }
        };
        if let Some(ping) = existing_ping {
            return self.check_health(chrome, &ping).await;
        }
        let setup = timeout(WATCH_START_WITHIN, async {
            let line = Arc::new(CdpClient::open(&chrome.whole()).await?);
            let events = line.events();
            line.call("Target.setDiscoverTargets", json!({ "discover": true })).await?;
            let existing = line.call("Target.getTargets", json!({})).await.ok();
            if let Some(infos) = existing.as_ref().and_then(|v| v["targetInfos"].as_array()) {
                let mut inner = self.inner.lock().expect("watch lock");
                for info in infos {
                    inner.record_target_info(info);
                }
            }
            line.call("Fetch.enable", again()).await?;
            Ok::<_, anyhow::Error>((line, events))
        })
        .await;
        let (line, events) = match setup {
            Ok(Ok(pair)) => pair,
            Ok(Err(e)) => {
                let reason = format!(
                    "NB Code could not start its browser request watcher, so the browser was closed for safety ({e:#}). Open the page again."
                );
                fail_watch(&self.inner, chrome, &reason);
                return Err(e.context(reason));
            }
            Err(_) => {
                let reason =
                    "NB Code's browser request watcher did not start in time, so the browser was closed for safety. Open the page again.";
                fail_watch(&self.inner, chrome, reason);
                bail!("{reason}");
            }
        };
        let (ping_tx, ping_rx) = mpsc::unbounded_channel();
        {
            let mut inner = self.inner.lock().expect("watch lock");
            if let WatchPhase::Failed(why) = &inner.phase {
                bail!("{why}");
            }
            inner.phase = WatchPhase::Running { line: line.clone(), ping: ping_tx };
        }
        tokio::spawn(watch_browser(chrome.clone(), self.inner.clone(), self.discover_lock.clone(), line, events, ping_rx));
        Ok(())
    }

    /// Ensures the watcher is running and healthy; fails closed if it is dead or lagging.
    pub(crate) async fn ensure(&self, chrome: &Arc<Chrome>) -> Result<()> {
        let existing = {
            let inner = self.inner.lock().expect("watch lock");
            match &inner.phase {
                WatchPhase::Failed(why) => bail!("{why}"),
                WatchPhase::Running { ping, .. } => Some(ping.clone()),
                WatchPhase::Idle => None,
            }
        };
        match existing {
            Some(ping) => self.check_health(chrome, &ping).await,
            None => self.start(chrome, false).await,
        }
    }

    async fn check_health(&self, chrome: &Arc<Chrome>, ping: &mpsc::UnboundedSender<oneshot::Sender<()>>) -> Result<()> {
        let within = {
            #[cfg(test)]
            {
                self.inner.lock().expect("watch lock").health_timeout.unwrap_or(WATCH_HEALTH_WITHIN)
            }
            #[cfg(not(test))]
            {
                WATCH_HEALTH_WITHIN
            }
        };
        let (tx, rx) = oneshot::channel();
        if ping.send(tx).is_err() || timeout(within, rx).await.is_err() {
            let reason = "NB Code's browser request watcher stopped answering, so the browser was closed for safety. Open the page again.";
            fail_watch(&self.inner, chrome, reason);
            bail!("{reason}");
        }
        if let WatchPhase::Failed(why) = &self.inner.lock().expect("watch lock").phase {
            bail!("{why}");
        }
        Ok(())
    }

    pub(crate) fn line(&self) -> Option<Arc<CdpClient>> {
        match &self.inner.lock().expect("watch lock").phase {
            WatchPhase::Running { line, .. } if !line.closed.load(Ordering::SeqCst) => Some(line.clone()),
            _ => None,
        }
    }

    /// Lets pages start their service workers as usual. Once Chrome refused something that a worker sent, and that connection
    /// to the worker is gone, every page loads its worker anew and waits for it. If the worker ended, the page waits for good.
    /// Chrome takes that back when any page turns its look at service workers off again.
    async fn services_start_as_usual(&self) -> Result<()> {
        let Some(line) = self.line() else { return Ok(()) };
        let open = line.call("Target.getTargets", json!({})).await?;
        for page in open["targetInfos"].as_array().into_iter().flatten().filter(|target| target["type"] == "page") {
            let to = json!({ "targetId": page["targetId"], "flatten": true });
            let Ok(looks) = line.call("Target.attachToTarget", to).await else { continue }; // It can be closed by now.
            let session = looks["sessionId"].as_str();
            let on = line.call_in(session, "ServiceWorker.enable", json!({})).await;
            let off = line.call_in(session, "ServiceWorker.disable", json!({})).await;
            line.tell(None, "Target.detachFromTarget", json!({ "sessionId": session }));
            if on.and(off).is_ok() {
                break;
            }
        }
        Ok(())
    }

    pub(crate) fn creating_agent_page(&self) -> CreatingAgentPage {
        self.inner.lock().expect("watch lock").creating_agent_pages += 1;
        CreatingAgentPage { inner: self.inner.clone() }
    }

    /// Marks a newly created agent page before its `Gate` connects, so it can never slip through as unknown or owner.
    pub(crate) fn mark_pending(&self, target_id: &str) {
        if target_id.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().expect("watch lock");
        if !matches!(inner.targets.get(target_id), Some(TargetOwner::Agent(_))) {
            inner.targets.insert(target_id.into(), TargetOwner::Pending);
        }
    }

    /// Marks a visible window tab opened for the person (unchanged from the train until an agent guards it).
    pub(crate) fn register_owner(&self, target_id: &str) {
        if target_id.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().expect("watch lock");
        inner.headed = true;
        inner.targets.insert(target_id.into(), TargetOwner::Owner);
    }

    /// Registers an agent session's `Gate` and primary target as soon as the session connects.
    pub(crate) fn register_agent(&self, target_id: &str, gate: &Arc<Gate>, console: Arc<tokio::sync::Mutex<VecDeque<ConsoleEntry>>>) {
        let mut inner = self.inner.lock().expect("watch lock");
        let entry = GateRef { gate: Arc::downgrade(gate), console };
        inner.gates.insert(gate.id, entry.clone());
        if !target_id.is_empty() {
            inner.targets.insert(target_id.into(), TargetOwner::Agent(entry));
        }
    }

    fn register_agent_targets(
        &self,
        gate: &Arc<Gate>,
        console: Arc<tokio::sync::Mutex<VecDeque<ConsoleEntry>>>,
        tabs: &[String],
        shown: &str,
    ) {
        let mut inner = self.inner.lock().expect("watch lock");
        let entry = GateRef { gate: Arc::downgrade(gate), console };
        inner.gates.insert(gate.id, entry.clone());
        for tab in tabs {
            if !tab.is_empty() {
                inner.targets.insert(tab.clone(), TargetOwner::Agent(entry.clone()));
            }
        }
        if !shown.is_empty() {
            inner.targets.insert(shown.into(), TargetOwner::Agent(entry));
        }
    }

    fn register_target_for_gate(&self, target_id: &str, gate_id: u64) {
        if target_id.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().expect("watch lock");
        if let Some(entry) = inner.gates.get(&gate_id).cloned() {
            inner.targets.insert(target_id.into(), TargetOwner::Agent(entry));
        }
    }

    fn register_worker(&self, target_id: &str, kind: &str, url: &str) {
        if target_id.is_empty() || !matches!(kind, "service_worker" | "shared_worker") {
            return;
        }
        let mut inner = self.inner.lock().expect("watch lock");
        let orig = origin(url);
        if !url.is_empty() {
            inner.target_origins.insert(target_id.into(), orig.clone());
        }
        inner.workers.insert(target_id.into(), WorkerInfo { origin: orig, url: url.into() });
    }

    /// Propagates page ownership to same-origin and cross-origin subframes as soon as Chrome attaches them.
    pub(crate) fn attach_frame(&self, parent_target: &str, frame_id: &str) {
        if parent_target.is_empty() || frame_id.is_empty() || parent_target == frame_id {
            return;
        }
        let mut inner = self.inner.lock().expect("watch lock");
        inner.remember_frame_parent(frame_id, parent_target);
        if let Some(owner) = inner.resolve_owner_cached(parent_target) {
            inner.targets.entry(frame_id.into()).or_insert(owner);
        }
        inner.bound_maps();
    }

    /// Handles `Page.frameDetached` (when not swapping to an OOPIF): keeps a removed owner frame briefly as
    /// `OwnerGone` for `pagehide` beacons, and retires a removed agent frame so late keepalive requests fail closed.
    pub(crate) fn detach_frame(&self, frame_id: &str) {
        if frame_id.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().expect("watch lock");
        let now = Instant::now();
        let owner = inner.resolve_owner_cached(frame_id);
        let children = inner.descendants_of(frame_id);
        match owner {
            Some(TargetOwner::Owner) => {
                inner.targets.insert(frame_id.into(), TargetOwner::OwnerGone(now));
                inner.frame_order.push_back(frame_id.into());
                for child in &children {
                    if matches!(inner.targets.get(child), Some(TargetOwner::Owner) | None) {
                        inner.targets.insert(child.clone(), TargetOwner::OwnerGone(now));
                        inner.frame_order.push_back(child.clone());
                    }
                }
            }
            Some(TargetOwner::Agent(_) | TargetOwner::Pending) => {
                inner.targets.insert(frame_id.into(), TargetOwner::Retired(now));
                inner.frame_order.push_back(frame_id.into());
                for child in &children {
                    inner.targets.insert(child.clone(), TargetOwner::Retired(now));
                    inner.frame_order.push_back(child.clone());
                }
            }
            _ => {}
        }
        inner.frame_parents.remove(frame_id);
        inner.target_origins.remove(frame_id);
        for child in children {
            inner.frame_parents.remove(&child);
            inner.target_origins.remove(&child);
        }
        inner.bound_maps();
    }

    pub(crate) fn note(&self, network_id: &str, goes: bool) {
        if network_id.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().expect("watch lock");
        if goes {
            inner.stopped.remove(network_id);
            inner.let_go.insert(network_id.into());
        } else {
            inner.let_go.remove(network_id);
            inner.stopped.insert(network_id.into());
        }
    }

    pub(crate) fn retire_target(&self, target_id: &str) {
        if target_id.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().expect("watch lock");
        let now = Instant::now();
        inner.targets.insert(target_id.into(), TargetOwner::Retired(now));
        inner.frame_order.push_back(target_id.into());
        inner.retire_children(target_id, now);
    }

    pub(crate) fn retire_sites(&self, sites: HashSet<String>) {
        let now = Instant::now();
        let mut inner = self.inner.lock().expect("watch lock");
        for site in sites {
            if !site.is_empty() && site != "null" {
                inner.retired_sites.insert(site, now);
            }
        }
    }

    fn retire_gate(&self, gate_id: u64, targets: &[String], sites: HashSet<String>, held_on_browser: Vec<Held>) {
        let now = Instant::now();
        let line = {
            let mut inner = self.inner.lock().expect("watch lock");
            inner.gates.remove(&gate_id);
            for target in targets {
                if !target.is_empty() {
                    inner.targets.insert(target.clone(), TargetOwner::Retired(now));
                    inner.frame_order.push_back(target.clone());
                    inner.retire_children(target, now);
                }
            }
            for owner in inner.targets.values_mut() {
                if let TargetOwner::Agent(entry) = owner
                    && entry.gate.strong_count() == 0
                {
                    *owner = TargetOwner::Retired(now);
                }
            }
            for site in sites {
                if !site.is_empty() && site != "null" {
                    inner.retired_sites.insert(site, now);
                }
            }
            for held in &held_on_browser {
                if !held.number.is_empty() {
                    inner.let_go.remove(&held.number);
                    inner.stopped.insert(held.number.clone());
                }
            }
            match &inner.phase {
                WatchPhase::Running { line, .. } if !line.closed.load(Ordering::SeqCst) => Some(line.clone()),
                _ => None,
            }
        };
        if let Some(line) = line {
            for held in held_on_browser {
                for (session, method, params) in held.refusal() {
                    line.tell(session, method, params);
                }
            }
        }
    }
}

impl WatchInner {
    fn remember_frame_parent(&mut self, child: &str, parent: &str) {
        if !self.frame_parents.contains_key(child) {
            self.frame_order.push_back(child.into());
        }
        self.frame_parents.insert(child.into(), parent.into());
    }

    fn record_target_info(&mut self, info: &Value) {
        let id = info["targetId"].as_str().unwrap_or("");
        let kind = info["type"].as_str().unwrap_or("");
        let url = info["url"].as_str().unwrap_or("");
        let opener = info["openerId"].as_str().unwrap_or("");
        if id.is_empty() {
            return;
        }
        if !url.is_empty() {
            if !self.target_origins.contains_key(id) {
                self.frame_order.push_back(id.into());
            }
            self.target_origins.insert(id.into(), origin(url));
        }
        match kind {
            "service_worker" | "shared_worker" | "worker" => {
                self.workers.insert(id.into(), WorkerInfo { origin: origin(url), url: url.into() });
            }
            "page" => {
                if self.targets.contains_key(id) {
                    return;
                }
                if !opener.is_empty() {
                    if let Some(parent) = self.resolve_owner_cached(opener) {
                        let owner = match parent {
                            TargetOwner::OwnerGone(_) => TargetOwner::Owner,
                            other => other,
                        };
                        self.targets.insert(id.into(), owner);
                    }
                    return;
                }
                // Chrome omits `openerId` in CDP `Target.targetInfo` for `noopener` popups, so in a headed window
                // shared with the person (`self.headed == true`) a `noopener` tab cannot be distinguished from a tab
                // the person opened themselves and is treated as `Owner` (matching `Arrival::Foreign` in `Guard::arrived`).
                // In headless Chrome (`self.headed == false`) it stays unknown and its mutating requests are refused.
                if self.headed && (self.creating_agent_pages == 0 || (!url.is_empty() && url != "about:blank")) {
                    self.targets.insert(id.into(), TargetOwner::Owner);
                }
            }
            _ => {}
        }
    }

    fn descendants_of(&self, root: &str) -> Vec<String> {
        let mut found = Vec::new();
        for frame in self.frame_parents.keys() {
            let mut cur = frame.as_str();
            for _ in 0..32 {
                let Some(parent) = self.frame_parents.get(cur) else { break };
                if parent == root {
                    found.push(frame.clone());
                    break;
                }
                if parent == cur {
                    break;
                }
                cur = parent;
            }
        }
        found
    }

    fn retire_children(&mut self, root: &str, now: Instant) {
        for child in self.descendants_of(root) {
            self.targets.insert(child.clone(), TargetOwner::Retired(now));
            self.frame_order.push_back(child);
        }
    }

    fn record_target_destroyed(&mut self, id: &str) {
        if id.is_empty() {
            return;
        }
        self.workers.remove(id);
        let now = Instant::now();
        let children = self.descendants_of(id);
        if matches!(self.targets.get(id), Some(TargetOwner::Owner)) {
            // Remember a closed owner page/frame briefly so `pagehide` beacons and keepalive fetches pass.
            self.targets.insert(id.into(), TargetOwner::OwnerGone(now));
            self.frame_order.push_back(id.into());
            self.target_origins.remove(id);
            for child in &children {
                if matches!(self.targets.get(child), Some(TargetOwner::Owner) | None) {
                    self.targets.insert(child.clone(), TargetOwner::OwnerGone(now));
                    self.frame_order.push_back(child.clone());
                }
                self.target_origins.remove(child);
                self.frame_parents.remove(child);
            }
            self.frame_parents.remove(id);
        } else if !self.targets.contains_key(id) {
            self.target_origins.remove(id);
            self.frame_parents.remove(id);
            for child in children {
                self.target_origins.remove(&child);
                self.frame_parents.remove(&child);
            }
        }
        self.bound_maps();
    }

    /// Resolves `frame_id` by walking `frame_parents` up to the first known owner, caching the result along the chain.
    fn resolve_owner_cached(&mut self, frame_id: &str) -> Option<TargetOwner> {
        let mut chain = Vec::new();
        let mut cur = frame_id.to_string();
        let mut found = None;
        let now = Instant::now();
        for _ in 0..32 {
            if let Some(owner) = self.targets.get(&cur).cloned() {
                let resolved = match owner {
                    TargetOwner::Agent(ref entry) if entry.gate.strong_count() == 0 => {
                        self.targets.insert(cur.clone(), TargetOwner::Retired(now));
                        TargetOwner::Retired(now)
                    }
                    other => other,
                };
                found = Some(resolved);
                break;
            }
            chain.push(cur.clone());
            let Some(parent) = self.frame_parents.get(&cur).cloned() else {
                break;
            };
            if parent == cur || chain.contains(&parent) {
                break;
            }
            cur = parent;
        }
        if let Some(owner) = &found {
            for id in chain {
                self.targets.insert(id, owner.clone());
            }
        }
        found
    }

    fn bound_maps(&mut self) {
        let now = Instant::now();
        let expired: Vec<String> = self
            .targets
            .iter()
            .filter_map(|(id, owner)| match owner {
                TargetOwner::OwnerGone(since) if now.duration_since(*since) >= OWNER_GONE_FOR => Some(id.clone()),
                TargetOwner::Retired(since) if now.duration_since(*since) >= RETIRED_TARGET_FOR => Some(id.clone()),
                _ => None,
            })
            .collect();
        for id in expired {
            self.targets.remove(&id);
            self.target_origins.remove(&id);
            self.frame_parents.remove(&id);
        }
        while self.targets.len() > MAX_TRACKED_FRAMES
            || self.frame_parents.len() > MAX_TRACKED_FRAMES
            || self.target_origins.len() > MAX_TRACKED_FRAMES
        {
            let Some(old) = self.frame_order.pop_front() else {
                break;
            };
            let is_live_root = !self.frame_parents.contains_key(&old)
                && matches!(self.targets.get(&old), Some(TargetOwner::Owner | TargetOwner::Pending | TargetOwner::Agent(_)));
            if is_live_root {
                continue;
            }
            // Don't evict a recently retired agent target while within `RETIRED_SITE_FOR`.
            if let Some(TargetOwner::Retired(since)) = self.targets.get(&old)
                && now.duration_since(*since) < RETIRED_SITE_FOR
            {
                continue;
            }
            self.targets.remove(&old);
            self.frame_parents.remove(&old);
            self.target_origins.remove(&old);
        }
        if self.target_origins.len() > MAX_TRACKED_FRAMES {
            let live_targets = &self.targets;
            let live_workers = &self.workers;
            self.target_origins.retain(|id, _| live_targets.contains_key(id) || live_workers.contains_key(id));
        }
        if self.frame_order.len() > MAX_TRACKED_FRAMES * 2 {
            self.frame_order
                .retain(|id| self.targets.contains_key(id) || self.frame_parents.contains_key(id) || self.target_origins.contains_key(id));
        }
        if self.workers.len() > MAX_TRACKED_FRAMES {
            self.workers.clear();
        }
    }

    fn prune(&mut self) {
        let now = Instant::now();
        self.gates.retain(|_, entry| entry.gate.strong_count() > 0);
        for owner in self.targets.values_mut() {
            if let TargetOwner::Agent(entry) = owner
                && entry.gate.strong_count() == 0
            {
                *owner = TargetOwner::Retired(now);
            }
        }
        self.retired_sites.retain(|_, since| now.duration_since(*since) < RETIRED_SITE_FOR);
        self.bound_maps();
    }

    fn live_gates(&self) -> Vec<(Arc<Gate>, Arc<tokio::sync::Mutex<VecDeque<ConsoleEntry>>>)> {
        self.gates.values().filter_map(|entry| entry.gate.upgrade().map(|gate| (gate, entry.console.clone()))).collect()
    }

    fn owner_has_origin(&self, orig: &str) -> bool {
        if orig.is_empty() || orig == "null" {
            return false;
        }
        self.targets.iter().any(|(id, owner)| matches!(owner, TargetOwner::Owner) && self.target_origins.get(id).is_some_and(|o| o == orig))
    }

    /// Counts live and pending agent targets, and retired ones only while within `RETIRED_SITE_FOR`.
    fn agent_has_origin(&self, orig: &str) -> bool {
        if orig.is_empty() || orig == "null" {
            return false;
        }
        let now = Instant::now();
        self.targets.iter().any(|(id, owner)| {
            let active = match owner {
                TargetOwner::Owner | TargetOwner::OwnerGone(_) => false,
                TargetOwner::Pending | TargetOwner::Agent(_) => true,
                TargetOwner::Retired(since) => now.duration_since(*since) < RETIRED_SITE_FOR,
            };
            active && self.target_origins.get(id).is_some_and(|o| o == orig)
        })
    }

    /// Whether an agent could currently still be sending from an untracked/removed frame in this Chrome.
    /// In a headless Chrome (no person tabs) this is always true.
    fn agent_could_be_sending_state(&self) -> bool {
        if !self.headed || !self.retired_sites.is_empty() {
            return true;
        }
        let now = Instant::now();
        self.targets.values().any(|owner| match owner {
            TargetOwner::Pending => true,
            TargetOwner::Retired(since) => now.duration_since(*since) < RETIRED_SITE_FOR,
            _ => false,
        })
    }

    /// Live agent gates that currently own at least one non-retired, non-pending target on `orig`.
    /// Lets a worker on an idle agent page (guard off) pass without letting retired/pending/unknown workers through.
    fn live_agent_gates_for_origin(&self, orig: &str) -> HashSet<u64> {
        if orig.is_empty() || orig == "null" {
            return HashSet::new();
        }
        let mut ids = HashSet::new();
        for (target_id, owner) in &self.targets {
            if let TargetOwner::Agent(entry) = owner
                && self.target_origins.get(target_id).is_some_and(|o| o == orig)
                && let Some(gate) = entry.gate.upgrade()
            {
                ids.insert(gate.id);
            }
        }
        ids
    }
}

enum BrowserRoute {
    Goes,
    Refused,
    Owned(Arc<Gate>, Arc<tokio::sync::Mutex<VecDeque<ConsoleEntry>>>),
    Worker {
        worker_url: String,
        worker_origin: String,
        candidates: Vec<(Arc<Gate>, Arc<tokio::sync::Mutex<VecDeque<ConsoleEntry>>>)>,
        idle_origin_gates: HashSet<u64>,
        owner_only: bool,
    },
    Unknown {
        frame_id: String,
    },
}

fn request_origin(request: &Value, url: &str) -> String {
    let from = sender(request);
    if !from.is_empty() && from != "null" { from } else { origin(url) }
}

async fn watch_browser(
    chrome: Arc<Chrome>,
    inner: Arc<Mutex<WatchInner>>,
    discover_lock: Arc<tokio::sync::Mutex<()>>,
    line: Arc<CdpClient>,
    mut events: mpsc::UnboundedReceiver<Value>,
    mut ping_rx: mpsc::UnboundedReceiver<oneshot::Sender<()>>,
) {
    let mut drop_guard = WatchDrop { chrome: chrome.clone(), inner: inner.clone(), disarmed: false };
    loop {
        tokio::select! {
            biased;
            maybe_ping = ping_rx.recv() => {
                match maybe_ping {
                    Some(reply) => {
                        #[cfg(test)]
                        {
                            let lag = inner.lock().expect("watch lock").lag_ping;
                            if let Some(lag) = lag {
                                tokio::time::sleep(lag).await;
                            }
                        }
                        let _ = reply.send(());
                    }
                    None => break,
                }
            }
            maybe_event = events.recv() => {
                let Some(event) = maybe_event else { break };
                if !event["sessionId"].is_null() {
                    continue;
                }
                let params = &event["params"];
                match event["method"].as_str().unwrap_or("") {
                    "Target.targetCreated" | "Target.targetInfoChanged" => {
                        inner.lock().expect("watch lock").record_target_info(&params["targetInfo"]);
                    }
                    "Target.targetDestroyed" => {
                        inner.lock().expect("watch lock").record_target_destroyed(params["targetId"].as_str().unwrap_or(""));
                    }
                    "Fetch.requestPaused" => {
                        #[cfg(test)]
                        if inner.lock().expect("watch lock").panic_on_request {
                            panic!("simulated watcher panic");
                        }
                        let ok = handle_browser_paused(&inner, &discover_lock, &line, params);
                        if !ok {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if chrome.is_closed() {
        drop_guard.disarmed = true;
    }
}

/// Decides a browser-level `Fetch.requestPaused` without blocking the watcher loop, sending exactly one reply.
/// Unknown frames spawn a coalesced `Page.getFrameTree` resolver so nested/OOPIF/owner-tab frames resolve to their
/// top-level page without stalling other tabs or ever letting truly unknown/retired frames through.
fn handle_browser_paused(
    inner: &Arc<Mutex<WatchInner>>,
    discover_lock: &Arc<tokio::sync::Mutex<()>>,
    line: &Arc<CdpClient>,
    params: &Value,
) -> bool {
    let request_id = params["requestId"].as_str().unwrap_or("").to_string();
    let network_id = params["networkId"].as_str().unwrap_or("");
    let frame_id = params["frameId"].as_str().unwrap_or("");
    let kind = params["resourceType"].as_str().unwrap_or("");
    let request = &params["request"];
    let url = request["url"].as_str().unwrap_or("");

    let route = {
        let mut state = inner.lock().expect("watch lock");
        state.prune();
        if !network_id.is_empty() && state.stopped.contains(network_id) {
            BrowserRoute::Refused
        } else if (!network_id.is_empty() && state.let_go.contains(network_id)) || !changes_something(request, kind, true) {
            BrowserRoute::Goes
        } else if !frame_id.is_empty()
            && let Some(owner) = state.resolve_owner_cached(frame_id)
        {
            match owner {
                TargetOwner::Owner | TargetOwner::OwnerGone(_) => BrowserRoute::Goes,
                TargetOwner::Pending | TargetOwner::Retired(_) => BrowserRoute::Refused,
                TargetOwner::Agent(entry) => match entry.gate.upgrade() {
                    Some(gate) => BrowserRoute::Owned(gate, entry.console),
                    None => {
                        state.targets.insert(frame_id.into(), TargetOwner::Retired(Instant::now()));
                        BrowserRoute::Refused
                    }
                },
            }
        } else if !frame_id.is_empty() && state.workers.contains_key(frame_id) {
            let worker = state.workers.get(frame_id).cloned().unwrap();
            let orig = if worker.origin != "null" { worker.origin } else { request_origin(request, url) };
            if state.retired_sites.contains_key(&orig) {
                BrowserRoute::Refused
            } else {
                let owner_only = state.headed && state.owner_has_origin(&orig) && !state.agent_has_origin(&orig);
                let idle_origin_gates = state.live_agent_gates_for_origin(&orig);
                BrowserRoute::Worker {
                    worker_url: worker.url,
                    worker_origin: orig,
                    candidates: state.live_gates(),
                    idle_origin_gates,
                    owner_only,
                }
            }
        } else if frame_id.is_empty() {
            let orig = request_origin(request, url);
            if state.retired_sites.contains_key(&orig) {
                BrowserRoute::Refused
            } else {
                // Allow frameless requests only for an origin owned solely by the person in a headed window
                // (never touched by any agent target or retired site), or claimed by a live gate.
                let owner_only = state.headed && state.owner_has_origin(&orig) && !state.agent_has_origin(&orig);
                let idle_origin_gates = state.live_agent_gates_for_origin(&orig);
                BrowserRoute::Worker {
                    worker_url: orig.clone(),
                    worker_origin: orig,
                    candidates: state.live_gates(),
                    idle_origin_gates,
                    owner_only,
                }
            }
        } else {
            BrowserRoute::Unknown { frame_id: frame_id.into() }
        }
    };

    if let BrowserRoute::Unknown { frame_id } = route {
        let Some(_) = line.weak().upgrade() else { return false };
        tokio::spawn(resolve_unknown_and_reply(inner.clone(), discover_lock.clone(), line.clone(), frame_id, params.clone()));
        return true;
    }

    // Never hold `inner` while locking any `Gate` guard.
    let (verdict, waiting_gate) = match route {
        BrowserRoute::Goes => (Verdict::Goes, None),
        BrowserRoute::Refused => (Verdict::Refused, None),
        BrowserRoute::Owned(gate, console) => {
            let v = gate.guard().judge_owned_browser(params);
            let holder = (v == Verdict::Waits).then_some((gate, console));
            (v, holder)
        }
        BrowserRoute::Worker { worker_url, worker_origin, candidates, idle_origin_gates, owner_only } => {
            let claiming: Vec<_> = candidates
                .into_iter()
                .filter(|(gate, _)| {
                    let guard = gate.guard();
                    (!frame_id.is_empty() && (guard.services.contains(frame_id) || guard.knows(frame_id)))
                        || ((guard.on || guard.left.is_some() || guard.ending.is_some())
                            && (guard.is_of_ours(&worker_url) || guard.is_of_ours(&worker_origin)))
                        || idle_origin_gates.contains(&gate.id)
                })
                .collect();
            match claiming.len() {
                0 => (if owner_only { Verdict::Goes } else { Verdict::Refused }, None),
                1 => {
                    let (gate, console) = claiming.into_iter().next().unwrap();
                    let v = gate.guard().judge_worker_browser(params);
                    let holder = (v == Verdict::Waits).then_some((gate, console));
                    (v, holder)
                }
                _ => {
                    let mut refused = false;
                    let mut waiters = Vec::new();
                    for (gate, console) in claiming {
                        let preview = gate.guard().preview_worker_browser(params);
                        match preview {
                            Verdict::Refused | Verdict::Unsaid => {
                                refused = true;
                                break;
                            }
                            Verdict::Waits => waiters.push((gate, console)),
                            Verdict::Goes => {}
                        }
                    }
                    if refused || waiters.len() > 1 {
                        (Verdict::Refused, None)
                    } else if let Some((gate, console)) = waiters.pop() {
                        let v = gate.guard().judge_worker_browser(params);
                        let holder = (v == Verdict::Waits).then_some((gate, console));
                        (v, holder)
                    } else {
                        (Verdict::Goes, None)
                    }
                }
            }
        }
        BrowserRoute::Unknown { .. } => unreachable!(),
    };

    send_browser_verdict(line, request_id, verdict, waiting_gate)
}

fn send_browser_verdict(
    line: &Arc<CdpClient>,
    request_id: String,
    verdict: Verdict,
    waiting_gate: Option<(Arc<Gate>, Arc<tokio::sync::Mutex<VecDeque<ConsoleEntry>>>)>,
) -> bool {
    let Some(sender) = line.weak().upgrade() else { return false };
    match verdict {
        Verdict::Goes => sender.send(message(None, "Fetch.continueRequest", json!({ "requestId": request_id }))).is_ok(),
        Verdict::Refused | Verdict::Unsaid => {
            sender.send(message(None, "Fetch.failRequest", json!({ "requestId": request_id, "errorReason": "BlockedByClient" }))).is_ok()
        }
        Verdict::Waits => {
            if let Some((gate, console)) = waiting_gate {
                gate.holds.notify_waiters();
                spawn_hold_timeout(gate.guard.clone(), console, line.weak(), String::new(), request_id);
            } else {
                return sender
                    .send(message(None, "Fetch.failRequest", json!({ "requestId": request_id, "errorReason": "BlockedByClient" })))
                    .is_ok();
            }
            true
        }
    }
}

/// Resolves an unknown `frameId` by walking `Page.getFrameTree` on live `page` and `iframe` targets (without enabling
/// `Fetch` on any of them), caching every discovered parent link, and refusing if the frame still belongs to nobody.
async fn resolve_unknown_and_reply(
    inner: Arc<Mutex<WatchInner>>,
    discover_lock: Arc<tokio::sync::Mutex<()>>,
    line: Arc<CdpClient>,
    frame_id: String,
    params: Value,
) {
    let request_id = params["requestId"].as_str().unwrap_or("").to_string();
    let owner = {
        let _sweep = discover_lock.lock().await;
        let cached = {
            let mut state = inner.lock().expect("watch lock");
            state.prune();
            state.resolve_owner_cached(&frame_id)
        };
        match cached {
            Some(owner) => Some(owner),
            None => {
                discover_frame_trees(&inner, &line).await;
                let mut state = inner.lock().expect("watch lock");
                state.resolve_owner_cached(&frame_id)
            }
        }
    };

    let (verdict, waiting_gate) = match owner {
        Some(TargetOwner::Owner | TargetOwner::OwnerGone(_)) => (Verdict::Goes, None),
        Some(TargetOwner::Pending | TargetOwner::Retired(_)) => (Verdict::Refused, None),
        Some(TargetOwner::Agent(entry)) => match entry.gate.upgrade() {
            Some(gate) => {
                let v = gate.guard().judge_owned_browser(&params);
                let holder = (v == Verdict::Waits).then_some((gate, entry.console));
                (v, holder)
            }
            None => {
                inner.lock().expect("watch lock").targets.insert(frame_id, TargetOwner::Retired(Instant::now()));
                (Verdict::Refused, None)
            }
        },
        None => {
            let (candidates, state_active) = {
                let mut state = inner.lock().expect("watch lock");
                state.prune();
                (state.live_gates(), state.agent_could_be_sending_state())
            };
            let mut owners = Vec::new();
            let mut any_gate_active = false;
            for (gate, console) in candidates {
                let guard = gate.guard();
                if guard.on || guard.ending.is_some() || guard.left.is_some() {
                    any_gate_active = true;
                }
                if guard.knows(&frame_id) || guard.opened.contains(&frame_id) || guard.services.contains(&frame_id) {
                    drop(guard);
                    owners.push((gate, console));
                }
            }
            if owners.len() == 1 {
                let (gate, console) = owners.into_iter().next().unwrap();
                {
                    let mut state = inner.lock().expect("watch lock");
                    let entry = GateRef { gate: Arc::downgrade(&gate), console: console.clone() };
                    state.targets.insert(frame_id, TargetOwner::Agent(entry));
                }
                let v = gate.guard().judge_owned_browser(&params);
                let holder = (v == Verdict::Waits).then_some((gate, console));
                (v, holder)
            } else if owners.is_empty() && !state_active && !any_gate_active {
                // Headed Chrome with no agent active, ending, left, pending, or recently retired:
                // a removed/leaving frame not in any tree belongs to the person's window.
                (Verdict::Goes, None)
            } else {
                // Headless Chrome, or an agent could still be sending, or ambiguous (>1 owners): fail closed.
                (Verdict::Refused, None)
            }
        }
    };
    let _ = send_browser_verdict(&line, request_id, verdict, waiting_gate);
}

fn collect_frame_tree(node: &Value, edges: &mut Vec<(String, String)>, origins: &mut Vec<(String, String)>) {
    let frame = &node["frame"];
    if let Some(id) = frame["id"].as_str().filter(|id| !id.is_empty()) {
        if let Some(parent) = frame["parentId"].as_str().filter(|p| !p.is_empty() && *p != id) {
            edges.push((id.into(), parent.into()));
        }
        if let Some(url) = frame["url"].as_str().filter(|u| !u.is_empty()) {
            origins.push((id.into(), origin(url)));
        }
    }
    for child in node["childFrames"].as_array().into_iter().flatten() {
        collect_frame_tree(child, edges, origins);
    }
}

async fn discover_frame_trees(inner: &Arc<Mutex<WatchInner>>, line: &Arc<CdpClient>) {
    let Ok(Ok(listed)) = timeout(FRAME_TREE_WITHIN, line.call("Target.getTargets", json!({}))).await else {
        return;
    };
    let infos = listed["targetInfos"].as_array().cloned().unwrap_or_default();
    let mut inspect = Vec::new();
    {
        let mut state = inner.lock().expect("watch lock");
        for info in &infos {
            state.record_target_info(info);
            if matches!(info["type"].as_str(), Some("page" | "iframe"))
                && let Some(id) = info["targetId"].as_str().filter(|id| !id.is_empty())
            {
                inspect.push(id.to_string());
            }
        }
    }
    let mut attached = Vec::new();
    for tid in inspect {
        if let Ok(Ok(res)) =
            timeout(FRAME_TREE_WITHIN, line.call("Target.attachToTarget", json!({ "targetId": tid, "flatten": true }))).await
            && let Some(sid) = res["sessionId"].as_str().filter(|s| !s.is_empty())
        {
            attached.push(sid.to_string());
        }
    }
    let trees = join_all(attached.iter().map(async |sid| {
        let tree = timeout(FRAME_TREE_WITHIN, line.call_in(Some(sid), "Page.getFrameTree", json!({}))).await;
        line.tell(None, "Target.detachFromTarget", json!({ "sessionId": sid }));
        tree.ok().and_then(Result::ok)
    }))
    .await;

    let mut edges = Vec::new();
    let mut origins = Vec::new();
    for tree in trees.into_iter().flatten() {
        collect_frame_tree(&tree["frameTree"], &mut edges, &mut origins);
    }
    let mut state = inner.lock().expect("watch lock");
    for (id, orig) in origins {
        if orig != "null" {
            state.target_origins.insert(id, orig);
        }
    }
    for (child, parent) in edges {
        state.remember_frame_parent(&child, &parent);
    }
    state.bound_maps();
}

/// The guard of a session, for all of its pages.
pub(crate) struct Gate {
    id: u64,
    guard: Arc<Mutex<Guard>>,
    /// Rings when a request is held back.
    holds: Arc<Notify>,
    /// While the guard is on: a connection to the whole browser for auto-attaching pages/frames/workers.
    /// Browser-level `Fetch.enable` lives once on `Chrome::watch`, never stacked per gate.
    line: Mutex<Option<Arc<CdpClient>>>,
    /// The Chrome this gate belongs to, so browser-level held requests and teardown reach `Chrome::watch`.
    chrome: Mutex<Option<Weak<Chrome>>>,
    /// All sessions, because other ones can be in the same browser.
    desks: Weak<Mutex<HashMap<String, Arc<Desk>>>>,
}

impl Default for Gate {
    fn default() -> Self {
        static NEXT_GATE: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT_GATE.fetch_add(1, Ordering::Relaxed),
            guard: Arc::default(),
            holds: Arc::default(),
            line: Mutex::default(),
            chrome: Mutex::default(),
            desks: Weak::new(),
        }
    }
}

impl Gate {
    pub(crate) fn among(desks: &Desks) -> Arc<Self> {
        let mut gate = Self::default();
        gate.desks = Arc::downgrade(desks);
        Arc::new(gate)
    }

    fn guard(&self) -> MutexGuard<'_, Guard> {
        self.guard.lock().expect("guard lock")
    }

    fn line(&self) -> Option<Arc<CdpClient>> {
        self.line.lock().expect("line lock").clone().filter(|line| !line.closed.load(Ordering::SeqCst))
    }

    fn chrome(&self) -> Option<Arc<Chrome>> {
        self.chrome.lock().expect("chrome lock").as_ref().and_then(Weak::upgrade)
    }

    fn bind_chrome(&self, chrome: &Arc<Chrome>) {
        *self.chrome.lock().expect("chrome lock") = Some(Arc::downgrade(chrome));
    }

    fn watch_line(&self) -> Option<Arc<CdpClient>> {
        self.chrome().and_then(|chrome| chrome.watch.line())
    }

    fn note_watch(&self, number: &str, goes: bool) {
        if !number.is_empty()
            && let Some(chrome) = self.chrome()
        {
            chrome.watch.note(number, goes);
        }
    }

    fn refuse_held(&self, gate_line: Option<&Arc<CdpClient>>, held: Vec<Held>) {
        let watch_line = self.watch_line();
        for held in held {
            self.note_watch(&held.number, false);
            let target_line = if held.session().is_some() { gate_line } else { watch_line.as_ref() };
            if let Some(line) = target_line {
                for (session, method, params) in held.refusal() {
                    line.tell(session, method, params);
                }
            }
        }
    }

    /// From now on, what the page sends in the person's name waits for them. `tabs` are all pages of the session.
    pub(crate) async fn turn_on(self: &Arc<Self>, page: &CdpClient, tabs: &[String], action: Action) -> Result<()> {
        let _starting = Starting(self);
        page.place.chrome.watch.ensure(&page.place.chrome).await?;
        self.bind_chrome(&page.place.chrome);
        let shown = page.target().to_string();
        page.place.chrome.watch.register_agent_targets(self, page.console.clone(), tabs, &shown);
        let site = origin(&owner_url(page).await?);
        let bypass = json!({ "bypass": !action.elsewhere_only });
        {
            let mut guard = self.guard();
            let was_on = guard.on;
            guard.turn_on(action, &shown, site);
            // Keep `on = false` until `logins`, `tabs`, and pre-existing frames/workers finish attaching below:
            // otherwise `ChromeWatch` could intercept a pre-existing frame's heartbeat (e.g. a video player)
            // before `self.sources` knows that frame as `Kind::Frame { new: false }`.
            (guard.on, guard.starts) = (was_on, true);
        }
        let line = match self.line() {
            Some(line) => line,
            None => self.open_line(page).await?,
        };
        let logins = logins(&line).await?;
        let (shared, closed) = {
            let mut guard = self.guard();
            guard.logins = logins;
            (guard.sessions(|source| source.kind == Kind::Shared), guard.closed_to_shared())
        };
        for worker in shared {
            line.tell(Some(&worker), CLOSED, closed.clone());
        }
        let events = line.events();
        for tab in tabs {
            for known in self.guard().sessions(|source| source.target == *tab) {
                line.tell(Some(&known), BYPASS, bypass.clone());
            }
            if self.guard().knows(tab) {
                continue;
            }
            let attached = line.call("Target.attachToTarget", json!({ "targetId": tab, "flatten": true })).await;
            // One of the others can have closed meanwhile.
            let attached = if *tab == shown {
                attached?
            } else if let Ok(attached) = attached {
                attached
            } else {
                continue;
            };
            let session = attached["sessionId"].as_str().context("Chrome didn't open the page for the guard")?;
            self.guard().sources.insert(session.into(), Source { target: tab.clone(), page: tab.clone(), kind: Kind::Page });
            line.call_in(Some(session), "Page.enable", json!({})).await?;
            for (method, params) in entering(&bypass) {
                line.call_in(Some(session), method, params).await?;
            }
        }
        let hold = timeout(ALL_HOLD_WITHIN, self.until_all_hold(&line, events)).await;
        hold.context("Part of this page doesn't answer, so NB Code can't see what this sends. Try again, or load the page again")?;
        let mut guard = self.guard();
        if !std::mem::take(&mut guard.starts) {
            bail!(HAS_IT); // They used the page meanwhile, which turns the guard off.
        }
        guard.on = true;
        Ok(())
    }

    /// `watch` only tells the frames and workers that were there before. A click in one can be faster than that, and so can
    /// a script that sends one a message. A worker of this page alone has no part in it: its page shows what it sends.
    /// Nor does a shared one, because no command makes Chrome surely show what it sends (`CLOSED`, `is_connected`).
    async fn until_all_hold(&self, line: &CdpClient, mut events: mpsc::UnboundedReceiver<Value>) {
        let mut told = HashSet::new();
        loop {
            let mut new = self.guard().sessions(|source| matches!(source.kind, Kind::Frame { .. } | Kind::Service));
            let apart = |event: &Value| ["iframe", "service_worker"].iter().any(|kind| event["params"]["targetInfo"]["type"] == *kind);
            let just_came = std::iter::from_fn(|| events.try_recv().ok()).filter(apart);
            new.extend(just_came.filter_map(|event| event["params"]["sessionId"].as_str().map(String::from)));
            new.retain(|session| told.insert(session.clone()));
            if new.is_empty() {
                return;
            }
            let hold = new.iter().map(async |session| {
                let holds = async {
                    for (method, params) in
                        entering(&Value::Null).into_iter().filter(|(method, _)| ["Fetch.enable", "Target.setAutoAttach"].contains(method))
                    {
                        let _ = line.call_in(Some(session), method, params).await;
                    }
                };
                tokio::select! {
                    () = holds => {}
                    () = self.until_gone(session) => {}
                }
            });
            join_all(hold).await;
        }
    }

    /// Chrome's answer to a frame or worker that is gone doesn't say for whom it is, so nobody hears it.
    async fn until_gone(&self, session: &str) {
        while !self.guard().gone.contains(session) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Whether something can go out of the page unseen, while the guard is on: over an open WebSocket of a worker or of
    /// another site's frame, because the page shows only its own, or from a shared worker.
    pub(crate) async fn is_connected(&self) -> bool {
        let Some(line) = self.line() else { return false };
        if !self.guard().sessions(|source| source.kind == Kind::Shared).is_empty() {
            return true;
        }
        let apart = self.guard().sessions(|source| !matches!(source.kind, Kind::Page | Kind::Opened));
        let tell = apart.iter().map(async |session| {
            tokio::select! {
                // One that doesn't answer can have one.
                connected = timeout(TELLS_WITHIN, has_socket(&line, session)) => connected.unwrap_or(true),
                () = self.until_gone(session) => false,
            }
        });
        join_all(tell).await.contains(&true)
    }

    /// Stops every WebSocket that is opened from now on, or no longer does. What goes over one can't be held back.
    /// Fails in a Chrome that is too old for it.
    pub(crate) async fn stop_sockets(&self, stop: bool) -> Result<()> {
        if std::mem::replace(&mut self.guard().no_sockets, stop) == stop {
            return Ok(());
        }
        let Some(line) = self.line() else { return Ok(()) };
        let sessions = self.guard().sessions(with_sockets);
        for session in sessions {
            line.call_in(Some(&session), SOCKET_RULE, socket_rule(stop)).await?;
        }
        Ok(())
    }

    async fn open_line(self: &Arc<Self>, page: &CdpClient) -> Result<Arc<CdpClient>> {
        {
            let mut guard = self.guard();
            guard.sources.clear();
            (guard.opened, guard.arrived, guard.gone, guard.let_go, guard.stopped, guard.services, guard.ending) = Default::default();
            (guard.said, guard.shown, guard.unsaid, guard.told_services) = Default::default();
        }
        let line = Arc::new(CdpClient::open(&page.place.chrome.whole()).await?);
        tokio::spawn(watch(
            line.events(),
            line.weak(),
            Arc::downgrade(&line),
            Arc::downgrade(self),
            page.place.chrome.clone(),
            self.guard.clone(),
            self.holds.clone(),
            page.console.clone(),
            self.desks.clone(),
        ));
        let which = json!([{ "type": "page" }, { "type": "shared_worker" }, { "type": "service_worker" }]);
        line.call("Target.setAutoAttach", json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true, "filter": which }))
            .await?;
        *self.line.lock().expect("line lock") = Some(line.clone());
        Ok(line)
    }

    /// Lets everything pass again, except what is held or was sent before: nobody allowed that. After a no to an agent's
    /// script, nothing passes until its page is gone.
    pub(crate) fn turn_off(self: &Arc<Self>) {
        let line = self.line();
        let (held, wait, ends) = {
            let mut guard = self.guard();
            let left = guard.left.as_ref().map(|left| left.until.saturating_duration_since(Instant::now()));
            if guard.stops || (left.is_some() && !guard.on && !guard.starts) {
                return; // It ends already.
            }
            let held = if line.is_some() { guard.stop() } else { guard.turn_off() };
            (held, left.unwrap_or_default(), guard.denied.borrow().is_empty())
        };
        self.refuse_held(line.as_ref(), held);
        if line.is_some() && ends {
            self.hang_up_after(wait);
        }
    }

    /// Until what a person does is no longer taken for something that was sent before.
    pub(crate) async fn until_off(&self) {
        while self.ends() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    fn ends(&self) -> bool {
        let guard = self.guard();
        guard.stops && guard.denied.borrow().is_empty()
    }

    /// The person said no to what an agent wanted to send. Its script can try again at any time, also while they use the page.
    pub(crate) fn denies(&self) {
        self.guard().denies();
    }

    /// Whether an agent's script may still be here to which the person said no. Nothing goes out then.
    pub(crate) fn is_closed(&self) -> bool {
        !self.guard().denied.borrow().is_empty()
    }

    /// Changes whenever a page is closed after a no, or is gone.
    pub(crate) fn closed(&self) -> watch::Receiver<HashSet<String>> {
        self.guard().denied.subscribe()
    }

    pub(crate) fn is_denied(&self, page: &str) -> bool {
        self.guard().denied.borrow().contains(page)
    }

    /// Nothing of an agent is left in any page, because those where that could be are empty now.
    pub(crate) async fn is_empty(self: &Arc<Self>) {
        if self.is_closed() {
            // A page that a script opened is still there, only empty. So the guard doesn't end by itself, and would hold what they send.
            self.turn_off();
        }
        self.guard().denied.send_if_modified(|denied| !std::mem::take(denied).is_empty());
        self.ends_if_open(Duration::ZERO);
        self.until_off().await;
    }

    /// The last page with such a script is gone, so the guard ends as it would have when they took the page.
    fn ends_if_open(self: &Arc<Self>, wait: Duration) {
        if self.ends() && self.guard().ends.is_none() {
            self.hang_up_after(wait);
        }
    }

    /// Ends the guard, once it knows all that was sent until then. Chrome sends on what a connection had not looked at yet when
    /// it ends, such as the script of a page that just opened. NB Browser never does: it can't know that NB Code didn't crash.
    /// So it hears first that this is no crash, so that it may.
    fn hang_up_after(self: &Arc<Self>, wait: Duration) {
        let (gate, this) = (self.clone(), Instant::now());
        self.guard().ends = Some(this);
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let (line, knows_all) = loop {
                // Another page may have been left meanwhile, which has its own time.
                if gate.guard().ends != Some(this) {
                    return;
                }
                let line = gate.line();
                let knows_all = match &line {
                    Some(line) => timeout(SAYS_WITHIN, gate.until_all_known(line)).await.is_ok(),
                    None => false,
                };
                let more = {
                    let mut guard = gate.guard();
                    let Some(more) = guard.still_leaves(knows_all).filter(|_| line.is_some()) else { break (line, knows_all) };
                    if guard.stops && this.elapsed() > LAST_WORDS * 3 {
                        // They wait for their page. It stays closed until it is loaded again.
                        guard.closes();
                        guard.ends = None;
                        tracing::warn!("a page that was left did not end in time, so the new one is loaded once more");
                        return;
                    }
                    more
                };
                tokio::time::sleep(more).await;
            };
            // One that they said no to in a page that is still there can hear from it again. That page has its own time.
            let ends_services = {
                let guard = gate.guard();
                guard.told_services && guard.denied.borrow().is_empty()
            };
            if let Some(line) = line.as_ref().filter(|_| ends_services) {
                let has_ended = gate.end_services(line).await;
                let mut guard = gate.guard();
                if guard.ends != Some(this) {
                    return;
                }
                if !has_ended {
                    (guard.on, guard.stops, guard.ends) = (true, true, None);
                    guard.closes();
                    tracing::warn!("a service worker did not end after a no, so the page stays closed");
                    return;
                }
                let again = !guard.denied.borrow().is_empty(); // They can have said no again meanwhile.
                guard.told_services = again;
            }
            let (refused, sessions) = {
                let mut guard = gate.guard();
                if guard.ends != Some(this) {
                    return;
                }
                (guard.ends, guard.left) = (None, None);
                let goes_on = guard.starts || (guard.on && !(guard.stops && guard.denied.borrow().is_empty()));
                let mut refused = if goes_on { Vec::new() } else { guard.turn_off() };
                refused.append(&mut guard.unsaid);
                if !goes_on {
                    // Still under the guard's lock: an action that starts just now would take this connection for one that stays.
                    gate.line.lock().expect("line lock").take();
                }
                (refused, (!goes_on).then(|| guard.sessions(|_| true)))
            };
            gate.refuse_held(line.as_ref(), refused);
            let Some(sessions) = sessions else { return };
            if let Some(line) = line.as_ref().filter(|_| knows_all) {
                for session in sessions {
                    line.tell(Some(&session), "Fetch.disable", json!({}));
                }
            }
            drop(line);
            gate.leaves_services();
        });
    }

    /// After a no, ends the service workers that the script can have told to send something later. Returns whether they are
    /// gone. The script's page is gone by now, but Chrome gives a message that comes while a worker ends to the next one. So
    /// that one ends, too. Any later one only has messages from other pages.
    async fn end_services(&self, line: &CdpClient) -> bool {
        let ends = async {
            let mut sites = HashSet::new();
            for _ in 0..2 {
                let running = self.running_services(line, &mut sites).await?;
                while !running.is_subset(&self.guard().arrived) {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                // While someone is connected to a worker that ended, Chrome holds the next one and tells nobody. So all guards
                // disconnect first. What the worker sends until its end is still refused for the whole browser.
                self.leave_services(&running).await;
                let is_left = async {
                    while self.open_services(line).await?.iter().any(|worker| running.contains(&worker.id) && worker.is_watched) {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    anyhow::Ok(())
                };
                timeout(STARTS_WITHIN, is_left).await.ok(); // Someone else can look at it with Chrome's own tools.
                if let Some(chrome) = self.chrome() {
                    chrome.watch.services_start_as_usual().await?;
                }
                for worker in &running {
                    line.call("Target.closeTarget", json!({ "targetId": worker })).await.ok(); // It can have ended by itself.
                }
                while !self.running_services(line, &mut sites).await?.is_disjoint(&running) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
            anyhow::Ok(())
        };
        matches!(timeout(ENDS_WITHIN, ends).await, Ok(Ok(())))
    }

    /// The service workers that run now, of those the guard knows and of their `sites`.
    async fn running_services(&self, line: &CdpClient, sites: &mut HashSet<String>) -> Result<HashSet<String>> {
        let open = self.open_services(line).await?;
        let guard = self.guard();
        sites.extend(open.iter().filter(|worker| guard.services.contains(&worker.id)).map(|worker| worker.site.clone()));
        Ok(open.into_iter().filter(|worker| sites.contains(&worker.site)).map(|worker| worker.id).collect())
    }

    async fn open_services(&self, line: &CdpClient) -> Result<Vec<OpenService>> {
        let open = line.call("Target.getTargets", json!({})).await?;
        let services = open["targetInfos"].as_array().into_iter().flatten().filter(|target| target["type"] == "service_worker");
        let service = |target: &Value| OpenService {
            id: target["targetId"].as_str().unwrap_or("").into(),
            site: origin(target["url"].as_str().unwrap_or("")),
            is_watched: target["attached"] == true,
        };
        Ok(services.map(service).collect())
    }

    /// Ends the connections of all guards of this Chrome to these service workers.
    async fn leave_services(&self, workers: &HashSet<String>) {
        let Some(chrome) = self.chrome() else { return };
        let gates = chrome.watch.inner.lock().expect("watch lock").live_gates();
        for (gate, _) in gates {
            let (Some(line), watched) = (gate.line(), gate.guard().watched_services(workers)) else { continue };
            for (inside, session) in watched {
                line.call_in(inside.as_deref(), "Target.detachFromTarget", json!({ "sessionId": session })).await.ok();
            }
        }
    }

    /// Once the guard's own connection is gone.
    fn leaves_services(&self) {
        if self.guard().services.is_empty() {
            return;
        }
        if let Some(chrome) = self.chrome() {
            tokio::spawn(async move { chrome.watch.services_start_as_usual().await.ok() });
        }
    }

    /// Until everything was looked at that the pages sent before this. A page says itself what it sends, and its next answer
    /// comes after that. What it sent can still take longer.
    async fn until_all_known(&self, line: &CdpClient) {
        let sessions = self.guard().sessions(|_| true);
        let answers = sessions.iter().map(async |session| {
            tokio::select! {
                _ = line.call_in(Some(session), "Runtime.evaluate", json!({ "expression": "0" })) => {}
                () = self.until_gone(session) => {}
            }
        });
        join_all(answers).await;
        self.guard().due = None;
        line.all_heard();
        while self.guard().due.as_ref().is_none_or(|due| !due.is_empty()) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    /// A page shows another document. What an agent did in the old one is over, and the new one loads what it always does,
    /// unless the agent can have written it.
    /// The page and the guard have a connection each, so both tell of it. The first one counts: the guard's own comes before
    /// the frames and workers of the new document, and the page's before the next action.
    pub(crate) fn page_left(self: &Arc<Self>, page: &str, url: &str, document: &str) {
        let (held, scripted, stopped) = {
            let mut guard = self.guard();
            if !document.is_empty() {
                if guard.documents.insert(page.into(), document.into()).is_some_and(|last| last == document) {
                    return;
                }
                if let Some(left) = &mut guard.left
                    && left.documents.insert(document.into())
                {
                    left.sites.insert(origin(url));
                }
            }
            guard.ending = guard.ending.take().filter(|_| url == "about:blank");
            // It can also have made the one that follows.
            let lives_on = url.starts_with("blob:") || guard.lives_on();
            if !lives_on {
                guard.denied.send_if_modified(|denied| denied.remove(page));
            }
            let lives_on = lives_on || !guard.denied.borrow().is_empty();
            if !guard.on || guard.page != page || (guard.scripted && lives_on) {
                let held = guard.take_left(page, document);
                drop(guard);
                self.refuse_held(self.line().as_ref(), held);
                self.ends_if_open(LAST_WORDS);
                return;
            }
            let (scripted, stopped) = (guard.scripted, if guard.no_sockets { guard.sessions(with_sockets) } else { Vec::new() });
            let held = guard.turn_off();
            let (is_written, lasts) = (can_be_written(url), if scripted { LAST_WORDS } else { Duration::ZERO });
            guard.left = (scripted || !is_written).then(|| Left {
                page: page.into(),
                sites: [origin(url)].into(),
                documents: Some(document.to_string()).filter(|document| !document.is_empty()).into_iter().collect(),
                frames: None,
                sessions: guard.sessions_so_far(),
                elsewhere_only: guard.action.elsewhere_only,
                lasts,
                until: Instant::now() + lasts,
            });
            // The next page's first request can come before Chrome says that there is a next page.
            let (mut unsaid, held): (Vec<_>, Vec<_>) =
                held.into_iter().partition(|held| guard.left.is_some() && guard.is_late(&held.session, &held.paused, false) != Some(true));
            guard.unsaid.append(&mut unsaid);
            if is_written {
                let free = std::mem::take(&mut guard.action.free);
                guard.turn_on(Action { elsewhere_only: true, free, ..Action::default() }, page, origin(url));
            }
            (held, scripted, stopped)
        };
        let line = self.line();
        self.refuse_held(line.as_ref(), held);
        if let Some(line) = &line {
            for session in stopped {
                line.tell(Some(&session), SOCKET_RULE, socket_rule(false));
            }
        }
        if scripted {
            self.hang_up_after(LAST_WORDS);
        } else if !self.guard().on {
            self.hang_up_after(Duration::ZERO);
        }
    }

    /// Before pages close in which an agent's script ran. Chrome sends what it still holds back for a page when that
    /// page closes, and a script can wait for just that moment. So no script runs any more, and nothing is left there.
    /// With `only`, just that page closes.
    pub(crate) async fn empty_pages(&self, only: Option<&str>) {
        if let Some(only) = only
            && let Some(chrome) = self.chrome()
        {
            chrome.watch.retire_target(only);
        }
        let (pages, frames) = {
            let guard = self.guard();
            if !guard.scripted && guard.left.is_none() {
                return;
            }
            let closes = |page: &Source| only.is_none_or(|only| page.target == only);
            (
                guard.sessions(|source| matches!(source.kind, Kind::Page | Kind::Opened) && closes(source)),
                guard.sessions(|source| matches!(source.kind, Kind::Frame { .. }) && only.is_none()),
            )
        };
        let Some(line) = self.line() else { return };
        // They can leave their last word to the site's service worker, which may only start for it.
        if only.is_none() {
            let open =
                timeout(STARTS_WITHIN, line.call("Target.getTargets", json!({}))).await.ok().and_then(Result::ok).unwrap_or_default();
            let open = open["targetInfos"].as_array().into_iter().flatten();
            let mut sites: HashSet<String> = open
                .filter(|target| self.guard().knows(target["targetId"].as_str().unwrap_or("")))
                .map(|target| origin(target["url"].as_str().unwrap_or("")))
                .collect();
            let own_site = self.guard().site.clone();
            if !own_site.is_empty() && own_site != "null" {
                sites.insert(own_site);
            }
            self.guard().ending = Some(sites.clone());
            if let Some(chrome) = self.chrome() {
                chrome.watch.retire_sites(sites);
            }
        }
        let offline = json!({ "offline": true, "latency": 0, "downloadThroughput": -1, "uploadThroughput": -1 });
        for session in pages.iter().chain(&frames) {
            line.tell(Some(session), "Network.emulateNetworkConditions", offline.clone());
            line.tell(Some(session), "Emulation.setScriptExecutionDisabled", json!({ "value": true }));
        }
        let line = &line;
        let empties = pages.iter().map(async |page| {
            if timeout(EMPTY_WITHIN, line.empty(Some(page))).await.is_err() {
                line.tell(Some(page), "Page.crash", json!({})); // One that is stuck keeps nobody waiting, and says nothing more.
            }
        });
        join_all(empties).await;
        tokio::time::sleep(SEEN_WITHIN).await;
        // A worker starts again when another page needs it.
        let workers = if only.is_none() { self.guard().services.clone() } else { HashSet::new() };
        if !workers.is_empty() {
            // As in `end_services`, and while there is still a page: Chrome can go on without one.
            let leaves = async {
                self.leave_services(&workers).await;
                if let Some(chrome) = self.chrome() {
                    chrome.watch.services_start_as_usual().await.ok();
                }
            };
            timeout(STARTS_WITHIN, leaves).await.ok(); // Closing goes on without an answer.
        }
        for worker in workers {
            let _ = timeout(STARTS_WITHIN, line.call("Target.closeTarget", json!({ "targetId": worker }))).await;
        }
    }

    pub(crate) async fn until_held(&self) {
        loop {
            let ring = self.holds.notified();
            if self.holds_something() {
                return;
            }
            ring.await;
        }
    }

    pub(crate) fn holds_something(&self) -> bool {
        !self.guard().held.is_empty()
    }

    pub(crate) fn is_on(&self) -> bool {
        self.guard().on && !self.ends()
    }

    /// What to ask the person about the requests that are held.
    pub(crate) fn claim(&self, site: &str) -> Option<AskFirst> {
        self.guard().claim(site)
    }

    /// Sends what the person allowed in this question, or without one tells the page that all of it failed. Returns how many
    /// requests there were.
    pub(crate) async fn settle(&self, allowed: Option<u64>) -> usize {
        let held = self.guard().take_held(allowed);
        let (gate_line, watch_line) = (self.line(), self.watch_line());
        if gate_line.is_none() && watch_line.is_none() {
            return 0;
        }
        for held in &held {
            let Some(line) = (if held.session().is_some() { gate_line.as_ref() } else { watch_line.as_ref() }) else {
                continue;
            };
            if allowed.is_some() {
                {
                    let mut guard = self.guard();
                    guard.note(&held.number, true);
                    if held.session().is_some() {
                        guard.note_browser_pass(&held.frame, &held.method, &held.url);
                    }
                }
                self.note_watch(&held.number, true);
                let _ = line.call_in(held.session(), "Fetch.continueRequest", json!({ "requestId": held.request })).await;
                continue;
            }
            self.note_watch(&held.number, false);
            for (session, method, params) in held.refusal() {
                let _ = line.call_in(session, method, params).await;
            }
        }
        held.len()
    }

    /// While the guard is on, waits until it sees what a new page sends. Chrome lets that page go as soon as anyone says so.
    pub(crate) async fn until_watched(&self, page: &str) {
        while let Some(line) = self.line() {
            if self.guard().arrived.contains(page) {
                let _ = line.call("Browser.getVersion", json!({})).await; // Chrome did by then what was sent before.
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Lets one such request pass when the action is done again.
    pub(crate) fn allow_next(&self, what: &str) {
        self.guard().allowed.insert(what.into());
    }

    /// It was done again, and what it didn't send asks the next time.
    pub(crate) fn forget_next(&self) {
        self.guard().allowed.clear();
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        let (held, targets, sites) = {
            let mut guard = self.guard();
            let mut targets: Vec<String> = guard.sources.values().map(|source| source.target.clone()).collect();
            targets.extend(guard.opened.iter().cloned());
            targets.extend(guard.services.iter().cloned());
            if !guard.page.is_empty() {
                targets.push(guard.page.clone());
            }
            let mut sites = HashSet::new();
            if guard.scripted || guard.ending.is_some() || guard.left.is_some() {
                if !guard.site.is_empty() && guard.site != "null" {
                    sites.insert(guard.site.clone());
                }
                if let Some(ending) = &guard.ending {
                    sites.extend(ending.iter().cloned());
                }
            }
            let mut held = guard.turn_off();
            held.append(&mut guard.unsaid);
            (held, targets, sites)
        };
        let gate_line = self.line.lock().expect("line lock").take();
        let (per_gate, on_browser): (Vec<Held>, Vec<Held>) = held.into_iter().partition(|held| held.session().is_some());
        if let Some(line) = &gate_line {
            for held in &per_gate {
                self.note_watch(&held.number, false);
                for (session, method, params) in held.refusal() {
                    line.tell(session, method, params);
                }
            }
        }
        if let Some(chrome) = self.chrome() {
            chrome.watch.retire_gate(self.id, &targets, sites, on_browser);
        }
        drop(gate_line);
        self.leaves_services();
    }
}

/// A service worker that runs, as Chrome lists it.
struct OpenService {
    id: String,
    site: String,
    is_watched: bool,
}

/// While `turn_on` works. If that fails or is given up, the guard's connection ends, unless it was on before.
struct Starting<'a>(&'a Arc<Gate>);

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        let failed = {
            let mut guard = self.0.guard();
            std::mem::take(&mut guard.starts) && !guard.on
        };
        if failed {
            self.0.hang_up_after(Duration::ZERO);
        }
    }
}

/// A service worker would answer for the page, where nobody sees what the page asked for. But where only other sites
/// matter, what the worker itself sends to them is enough, and the page may need it.
const BYPASS: &str = "Network.setBypassServiceWorker";

/// What makes Chrome show everything that a page, a frame or a worker sends, before it goes out.
fn entering(bypass: &Value) -> [(&'static str, Value); 5] {
    [
        ("Network.enable", json!({})),
        (BYPASS, bypass.clone()),
        ("Fetch.enable", json!({ "patterns": [{ "urlPattern": "*" }] })),
        ("Target.setAutoAttach", json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true })),
        ("Runtime.runIfWaitingForDebugger", json!({})),
    ]
}

/// Chrome lets go of what it holds back for a page that closes, and a script can close the pages it opened. So what those
/// send is stopped once more behind the page, for the whole browser.
fn again() -> Value {
    let patterns = ["Document", "XHR", "Fetch", "Ping"].map(|kind| json!({ "urlPattern": "*", "resourceType": kind }));
    json!({ "patterns": patterns })
}

/// Shuts a shared worker off from some addresses. The worker keeps to that itself, also when it is told late.
const CLOSED: &str = "Network.setBlockedURLs";

const SOCKET_RULE: &str = "Network.emulateNetworkConditionsByRule";

/// Chrome no longer shows the requests of a shared worker that has this rule.
fn with_sockets(source: &Source) -> bool {
    source.kind != Kind::Shared
}

fn socket_rule(stop: bool) -> Value {
    let rule = |url: &str| json!({ "urlPattern": url, "latency": 0, "downloadThroughput": -1, "uploadThroughput": -1 });
    json!({ "offline": stop, "matchedNetworkConditions": if stop { vec![rule("ws://*:*/*"), rule("wss://*:*/*")] } else { Vec::new() } })
}

/// Chrome tells of a WebSocket only when it opens, so this looks through what the frame or worker has in memory.
async fn has_socket(line: &CdpClient, session: &str) -> bool {
    const FOUND: &str = "nb-sockets";
    let ask = |method: &'static str, params: Value| line.call_in(Some(session), method, params);
    let found = async {
        let kind = ask("Runtime.evaluate", json!({ "expression": "WebSocket.prototype", "objectGroup": FOUND })).await?;
        let all = ask("Runtime.queryObjects", json!({ "prototypeObjectId": kind["result"]["objectId"], "objectGroup": FOUND })).await?;
        let open = "function () { return this.some((socket) => socket.readyState < 2) }";
        let params = json!({ "objectId": all["objects"]["objectId"], "functionDeclaration": open, "returnByValue": true });
        anyhow::Ok(ask("Runtime.callFunctionOn", params).await?["result"]["value"] == true)
    };
    let found = found.await.unwrap_or(false);
    line.tell(Some(session), "Runtime.releaseObjectGroup", json!({ "objectGroup": FOUND }));
    found
}

/// For whom the browser holds a cookie whose name says that it is a login. That it is hidden from scripts isn't enough
/// here, because those of advertisements are too.
async fn logins(line: &CdpClient) -> Result<HashSet<String>> {
    let cookies = line.call("Storage.getCookies", json!({})).await?;
    let is_login = |cookie: &&Value| looks_like_login(cookie["name"].as_str().unwrap_or(""), false);
    let all = cookies["cookies"].as_array().into_iter().flatten();
    Ok(all.filter(is_login).filter_map(|cookie| cookie["domain"].as_str().map(str::to_lowercase)).collect())
}

/// Decides about everything Chrome shows on a gate's per-session connection.
#[allow(clippy::too_many_arguments)]
async fn watch(
    mut events: mpsc::UnboundedReceiver<Value>,
    line: mpsc::WeakUnboundedSender<Message>,
    own_line: Weak<CdpClient>,
    gate: Weak<Gate>,
    chrome: Arc<Chrome>,
    guard: Arc<Mutex<Guard>>,
    holds: Arc<Notify>,
    console: Arc<tokio::sync::Mutex<VecDeque<ConsoleEntry>>>,
    desks: Weak<Mutex<HashMap<String, Arc<Desk>>>>,
) {
    let mut again: VecDeque<Value> = VecDeque::new();
    loop {
        let Some(event) = (match again.pop_front() {
            Some(event) => Some(event),
            None => events.recv().await,
        }) else {
            return;
        };
        let (Some(line), Some(gate)) = (line.upgrade(), gate.upgrade()) else { return };
        let tell = |session: Option<&str>, method: &str, params: Value| {
            let _ = line.send(message(session, method, params));
        };
        let (session, params) = (event["sessionId"].as_str(), &event["params"]);
        match event["method"].as_str().unwrap_or("") {
            "Target.attachedToTarget" => {
                let new = params["sessionId"].as_str().unwrap_or("");
                let target_id = params["targetInfo"]["targetId"].as_str().unwrap_or("").to_string();
                let target_type = params["targetInfo"]["type"].as_str().unwrap_or("").to_string();
                let target_url = params["targetInfo"]["url"].as_str().unwrap_or("").to_string();
                let (what, no_sockets, bypass, closed) = {
                    let mut guard = guard.lock().expect("guard lock");
                    let bypass = json!({ "bypass": !guard.action.elsewhere_only });
                    (guard.arrived(params, session), guard.no_sockets, bypass, guard.closed_to_shared())
                };
                match what {
                    Arrival::Known => {}
                    Arrival::Ours(kind) => {
                        if !target_id.is_empty() {
                            if matches!(kind, Kind::Service | Kind::Shared) {
                                chrome.watch.register_worker(&target_id, &target_type, &target_url);
                            } else {
                                chrome.watch.register_target_for_gate(&target_id, gate.id);
                            }
                        }
                        if kind == Kind::Shared {
                            tell(Some(new), CLOSED, closed);
                        } else if no_sockets {
                            tell(Some(new), "Network.enable", json!({}));
                            tell(Some(new), SOCKET_RULE, socket_rule(true));
                        }
                        if kind == Kind::Opened {
                            tell(Some(new), "Page.enable", json!({}));
                        }
                        for (method, params) in entering(&bypass) {
                            tell(Some(new), method, params);
                        }
                    }
                    Arrival::Unwatchable => {
                        tell(None, "Target.closeTarget", json!({ "targetId": params["targetInfo"]["targetId"] }));
                        note(
                            &console,
                            "warning",
                            "NB Code stopped a shared worker that a script started, because it could send something unseen.",
                        )
                        .await;
                    }
                    Arrival::Foreign => {
                        let text = |value: &Value| value.as_str().unwrap_or("").to_string();
                        let (page, opener) = (text(&params["targetInfo"]["targetId"]), text(&params["targetInfo"]["openerId"]));
                        let theirs = desks.upgrade().and_then(|desks| opened_by(&desks, &opener));
                        let (new, inside, own_line) = (new.to_string(), session.map(String::from), own_line.clone());
                        tokio::spawn(async move {
                            // Chrome lets it go for all, so the guard of the session it belongs to has to be there first.
                            if let Some(desk) = theirs {
                                let gate = desk.page.borrow().cdp.gate.clone();
                                let _ = timeout(GUARDED_WITHIN, gate.until_watched(&page)).await;
                            }
                            // A service worker never starts if this ends the connection before Chrome has let it go.
                            let Some(line) = own_line.upgrade() else { return };
                            let _ = timeout(TELLS_WITHIN, line.call_in(Some(&new), "Runtime.runIfWaitingForDebugger", json!({}))).await;
                            line.tell(inside.as_deref(), "Target.detachFromTarget", json!({ "sessionId": new }));
                        });
                    }
                }
                let which = params["targetInfo"]["targetId"].as_str().unwrap_or("");
                guard.lock().expect("guard lock").arrived.insert(which.into());
            }
            "Page.frameNavigated" if params["frame"]["parentId"].is_null() => {
                let text = |key: &str| params["frame"][key].as_str().unwrap_or("");
                let page = guard.lock().expect("guard lock").sources.get(session.unwrap_or("")).map(|source| source.target.clone());
                if let Some(page) = page {
                    gate.page_left(&page, text("url"), text("loaderId"));
                    let mut guard = guard.lock().expect("guard lock");
                    guard.sees_next(text("loaderId"));
                    again.extend(guard.take_unsaid(|_| true));
                }
            }
            "Page.frameAttached" => {
                let mut guard = guard.lock().expect("guard lock");
                if let Some(frames) = guard.left.as_mut().and_then(|left| left.frames.as_mut()) {
                    frames.insert(params["frameId"].as_str().unwrap_or("").into());
                }
            }
            "Network.requestWillBeSent" if changes_something(&params["request"], params["type"].as_str().unwrap_or(""), true) => {
                let mut guard = guard.lock().expect("guard lock");
                guard.says(session.unwrap_or(""), params);
                again.extend(guard.take_unsaid(|held| held.number.is_empty() || params["requestId"] == held.number.as_str()));
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                guard.lock().expect("guard lock").is_over(params["requestId"].as_str().unwrap_or(""));
            }
            ALL_HEARD => {
                let mut guard = guard.lock().expect("guard lock");
                guard.due = Some(guard.said.iter().filter(|(_, said)| !said.shown).map(|(number, _)| number.clone()).collect());
            }
            "Target.detachedFromTarget" => {
                guard.lock().expect("guard lock").gone(params["sessionId"].as_str().unwrap_or(""));
                gate.ends_if_open(LAST_WORDS);
            }
            "Network.webSocketCreated" => {
                if guard.lock().expect("guard lock").no_sockets {
                    let url = params["url"].as_str().unwrap_or("").split(['?', '#']).next().unwrap_or("");
                    note(&console, "warning", &format!("NB Code stopped a connection to {url}, over which a script could send something unseen. Load the page again to let it connect.")).await;
                }
            }
            "Fetch.requestPaused" => {
                let (from, request) = (session.unwrap_or("").to_string(), params["requestId"].as_str().unwrap_or("").to_string());
                let verdict = {
                    let mut guard = guard.lock().expect("guard lock");
                    let v = if session.is_some() { guard.judge(&from, params) } else { guard.judge_again(params) };
                    if session.is_some()
                        && v == Verdict::Goes
                        && changes_something(&params["request"], params["resourceType"].as_str().unwrap_or(""), true)
                    {
                        let frame = params["frameId"].as_str().unwrap_or("");
                        let method = params["request"]["method"].as_str().unwrap_or("GET");
                        let url = params["request"]["url"].as_str().unwrap_or("");
                        guard.note_browser_pass(frame, method, url);
                    }
                    v
                };
                if let Some(number) = params["networkId"].as_str().filter(|n| !n.is_empty())
                    && verdict != Verdict::Unsaid
                {
                    chrome.watch.note(number, verdict == Verdict::Goes);
                }
                match verdict {
                    Verdict::Unsaid => {}
                    Verdict::Goes => tell(session, "Fetch.continueRequest", json!({ "requestId": request })),
                    Verdict::Refused => {
                        tell(session, "Fetch.failRequest", json!({ "requestId": request, "errorReason": "BlockedByClient" }))
                    }
                    Verdict::Waits => {
                        holds.notify_waiters();
                        spawn_hold_timeout(guard.clone(), console.clone(), line.downgrade(), from, request);
                    }
                }
            }
            _ => {}
        }
    }
}

fn spawn_hold_timeout(
    guard: Arc<Mutex<Guard>>,
    console: Arc<tokio::sync::Mutex<VecDeque<ConsoleEntry>>>,
    line: mpsc::WeakUnboundedSender<Message>,
    from: String,
    request: String,
) {
    tokio::spawn(async move {
        tokio::time::sleep(FORGOTTEN_AFTER).await;
        let mut given_up = guard.lock().expect("guard lock").give_up(&from, &request, false);
        if let Some(held) = &given_up {
            note(
                &console,
                "warning",
                &format!(
                    "NB Code stopped {}, because the person was not asked about it. Do it in an action of its own.",
                    without_password(&held.what)
                ),
            )
            .await;
        } else {
            tokio::time::sleep(HELD_FOR).await;
            given_up = guard.lock().expect("guard lock").give_up(&from, &request, true);
        }
        if let (Some(held), Some(line)) = (given_up, line.upgrade()) {
            for (session, method, params) in held.refusal() {
                let _ = line.send(message(session, method, params));
            }
        }
    });
}

/// The number of the next question. A page can get a new guard while a question of the one before is still open, and a yes to
/// that one must not count for the new one.
static QUESTIONS: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct Guard {
    on: bool,
    /// `turn_on` isn't done yet.
    starts: bool,
    /// The person uses the page. What was sent before that is refused instead of held, until all of it is known.
    stops: bool,
    /// Pages with an agent's script that the person said no to. Nothing they send goes out until they are gone.
    denied: watch::Sender<HashSet<String>>,
    /// There was such a no, and the site's service workers can still have a message from that script.
    told_services: bool,
    /// Since when the guard's connection is to end.
    ends: Option<Instant>,
    action: Action,
    /// An agent's script ran in this page and can act again at any time.
    scripted: bool,
    no_sockets: bool,
    /// The domains of the cookies that are logins. One that starts with a dot goes to every site below it too.
    logins: HashSet<String>,
    allowed: HashSet<String>,
    held: Vec<Held>,
    /// What each page showed last, by Chrome's name for the document.
    documents: HashMap<String, String>,
    /// The page that is shown, and its site.
    page: String,
    site: String,
    /// What each of Chrome's sessions is for.
    sources: HashMap<String, Source>,
    /// Pages that opened during an action, also once they are gone.
    opened: HashSet<String>,
    /// What Chrome attached and heard about since what to do with it.
    arrived: HashSet<String>,
    /// The sessions that ended.
    gone: HashSet<String>,
    /// Chrome's numbers of the requests that may go, and of those that may not or not yet.
    let_go: HashSet<String>,
    stopped: HashSet<String>,
    /// Mutating requests just allowed by per-target `Fetch.enable` (either `Verdict::Goes` or `settle`),
    /// keyed by `(frameId, method, url)` so `ChromeWatch` does not judge them a second time when Chrome 151 omits
    /// `networkId` on browser-level XHR/Fetch events.
    passed: HashMap<(String, String, String), (usize, Instant)>,
    /// What a page said that it sends, by Chrome's number, which of them Chrome showed before, and which ones the guard waits
    /// for before it ends.
    said: HashMap<String, Said>,
    shown: HashSet<String>,
    due: Option<HashSet<String>>,
    /// Requests that Chrome showed after a page was left, and no page said yet that it sent them.
    unsaid: Vec<Held>,
    /// The service workers of these pages, also those that ended.
    services: HashSet<String>,
    left: Option<Left>,
    /// All pages of the session close. These are their sites, whose service workers can still be told to send something.
    ending: Option<HashSet<String>>,
}

/// A page in which an agent did something is gone. What still comes from it is refused.
struct Left {
    /// The sites that followed. Before a page is loaded again, an empty one takes its place.
    sites: HashSet<String>,
    /// Chrome's names for the documents that followed, and for the frames in them. The guard only knows a new frame from an
    /// old one once it heard on its own connection that the page was left.
    documents: HashSet<String>,
    frames: Option<HashSet<String>>,
    page: String,
    /// What was there. The page that followed can have frames of other sites, too.
    sessions: HashSet<String>,
    elsewhere_only: bool,
    /// How long after the end of the last of them something that it sent can still show up, and until when that is.
    lasts: Duration,
    until: Instant,
}

/// A request, as the page tells of it.
struct Said {
    session: String,
    document: String,
    frame: String,
    request: Value,
    /// Chrome showed it, too.
    shown: bool,
}

/// Whether two of Chrome's descriptions are of the same request, as far as one can tell without its number. It leaves out a
/// long body.
fn is_same(one: &Value, other: &Value) -> bool {
    let body = |request: &Value| request["postData"].as_str().map(String::from);
    let differs = body(one).zip(body(other)).is_some_and(|(one, other)| one != other);
    !differs && ["method", "url"].iter().all(|what| one[what] == other[what])
}

#[derive(Debug)]
struct Held {
    /// Empty when Chrome showed it for the whole browser only.
    session: String,
    frame: String,
    method: String,
    url: String,
    request: String,
    /// Chrome's number of it for the whole browser.
    number: String,
    /// It opens a page, and in this one if that is a new one.
    opens: bool,
    new_page: Option<String>,
    /// "POST https://shop.example/orders", without what follows a question mark.
    what: String,
    /// The question in which the person is asked about it.
    asked: Option<u64>,
    /// What Chrome said about it.
    paused: Value,
}

impl Held {
    fn new(session: &str, paused: &Value, new_page: Option<String>) -> Self {
        let text = |value: &Value| value.as_str().unwrap_or("").to_string();
        let (method, url) = (paused["request"]["method"].as_str().unwrap_or("GET"), text(&paused["request"]["url"]));
        Self {
            session: session.into(),
            frame: text(&paused["frameId"]),
            method: method.into(),
            request: text(&paused["requestId"]),
            number: text(&paused["networkId"]),
            opens: paused["resourceType"] == "Document",
            new_page,
            what: format!("{method} {}", address(&url)),
            url,
            asked: None,
            paused: paused.clone(),
        }
    }

    fn session(&self) -> Option<&str> {
        Some(self.session.as_str()).filter(|session| !session.is_empty())
    }

    /// What to tell Chrome when the person doesn't allow it. The page stays, and one that opened for it goes.
    fn refusal(&self) -> Vec<(Option<&str>, &'static str, Value)> {
        let why = if self.opens { "Aborted" } else { "BlockedByClient" };
        let mut all = vec![(self.session(), "Fetch.failRequest", json!({ "requestId": self.request, "errorReason": why }))];
        if let Some(page) = &self.new_page {
            all.push((None, "Target.closeTarget", json!({ "targetId": page })));
        }
        all
    }
}

struct Source {
    target: String,
    /// The page that it is in. For a page that is itself.
    page: String,
    kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Page,
    /// A page that opened during an action.
    Opened,
    /// Another site's frame, and whether an agent's script can have made it.
    Frame {
        new: bool,
    },
    /// A worker of one page, which shows what the worker sends.
    Worker,
    /// A site's service worker.
    Service,
    /// A worker that several pages of a site use. Chrome only shows what one sends if it was told so before it had
    /// loaded the worker, which nobody can be sure of.
    Shared,
}

#[derive(Debug, PartialEq)]
enum Arrival {
    Ours(Kind),
    /// It was open before. `turn_on` takes the ones of this session.
    Known,
    Unwatchable,
    Foreign,
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Goes,
    Waits,
    Refused,
    /// Nobody knows yet whether it comes from a page that was left. It stays until the page says so.
    Unsaid,
}

impl Guard {
    fn turn_on(&mut self, mut action: Action, page: &str, site: String) {
        // Whatever happens in a page that an agent can have written is as good as a script of its own.
        if action.elsewhere_only && (site == "null" || can_be_written(&site)) {
            action.by = By::Script;
        }
        self.scripted |= action.by == By::Script;
        (self.on, self.stops, self.action, self.site) = (true, false, action, site);
        self.page = page.into();
        for source in self.sources.values_mut().filter(|source| source.target == page) {
            source.kind = Kind::Page;
        }
    }

    /// An agent's script can live on in a page it opened, and act in the others from there.
    fn lives_on(&self) -> bool {
        self.sources.values().any(|source| source.kind == Kind::Opened)
    }

    /// They can also say no by using the page instead of answering.
    fn denies(&mut self) {
        if self.scripted {
            self.closes();
        }
    }

    /// Nothing that the page sends goes out from now on, until it is gone.
    fn closes(&mut self) {
        self.told_services = true;
        self.denied.send_if_modified(|denied| denied.insert(self.page.clone()));
    }

    /// The guard is about to be off. Returns what it still held.
    fn stop(&mut self) -> Vec<Held> {
        if self.held.iter().any(|held| held.asked.is_some()) {
            self.denies();
        }
        (self.stops, self.starts) = (true, false);
        self.allowed.clear();
        self.take_held(None)
    }

    /// Returns what it still held.
    fn turn_off(&mut self) -> Vec<Held> {
        (self.on, self.stops, self.scripted, self.no_sockets) = (false, false, false, false);
        self.allowed.clear();
        self.passed.clear();
        self.take_held(None)
    }

    fn knows(&self, target: &str) -> bool {
        self.sources.values().any(|source| source.target == target)
    }

    fn is_of_ours(&self, url: &str) -> bool {
        let of = origin(url);
        of == self.site || self.ending.as_ref().is_some_and(|sites| sites.contains(&of))
    }

    fn sessions(&self, wanted: impl Fn(&Source) -> bool) -> Vec<String> {
        self.sources.iter().filter(|(_, source)| wanted(source)).map(|(session, _)| session.clone()).collect()
    }

    /// The guard's connections to these service workers, each after the one to the page through which Chrome made it.
    fn watched_services(&self, workers: &HashSet<String>) -> Vec<(Option<String>, String)> {
        let inside = |page: &str| self.sources.iter().find(|(_, source)| source.target == page && source.kind != Kind::Service);
        let watched = self.sources.iter().filter(|(_, source)| source.kind == Kind::Service && workers.contains(&source.target));
        watched.map(|(session, source)| (inside(&source.page).map(|(page, _)| page.clone()), session.clone())).collect()
    }

    /// What to do with a page, a frame or a worker that Chrome attached to the guard.
    /// `inside` is the connection to the page, frame or worker that it is in. Without one it can belong to any page of the browser.
    fn arrived(&mut self, params: &Value, inside: Option<&str>) -> Arrival {
        let anywhere = inside.is_none();
        let info = &params["targetInfo"];
        let text = |key: &str| info[key].as_str().unwrap_or("");
        let new = params["waitingForDebugger"] == true;
        let kind = match text("type") {
            "page" if !new => return Arrival::Known,
            // A page without a tab. Chrome tells of it here only because the guard itself connects to it.
            "other" if anywhere && !new => return Arrival::Known,
            "page" if self.knows(text("openerId")) => {
                self.opened.insert(text("targetId").into());
                Kind::Opened
            }
            "page" => return Arrival::Foreign,
            "shared_worker" if !text("url").contains(&self.site) && !text("url").starts_with("data:") => return Arrival::Foreign,
            "shared_worker" if new && self.scripted && !self.action.elsewhere_only => return Arrival::Unwatchable,
            "shared_worker" => Kind::Shared,
            // An empty page has the origin "null", and so do extensions. Nothing of theirs belongs to it.
            "service_worker" if anywhere && (origin(text("url")) == "null" || !self.is_of_ours(text("url"))) => return Arrival::Foreign,
            // Two pages can have the same service worker.
            _ if self.knows(text("targetId")) => return Arrival::Foreign,
            "iframe" => Kind::Frame { new: new && self.scripted },
            "service_worker" => Kind::Service,
            _ => Kind::Worker,
        };
        if kind == Kind::Service {
            self.services.insert(text("targetId").into());
        }
        let target = text("targetId").to_string();
        let page = inside
            .and_then(|inside| self.sources.get(inside))
            .filter(|_| kind != Kind::Opened)
            .map_or(target.clone(), |inside| inside.page.clone());
        self.sources.insert(params["sessionId"].as_str().unwrap_or("").into(), Source { target, page, kind });
        Arrival::Ours(kind)
    }

    fn gone(&mut self, session: &str) {
        self.sources.remove(session);
        if !self.lives_on() {
            let open: HashSet<_> = self.sources.values().map(|source| &source.target).collect();
            self.denied.send_if_modified(|denied| {
                let before = denied.len();
                denied.retain(|page| open.contains(page));
                denied.len() < before
            });
        }
        self.gone.insert(session.into());
        if let Some(left) = self.left.as_mut().filter(|left| left.sessions.contains(session)) {
            left.until = Instant::now() + left.lasts;
        }
        self.held.retain(|held| held.session != session);
    }

    /// What to do with a request. `paused` is what `Fetch.requestPaused` says about it.
    fn judge(&mut self, session: &str, paused: &Value) -> Verdict {
        let verdict = self.weigh(session, paused);
        if verdict == Verdict::Unsaid {
            self.unsaid.push(Held::new(session, paused, None));
            return verdict;
        }
        if !session.is_empty() && changes_something(&paused["request"], paused["resourceType"].as_str().unwrap_or(""), true) {
            self.shows(paused);
        }
        if let Some(number) = paused["networkId"].as_str().filter(|_| !self.opened.is_empty() || !self.services.is_empty()) {
            self.note(number, verdict == Verdict::Goes);
        }
        verdict
    }

    /// A page, a frame or a worker says that it sends this.
    fn says(&mut self, session: &str, sends: &Value) {
        let text = |key: &str| sends[key].as_str().unwrap_or("").to_string();
        let shown = self.shown.remove(&text("requestId"));
        let (document, frame, request) = (text("loaderId"), text("frameId"), sends["request"].clone());
        self.said.insert(text("requestId"), Said { session: session.into(), document, frame, request, shown });
    }

    /// Chrome shows it. That can come before the page's own word.
    fn shows(&mut self, paused: &Value) {
        if let Some(number) = self.number_of(paused) {
            if let Some(due) = &mut self.due {
                due.remove(&number);
            }
            self.said.get_mut(&number).expect("it was said").shown = true;
        } else if let Some(number) = paused["networkId"].as_str() {
            self.shown.insert(number.into());
        }
    }

    fn is_over(&mut self, number: &str) {
        self.said.remove(number);
        self.shown.remove(number);
        if let Some(due) = &mut self.due {
            due.remove(number);
        }
    }

    /// The number of a request that a page told of. Chrome doesn't give it for one of a worker. If two are the same, it is
    /// the one of the page that followed.
    fn number_of(&self, paused: &Value) -> Option<String> {
        if let Some(number) = paused["networkId"].as_str().filter(|number| !number.is_empty()) {
            return self.said.contains_key(number).then(|| number.into());
        }
        let same = || self.said.iter().filter(|(_, said)| !said.shown && is_same(&said.request, &paused["request"]));
        same().find(|(_, said)| self.is_next(said)).or_else(|| same().next()).map(|(number, _)| number.clone())
    }

    /// Whether what followed the page that was left sent this.
    fn is_next(&self, said: &Said) -> bool {
        self.left.as_ref().is_some_and(|left| {
            left.documents.contains(&said.document)
                || left.frames.as_ref().is_some_and(|frames| frames.contains(&said.frame) || !left.sessions.contains(&said.session))
        })
    }

    /// Whether a request comes from a page that was left, or from the site's service worker, which that page can have told to
    /// send it. The page that followed can be of the same site. `None` if nobody knows yet.
    fn is_late(&self, session: &str, paused: &Value, by_service: bool) -> Option<bool> {
        let Some(left) = &self.left else { return Some(false) };
        let request = &paused["request"];
        if !(by_service || left.sessions.contains(session)) || (left.elsewhere_only && !self.uses_another_login(request)) {
            return Some(false);
        }
        let (from, frame) = (sender(request), paused["frameId"].as_str().unwrap_or(""));
        let (is_same_site, is_unknown) = (left.sites.contains(&from), from.is_empty() || from == "null");
        // A form that opens a page here. Chrome ends one of the old page as the next one opens.
        let opens =
            paused["resourceType"] == "Document" && self.sources.values().any(|page| page.kind == Kind::Page && page.target == frame);
        match self.number_of(paused) {
            // While an agent acts in the next page, the person is asked about it.
            _ if by_service => Some(!(is_same_site && self.on)),
            _ if opens => Some(!is_same_site),
            Some(number) => Some(!self.is_next(&self.said[&number])),
            None if left.documents.is_empty() || !(is_same_site || is_unknown) => Some(true),
            None => None,
        }
    }

    /// How long to look again after that, while something of the page that was left can still send or show up. On a busy
    /// computer its workers and frames take longer to end, and the next page takes longer to say what is its own.
    fn still_leaves(&self, knows_all: bool) -> Option<Duration> {
        let left = self.left.as_ref()?;
        // Those of other pages stay, and their page asks for itself.
        let is_there = |(session, source): (&String, &Source)| {
            left.sessions.contains(session) && source.page == left.page && matches!(source.kind, Kind::Worker | Kind::Frame { .. })
        };
        let is_heard = left.frames.is_some() || left.documents.is_empty();
        // A page that is too busy to answer doesn't hold up the person who took it, unless it would lose something of its own.
        let waits = !knows_all && !(self.stops && self.unsaid.is_empty());
        if self.sources.iter().any(is_there) || !is_heard || waits {
            return Some(Duration::from_millis(50));
        }
        Some(left.until.saturating_duration_since(Instant::now())).filter(|rest| !rest.is_zero())
    }

    /// Also those that ended already. What a worker sent last can come after its end.
    fn sessions_so_far(&self) -> HashSet<String> {
        self.sources.keys().chain(&self.gone).cloned().collect()
    }

    /// The guard's own connection tells that this document opened. Everything it told of before was there before.
    fn sees_next(&mut self, document: &str) {
        let sessions = self.sessions_so_far();
        if let Some(left) = &mut self.left
            && left.frames.is_none()
            && left.documents.contains(document)
        {
            left.frames = Some(HashSet::new());
            left.sessions.extend(sessions);
        }
    }

    /// What Chrome showed and no page had told of, to look at again.
    fn take_unsaid(&mut self, which: impl Fn(&Held) -> bool) -> Vec<Value> {
        let (again, rest): (Vec<_>, _) = std::mem::take(&mut self.unsaid).into_iter().partition(which);
        self.unsaid = rest;
        let shown = |held: Held| json!({ "method": "Fetch.requestPaused", "sessionId": held.session, "params": held.paused });
        again.into_iter().map(shown).collect()
    }

    fn note(&mut self, number: &str, goes: bool) {
        let (to, from) = if goes { (&mut self.let_go, &mut self.stopped) } else { (&mut self.stopped, &mut self.let_go) };
        from.remove(number);
        to.insert(number.into());
    }

    /// The same behind the page, for every request of the browser. It only comes here undecided when its page closed, or
    /// from a service worker that had just started: Chrome doesn't hold what that sends until it is ready.
    fn judge_again(&mut self, paused: &Value) -> Verdict {
        let request = &paused["request"];
        let (number, page) = (paused["networkId"].as_str().unwrap_or(""), paused["frameId"].as_str().unwrap_or(""));
        if self.services.contains(page) && !self.stopped.contains(number) && !self.let_go.contains(number) {
            return self.judge("", paused);
        }
        let matters = || {
            changes_something(request, paused["resourceType"].as_str().unwrap_or(""), self.scripted || self.left.is_some())
                && (!self.action.elsewhere_only || self.uses_another_login(request))
        };
        if self.stopped.contains(number) || (self.opened.contains(page) && !self.let_go.contains(number) && matters()) {
            Verdict::Refused
        } else {
            Verdict::Goes
        }
    }

    fn note_browser_pass(&mut self, frame: &str, method: &str, url: &str) {
        let now = Instant::now();
        self.passed.retain(|_, (count, at)| *count > 0 && now.duration_since(*at) < Duration::from_secs(15));
        let entry = self.passed.entry((frame.into(), method.into(), url.into())).or_insert((0, now));
        entry.0 += 1;
        entry.1 = now;
    }

    fn take_browser_pass(&mut self, frame: &str, method: &str, url: &str) -> bool {
        let now = Instant::now();
        let key = (frame.to_string(), method.to_string(), url.to_string());
        if let Some((count, at)) = self.passed.get_mut(&key)
            && *count > 0
            && now.duration_since(*at) < Duration::from_secs(15)
        {
            *count -= 1;
            if *count == 0 {
                self.passed.remove(&key);
            }
            return true;
        }
        false
    }

    /// Judges a browser-level mutating request already routed to this gate's owned target (page, popup, or subframe).
    fn judge_owned_browser(&mut self, paused: &Value) -> Verdict {
        let request = &paused["request"];
        let (number, page) = (paused["networkId"].as_str().unwrap_or(""), paused["frameId"].as_str().unwrap_or(""));
        if !number.is_empty() && self.stopped.contains(number) {
            return Verdict::Refused;
        }
        let (method, url) = (request["method"].as_str().unwrap_or("GET"), request["url"].as_str().unwrap_or(""));
        let passed = self.take_browser_pass(page, method, url);
        if !number.is_empty() && self.let_go.contains(number) {
            return Verdict::Goes;
        }
        if self.ending.is_some() {
            return Verdict::Refused;
        }
        if passed {
            return Verdict::Goes;
        }
        if let Some(left) = &self.left {
            let matters = !left.elsewhere_only || self.uses_another_login(request);
            let is_next = || self.number_of(paused).is_some_and(|number| self.is_next(&self.said[&number]));
            return if matters && !is_next() { Verdict::Refused } else { Verdict::Goes };
        }
        if !self.on {
            return Verdict::Goes;
        }
        if self.opened.contains(page) && !self.knows(page) {
            let matters = changes_something(request, paused["resourceType"].as_str().unwrap_or(""), self.scripted)
                && (!self.action.elsewhere_only || self.uses_another_login(request));
            return if matters { Verdict::Refused } else { Verdict::Goes };
        }
        self.judge("", paused)
    }

    /// Judges a browser-level mutating request from a service or shared worker claimed by this gate.
    fn judge_worker_browser(&mut self, paused: &Value) -> Verdict {
        let (number, page) = (paused["networkId"].as_str().unwrap_or(""), paused["frameId"].as_str().unwrap_or(""));
        if !number.is_empty() && self.stopped.contains(number) {
            return Verdict::Refused;
        }
        if !number.is_empty() && self.let_go.contains(number) {
            return Verdict::Goes;
        }
        if self.ending.is_some() {
            return Verdict::Refused;
        }
        if self.is_late("", paused, true) == Some(true) {
            return Verdict::Refused;
        }
        if !self.on && self.left.is_none() {
            return Verdict::Goes;
        }
        if !page.is_empty() {
            self.services.insert(page.into());
        }
        self.judge("", paused)
    }

    /// Non-mutating check of what this gate would decide for a worker request when several gates share an origin.
    fn preview_worker_browser(&self, paused: &Value) -> Verdict {
        let request = &paused["request"];
        let number = paused["networkId"].as_str().unwrap_or("");
        let kind = paused["resourceType"].as_str().unwrap_or("");
        if !number.is_empty() && self.stopped.contains(number) {
            return Verdict::Refused;
        }
        if !number.is_empty() && self.let_go.contains(number) {
            return Verdict::Goes;
        }
        if self.ending.is_some() {
            return Verdict::Refused;
        }
        if self.is_late("", paused, true) == Some(true) && changes_something(request, kind, true) {
            return Verdict::Refused;
        }
        if !changes_something(request, kind, self.scripted) {
            return Verdict::Goes;
        }
        let allowed = self.action.passes && !self.scripted;
        let matters = !self.action.elsewhere_only || self.uses_another_login(request);
        if !self.on || allowed || !matters || !self.asks_about(request, kind) {
            return Verdict::Goes;
        }
        let what = format!("{} {}", request["method"].as_str().unwrap_or("GET"), address(request["url"].as_str().unwrap_or("")));
        if self.allowed.contains(&what) { Verdict::Goes } else { Verdict::Waits }
    }

    fn weigh(&mut self, session: &str, paused: &Value) -> Verdict {
        let request = &paused["request"];
        let (method, url) = (request["method"].as_str().unwrap_or("GET"), request["url"].as_str().unwrap_or(""));
        let kind = paused["resourceType"].as_str().unwrap_or("");
        let by_service = self.services.contains(paused["frameId"].as_str().unwrap_or(""));
        if by_service && self.ending.is_some() && changes_something(request, kind, true) {
            return Verdict::Refused;
        }
        let is_late = self.is_late(session, paused, by_service);
        if !changes_something(request, kind, self.scripted || is_late != Some(false)) {
            return Verdict::Goes;
        }
        match is_late {
            Some(true) => return Verdict::Refused,
            None => return Verdict::Unsaid,
            Some(false) => {}
        }
        let frame = paused["frameId"].as_str().unwrap_or("");
        let source = self
            .sources
            .get(session)
            .or_else(|| (!frame.is_empty()).then(|| self.sources.values().find(|source| source.target == frame)).flatten());
        let watched = match source.map(|source| source.kind) {
            // Advertisements and videos send something all the time.
            Some(Kind::Frame { new }) => {
                self.action.in_frame
                    || (self.scripted && (new || self.action.elsewhere_only || kind == "Document" || self.acts_for_person(url, kind)))
            }
            // It loads what it always does, once the form that opened it was let through.
            Some(Kind::Opened) => self.scripted || kind == "Document",
            _ => true,
        };
        // A script can wait for the yes to something else.
        let allowed = self.action.passes && !self.scripted;
        let matters = !self.action.elsewhere_only || self.uses_another_login(request);
        if !self.on || !watched || allowed || !matters || !self.asks_about(request, kind) {
            return Verdict::Goes;
        }
        if self.stops || self.ending.is_some() {
            return Verdict::Refused;
        }
        let what = format!("{method} {}", address(url));
        if self.allowed.remove(&what) {
            return Verdict::Goes;
        }
        let new_page = source.filter(|source| kind == "Document" && source.kind == Kind::Opened).map(|source| source.target.clone());
        self.held.push(Held::new(session, paused, new_page));
        Verdict::Waits
    }

    fn asks_about(&self, request: &Value, kind: &str) -> bool {
        let url = request["url"].as_str().unwrap_or("");
        match &self.action.by {
            By::Script => true,
            By::Link(to) if !self.scripted && !self.action.elsewhere_only => {
                kind == "Document" || request["method"] == "DELETE" || address(url) == address(to)
            }
            _ => !self.only_reports(request, url, kind),
        }
    }

    /// Sites report what visitors do all the time, mostly to others. In a site itself the same words can name something
    /// real, such as the events of a calendar.
    fn only_reports(&self, request: &Value, url: &str, kind: &str) -> bool {
        let to = extract_domain(url);
        let from = [&sender(request), &self.site].map(|site| extract_domain(site));
        let serves = |service: &&str| is_of(&to, service) && !from.iter().any(|from| is_of(from, service));
        let last = address(url).trim_end_matches('/').rsplit('/').next().unwrap_or("").to_ascii_lowercase();
        (kind == "Ping" && !self.scripted)
            || SERVICES.iter().any(serves)
            || ((kind == "Ping" || !from.contains(&to)) && REPORTS.contains(&last.as_str()))
    }

    /// Whether what another site's frame sends of its own can be what an agent's script told it to do for the person: it
    /// goes to a site that knows them. A video that they watch signed in reports all the time, and says so in its addresses.
    /// The script can't choose those.
    fn acts_for_person(&self, url: &str, kind: &str) -> bool {
        let (path, to) = (address(url).to_ascii_lowercase(), extract_domain(url));
        let reports = path.split(|c: char| !c.is_alphanumeric()).any(|part| part != "events" && REPORTS.contains(&part));
        kind != "Ping" && !reports && self.logins.iter().any(|login| reaches(login, &to))
    }

    /// Whether a request goes to a site where someone is signed in, with a login that the site it comes from doesn't have.
    fn uses_another_login(&self, request: &Value) -> bool {
        let (to, from) = (extract_domain(request["url"].as_str().unwrap_or("")), extract_domain(&sender(request)));
        !is_local(&to) && !self.action.free.contains(&to) && self.logins.iter().any(|login| reaches(login, &to) && !reaches(login, &from))
    }

    /// What a shared worker can't reach, because nobody would see it: where only other sites matter, those with a login
    /// that the page doesn't have.
    fn closed_to_shared(&self) -> Value {
        let own = extract_domain(&self.site);
        let is_free = |login: &str| is_local(login) || reaches(login, &own) || self.action.free.iter().any(|site| reaches(login, site));
        let others = self.logins.iter().filter(|login| self.action.elsewhere_only && !is_free(login));
        let addresses = others.flat_map(|login| {
            let below = login.starts_with('.').then(|| format!("*{login}*"));
            below.into_iter().chain([format!("*://{}*", login.trim_start_matches('.'))])
        });
        json!({ "urls": addresses.collect::<Vec<_>>() })
    }

    fn claim(&mut self, site: &str) -> Option<AskFirst> {
        let key = self.held.first()?.what.clone();
        let own = extract_domain(if self.action.elsewhere_only { key.split_once(' ')?.1 } else { &self.site });
        // Another site knows the person, or the page has no address of its own.
        let site = if self.action.elsewhere_only || site.is_empty() { &own } else { site };
        // An address can carry a sign-in, and a yes covers just that one, so `what` keeps it. Nobody has to read the
        // password, but it matters that there are several.
        let mut asked: Vec<(String, HashSet<&str>)> = Vec::new();
        for held in &self.held {
            let bare = without_password(&held.what);
            match asked.iter_mut().find(|(known, _)| *known == bare) {
                Some((_, sign_ins)) => _ = sign_ins.insert(&held.what),
                None => asked.push((bare, HashSet::from([held.what.as_str()]))),
            }
        }
        let name = |(what, sign_ins): &(String, HashSet<&str>)| match sign_ins.len() {
            1 => short(what, site),
            several => format!("{} (with {several} different sign-ins)", short(what, site)),
        };
        let mut names: Vec<String> = asked.iter().map(name).collect();
        // Asked again about the same, it stays the same question. Anything new makes it another one, which nobody has answered yet.
        let known = self.held[0].asked.filter(|asked| self.held.iter().all(|held| held.asked == Some(*asked)));
        let asked = known.unwrap_or_else(|| QUESTIONS.fetch_add(1, Ordering::Relaxed));
        for held in &mut self.held {
            held.asked = Some(asked);
        }
        let more = names.len().saturating_sub(3);
        names.truncate(3);
        let more = if more > 0 { format!(" and {more} more") } else { String::new() };
        Some(AskFirst {
            key,
            wants_to: format!("send something to {site} in your name: {}{more}", names.join(", ")),
            site: Some(site.into()),
            held: Some(asked),
            lasts: false,
        })
    }

    /// The requests to let go, which are those of this question, or without one all of them to refuse.
    fn take_held(&mut self, allowed: Option<u64>) -> Vec<Held> {
        let (taken, rest) = std::mem::take(&mut self.held).into_iter().partition(|held| allowed.is_none() || held.asked == allowed);
        self.held = rest;
        taken
    }

    /// What the document that was in this page before still waited for. Nobody is asked about a page that is gone.
    fn take_left(&mut self, page: &str, document: &str) -> Vec<Held> {
        let of_page = |held: &Held| self.sources.get(&held.session).is_some_and(|source| source.target == page);
        let is_old = |held: &Held| self.said.get(&held.number).is_some_and(|said| said.document != document);
        let (left, rest) = std::mem::take(&mut self.held).into_iter().partition(|held| of_page(held) && is_old(held));
        self.held = rest;
        left
    }

    /// Stops holding a request that waited too long, and returns it. While the person is being asked, only with
    /// `asked_too`.
    fn give_up(&mut self, session: &str, request: &str, asked_too: bool) -> Option<Held> {
        if !asked_too && self.held.iter().any(|held| held.asked.is_some()) {
            return None;
        }
        let at = self.held.iter().position(|held| held.session == session && held.request == request)?;
        Some(self.held.remove(at))
    }
}

fn short(what: &str, site: &str) -> String {
    let (method, url) = what.split_once(' ').unwrap_or(("", what));
    let path = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = path.strip_prefix(site).unwrap_or(path);
    let cut = path.char_indices().nth(80).map_or(path.to_string(), |(at, _)| format!("{}…", &path[..at]));
    format!("{method} {cut}")
}

/// What follows a question mark can be secret, and changes from one request to the next.
fn address(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

fn origin(url: &str) -> String {
    reqwest::Url::parse(url).map_or_else(|_| "null".into(), |url| url.origin().ascii_serialization())
}

/// The site whose page sends a request.
fn sender(request: &Value) -> String {
    let header = |name: &str| request["headers"].as_object()?.iter().find(|(key, _)| key.eq_ignore_ascii_case(name))?.1.as_str();
    header("origin").or(header("referer")).map(origin).unwrap_or_default()
}

fn is_of(host: &str, site: &str) -> bool {
    host.strip_suffix(site).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// Whether a cookie with this domain goes to a host.
fn reaches(domain: &str, host: &str) -> bool {
    domain.strip_prefix('.').map_or(host == domain, |site| is_of(host, site))
}

/// Whether a request can change something. Some sites use POST to read, but a script can write any order like that.
fn changes_something(request: &Value, kind: &str, by_script: bool) -> bool {
    let method = request["method"].as_str().unwrap_or("GET");
    let reads = || method == "POST" && !by_script && request["postData"].as_str().is_some_and(only_queries);
    !matches!(method, "GET" | "HEAD" | "OPTIONS") && !matches!(kind, "CSPViolationReport" | "Preflight") && !reads()
}

/// A GraphQL request that only reads, and has nothing else in it.
fn only_queries(body: &str) -> bool {
    let Ok(body) = serde_json::from_str::<Value>(body) else { return false };
    let reads = |one: &Value| {
        let known = |key: &String| ["query", "variables", "operationName", "extensions"].contains(&key.as_str());
        one.as_object().is_some_and(|one| one.keys().all(known))
            && one["query"]
                .as_str()
                .map(str::trim_start)
                .is_some_and(|text| (text.starts_with("query") || text.starts_with('{')) && !text.contains("mutation"))
    };
    match &body {
        Value::Array(all) => !all.is_empty() && all.iter().all(reads),
        one => reads(one),
    }
}

/// Services that other sites report to.
const SERVICES: &[&str] = &[
    "google-analytics.com",
    "analytics.google.com",
    "googletagmanager.com",
    "doubleclick.net",
    "analytics.tiktok.com",
    "ads.linkedin.com",
    "bat.bing.com",
    "ct.pinterest.com",
    "sentry.io",
    "segment.io",
    "segment.com",
    "mixpanel.com",
    "amplitude.com",
    "datadoghq.com",
    "hotjar.com",
    "nr-data.net",
    "clarity.ms",
    "bugsnag.com",
    "posthog.com",
    "plausible.io",
];

/// What the address of a report ends in.
const REPORTS: &[&str] = &[
    "analytics",
    "telemetry",
    "metrics",
    "beacon",
    "collect",
    "log",
    "logs",
    "events",
    "track",
    "tracking",
    "rum",
    "ping",
    "pixel",
    "tr",
    "heartbeat",
    "stats",
];

/// Whether a button says that it buys, sends, publishes or deletes something.
pub(crate) fn sounds_final(label: &str) -> bool {
    const WORDS: &[&str] = &[
        "buy",
        "order",
        "pay",
        "purchase",
        "checkout",
        "delete",
        "remove",
        "send",
        "post",
        "publish",
        "submit",
        "transfer",
        "confirm",
        "book",
        "subscribe",
        "unsubscribe",
        "donate",
        "withdraw",
        "archive",
        "deactivate",
        "revoke",
        "merge",
        "deploy",
        "reply",
        "tweet",
        "share",
        "invite",
    ];
    says(label, WORDS)
}

/// Whether a link says that it undoes something, which some sites do as soon as its address is opened.
pub(crate) fn undoes_something(label: &str) -> bool {
    const WORDS: &[&str] = &["delete", "remove", "unsubscribe", "deactivate", "revoke", "withdraw"];
    says(label, WORDS)
}

/// A whole post or product can be one link or button. A command is short.
fn says(label: &str, words: &[&str]) -> bool {
    label.chars().count() <= 40 && label.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|word| words.contains(&word))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOP: &str = "https://shop.example";

    fn paused(id: &str, method: &str, url: &str, body: &str, kind: &str) -> Value {
        json!({ "requestId": id, "resourceType": kind, "request": { "method": method, "url": url, "postData": body, "headers": { "Origin": SHOP } } })
    }

    fn doing(by: By, passes: bool) -> Action {
        Action { by, passes, ..Action::default() }
    }

    fn source(target: &str, page: &str, kind: Kind) -> Source {
        Source { target: target.into(), page: page.into(), kind }
    }

    fn guard(by: By, passes: bool) -> Guard {
        let mut guard = Guard::default();
        guard.sources.insert("page".into(), source("p1", "p1", Kind::Page));
        guard.turn_on(doing(by, passes), "p1", SHOP.into());
        guard
    }

    /// The same in a page that knows nobody, in a browser that is signed in at two other sites.
    fn guard_elsewhere(site: &str) -> Guard {
        let mut guard = guard(By::Hand, false);
        guard.logins = ["app.example", ".bank.example"].map(String::from).into();
        guard.scripted = false;
        guard.turn_on(Action { elsewhere_only: true, ..Action::default() }, "p1", site.into());
        guard
    }

    fn sent_by(site: &str, method: &str, url: &str, kind: &str) -> Value {
        let mut request = paused("1", method, url, "", kind);
        request["request"]["headers"]["Origin"] = json!(site);
        request
    }

    fn arrives(session: &str, target: &str, kind: &str, url: &str, opener: &str) -> Value {
        json!({ "sessionId": session, "waitingForDebugger": true, "targetInfo": { "targetId": target, "type": kind, "url": url, "openerId": opener } })
    }

    #[test]
    fn only_what_can_change_something_is_held() {
        let order = paused("1", "POST", "https://shop.example/orders?token=x", "{}", "Fetch");
        assert_eq!(Guard::default().judge("page", &order), Verdict::Goes, "nothing is held before an agent acts");
        let mut guard = guard(By::Hand, false);
        for goes in [
            paused("2", "GET", "https://shop.example/orders", "", "Fetch"),
            paused("3", "POST", "https://shop.example/graphql", r#"{"query":"query Me { me { id } }"}"#, "Fetch"),
            paused("4", "POST", "https://www.google-analytics.com/g/collect", "x", "Ping"),
            paused("5", "POST", "https://stats.example/api/telemetry", "x", "Fetch"),
        ] {
            assert_eq!(guard.judge("page", &goes), Verdict::Goes, "{goes}");
        }
        assert_eq!(
            guard.judge("page", &paused("6", "POST", "https://shop.example/graphql", r#"{"query":"mutation Buy { buy }"}"#, "Fetch")),
            Verdict::Waits
        );
        assert_eq!(guard.judge("page", &order), Verdict::Waits);

        let ask = guard.claim("shop.example").unwrap();
        assert_eq!(ask.wants_to, "send something to shop.example in your name: POST /graphql, POST /orders");
        assert!(guard.give_up("page", "1", false).is_none(), "the person is being asked about it");
        assert_eq!(guard.take_held(ask.held).into_iter().map(|held| held.request).collect::<Vec<_>>(), ["6", "1"]);
        assert!(guard.claim("shop.example").is_none());
    }

    #[test]
    fn a_script_can_not_pass_as_the_sites_own_reports() {
        let mut guard = guard(By::Script, false);
        assert_eq!(guard.judge("page", &paused("1", "POST", "https://shop.example/api/telemetry", "secret", "Fetch")), Verdict::Waits);
        assert_eq!(guard.judge("page", &paused("2", "POST", "https://elsewhere.example/", "secret", "Ping")), Verdict::Waits);
        assert_eq!(guard.give_up("page", "2", false).unwrap().what, "POST https://elsewhere.example/");
        assert_eq!(guard.judge("page", &paused("3", "GET", "https://shop.example/", "", "Document")), Verdict::Goes);
    }

    #[test]
    fn a_question_of_the_guard_before_is_none_of_the_next_one() {
        let [before, next] = [(); 2].map(|()| {
            let mut guard = guard(By::Hand, false);
            guard.judge("page", &paused("1", "POST", "https://shop.example/orders", "{}", "Fetch"));
            let asked = guard.claim("shop.example").unwrap().held;
            (guard, asked)
        });
        let (mut guard, asked) = next;
        assert_ne!(before.1, asked);
        assert!(guard.take_held(before.1).is_empty() && guard.take_held(asked).len() == 1);
    }

    #[test]
    fn a_yes_covers_what_was_shown_and_nothing_else() {
        let order = paused("1", "POST", "https://shop.example/orders", "{}", "Fetch");
        let mut one = guard(By::Hand, false);
        one.allowed.insert("POST https://shop.example/orders".into());
        assert_eq!(one.judge("page", &order), Verdict::Goes);
        assert_eq!(one.judge("page", &order), Verdict::Waits, "the second one asks again");
        let first = one.claim("shop.example").unwrap().held;
        assert_eq!(one.claim("shop.example").unwrap().held, first, "the same again is the same question");
        one.judge("page", &paused("2", "POST", "https://shop.example/account/delete", "", "Fetch"));
        assert_eq!(one.take_held(first).len(), 1, "what came after the question is not part of the answer");
        one.judge("page", &order);
        let both = one.claim("shop.example").unwrap().held;
        assert!(both != first && one.take_held(first).is_empty(), "a yes to the question before is none to this one");
        assert_eq!(one.take_held(both).len(), 2);
        one.judge("page", &paused("2", "POST", "https://shop.example/account/delete", "", "Fetch"));
        let asked = "send something to shop.example in your name: POST /account/delete";
        assert_eq!(one.claim("shop.example").unwrap().wants_to, asked);
        assert_eq!(one.claim("").unwrap().wants_to, asked, "a page without an address belongs to the site of its script");

        let mut signed_in = guard(By::Hand, false);
        signed_in.judge("page", &paused("1", "POST", "https://admin:secret@shop.example/orders?key=1", "", "Document"));
        assert_eq!(signed_in.claim("shop.example").unwrap().wants_to, "send something to shop.example in your name: POST /orders");
        signed_in.take_held(None);
        signed_in.allowed.insert("POST https://admin:secret@shop.example/orders".into());
        assert_eq!(
            signed_in.judge("page", &paused("2", "POST", "https://other:secret@shop.example/orders", "", "Document")),
            Verdict::Waits,
            "someone else's sign-in"
        );
        signed_in.judge("page", &paused("4", "POST", "https://admin:secret@shop.example/lists", "", "Fetch"));
        signed_in.allowed.clear();
        for again in ["5", "6"] {
            signed_in.judge("page", &paused(again, "POST", "https://admin:secret@shop.example/orders", "", "Fetch"));
        }
        assert_eq!(
            signed_in.claim("shop.example").unwrap().wants_to,
            "send something to shop.example in your name: POST /orders (with 2 different sign-ins), POST /lists",
            "one that is asked for twice counts once"
        );
        signed_in.take_held(None);
        signed_in.allowed.insert("POST https://admin:secret@shop.example/orders".into());
        assert_eq!(
            signed_in.judge("page", &paused("3", "POST", "https://admin:secret@shop.example/orders", "", "Document")),
            Verdict::Goes
        );

        assert_eq!(guard(By::Hand, true).judge("page", &order), Verdict::Goes, "the person allowed the click itself");
        let mut scripted = guard(By::Script, false);
        scripted.turn_on(doing(By::Hand, true), "p1", SHOP.into());
        assert_eq!(scripted.judge("page", &order), Verdict::Waits, "a script can wait for the yes to a click");
    }

    #[test]
    fn a_link_may_load_but_not_order() {
        let to = || By::Link("https://shop.example/lamps/1?from=home".into());
        assert_eq!(guard(to(), false).judge("page", &paused("1", "POST", "https://shop.example/api/browse", "{}", "Fetch")), Verdict::Goes);
        for held in [
            paused("2", "POST", "https://shop.example/lamps/1", "", "Fetch"),
            paused("3", "POST", "https://shop.example/anything", "_method=delete", "Document"),
            paused("4", "DELETE", "https://shop.example/api/lamps/1", "", "XHR"),
        ] {
            assert_eq!(guard(to(), false).judge("page", &held), Verdict::Waits, "{held}");
        }
        let mut scripted = guard(By::Script, false);
        scripted.turn_on(doing(to(), false), "p1", SHOP.into());
        assert_eq!(
            scripted.judge("page", &paused("5", "POST", "https://shop.example/orders", "", "Fetch")),
            Verdict::Waits,
            "a script can wait for the next click"
        );
    }

    #[test]
    fn a_service_worker_that_just_started_sends_nothing_unasked() {
        let mut guard = guard(By::Script, false);
        let starts = arrives("sw", "w1", "service_worker", "https://shop.example/sw.js", "");
        assert_eq!(guard.arrived(&starts, None), Arrival::Ours(Kind::Service));
        // Chrome shows it for the whole browser only, and without a number.
        let order = |id: &str, from: &str| {
            let request = json!({ "url": "https://shop.example/orders", "method": "POST", "headers": {} });
            json!({ "requestId": id, "frameId": from, "resourceType": "XHR", "request": request })
        };
        assert_eq!(guard.judge_again(&order("1", "someone's page")), Verdict::Goes);
        assert_eq!(guard.judge_again(&order("2", "w1")), Verdict::Waits);
        assert_eq!(guard.held[0].refusal()[0].0, None, "the answer goes to the whole browser too");
        guard.ending = Some(HashSet::from(["https://mail.example".into()]));
        guard.turn_off();
        assert_eq!(guard.judge_again(&order("3", "w1")), Verdict::Refused, "nobody is asked when the page closes");
        let mails = arrives("sw2", "w2", "service_worker", "https://mail.example/sw.js", "");
        assert_eq!(guard.arrived(&mails, None), Arrival::Ours(Kind::Service), "a page of it closes with this one");
    }

    #[test]
    fn a_page_without_a_tab_keeps_its_guard() {
        // Chrome tells of the guard's own connection, before or after the guard has noted it.
        let mut own = arrives("mine", "p7", "other", "about:blank", "");
        own["waitingForDebugger"] = json!(false);
        let mut guard = guard(By::Hand, false);
        assert_eq!(guard.arrived(&own, None), Arrival::Known);
        guard.sources.insert("mine".into(), source("p7", "p7", Kind::Page));
        assert_eq!(guard.arrived(&own, None), Arrival::Known, "a stranger's would be let go, and the page with it");
        assert_eq!(guard.sources["mine"].kind, Kind::Page);
        assert_eq!(
            guard.arrived(&arrives("inside", "w5", "other", "", ""), Some("page")),
            Arrival::Ours(Kind::Worker),
            "what a page has in it"
        );
    }

    #[test]
    fn an_empty_page_takes_no_extension_for_its_own() {
        let extension = arrives("ext", "w8", "service_worker", "chrome-extension://nkeimhogjdpnpccoofpliimaahmaaome/worker.js", "");
        let mut guard = Guard::default();
        guard.turn_on(doing(By::Script, false), "p1", origin("about:blank"));
        assert_eq!(guard.arrived(&extension, None), Arrival::Foreign);
        guard.ending = Some(HashSet::from([origin("about:blank"), SHOP.into()]));
        assert_eq!(guard.arrived(&extension, None), Arrival::Foreign, "nor as it closes");
        assert!(guard.services.is_empty(), "these are closed along with the page");
        let shops = arrives("sw", "w1", "service_worker", "https://shop.example/sw.js", "");
        assert_eq!(guard.arrived(&shops, None), Arrival::Ours(Kind::Service), "one of its own still is");
    }

    #[test]
    fn nothing_gets_out_through_another_door() {
        let order = |url: &str, kind: &str| paused("1", "POST", url, "", kind);
        let mut guard = guard(By::Hand, false);
        assert_eq!(guard.arrived(&arrives("tab", "p2", "page", "", "p1"), Some("page")), Arrival::Ours(Kind::Opened));
        assert_eq!(guard.judge("tab", &order("https://shop.example/orders", "Document")), Verdict::Waits, "a form that opens a page");
        assert_eq!(
            guard.held[0].refusal()[1],
            (None, "Target.closeTarget", json!({ "targetId": "p2" })),
            "a no leaves no empty page behind"
        );
        assert_eq!(guard.judge("tab", &order("https://pay.example/session", "Fetch")), Verdict::Goes, "what the new page loads");
        assert_eq!(
            guard.arrived(&arrives("ad", "f1", "iframe", "https://ads.example/", ""), Some("page")),
            Arrival::Ours(Kind::Frame { new: false })
        );
        assert_eq!(guard.judge("ad", &order("https://ads.example/seen", "Fetch")), Verdict::Goes);
        guard.turn_on(Action { in_frame: true, ..Action::default() }, "p1", SHOP.into());
        assert_eq!(guard.judge("ad", &order("https://ads.example/buy", "Fetch")), Verdict::Waits, "the click went into the frame");
        assert_eq!(guard.arrived(&arrives("other", "p9", "page", "", "someone"), Some("page")), Arrival::Foreign);
        let mails = arrives("sw3", "w9", "service_worker", "https://mail.example/sw.js", "");
        assert_eq!(guard.arrived(&mails, None), Arrival::Foreign, "one that no page of this session has");
        assert_eq!(
            guard.arrived(&arrives("sw", "w1", "service_worker", "https://shop.example/sw.js", ""), Some("page")),
            Arrival::Ours(Kind::Service)
        );
        assert_eq!(
            guard.arrived(&arrives("sw2", "w1", "service_worker", "https://shop.example/sw.js", ""), Some("page")),
            Arrival::Foreign,
            "one door is enough"
        );

        guard.turn_on(doing(By::Script, false), "p1", SHOP.into());
        assert_eq!(
            guard.judge("tab", &order("https://shop.example/orders", "Fetch")),
            Verdict::Waits,
            "a script reaches the page it opened"
        );
        assert_eq!(
            guard.arrived(&arrives("shared", "w2", "shared_worker", "blob:https://shop.example/1", ""), Some("page")),
            Arrival::Unwatchable
        );
        assert_eq!(
            guard.arrived(&arrives("shared", "w3", "shared_worker", "https://mail.example/w.js", ""), Some("page")),
            Arrival::Foreign
        );
        guard.gone("tab");
        assert!(guard.held.iter().all(|held| held.session != "tab"), "a page that closed waits for nobody");
    }

    #[test]
    fn what_waits_in_a_page_that_closes_is_stopped_behind_it() {
        let mut guard = guard(By::Script, false);
        let sends = |method: &str, number: &str, page: &str| {
            let mut request = paused("1", method, "https://shop.example/orders", "", "Fetch");
            (request["networkId"], request["frameId"]) = (json!(number), json!(page));
            request
        };
        assert_eq!(
            guard.arrived(&arrives("tab", "p2", "page", "https://shop.example/quiet", "p1"), Some("page")),
            Arrival::Ours(Kind::Opened)
        );
        assert_eq!(guard.judge("tab", &sends("POST", "n1", "p2")), Verdict::Waits);
        guard.gone("tab");
        assert_eq!(guard.judge_again(&sends("POST", "n1", "p2")), Verdict::Refused);
        assert_eq!(guard.judge_again(&sends("POST", "n2", "p2")), Verdict::Refused, "one that came when the page was gone");
        assert_eq!(guard.judge_again(&sends("GET", "n3", "p2")), Verdict::Goes);
        assert_eq!(guard.judge_again(&sends("POST", "n4", "p9")), Verdict::Goes, "what others do is not the guard's business");
        guard.note("n1", true);
        assert_eq!(guard.judge_again(&sends("POST", "n1", "p2")), Verdict::Goes, "the person allowed it");
    }

    #[test]
    fn a_page_that_is_left_has_no_last_word() {
        let mut guard = guard(By::Script, false);
        guard.turn_off();
        let sites = ["https://news.example".to_string()].into();
        let (documents, frames) = (["two".to_string()].into(), Some(["inside".to_string()].into()));
        guard.left = Some(Left {
            page: "p1".into(),
            sites,
            documents,
            frames,
            sessions: ["page".into()].into(),
            elsewhere_only: false,
            lasts: LAST_WORDS,
            until: Instant::now(),
        });
        assert_eq!(guard.judge("page", &paused("1", "POST", "https://shop.example/orders", "", "Ping")), Verdict::Refused);
        let mut own = paused("2", "POST", "https://news.example/read", "", "Fetch");
        own["request"]["headers"]["Origin"] = json!("https://news.example");
        assert_eq!(guard.judge("page", &own), Verdict::Unsaid, "the page before can be of the same site");
        assert_eq!(guard.take_unsaid(|_| true), [json!({ "method": "Fetch.requestPaused", "sessionId": "page", "params": own })]);
        let mut says = |session: &str, document: &str, frame: &str, request: &Value| {
            guard.says(
                session,
                &json!({ "requestId": request["networkId"], "loaderId": document, "frameId": frame, "request": request["request"] }),
            );
            guard.judge("page", request)
        };
        assert_eq!(says("page", "one", "p1", &own), Verdict::Refused);
        assert_eq!(says("page", "two", "p1", &own), Verdict::Goes);
        assert_eq!(says("page", "other", "inside", &own), Verdict::Goes, "a frame of the page that followed");
        // Chrome doesn't give the number of what a worker sends.
        guard.said.clear();
        guard.says("worker", &json!({ "requestId": "3", "request": own["request"] }));
        own["networkId"] = Value::Null;
        assert_eq!(guard.judge("page", &own), Verdict::Goes, "a worker of the page that followed");
        assert_eq!(guard.judge("page", &own), Verdict::Unsaid, "that was one");
        guard.says("page", &json!({ "requestId": "4", "request": own["request"] }));
        assert_eq!(guard.judge("page", &own), Verdict::Refused, "a worker that was there before");
        guard.unsaid.clear();
        guard.arrived(&arrives("ad", "f1", "iframe", "https://ads.example/", ""), Some("page"));
        let seen = sent_by("https://ads.example", "POST", "https://ads.example/seen", "Fetch");
        assert_eq!(guard.judge("ad", &seen), Verdict::Goes, "a frame of the page that followed");
        own["frameId"] = json!("sw");
        guard.services.insert("sw".into());
        assert_eq!(guard.judge("page", &own), Verdict::Refused, "the page before can have told it to");
        guard.turn_on(doing(By::Script, false), "p1", "https://news.example".into());
        assert_eq!(guard.judge("page", &own), Verdict::Waits, "so can an agent in this one");
    }

    #[test]
    fn a_read_has_nothing_else_in_it_and_comes_from_no_script() {
        let read = r#"{"query":"{ me }","variables":{},"operationName":null,"extensions":{}}"#;
        let sends = |method: &str, body: &str| paused("1", method, "https://shop.example/account", body, "Fetch");
        for goes in [read.to_string(), format!("[{read},{read}]")] {
            assert_eq!(guard(By::Hand, false).judge("page", &sends("POST", &goes)), Verdict::Goes, "{goes}");
        }
        let order = r#"{"query":"{ me }","item":"lamp"}"#;
        for (method, body) in [("DELETE", read), ("PUT", read), ("POST", order), ("POST", &format!("[{read},{order}]")), ("POST", "[]")] {
            assert_eq!(guard(By::Hand, false).judge("page", &sends(method, body)), Verdict::Waits, "{method} {body}");
        }
        let mut scripted = guard(By::Script, false);
        assert_eq!(scripted.judge("page", &sends("POST", read)), Verdict::Waits, "a script can write any order like that");
        scripted.turn_on(Action::default(), "p1", SHOP.into());
        assert_eq!(scripted.judge("page", &sends("POST", read)), Verdict::Waits, "also at the next click");
    }

    #[test]
    fn what_a_site_saves_in_itself_is_no_report() {
        let judge = |request: &Value| guard(By::Hand, false).judge("page", request);
        let events = "https://shop.example/calendars/primary/events";
        assert_eq!(judge(&paused("1", "POST", events, "{}", "Fetch")), Verdict::Waits);
        assert_eq!(judge(&paused("2", "POST", events, "{}", "Ping")), Verdict::Goes, "nothing is saved with a beacon");
        assert_eq!(judge(&paused("3", "POST", "https://stats.example/v1/events", "{}", "Fetch")), Verdict::Goes);
        assert_eq!(judge(&paused("4", "POST", "https://www.social.example/tr/", "{}", "Fetch")), Verdict::Goes);
        assert_eq!(judge(&paused("5", "POST", "https://o1.ingest.sentry.io/api/1/envelope/", "{}", "Fetch")), Verdict::Goes);
        let mut frame = guard(By::Hand, false);
        frame.turn_on(Action { in_frame: true, ..Action::default() }, "p1", SHOP.into());
        let saves = sent_by("https://calendar.example", "POST", "https://calendar.example/events", "Fetch");
        assert_eq!(frame.judge("page", &saves), Verdict::Waits, "the own site is that of the frame");
        let mut service = guard(By::Hand, false);
        service.turn_on(Action::default(), "p1", "https://sentry.io".into());
        let deletes = sent_by("https://sentry.io", "DELETE", "https://sentry.io/api/0/projects/1/", "Fetch");
        assert_eq!(service.judge("page", &deletes), Verdict::Waits, "a service that others report to is a site as well");
    }

    #[test]
    fn a_page_that_knows_nobody_can_not_use_the_login_of_another_site() {
        for page in ["null", "http://localhost:3000", "https://news.example"] {
            let judge = |url: &str, kind: &str| guard_elsewhere(page).judge("page", &sent_by(page, "POST", url, kind));
            assert_eq!(judge("https://app.example/order", "Fetch"), Verdict::Waits, "{page}");
            assert_eq!(judge("https://pay.bank.example/transfer", "Document"), Verdict::Waits, "{page}");
            for goes in ["https://api.example/order", "https://sub.app.example/", "http://127.0.0.1:8000/order", &format!("{page}/order")] {
                assert_eq!(judge(goes, "Fetch"), Verdict::Goes, "{page} to {goes}");
            }
            // What reports to others there is only the site's own if no agent can have written the page.
            let reports = if page == "https://news.example" { Verdict::Goes } else { Verdict::Waits };
            assert_eq!(judge("https://app.example/events", "Fetch"), reports, "{page}");
            assert_eq!(judge("https://app.example/order", "Ping"), reports, "{page}");
        }
        let mut guard = guard_elsewhere("https://news.example");
        let link = By::Link("https://news.example/more".into());
        guard.turn_on(Action { by: link, elsewhere_only: true, ..Action::default() }, "p1", "https://news.example".into());
        let order = sent_by("https://news.example", "POST", "https://app.example/order", "Fetch");
        assert_eq!(guard.judge("page", &order), Verdict::Waits, "a link can do more than open its address");
        let ask = guard.claim("news.example").unwrap();
        assert_eq!(
            (ask.wants_to.as_str(), ask.site.as_deref()),
            ("send something to app.example in your name: POST /order", Some("app.example"))
        );
        guard.turn_on(
            Action { elsewhere_only: true, free: ["app.example".into()].into(), ..Action::default() },
            "p1",
            "https://news.example".into(),
        );
        assert_eq!(guard.judge("page", &order), Verdict::Goes, "the person allowed everything there");
        assert_eq!(
            guard.arrived(&arrives("ad", "f1", "iframe", "https://ads.example/", ""), Some("page")),
            Arrival::Ours(Kind::Frame { new: false })
        );
        let seen = sent_by("https://ads.example", "POST", "https://pay.bank.example/seen", "Fetch");
        assert_eq!(guard.judge("ad", &seen), Verdict::Goes, "an advertisement goes on");
        guard.turn_on(Action { by: By::Script, elsewhere_only: true, ..Action::default() }, "p1", "https://news.example".into());
        assert_eq!(guard.judge("ad", &seen), Verdict::Waits, "a script can send through that frame");
    }

    #[test]
    fn a_shared_worker_can_not_reach_the_login_of_another_site() {
        let closed = |guard: &Guard| {
            let mut urls: Vec<String> = serde_json::from_value(guard.closed_to_shared()["urls"].clone()).unwrap();
            urls.sort();
            urls
        };
        let mut guard = guard_elsewhere("http://localhost:3000");
        guard.logins.insert("localhost".into());
        assert_eq!(closed(&guard), ["*.bank.example*", "*://app.example*", "*://bank.example*"]);
        guard.action.free.insert("pay.bank.example".into());
        assert_eq!(closed(&guard), ["*://app.example*"], "the person allowed everything there");
        guard.site = "https://app.example".into();
        assert!(closed(&guard).is_empty(), "its own login");
        guard.action = Action::default();
        guard.logins.insert(".bank.example".into());
        assert!(closed(&guard).is_empty(), "where the person is signed in, the script itself asks");
    }

    #[test]
    fn a_script_can_not_act_through_a_frame_that_was_there_before() {
        let mut guard = guard(By::Hand, false);
        guard.logins = [".video.example".to_string(), "pay.example".into()].into();
        let mut there = arrives("frame", "f1", "iframe", "https://pay.example/", "");
        there["waitingForDebugger"] = json!(false);
        assert_eq!(guard.arrived(&there, Some("page")), Arrival::Ours(Kind::Frame { new: false }));
        let order = sent_by("https://pay.example", "POST", "https://pay.example/order", "Fetch");
        assert_eq!(guard.judge("frame", &order), Verdict::Goes, "a click elsewhere doesn't reach it");
        for by in [By::Script, By::Hand] {
            guard.turn_on(doing(by, false), "p1", SHOP.into());
            assert_eq!(guard.judge("frame", &order), Verdict::Waits, "it can do what the script asks for, also at the next click");
            let form = sent_by(SHOP, "POST", "https://elsewhere.example/order", "Document");
            assert_eq!(guard.judge("frame", &form), Verdict::Waits, "a form that is aimed at it");
        }
        guard.turn_on(doing(By::Script, false), "p1", SHOP.into());
        for (url, kind) in [
            ("https://bids.example/auction", "Fetch"),
            ("https://www.video.example/v1/log_event", "Fetch"),
            ("https://www.video.example/api/stats/watched", "Fetch"),
            ("https://pay.example/seen", "Ping"),
        ] {
            assert_eq!(guard.judge("frame", &sent_by("https://ads.example", "POST", url, kind)), Verdict::Goes, "{url}");
        }
    }

    #[tokio::test]
    async fn a_page_that_an_agent_can_have_written_stays_watched() {
        let gate = Arc::new(Gate::default());
        let opens = async |url: &str| {
            *gate.line.lock().unwrap() = Some(crate::browser::test_page().await.cdp);
            gate.guard().turn_on(Action { elsewhere_only: true, ..Action::default() }, "p1", "https://news.example".into());
            gate.page_left("p1", url, "");
            (gate.is_on(), gate.line().is_some())
        };
        assert_eq!(opens("https://other.example/").await, (false, true));
        gate.line.lock().unwrap().take();
        until(|| gate.guard().ends.is_none()).await;
        for url in ["data:text/html,<script>1</script>", "http://localhost:3000/", "blob:http://127.0.0.1:3000/1"] {
            assert_eq!(opens(url).await, (true, true), "{url}");
            assert!(gate.guard().scripted && gate.guard().action.elsewhere_only);
            gate.turn_off();
        }
    }

    #[tokio::test]
    async fn a_page_that_a_script_makes_in_its_place_is_still_its_own() {
        let gate = Arc::new(Gate::default());
        *gate.line.lock().unwrap() = Some(crate::browser::test_page().await.cdp);
        let made = format!("blob:{SHOP}/1");
        gate.guard().turn_on(doing(By::Script, false), "p1", SHOP.into());
        gate.page_left("p1", &made, "");
        assert!(gate.is_on() && !gate.guard().action.elsewhere_only, "what it sends there waits as before");
        gate.guard().turn_off();
        gate.guard().scripted = false;
        gate.guard().turn_on(doing(By::Hand, false), "p1", SHOP.into());
        gate.page_left("p1", &made, "");
        assert!(!gate.is_on(), "the site made this one itself");
    }

    async fn until(is_so: impl Fn() -> bool) {
        let becomes_so = async {
            while !is_so() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        timeout(LAST_WORDS + SAYS_WITHIN, becomes_so).await.expect("it becomes so");
    }

    async fn until_hung_up(gate: &Gate) {
        until(|| gate.line().is_none()).await;
    }

    /// The guard of a page that has sent an order nobody allowed, and what it said about requests. `push` lets the page send more.
    async fn guard_that_holds(
        by: By,
        says: impl Fn(&mpsc::UnboundedSender<Value>) -> Value + Send + 'static,
    ) -> (crate::browser_desk::OpenPage, Arc<Mutex<Vec<String>>>, mpsc::UnboundedSender<Value>) {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let (hears, to_page) = (heard.clone(), Arc::new(std::sync::OnceLock::<mpsc::UnboundedSender<Value>>::new()));
        let pushes = to_page.clone();
        let (chrome, push) = crate::browser_pipe::test_chrome_bus(move |asked| {
            let (session, method) = (asked["sessionId"].as_str().unwrap_or(""), asked["method"].as_str().unwrap_or(""));
            if session == "s4" && method.starts_with("Fetch.") {
                hears.lock().unwrap().push(format!("{method} {}", asked["params"]["requestId"].as_str().unwrap_or("")).trim().to_string());
            }
            match (session, method) {
                ("s1", "Runtime.evaluate") => json!({ "result": { "result": { "type": "string", "value": SHOP } } }),
                ("s4", "Runtime.evaluate") => says(pushes.get().unwrap()),
                _ => json!({ "result": {} }),
            }
        });
        to_page.set(push.clone()).unwrap();
        let page = crate::browser_desk::OpenPage { cdp: Arc::new(CdpClient::open(&chrome.page("page")).await.unwrap()) };
        page.cdp.gate.turn_on(&page.cdp, &["page".into()], doing(by, false)).await.unwrap();
        push.send(fetch_paused_ev("s4", "first", "n1", "page", "POST", "https://shop.example/orders", SHOP)).unwrap();
        timeout(Duration::from_secs(2), page.cdp.gate.until_held()).await.unwrap();
        heard.lock().unwrap().clear();
        (page, heard, push)
    }

    #[tokio::test]
    async fn what_was_sent_before_the_guard_ends_is_refused_and_what_a_page_loads_goes_on() {
        let ends: [fn(&CdpClient); 2] =
            [|page| page.gate.turn_off(), |page| page.gate.page_left(page.target(), "https://news.example/", "")];
        for by in [By::Script, By::Hand] {
            for (leaves, end) in ends.iter().enumerate() {
                // The page says that it sent a second order. Chrome shows that later, and a picture before it.
                let (page, heard, _) = guard_that_holds(by.clone(), |push| {
                    let push = push.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(50));
                        push.send(fetch_paused_ev("s4", "picture", "n3", "page", "GET", "https://shop.example/a.png", SHOP)).unwrap();
                        push.send(fetch_paused_ev("s4", "second", "n2", "page", "POST", "https://shop.example/orders", SHOP)).unwrap();
                    });
                    let sends = json!({ "method": "Network.requestWillBeSent", "sessionId": "s4", "params": { "requestId": "n2", "type": "Fetch", "request": { "method": "POST", "url": "https://shop.example/orders" } } });
                    json!({ "result": {}, "says": [sends] })
                })
                .await;
                let gate = &page.cdp.gate;
                end(&page.cdp);
                assert!(!gate.is_on() && gate.line().is_some());
                timeout(LAST_WORDS * 2, gate.until_off()).await.unwrap();
                if by == By::Script && leaves == 1 {
                    tokio::time::sleep(LAST_WORDS).await;
                }
                until_hung_up(gate).await;
                page.cdp.call("Browser.getVersion", json!({})).await.unwrap(); // Until then all before it was heard.
                let expected = ["Fetch.failRequest first", "Fetch.continueRequest picture", "Fetch.failRequest second", "Fetch.disable"];
                assert_eq!(*heard.lock().unwrap(), expected);
            }
        }
    }

    #[tokio::test]
    async fn what_the_page_before_sent_is_refused_although_the_next_one_is_of_the_same_site() {
        let (page, heard, push) = guard_that_holds(By::Script, |_| json!({ "result": {} })).await;
        let goes_on = |url: &str| json!({ "method": "Page.frameNavigated", "sessionId": "s4", "params": { "frame": { "id": "page", "url": url, "loaderId": "two" } } });
        let sends = |number: &str, document: &str| json!({ "method": "Network.requestWillBeSent", "sessionId": "s4", "params": { "requestId": number, "loaderId": document, "frameId": "page", "type": "Fetch", "request": { "method": "POST", "url": "https://shop.example/orders" } } });
        let shows =
            |request: &str, number: &str| fetch_paused_ev("s4", request, number, "page", "POST", "https://shop.example/orders", SHOP);
        for said in [
            sends("n1", "one"),
            shows("own", "n2"), // The next page's first word can overtake the news that there is a next page.
            goes_on("https://shop.example/next"),
            shows("late", "n3"),
            sends("n3", "one"),
            sends("n2", "two"),
            shows("last", "n4"), // Nobody says who sent this one.
        ] {
            push.send(said).unwrap();
        }
        tokio::time::sleep(LAST_WORDS).await;
        until_hung_up(&page.cdp.gate).await;
        page.cdp.call("Browser.getVersion", json!({})).await.unwrap();
        let expected =
            ["Fetch.failRequest first", "Fetch.failRequest late", "Fetch.continueRequest own", "Fetch.failRequest last", "Fetch.disable"];
        assert_eq!(*heard.lock().unwrap(), expected);
    }

    #[tokio::test]
    async fn after_a_no_to_a_script_its_page_sends_nothing_until_it_is_gone() {
        for (by, asked, answers, closes) in [
            (By::Script, true, true, true),
            (By::Script, true, false, true), // They take the page instead.
            (By::Script, false, false, false),
            (By::Hand, true, true, false), // The page sent that itself.
        ] {
            let what = format!("{by:?}, asked: {asked}, answers: {answers}");
            let (page, heard, push) = guard_that_holds(by, |_| json!({ "result": {} })).await;
            let gate = &page.cdp.gate;
            if asked {
                gate.claim("shop.example").unwrap();
            }
            if answers {
                gate.denies();
                gate.settle(None).await;
            }
            gate.turn_off();
            assert_eq!(gate.is_closed(), closes, "{what}");
            timeout(SAYS_WITHIN, gate.until_off()).await.expect("nobody waits for a page that stays closed");
            if closes {
                assert!(gate.is_on() && gate.line().is_some());
                for nth in ["again", "much later"] {
                    push.send(fetch_paused_ev("s4", nth, nth, "page", "POST", "https://shop.example/orders", SHOP)).unwrap();
                    until(|| heard.lock().unwrap().contains(&format!("Fetch.failRequest {nth}"))).await;
                    gate.turn_off(); // with each click
                }
                let next = json!({ "frame": { "id": "page", "url": "https://shop.example/", "loaderId": "two" } });
                push.send(json!({ "method": "Page.frameNavigated", "sessionId": "s4", "params": next })).unwrap();
                until(|| !gate.is_closed()).await; // The next one has no such script.
            }
            until_hung_up(gate).await;
            page.cdp.call("Browser.getVersion", json!({})).await.unwrap(); // Until then all before it was heard.
            assert_eq!(heard.lock().unwrap().last().unwrap(), "Fetch.disable", "{what}");
        }
    }

    #[tokio::test]
    async fn once_all_pages_are_empty_the_guard_ends_although_one_that_a_script_opened_is_there() {
        let (page, _, _) = guard_that_holds(By::Script, |_| json!({ "result": {} })).await;
        let gate = &page.cdp.gate;
        let opened = Source { target: "popup".into(), page: "popup".into(), kind: Kind::Opened };
        gate.guard().sources.insert("s9".into(), opened);
        gate.denies();
        gate.settle(None).await;
        gate.page_left("page", "https://news.example/", "two");
        assert!(gate.is_on() && gate.is_closed());
        gate.is_empty().await;
        assert!(!gate.is_on() && !gate.is_closed());
    }

    #[tokio::test]
    async fn after_a_no_the_guard_ends_only_once_the_service_worker_is_gone() {
        let leaves: [fn(&CdpClient); 2] =
            [|page| page.gate.turn_off(), |page| page.gate.page_left("page", "https://shop.example/thanks", "")];
        for (leave, (no, answers)) in
            leaves.into_iter().flat_map(|leave| [(true, true), (false, true), (true, false)].map(|how| (leave, how)))
        {
            let (running, ended) =
                (Arc::new(Mutex::new(vec![("sw", SHOP), ("news", "https://news.example/sw.js")])), Arc::new(Mutex::new(Vec::new())));
            let (runs, ends) = (running.clone(), ended.clone());
            let page = crate::browser::test_page_that(move |asked| {
                let (session, method) = (asked["sessionId"].as_str().unwrap_or(""), asked["method"].as_str().unwrap_or(""));
                let mut runs = runs.lock().unwrap();
                match (session, method) {
                    ("s4", "Target.setAutoAttach") => {
                        let worker = json!({ "sessionId": "w1", "targetInfo": { "targetId": "sw", "type": "service_worker", "url": SHOP } });
                        json!({ "result": {}, "says": [{ "method": "Target.attachedToTarget", "sessionId": session, "params": worker }] })
                    }
                    ("s1", "Runtime.evaluate") => json!({ "result": { "result": { "type": "string", "value": SHOP } } }),
                    (_, "Target.getTargets") if answers => {
                        let services = runs.iter().map(|(id, url)| json!({ "targetId": id, "type": "service_worker", "url": url }));
                        let targets = services.chain([json!({ "targetId": "page", "type": "page", "url": SHOP })]);
                        json!({ "result": { "targetInfos": targets.collect::<Vec<_>>() } })
                    }
                    (_, "Target.getTargets") => json!({ "error": { "message": "not now" } }),
                    (_, "Target.closeTarget") => {
                        let id = asked["params"]["targetId"].as_str().unwrap().to_string();
                        runs.retain(|(one, _)| *one != id);
                        let mut says = Vec::new();
                        if id == "sw" {
                            runs.push(("sw again", SHOP)); // It got a message while it ended.
                            let worker = json!({ "sessionId": "w2", "targetInfo": { "targetId": "sw again", "type": "service_worker", "url": SHOP } });
                            says.push(json!({ "method": "Target.attachedToTarget", "sessionId": session, "params": worker }));
                        }
                        ends.lock().unwrap().push(id);
                        json!({ "result": {}, "says": says })
                    }
                    (_, "Target.detachFromTarget") if ["w1", "w2"].contains(&asked["params"]["sessionId"].as_str().unwrap()) => {
                        ends.lock().unwrap().push(format!("{} from {session}", asked["params"]["sessionId"].as_str().unwrap()));
                        json!({ "result": {} })
                    }
                    (_, "Target.detachFromTarget") if asked["params"]["sessionId"] == "s3" => {
                        ends.lock().unwrap().push("the guard".into());
                        json!({ "result": {} })
                    }
                    (_, "ServiceWorker.enable" | "ServiceWorker.disable") => {
                        ends.lock().unwrap().push(method.into());
                        json!({ "result": {} })
                    }
                    _ => json!({ "result": {} }),
                }
            })
            .await;
            let gate = &page.cdp.gate;
            gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
            if no {
                gate.denies();
            }
            leave(&page.cdp);
            if no {
                gate.is_empty().await;
            }
            if !answers {
                until(|| gate.is_closed()).await;
                assert!(gate.is_on() && gate.line().is_some(), "it can still have a message");
                continue;
            }
            until_hung_up(gate).await;
            let [on, off] = ["ServiceWorker.enable", "ServiceWorker.disable"]; // Else the site's next page would wait for good.
            let mut all = if no { vec!["w1 from s4", on, off, "sw", "w2 from s3", on, off, "sw again"] } else { Vec::new() };
            all.extend(["the guard", on, off]);
            until(|| ended.lock().unwrap().len() >= all.len()).await;
            assert_eq!(*ended.lock().unwrap(), all);
            assert!(running.lock().unwrap().contains(&("news", "https://news.example/sw.js")));
        }
    }

    #[tokio::test]
    async fn service_workers_start_as_usual_after_a_session_is_closed() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let hears = heard.clone();
        let page = crate::browser::test_page_that(move |asked| {
            let (session, method) = (asked["sessionId"].as_str().unwrap_or(""), asked["method"].as_str().unwrap_or(""));
            let leaves = ["s3", "w1"].iter().any(|one| asked["params"]["sessionId"] == *one);
            if method.starts_with("ServiceWorker.") || method == "Target.closeTarget" || leaves {
                hears.lock().unwrap().push(method.to_string());
            }
            match (session, method) {
                ("s1", "Runtime.evaluate") => json!({ "result": { "result": { "type": "string", "value": SHOP } } }),
                ("s4", "Target.setAutoAttach") => {
                    let worker = json!({ "sessionId": "w1", "targetInfo": { "targetId": "sw", "type": "service_worker", "url": SHOP } });
                    json!({ "result": {}, "says": [{ "method": "Target.attachedToTarget", "sessionId": session, "params": worker }] })
                }
                (_, "Target.getTargets") => json!({ "result": { "targetInfos": [{ "targetId": "other", "type": "page" }] } }),
                _ => json!({ "result": {} }),
            }
        })
        .await;
        let chrome = page.cdp.place.chrome.clone();
        page.cdp.gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
        until(|| page.cdp.gate.guard().services.contains("sw")).await;
        let usual = ["Target.detachFromTarget", "ServiceWorker.enable", "ServiceWorker.disable"];
        page.cdp.gate.empty_pages(None).await; // Chrome holds the next worker if someone is still connected to one that ends.
        assert_eq!(*heard.lock().unwrap(), [&usual[..], &["Target.closeTarget"]].concat());
        heard.lock().unwrap().clear();
        drop(page);
        until(|| heard.lock().unwrap().len() >= 3).await;
        assert_eq!(*heard.lock().unwrap(), usual);
        drop(chrome);
    }

    #[tokio::test]
    async fn a_chrome_that_does_not_answer_holds_up_no_closing_session() {
        let ended = Arc::new(AtomicU64::new(0));
        let ends = ended.clone();
        let page = page_with(&[("w1", "service_worker")], move |_, method| match method {
            "Target.detachFromTarget" => json!({ "gone": true }),
            "Target.closeTarget" => {
                ends.fetch_add(1, Ordering::SeqCst);
                json!({ "result": {} })
            }
            _ => json!({ "result": {} }),
        })
        .await;
        page.cdp.gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
        until(|| page.cdp.gate.guard().services.contains("w1")).await;
        page.cdp.gate.empty_pages(None).await;
        assert_eq!(ended.load(Ordering::SeqCst), 1);
        let begun = Instant::now();
        page.cdp.gate.empty_pages(None).await;
        assert!(begun.elapsed() < STARTS_WITHIN * 3, "took {:?}", begun.elapsed());
    }

    #[tokio::test]
    async fn a_service_worker_that_the_guard_left_sends_nothing_until_it_ends() {
        let (refused, to_chrome) = (Arc::new(Mutex::new(Vec::new())), Arc::new(std::sync::OnceLock::<Arc<Chrome>>::new()));
        let (hears, chrome) = (refused.clone(), to_chrome.clone());
        let page = crate::browser::test_page_that(move |asked| {
            let (session, method) = (asked["sessionId"].as_str().unwrap_or(""), asked["method"].as_str().unwrap_or(""));
            match (session, method) {
                ("s1", "Runtime.evaluate") => json!({ "result": { "result": { "type": "string", "value": SHOP } } }),
                ("s4", "Target.setAutoAttach") => {
                    let worker = json!({ "sessionId": "w1", "targetInfo": { "targetId": "sw", "type": "service_worker", "url": SHOP } });
                    json!({ "result": {}, "says": [{ "method": "Target.attachedToTarget", "sessionId": session, "params": worker }] })
                }
                (_, "Target.closeTarget") => {
                    // Emptying the pages took longer than the site itself stays closed.
                    chrome.get().unwrap().watch.inner.lock().unwrap().retired_sites.clear();
                    json!({ "result": {}, "says": [fetch_paused_ev("s2", "late", "n9", "sw", "POST", "https://shop.example/orders", SHOP)] })
                }
                ("s2", "Fetch.failRequest" | "Fetch.continueRequest") => {
                    hears.lock().unwrap().push(format!("{method} {}", asked["params"]["requestId"].as_str().unwrap_or("")));
                    json!({ "result": {} })
                }
                _ => json!({ "result": {} }),
            }
        })
        .await;
        to_chrome.set(page.cdp.place.chrome.clone()).ok().unwrap();
        page.cdp.gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
        until(|| page.cdp.gate.guard().services.contains("sw")).await;
        page.cdp.gate.empty_pages(None).await;
        until(|| !refused.lock().unwrap().is_empty()).await;
        assert_eq!(*refused.lock().unwrap(), ["Fetch.failRequest late"]);
    }

    #[tokio::test]
    async fn the_page_before_ends_no_service_worker_of_the_one_they_said_no_to() {
        let ended = Arc::new(AtomicU64::new(0));
        let ends = ended.clone();
        let page =
            crate::browser::test_page_that(move |asked| match (asked["sessionId"].as_str(), asked["method"].as_str().unwrap_or("")) {
                (Some("s1"), "Runtime.evaluate") => json!({ "result": { "result": { "type": "string", "value": SHOP } } }),
                (Some("s4"), "Target.setAutoAttach") => {
                    let worker = json!({ "sessionId": "w1", "targetInfo": { "targetId": "sw", "type": "service_worker", "url": SHOP } });
                    json!({ "result": {}, "says": [{ "method": "Target.attachedToTarget", "sessionId": "s4", "params": worker }] })
                }
                (_, "Target.getTargets") => {
                    let open = if ends.load(Ordering::SeqCst) == 0 {
                        vec![json!({ "targetId": "sw", "type": "service_worker", "url": SHOP })]
                    } else {
                        Vec::new()
                    };
                    json!({ "result": { "targetInfos": open } })
                }
                (_, "Target.closeTarget") => {
                    ends.fetch_add(1, Ordering::SeqCst);
                    json!({ "result": {} })
                }
                _ => json!({ "result": {} }),
            })
            .await;
        let gate = &page.cdp.gate;
        gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
        gate.page_left("page", "https://shop.example/two", "");
        gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
        gate.denies();
        until(|| gate.guard().ends.is_none()).await;
        assert!(gate.is_closed() && ended.load(Ordering::SeqCst) == 0, "their page can still tell it something");
        gate.page_left("page", "https://shop.example/three", "");
        until(|| gate.guard().ends.is_none()).await;
        assert_eq!(ended.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn nobody_is_asked_about_a_page_that_is_gone_while_another_one_stays_closed() {
        let (page, heard, push) = guard_that_holds(By::Script, |_| json!({ "result": {} })).await;
        let gate = &page.cdp.gate;
        gate.guard().denied.send_modify(|denied| _ = denied.insert("popup".into()));
        let sends = json!({ "requestId": "n1", "loaderId": "one", "frameId": "page", "request": { "method": "POST", "url": "https://shop.example/orders" } });
        push.send(json!({ "method": "Network.requestWillBeSent", "sessionId": "s4", "params": sends })).unwrap();
        until(|| gate.guard().said.contains_key("n1")).await;
        assert!(gate.holds_something());
        let next = json!({ "frame": { "id": "page", "url": "https://shop.example/", "loaderId": "two" } });
        push.send(json!({ "method": "Page.frameNavigated", "sessionId": "s4", "params": next })).unwrap();
        until(|| !gate.holds_something()).await;
        until(|| *heard.lock().unwrap() == ["Fetch.failRequest first"]).await;
        assert!(gate.is_on() && gate.is_closed());
    }

    #[test]
    fn a_page_with_such_a_script_stays_closed_while_the_script_can_be_in_another_one() {
        let mut guard = guard(By::Script, false);
        guard.denies();
        assert_eq!(*guard.denied.borrow(), ["p1".to_string()].into());
        guard.sources.insert("other".into(), source("p2", "p2", Kind::Opened));
        guard.gone("page");
        assert!(!guard.denied.borrow().is_empty(), "it opened this one");
        guard.gone("other");
        assert!(guard.denied.borrow().is_empty());
    }

    #[tokio::test]
    async fn a_worker_that_ends_just_before_its_page_is_left_has_no_last_word() {
        let (page, heard, push) = guard_that_holds(By::Script, |_| json!({ "result": {} })).await;
        let gate = &page.cdp.gate;
        let sends = json!({ "requestId": "n7", "type": "Fetch", "request": { "method": "POST", "url": "https://shop.example/orders" } });
        for word in [
            json!({ "method": "Target.attachedToTarget", "sessionId": "s4", "params": { "sessionId": "w", "targetInfo": { "targetId": "w", "type": "worker" } } }),
            json!({ "method": "Network.requestWillBeSent", "sessionId": "w", "params": sends }),
            json!({ "method": "Target.detachedFromTarget", "sessionId": "s4", "params": { "sessionId": "w" } }),
            json!({ "method": "Page.frameNavigated", "sessionId": "s4", "params": { "frame": { "id": "page", "url": "https://shop.example/", "loaderId": "two" } } }),
            fetch_paused_ev("s4", "last", "n7", "page", "POST", "https://shop.example/orders", SHOP),
        ] {
            push.send(word).unwrap();
        }
        until(|| heard.lock().unwrap().iter().any(|word| word.ends_with(" last"))).await;
        assert!(heard.lock().unwrap().contains(&"Fetch.failRequest last".to_string()));
        assert!(gate.guard().left.is_some(), "it was known at once");
    }

    #[tokio::test]
    async fn a_guard_that_could_not_start_ends() {
        let page = page_with(&[], |session, method| match (session, method) {
            ("s4", "Fetch.enable") => json!({ "error": { "message": "Internal error" } }),
            _ => json!({ "result": {} }),
        })
        .await;
        page.cdp.gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap_err();
        assert!(!page.cdp.gate.guard().starts);
        until_hung_up(&page.cdp.gate).await;
    }

    #[tokio::test]
    async fn a_page_that_is_too_busy_to_say_what_it_sent_sends_nothing_that_waits() {
        let (page, heard, _) = guard_that_holds(By::Script, |_| json!({ "gone": true })).await;
        page.cdp.gate.turn_off();
        until_hung_up(&page.cdp.gate).await;
        page.cdp.call("Browser.getVersion", json!({})).await.unwrap();
        assert_eq!(*heard.lock().unwrap(), ["Fetch.failRequest first"], "nothing tells Chrome that it may let go of the rest");
    }

    #[tokio::test]
    async fn an_action_of_an_agent_keeps_the_guard_that_was_about_to_end() {
        // What the page says it sent never shows up, so the guard takes all its time to end.
        let (page, heard, _) = guard_that_holds(By::Script, |_| {
            let sends = json!({ "method": "Network.requestWillBeSent", "sessionId": "s4", "params": { "requestId": "n2", "type": "Fetch", "request": { "method": "POST", "url": "https://shop.example/orders" } } });
            json!({ "result": {}, "says": [sends] })
        })
        .await;
        let gate = &page.cdp.gate;
        gate.turn_off();
        gate.turn_on(&page.cdp, &["page".into()], doing(By::Hand, false)).await.unwrap();
        tokio::time::sleep(SAYS_WITHIN * 2).await;
        assert!(gate.is_on() && gate.line().is_some());
        assert!(!heard.lock().unwrap().contains(&"Fetch.disable".to_string()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_action_that_starts_as_the_guard_ends_has_a_connection_that_stays() {
        let (page, _, _) = guard_that_holds(By::Script, |_| json!({ "result": {} })).await;
        let gate = &page.cdp.gate;
        for _ in 0..100 {
            gate.turn_off();
            gate.turn_on(&page.cdp, &["page".into()], doing(By::Hand, false)).await.unwrap();
            tokio::time::sleep(Duration::from_millis(2)).await;
            assert!(gate.is_on() && gate.line().is_some());
        }
    }

    #[tokio::test]
    async fn a_window_hears_that_its_page_is_closed_although_no_script_is_known_there() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let hears = heard.clone();
        let page = crate::browser::test_page_that(move |asked| {
            if asked["method"] == "Page.addScriptToEvaluateOnNewDocument" {
                hears.lock().unwrap().push(asked["params"]["source"].as_str().unwrap().to_string());
            }
            json!({ "result": {} })
        })
        .await;
        let asker = crate::browser_asks::Asker::new("brw", "main", false, Arc::default());
        crate::browser_window::watch(&page.cdp, &asker).await;
        let gate = &page.cdp.gate;
        gate.guard().page = page.cdp.target().into();
        gate.guard().closes(); // as when the page that was left didn't end in time
        until(|| heard.lock().unwrap().iter().any(|source| source == "nbWindow.guards([], true)")).await;
        gate.is_empty().await;
        until(|| heard.lock().unwrap().iter().any(|source| source == "nbWindow.guards([], false)")).await;
    }

    #[tokio::test]
    async fn a_page_that_closes_sends_nothing_more_and_a_stuck_one_is_ended() {
        for stuck in [false, true] {
            let asked = Arc::new(Mutex::new(Vec::new()));
            let (heard, on) = (asked.clone(), Arc::new(std::sync::atomic::AtomicBool::new(false)));
            let closes = on.clone();
            let page = page_with(&[], move |session, method| {
                if session == "s4" && closes.load(Ordering::SeqCst) {
                    let mut heard = heard.lock().unwrap();
                    heard.push(method.to_string());
                    // Chrome answers first, then drops a command as the old page makes way.
                    let loader = if heard.len() > 5 { "empty" } else { "old" };
                    return match method {
                        "Page.navigate" => json!({ "result": { "loaderId": "empty" } }),
                        "Page.getFrameTree" if stuck => json!({ "gone": true }),
                        "Page.getFrameTree" if heard.len() == 4 => {
                            json!({ "error": { "message": "Inspected target navigated or closed" } })
                        }
                        "Page.getFrameTree" => json!({ "result": { "frameTree": { "frame": { "loaderId": loader } } } }),
                        _ => json!({ "result": {} }),
                    };
                }
                json!({ "result": {} })
            })
            .await;
            page.cdp.gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
            on.store(true, Ordering::SeqCst);
            page.cdp.gate.empty_pages(None).await;
            let mut expected = vec!["Network.emulateNetworkConditions", "Emulation.setScriptExecutionDisabled", "Page.navigate"];
            expected.extend(if stuck { vec!["Page.getFrameTree", "Page.crash"] } else { vec!["Page.getFrameTree"; 3] });
            assert_eq!(*asked.lock().unwrap(), expected);
        }
    }

    /// A page with these frames and workers in it. `answers` says what each of them does.
    async fn page_with(
        apart: &'static [(&'static str, &'static str)],
        answers: impl Fn(&str, &str) -> Value + Send + 'static,
    ) -> crate::browser_desk::OpenPage {
        crate::browser::test_page_that(move |asked| {
            let (session, method) = (asked["sessionId"].as_str().unwrap_or(""), asked["method"].as_str().unwrap_or(""));
            let has = |inside: &(&str, &str)| json!({ "method": "Target.attachedToTarget", "sessionId": session, "params": { "sessionId": inside.0, "targetInfo": { "targetId": inside.0, "type": inside.1, "url": SHOP } } });
            match (session, method) {
                // `s2` is `ChromeWatch`, `s3` is the gate's browser line, and `s4` is the page over it.
                ("s4", "Target.setAutoAttach") => json!({ "result": {}, "says": apart.iter().map(has).collect::<Vec<_>>() }),
                ("s1", "Runtime.evaluate") => json!({ "result": { "result": { "type": "string", "value": SHOP } } }),
                _ => answers(session, method),
            }
        })
        .await
    }

    #[tokio::test]
    async fn an_action_waits_until_everything_in_the_page_shows_what_it_sends() {
        let hold = Arc::new(Mutex::new(Vec::new()));
        let holds = hold.clone();
        let page = page_with(&[("bank", "iframe"), ("sw", "service_worker"), ("busy", "worker"), ("ad", "iframe")], move |session, method| {
            let mut holds = holds.lock().unwrap();
            let inside = json!([{ "method": "Target.attachedToTarget", "sessionId": session, "params": { "sessionId": "card", "targetInfo": { "targetId": "card", "type": "iframe" } } }]);
            match (session, method) {
                ("bank" | "card" | "sw", "Fetch.enable") => {
                    std::thread::sleep(Duration::from_millis(50));
                    holds.push(session.to_string());
                }
                ("bank", "Target.setAutoAttach") if !holds.contains(&"card".into()) => return json!({ "result": {}, "says": inside }),
                // It goes away meanwhile, and Chrome's answer doesn't say for whom it is.
                ("ad", "Fetch.enable") => {
                    return json!({ "gone": true, "says": [{ "method": "Target.detachedFromTarget", "sessionId": "s4", "params": { "sessionId": "ad" } }] });
                }
                ("busy", _) => return json!({ "gone": true }),
                _ => {}
            }
            json!({ "result": {} })
        })
        .await;
        for when in ["as they come", "and once they are known"] {
            page.cdp.gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
            let hold = std::mem::take(&mut *hold.lock().unwrap());
            assert!(["bank", "card", "sw"].iter().all(|one| hold.iter().any(|held| held == one)), "{when}: {hold:?}");
        }
    }

    #[tokio::test]
    async fn an_open_connection_of_a_worker_or_a_frame_counts() {
        for (apart, open) in [
            (&[("chat", "worker")][..], true),
            (&[("chat", "iframe")], true),
            (&[("quiet", "worker")], false),
            (&[("quiet", "shared_worker")], true),
            (&[], false),
        ] {
            let page = page_with(apart, |session, method| match method {
                "Runtime.callFunctionOn" => json!({ "result": { "result": { "value": session == "chat" } } }),
                _ => json!({ "result": {} }),
            })
            .await;
            page.cdp.gate.turn_on(&page.cdp, &["page".into()], Action::default()).await.unwrap();
            assert_eq!(page.cdp.gate.is_connected().await, open, "{apart:?}");
        }
    }

    #[tokio::test]
    async fn what_comes_with_a_new_document_is_not_the_work_of_a_script() {
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let closes = closed.clone();
        let page = page_with(&[], move |session, method| {
            closes.fetch_or(method == "Target.closeTarget", Ordering::SeqCst);
            let new = |one: &str, kind: &str| json!({ "method": "Target.attachedToTarget", "sessionId": session, "params": { "sessionId": one, "waitingForDebugger": true, "targetInfo": { "targetId": one, "type": kind, "url": SHOP } } });
            match method {
                "Runtime.enable" if session == "s4" => json!({ "result": {}, "says": [new("made", "iframe")] }),
                "Page.reload" => json!({ "result": {}, "says": [
                    { "method": "Page.frameNavigated", "sessionId": session, "params": { "frame": { "url": SHOP, "loaderId": "two" } } },
                    new("video", "iframe"),
                    new("shared", "shared_worker"),
                ] }),
                _ => json!({ "result": {} }),
            }
        })
        .await;
        let gate = &page.cdp.gate;
        let kind = async |session: &str| {
            for _ in 0..200 {
                if let Some(source) = gate.guard().sources.get(session) {
                    return Some(source.kind);
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            None
        };
        let scripted = async || gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
        scripted().await;
        let line = gate.line().unwrap();
        line.call_in(Some("s4"), "Runtime.enable", json!({})).await.unwrap();
        assert_eq!(kind("made").await, Some(Kind::Frame { new: true }), "it came after the script");
        line.call_in(Some("s4"), "Page.reload", json!({})).await.unwrap();
        assert_eq!(kind("video").await, Some(Kind::Frame { new: false }));
        assert_eq!(kind("shared").await, Some(Kind::Shared));
        assert!(!gate.is_on() && !closed.load(Ordering::SeqCst), "the page has its own shared worker");
        scripted().await;
        gate.page_left("page", SHOP, "two");
        assert!(gate.is_on(), "the page itself tells of the same document later, which ends nothing");
        gate.page_left("page", SHOP, "three");
        assert!(!gate.is_on());
    }

    #[tokio::test]
    async fn a_page_that_was_loaded_again_sends_what_it_likes() {
        let (page, heard, push) = guard_that_holds(By::Script, |_| json!({ "result": {} })).await;
        let opens = |url: &str, document: &str| json!({ "method": "Page.frameNavigated", "sessionId": "s4", "params": { "frame": { "id": "page", "url": url, "loaderId": document } } });
        let shows =
            |request: &str, number: &str| fetch_paused_ev("s4", request, number, "page", "POST", "https://shop.example/orders", SHOP);
        let sends = |number: &str, document: &str| json!({ "method": "Network.requestWillBeSent", "sessionId": "s4", "params": { "requestId": number, "loaderId": document, "frameId": "page", "type": "Fetch", "request": { "method": "POST", "url": "https://shop.example/orders" } } });
        for said in [
            opens("about:blank", "empty"),
            opens("https://shop.example/", "again"),
            shows("own", "n2"), // Chrome can show it before it says who sent it.
            shows("late", "n3"),
            sends("n3", "one"),
            sends("n2", "again"),
        ] {
            push.send(said).unwrap();
        }
        until(|| heard.lock().unwrap().len() == 3).await;
        assert_eq!(*heard.lock().unwrap(), ["Fetch.failRequest first", "Fetch.failRequest late", "Fetch.continueRequest own"]);
        until_hung_up(&page.cdp.gate).await;
    }

    #[tokio::test]
    async fn every_page_that_is_left_is_watched_long_enough() {
        let (page, _, push) = guard_that_holds(By::Script, |_| json!({ "result": {} })).await;
        let gate = &page.cdp.gate;
        let leaves = async |url: &str| {
            gate.guard().turn_on(doing(By::Script, false), "page", SHOP.into());
            push.send(json!({ "method": "Page.frameNavigated", "sessionId": "s4", "params": { "frame": { "id": "page", "url": url, "loaderId": url } } })).unwrap();
            until(|| !gate.is_on()).await;
        };
        leaves("https://one.example/").await;
        tokio::time::sleep(LAST_WORDS * 3 / 4).await;
        leaves("https://two.example/").await;
        tokio::time::sleep(LAST_WORDS / 2).await;
        assert!(gate.line().is_some() && gate.guard().left.as_ref().is_some_and(|left| left.sites.contains("https://two.example")));
        // A frame of it that takes long to end can still have sent something.
        push.send(json!({ "method": "Target.attachedToTarget", "sessionId": "s4", "params": { "sessionId": "f", "targetInfo": { "targetId": "f", "type": "iframe" } } })).unwrap();
        until(|| gate.guard().sources.contains_key("f")).await;
        gate.guard().left.as_mut().unwrap().sessions.insert("f".into());
        tokio::time::sleep(LAST_WORDS).await;
        assert!(gate.line().is_some(), "it is still there");
        push.send(json!({ "method": "Target.detachedFromTarget", "sessionId": "s4", "params": { "sessionId": "f" } })).unwrap();
        tokio::time::sleep(LAST_WORDS / 2).await;
        assert!(gate.line().is_some(), "what it sent last can still show up");
        until_hung_up(gate).await;
    }

    #[test]
    fn buttons_with_consequences_are_recognised() {
        for label in ["Buy now", "Place order", "Delete account", "Send", "Post", "Pay €12.00", "confirm"] {
            assert!(sounds_final(label), "{label}");
        }
        for label in ["Orders", "Next", "Show more", "Postcode", "Read how we send parcels all over the world every day"] {
            assert!(!sounds_final(label), "{label}");
        }
        assert!(undoes_something("Unsubscribe") && !undoes_something("Checkout"), "a link to the checkout only opens it");
    }

    async fn wait_reply(replies: &Arc<Mutex<Vec<Value>>>, req_id: &str) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let found: Vec<Value> = replies.lock().unwrap().iter().filter(|m| m["params"]["requestId"] == req_id).cloned().collect();
            if !found.is_empty() {
                // Give a brief moment so any duplicate reply would also show up.
                tokio::time::sleep(Duration::from_millis(25)).await;
                return replies.lock().unwrap().iter().filter(|m| m["params"]["requestId"] == req_id).cloned().collect();
            }
            assert!(Instant::now() < deadline, "timed out waiting for Fetch reply to {req_id}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn fetch_paused_ev(
        watch_session: &str,
        req_id: &str,
        net_id: &str,
        frame_id: &str,
        method: &str,
        url: &str,
        origin_hdr: &str,
    ) -> Value {
        let mut headers = json!({});
        if !origin_hdr.is_empty() {
            headers["Origin"] = json!(origin_hdr);
        }
        let mut params = json!({
            "requestId": req_id,
            "frameId": frame_id,
            "resourceType": "Fetch",
            "request": { "url": url, "method": method, "headers": headers },
        });
        if !net_id.is_empty() {
            params["networkId"] = json!(net_id);
        }
        json!({ "method": "Fetch.requestPaused", "sessionId": watch_session, "params": params })
    }

    fn target_created_ev(watch_session: &str, target_id: &str, kind: &str, url: &str, opener_id: &str) -> Value {
        json!({
            "method": "Target.targetCreated",
            "sessionId": watch_session,
            "params": {
                "targetInfo": { "targetId": target_id, "type": kind, "url": url, "openerId": opener_id }
            }
        })
    }

    #[tokio::test]
    async fn watcher_refuses_when_gate_is_pending_or_already_gone() {
        let replies = Arc::new(Mutex::new(Vec::new()));
        let seen = replies.clone();
        let (chrome, push) = crate::browser_pipe::test_chrome_bus(move |asked| {
            if asked["method"].as_str().is_some_and(|m| m.starts_with("Fetch.continue") || m.starts_with("Fetch.fail")) {
                seen.lock().unwrap().push(asked.clone());
            }
            json!({ "result": {} })
        });
        chrome.watch.start(&chrome, false).await.unwrap();

        // 1. Agent page created, Gate not connected yet -> Pending -> refused.
        chrome.watch.mark_pending("p_pending");
        push.send(fetch_paused_ev("s1", "r_pend", "n_pend", "p_pending", "POST", "https://shop.example/orders", SHOP)).unwrap();
        let ans = wait_reply(&replies, "r_pend").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest");

        // 2. Agent session opens, spawns popup, runs script, then Gate drops (already gone).
        {
            let gate = Arc::new(Gate::default());
            gate.bind_chrome(&chrome);
            chrome.watch.register_agent("p_closing", &gate, Arc::default());
            gate.guard().turn_on(doing(By::Script, false), "p_closing", SHOP.into());
            push.send(target_created_ev("s1", "p_pop", "page", "https://shop.example/pop", "p_closing")).unwrap();
            push.send(target_created_ev("s1", "sw_shop", "service_worker", "https://shop.example/sw.js", "")).unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
        } // `gate` dropped here!

        for (rid, fid) in [("r_closed_page", "p_closing"), ("r_closed_pop", "p_pop"), ("r_closed_sw", "sw_shop")] {
            push.send(fetch_paused_ev("s1", rid, "", fid, "POST", "https://shop.example/orders", SHOP)).unwrap();
            let ans = wait_reply(&replies, rid).await;
            assert_eq!(ans.len(), 1, "{rid}");
            assert_eq!(ans[0]["method"], "Fetch.failRequest", "{rid} must be refused after gate is gone");
        }
    }

    #[tokio::test]
    async fn watcher_fails_closed_on_start_error_disconnect_panic_and_lag() {
        // 1. Fails to start (`Fetch.enable` refused) -> Chrome closed with clear reason.
        let (chrome, _push) = crate::browser_pipe::test_chrome_bus(|asked| {
            if asked["method"] == "Fetch.enable" {
                return json!({ "error": { "code": -32000, "message": "Fetch denied" } });
            }
            json!({ "result": {} })
        });
        let err = chrome.watch.start(&chrome, false).await.unwrap_err().to_string();
        assert!(err.contains("watcher") && err.contains("safety"), "{err}");
        assert!(chrome.is_closed());
        assert!(chrome.close_reason().is_some());

        // 2. Watcher's CDP connection ends unexpectedly while Chrome is alive -> fails closed.
        let (chrome, push) = crate::browser_pipe::test_chrome_bus(|_| json!({ "result": {} }));
        chrome.watch.start(&chrome, false).await.unwrap();
        push.send(json!({ "method": "Target.detachedFromTarget", "params": { "sessionId": "s1" } })).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !chrome.is_closed() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(chrome.is_closed(), "Chrome must close when watcher session detaches");
        let err = chrome.watch.ensure(&chrome).await.unwrap_err().to_string();
        assert!(err.contains("watcher stopped"), "{err}");

        // 3. Watcher task panics -> WatchDrop closes Chrome and tells the agent why.
        let (chrome, push) = crate::browser_pipe::test_chrome_bus(|_| json!({ "result": {} }));
        chrome.watch.start(&chrome, false).await.unwrap();
        chrome.watch.inner.lock().unwrap().panic_on_request = true;
        push.send(fetch_paused_ev("s1", "r_panic", "", "any", "GET", "https://shop.example/", "")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !chrome.is_closed() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(chrome.is_closed(), "Chrome must close when watcher panics");
        let err = chrome.watch.ensure(&chrome).await.unwrap_err().to_string();
        assert!(err.contains("watcher failed"), "{err}");

        // 4. Watcher lags past health timeout -> fails closed.
        let (chrome, _push) = crate::browser_pipe::test_chrome_bus(|_| json!({ "result": {} }));
        chrome.watch.start(&chrome, false).await.unwrap();
        {
            let mut inner = chrome.watch.inner.lock().unwrap();
            inner.lag_ping = Some(Duration::from_millis(300));
            inner.health_timeout = Some(Duration::from_millis(40));
        }
        let err = chrome.watch.ensure(&chrome).await.unwrap_err().to_string();
        assert!(err.contains("stopped answering"), "{err}");
        assert!(chrome.is_closed(), "Chrome must close when watcher lags");
    }

    #[tokio::test]
    async fn watcher_routes_exactly_one_answer_to_the_right_gate_and_refuses_unknown() {
        let replies = Arc::new(Mutex::new(Vec::new()));
        let fetch_enables = Arc::new(AtomicU64::new(0));
        let (seen, enables) = (replies.clone(), fetch_enables.clone());
        let (chrome, push) = crate::browser_pipe::test_chrome_bus(move |asked| {
            if asked["method"] == "Fetch.enable" {
                enables.fetch_add(1, Ordering::SeqCst);
            }
            if asked["method"].as_str().is_some_and(|m| m.starts_with("Fetch.continue") || m.starts_with("Fetch.fail")) {
                seen.lock().unwrap().push(asked.clone());
            }
            json!({ "result": {} })
        });
        chrome.watch.start(&chrome, false).await.unwrap();
        assert_eq!(fetch_enables.load(Ordering::SeqCst), 1, "one browser-level Fetch.enable");

        let gate_a = Arc::new(Gate::default());
        let gate_b = Arc::new(Gate::default());
        gate_a.bind_chrome(&chrome);
        gate_b.bind_chrome(&chrome);
        chrome.watch.register_agent("pA", &gate_a, Arc::default());
        chrome.watch.register_agent("pB", &gate_b, Arc::default());
        gate_a.guard().turn_on(doing(By::Script, false), "pA", SHOP.into());
        // `gate_b` is on another site and idle.
        gate_b.guard().site = "https://bank.example".into();

        // Popup of pA inherits Gate A, not Gate B.
        push.send(target_created_ev("s1", "pA_pop", "page", "https://shop.example/pop", "pA")).unwrap();
        // Service worker for shop.example.
        push.send(target_created_ev("s1", "sw_shop", "service_worker", "https://shop.example/sw.js", "")).unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;

        // 1. Request from pB (idle) goes through immediately; exactly 1 answer.
        push.send(fetch_paused_ev("s1", "r_b", "n_b", "pB", "POST", "https://bank.example/read", "https://bank.example")).unwrap();
        let ans = wait_reply(&replies, "r_b").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.continueRequest");

        // 2. Request from popup of pA is held by Gate A (NOT Gate B), and settled via ChromeWatch's line.
        push.send(fetch_paused_ev("s1", "r_pop", "n_pop", "pA_pop", "POST", "https://shop.example/orders", SHOP)).unwrap();
        tokio::time::timeout(Duration::from_secs(2), gate_a.until_held()).await.unwrap();
        assert!(!gate_b.holds_something(), "Gate B must not hold Gate A's popup");
        assert_eq!(gate_a.settle(None).await, 1);
        let ans = wait_reply(&replies, "r_pop").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest");
        assert_eq!(ans[0]["sessionId"], "s1");

        // 3. Service worker on shop.example is held by Gate A, and Allow sends exactly 1 Fetch.continueRequest on s1.
        push.send(fetch_paused_ev("s1", "r_sw", "", "sw_shop", "POST", "https://shop.example/orders", SHOP)).unwrap();
        tokio::time::timeout(Duration::from_secs(2), gate_a.until_held()).await.unwrap();
        let ask = gate_a.claim("shop.example").unwrap();
        assert_eq!(gate_a.settle(ask.held).await, 1);
        let ans = wait_reply(&replies, "r_sw").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.continueRequest");
        assert_eq!(ans[0]["sessionId"], "s1");

        // 4. Worker with NO frameId: claimed by Gate A when origin matches; REFUSED when origin matches nobody.
        push.send(fetch_paused_ev("s1", "r_noframe_stranger", "", "", "POST", "https://stranger.example/x", "https://stranger.example"))
            .unwrap();
        let ans = wait_reply(&replies, "r_noframe_stranger").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "frameless unknown worker must be refused");

        // 5. Unknown targetId -> REFUSED, never routed to the first gate.
        push.send(fetch_paused_ev("s1", "r_unknown", "", "mystery_target", "POST", "https://shop.example/orders", SHOP)).unwrap();
        let ans = wait_reply(&replies, "r_unknown").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "unknown target must be refused");

        // 6. Ambiguous shared service worker when TWO active scripted gates share shop.example -> REFUSED (1 answer).
        gate_b.guard().turn_on(doing(By::Script, false), "pB", SHOP.into());
        push.send(fetch_paused_ev("s1", "r_ambig", "", "sw_shop", "POST", "https://shop.example/orders", SHOP)).unwrap();
        let ans = wait_reply(&replies, "r_ambig").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "ambiguous multi-gate worker must fail closed");

        // Still only 1 browser-level Fetch.enable across the entire Chrome lifetime.
        assert_eq!(fetch_enables.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn one_slow_gate_does_not_hold_up_another_in_same_chrome() {
        let replies = Arc::new(Mutex::new(Vec::new()));
        let seen = replies.clone();
        let (chrome, push) = crate::browser_pipe::test_chrome_bus(move |asked| {
            if asked["method"].as_str().is_some_and(|m| m.starts_with("Fetch.continue") || m.starts_with("Fetch.fail")) {
                seen.lock().unwrap().push(asked.clone());
            }
            json!({ "result": {} })
        });
        chrome.watch.start(&chrome, false).await.unwrap();

        let gate_a = Arc::new(Gate::default());
        let gate_b = Arc::new(Gate::default());
        gate_a.bind_chrome(&chrome);
        gate_b.bind_chrome(&chrome);
        chrome.watch.register_agent("pA", &gate_a, Arc::default());
        chrome.watch.register_agent("pB", &gate_b, Arc::default());
        gate_a.guard().turn_on(doing(By::Script, false), "pA", SHOP.into());

        // Gate A holds a request waiting for the person.
        push.send(fetch_paused_ev("s1", "r_slow", "n_slow", "pA", "POST", "https://shop.example/orders", SHOP)).unwrap();
        tokio::time::timeout(Duration::from_secs(2), gate_a.until_held()).await.unwrap();
        assert!(gate_a.holds_something());

        // Meanwhile Gate B sends 5 requests (GET and idle POST) and all 5 go through immediately.
        for i in 0..5 {
            let rid = format!("r_fast_{i}");
            let meth = if i % 2 == 0 { "GET" } else { "POST" };
            push.send(fetch_paused_ev("s1", &rid, "", "pB", meth, "https://bank.example/page", "https://bank.example")).unwrap();
            let ans = wait_reply(&replies, &rid).await;
            assert_eq!(ans.len(), 1);
            assert_eq!(ans[0]["method"], "Fetch.continueRequest", "Gate B request {i} must not wait on Gate A");
        }
        assert!(gate_a.holds_something(), "Gate A is still holding its own request");
        assert_eq!(gate_a.settle(None).await, 1);
        let ans = wait_reply(&replies, "r_slow").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest");
    }

    #[tokio::test]
    async fn owner_pages_in_shared_chrome_pass_unheld_while_agent_is_guarded() {
        let replies = Arc::new(Mutex::new(Vec::new()));
        let seen = replies.clone();
        let (chrome, push) = crate::browser_pipe::test_chrome_bus(move |asked| {
            if asked["method"].as_str().is_some_and(|m| m.starts_with("Fetch.continue") || m.starts_with("Fetch.fail")) {
                seen.lock().unwrap().push(asked.clone());
            }
            json!({ "result": {} })
        });
        chrome.watch.start(&chrome, true).await.unwrap();

        // Person's own window tab, its subframe, a tab they opened by hand, and a popup they opened.
        chrome.watch.register_owner("p_owner");
        chrome.watch.attach_frame("p_owner", "f_owner");
        push.send(target_created_ev("s1", "p_owner2", "page", "https://mail.example/inbox", "")).unwrap();
        push.send(target_created_ev("s1", "p_owner_pop", "page", "https://mail.example/compose", "p_owner")).unwrap();

        // Agent session sharing the same Chrome is active and guarded.
        let gate = Arc::new(Gate::default());
        gate.bind_chrome(&chrome);
        chrome.watch.register_agent("p_agent", &gate, Arc::default());
        gate.guard().turn_on(doing(By::Script, false), "p_agent", SHOP.into());
        tokio::time::sleep(Duration::from_millis(30)).await;

        // Every person page/frame/popup passes immediately with Fetch.continueRequest.
        for (rid, fid) in [("r_o1", "p_owner"), ("r_o2", "f_owner"), ("r_o3", "p_owner2"), ("r_o4", "p_owner_pop")] {
            push.send(fetch_paused_ev("s1", rid, "", fid, "POST", "https://mail.example/send", "https://mail.example")).unwrap();
            let ans = wait_reply(&replies, rid).await;
            assert_eq!(ans.len(), 1);
            assert_eq!(ans[0]["method"], "Fetch.continueRequest", "{rid} on person's page must pass unheld");
        }
        assert!(!gate.holds_something(), "person's own pages must never be held by the agent gate");

        // Agent's page in the same Chrome is still guarded.
        push.send(fetch_paused_ev("s1", "r_ag", "n_ag", "p_agent", "POST", "https://shop.example/orders", SHOP)).unwrap();
        tokio::time::timeout(Duration::from_secs(2), gate.until_held()).await.unwrap();
        assert_eq!(gate.settle(None).await, 1);
    }

    #[tokio::test]
    async fn watcher_resolves_nested_frames_via_frame_tree_for_owner_and_refuses_retired() {
        let replies = Arc::new(Mutex::new(Vec::new()));
        let seen = replies.clone();
        // `s1` is ChromeWatch. `discover_frame_trees` attaches in `Target.getTargets` order:
        // s2=p_tab (Owner), s3=f_outer (OOPIF in p_tab), s4=f_inner (OOPIF in f_outer),
        // s5=p_retired (Retired agent), s6=f_ret_outer, s7=f_ret_inner,
        // s8=p_pending (Pending agent), s9=f_pend_outer.
        let (chrome, push) = crate::browser_pipe::test_chrome_bus(move |asked| {
            let method = asked["method"].as_str().unwrap_or("");
            let session = asked["sessionId"].as_str().unwrap_or("");
            if method.starts_with("Fetch.continue") || method.starts_with("Fetch.fail") {
                seen.lock().unwrap().push(asked.clone());
                return json!({ "result": {} });
            }
            match method {
                "Target.getTargets" => json!({
                    "result": {
                        "targetInfos": [
                            { "targetId": "p_tab", "type": "page", "url": "https://tab.example/top", "openerId": "" },
                            { "targetId": "f_outer", "type": "iframe", "url": "https://pay.example/outer" },
                            { "targetId": "f_inner", "type": "iframe", "url": "https://bank.example/inner" },
                            { "targetId": "p_retired", "type": "page", "url": "https://closed.example/top" },
                            { "targetId": "f_ret_outer", "type": "iframe", "url": "https://pay2.example/outer" },
                            { "targetId": "f_ret_inner", "type": "iframe", "url": "https://bank2.example/inner" },
                            { "targetId": "p_pending", "type": "page", "url": "https://pend.example/top" },
                            { "targetId": "f_pend_outer", "type": "iframe", "url": "https://pay3.example/outer" },
                        ]
                    }
                }),
                "Page.getFrameTree" => match session {
                    "s2" => json!({
                        "result": {
                            "frameTree": {
                                "frame": { "id": "p_tab", "url": "https://tab.example/top" },
                                "childFrames": [{ "frame": { "id": "f_same", "parentId": "p_tab", "url": "https://tab.example/same" }, "childFrames": [] }]
                            }
                        }
                    }),
                    "s3" => {
                        json!({ "result": { "frameTree": { "frame": { "id": "f_outer", "parentId": "p_tab", "url": "https://pay.example/outer" }, "childFrames": [] } } })
                    }
                    "s4" => {
                        json!({ "result": { "frameTree": { "frame": { "id": "f_inner", "parentId": "f_outer", "url": "https://bank.example/inner" }, "childFrames": [] } } })
                    }
                    "s5" => {
                        json!({ "result": { "frameTree": { "frame": { "id": "p_retired", "url": "https://closed.example/top" }, "childFrames": [] } } })
                    }
                    "s6" => {
                        json!({ "result": { "frameTree": { "frame": { "id": "f_ret_outer", "parentId": "p_retired", "url": "https://pay2.example/outer" }, "childFrames": [] } } })
                    }
                    "s7" => {
                        json!({ "result": { "frameTree": { "frame": { "id": "f_ret_inner", "parentId": "f_ret_outer", "url": "https://bank2.example/inner" }, "childFrames": [] } } })
                    }
                    "s8" => {
                        json!({ "result": { "frameTree": { "frame": { "id": "p_pending", "url": "https://pend.example/top" }, "childFrames": [] } } })
                    }
                    "s9" => {
                        json!({ "result": { "frameTree": { "frame": { "id": "f_pend_outer", "parentId": "p_pending", "url": "https://pay3.example/outer" }, "childFrames": [] } } })
                    }
                    _ => json!({ "result": {} }),
                },
                _ => json!({ "result": {} }),
            }
        });
        // Mark retired & pending agent pages BEFORE start so Target.getTargets in start doesn't classify them as Owner.
        chrome.watch.retire_target("p_retired");
        chrome.watch.mark_pending("p_pending");
        chrome.watch.start(&chrome, true).await.unwrap();

        // Owner's tab has NO CdpClient; same-site frame, cross-site frame, and frame-inside-frame all pass via getFrameTree.
        for (rid, fid, url) in [
            ("r_same", "f_same", "https://tab.example/same-frame"),
            ("r_outer", "f_outer", "https://pay.example/frame"),
            ("r_inner", "f_inner", "https://bank.example/inner-frame"),
        ] {
            push.send(fetch_paused_ev("s1", rid, "", fid, "POST", url, "")).unwrap();
            let ans = wait_reply(&replies, rid).await;
            assert_eq!(ans.len(), 1, "{rid}");
            assert_eq!(ans[0]["method"], "Fetch.continueRequest", "{rid} in owner tab must pass");
        }

        // Nested frames inside retired or pending agent pages, and a truly unknown frame, stay refused.
        for (rid, fid, url) in [
            ("r_ret_outer", "f_ret_outer", "https://pay2.example/frame"),
            ("r_ret_inner", "f_ret_inner", "https://bank2.example/inner-frame"),
            ("r_pend_outer", "f_pend_outer", "https://pay3.example/frame"),
            ("r_ghost", "f_not_in_any_tree", "https://ghost.example/post"),
        ] {
            push.send(fetch_paused_ev("s1", rid, "", fid, "POST", url, "")).unwrap();
            let ans = wait_reply(&replies, rid).await;
            assert_eq!(ans.len(), 1, "{rid}");
            assert_eq!(ans[0]["method"], "Fetch.failRequest", "{rid} must be refused");
        }
    }

    #[tokio::test]
    async fn frameless_request_from_owners_origin_passes_while_unknown_or_shared_origin_stays_refused() {
        let replies = Arc::new(Mutex::new(Vec::new()));
        let seen = replies.clone();
        let (chrome, push) = crate::browser_pipe::test_chrome_bus(move |asked| {
            if asked["method"].as_str().is_some_and(|m| m.starts_with("Fetch.continue") || m.starts_with("Fetch.fail")) {
                seen.lock().unwrap().push(asked.clone());
            }
            json!({ "result": {} })
        });
        chrome.watch.start(&chrome, true).await.unwrap();

        // Person's own tab on mail.example (never touched by any agent) + person's tab on shop.example.
        push.send(target_created_ev("s1", "p_mail", "page", "https://mail.example/inbox", "")).unwrap();
        push.send(target_created_ev("s1", "p_owner_shop", "page", "https://shop.example/cart", "")).unwrap();
        // Retired agent target also touched shop.example.
        chrome.watch.retire_target("p_agent_shop");
        push.send(target_created_ev("s1", "p_agent_shop", "page", "https://shop.example/checkout", "")).unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;

        // 1. Frameless POST from the person's own unshared origin passes.
        push.send(fetch_paused_ev("s1", "r_owner_empty", "", "", "POST", "https://mail.example/send", "https://mail.example")).unwrap();
        let ans = wait_reply(&replies, "r_owner_empty").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.continueRequest", "frameless POST from person's own origin must pass");

        // 2. Frameless POST from an unknown origin (no owner tab) is refused.
        push.send(fetch_paused_ev("s1", "r_stranger_empty", "", "", "POST", "https://stranger.example/x", "https://stranger.example"))
            .unwrap();
        let ans = wait_reply(&replies, "r_stranger_empty").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "frameless POST from unknown origin must be refused");

        // 3. Frameless POST from an origin touched by a retired agent target is refused even in a headed window.
        push.send(fetch_paused_ev("s1", "r_shared_empty", "", "", "POST", "https://shop.example/orders", SHOP)).unwrap();
        let ans = wait_reply(&replies, "r_shared_empty").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "frameless POST on an origin touched by a retired agent must be refused");
    }

    #[tokio::test]
    async fn idle_agent_worker_passes_while_guard_is_off_and_is_stopped_when_guarded_or_retired() {
        let replies = Arc::new(Mutex::new(Vec::new()));
        let seen = replies.clone();
        let (chrome, push) = crate::browser_pipe::test_chrome_bus(move |asked| {
            if asked["method"].as_str().is_some_and(|m| m.starts_with("Fetch.continue") || m.starts_with("Fetch.fail")) {
                seen.lock().unwrap().push(asked.clone());
            }
            json!({ "result": {} })
        });
        chrome.watch.start(&chrome, false).await.unwrap();

        let app = "https://app.example";
        let gate = Arc::new(Gate::default());
        gate.bind_chrome(&chrome);
        chrome.watch.register_agent("p_idle", &gate, Arc::default());
        // `p_idle` navigated to app.example; guard is OFF (`gate.is_on() == false`).
        push.send(target_created_ev("s1", "p_idle", "page", "https://app.example/top", "")).unwrap();
        push.send(target_created_ev("s1", "w_ded", "worker", "https://app.example/w.js", "")).unwrap();
        push.send(target_created_ev("s1", "w_shared", "shared_worker", "https://app.example/shared.js", "")).unwrap();
        push.send(target_created_ev("s1", "w_sw", "service_worker", "https://app.example/sw.js", "")).unwrap();
        // A pending agent page on pending.example has no Gate yet.
        chrome.watch.mark_pending("p_pend");
        push.send(target_created_ev("s1", "p_pend", "page", "https://pending.example/top", "")).unwrap();
        push.send(target_created_ev("s1", "w_pend", "service_worker", "https://pending.example/sw.js", "")).unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;

        // 1. While guard is OFF on a live agent session, dedicated/shared/service worker POSTs pass.
        for (rid, wid) in [("r_ded", "w_ded"), ("r_shared", "w_shared"), ("r_sw", "w_sw")] {
            push.send(fetch_paused_ev("s1", rid, "", wid, "POST", "https://app.example/api", app)).unwrap();
            let ans = wait_reply(&replies, rid).await;
            assert_eq!(ans.len(), 1, "{rid}");
            assert_eq!(ans[0]["method"], "Fetch.continueRequest", "{rid} on idle agent must pass while guard is off");
        }

        // 2. Worker on a pending agent page (Gate not connected yet) is refused.
        push.send(fetch_paused_ev("s1", "r_pend_sw", "", "w_pend", "POST", "https://pending.example/api", "https://pending.example"))
            .unwrap();
        let ans = wait_reply(&replies, "r_pend_sw").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "worker of pending agent page must be refused");

        // 3. Once the guard turns ON, the same worker POST is held.
        gate.guard().turn_on(doing(By::Script, false), "p_idle", app.into());
        push.send(fetch_paused_ev("s1", "r_sw_on", "", "w_sw", "POST", "https://app.example/api", app)).unwrap();
        tokio::time::timeout(Duration::from_secs(2), gate.until_held()).await.unwrap();
        assert_eq!(gate.settle(None).await, 1);
        let ans = wait_reply(&replies, "r_sw_on").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest");

        // 4. Once the Gate is dropped (retired), the worker POST is refused.
        drop(gate);
        push.send(fetch_paused_ev("s1", "r_sw_gone", "", "w_sw", "POST", "https://app.example/api", app)).unwrap();
        let ans = wait_reply(&replies, "r_sw_gone").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "worker after gate drops must be refused");
    }

    #[tokio::test]
    async fn owner_closing_tab_and_removed_frame_pass_when_no_agent_can_send_but_fail_closed_otherwise() {
        let replies = Arc::new(Mutex::new(Vec::new()));
        let seen = replies.clone();
        let (chrome, push) = crate::browser_pipe::test_chrome_bus(move |asked| {
            let method = asked["method"].as_str().unwrap_or("");
            if method.starts_with("Fetch.continue") || method.starts_with("Fetch.fail") {
                seen.lock().unwrap().push(asked.clone());
                return json!({ "result": {} });
            }
            if method == "Target.getTargets" {
                return json!({ "result": { "targetInfos": [] } });
            }
            json!({ "result": {} })
        });
        chrome.watch.start(&chrome, true).await.unwrap();

        // 1. Person's tab opens a popup and closes it: late `pagehide` beacon/keepalive passes via `OwnerGone`.
        chrome.watch.register_owner("p_own");
        push.send(target_created_ev("s1", "p_tab", "page", "https://own.example/tab", "p_own")).unwrap();
        push.send(json!({ "method": "Target.targetDestroyed", "params": { "targetId": "p_tab" } })).unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;

        push.send(fetch_paused_ev("s1", "r_tab_gone", "", "p_tab", "POST", "https://own.example/tab-kept", "https://own.example")).unwrap();
        let ans = wait_reply(&replies, "r_tab_gone").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.continueRequest", "closing owner tab keepalive must pass");

        // 2. Removed cross-site frame (not in any tree) passes in headed Chrome when no agent can be sending.
        push.send(fetch_paused_ev(
            "s1",
            "r_frame_free",
            "",
            "f_removed_1",
            "POST",
            "https://pay.example/frame-kept",
            "https://pay.example",
        ))
        .unwrap();
        let ans = wait_reply(&replies, "r_frame_free").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.continueRequest", "removed owner frame must pass when no agent is active");

        // 3. While an agent page is pending, or a gate is active, or an agent recently retired, unknown frames are refused.
        chrome.watch.mark_pending("p_pend");
        push.send(fetch_paused_ev(
            "s1",
            "r_frame_pend",
            "",
            "f_removed_2",
            "POST",
            "https://pay.example/frame-kept",
            "https://pay.example",
        ))
        .unwrap();
        let ans = wait_reply(&replies, "r_frame_pend").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "unknown frame must be refused while an agent page is pending");

        chrome.watch.retire_target("p_pend");
        push.send(fetch_paused_ev("s1", "r_frame_ret", "", "f_removed_3", "POST", "https://pay.example/frame-kept", "https://pay.example"))
            .unwrap();
        let ans = wait_reply(&replies, "r_frame_ret").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "unknown frame must be refused right after an agent retires");

        // Backdate retired target past RETIRED_SITE_FOR: headed Chrome lets removed owner frames pass again.
        {
            let mut inner = chrome.watch.inner.lock().unwrap();
            inner.targets.insert("p_pend".into(), TargetOwner::Retired(Instant::now() - RETIRED_SITE_FOR - Duration::from_secs(1)));
        }
        push.send(fetch_paused_ev(
            "s1",
            "r_frame_after",
            "",
            "f_removed_4",
            "POST",
            "https://pay.example/frame-kept",
            "https://pay.example",
        ))
        .unwrap();
        let ans = wait_reply(&replies, "r_frame_after").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.continueRequest", "removed owner frame passes once retired agent ages out");

        // 4. In headless Chrome (no person tabs), an unknown frame is refused even with zero agents.
        let h_replies = Arc::new(Mutex::new(Vec::new()));
        let h_seen = h_replies.clone();
        let (headless, h_push) = crate::browser_pipe::test_chrome_bus(move |asked| {
            let method = asked["method"].as_str().unwrap_or("");
            if method.starts_with("Fetch.continue") || method.starts_with("Fetch.fail") {
                h_seen.lock().unwrap().push(asked.clone());
                return json!({ "result": {} });
            }
            if method == "Target.getTargets" {
                return json!({ "result": { "targetInfos": [] } });
            }
            json!({ "result": {} })
        });
        headless.watch.start(&headless, false).await.unwrap();
        h_push.send(fetch_paused_ev("s1", "r_hl_unk", "", "f_ghost", "POST", "https://pay.example/post", "https://pay.example")).unwrap();
        let ans = wait_reply(&h_replies, "r_hl_unk").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "headless Chrome always refuses unknown frames");
    }

    #[tokio::test]
    async fn owner_service_worker_recovers_after_retired_agent_window_expires() {
        let replies = Arc::new(Mutex::new(Vec::new()));
        let seen = replies.clone();
        let (chrome, push) = crate::browser_pipe::test_chrome_bus(move |asked| {
            if asked["method"].as_str().is_some_and(|m| m.starts_with("Fetch.continue") || m.starts_with("Fetch.fail")) {
                seen.lock().unwrap().push(asked.clone());
            }
            json!({ "result": {} })
        });
        chrome.watch.start(&chrome, true).await.unwrap();

        let app = "https://app.example";
        push.send(target_created_ev("s1", "p_owner_app", "page", "https://app.example/service", "")).unwrap();
        push.send(target_created_ev("s1", "sw_app", "service_worker", "https://app.example/sw.js", "")).unwrap();
        {
            let gate = Arc::new(Gate::default());
            gate.bind_chrome(&chrome);
            chrome.watch.register_agent("p_agent_app", &gate, Arc::default());
            push.send(target_created_ev("s1", "p_agent_app", "page", "https://app.example/service", "")).unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
        } // Agent closes; `p_agent_app` becomes `Retired(now)`.

        // Immediately after close: refused (within RETIRED_SITE_FOR).
        push.send(fetch_paused_ev("s1", "r_sw_soon", "", "sw_app", "POST", "https://app.example/save", app)).unwrap();
        let ans = wait_reply(&replies, "r_sw_soon").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "SW POST within RETIRED_SITE_FOR must be refused");

        // After RETIRED_SITE_FOR has elapsed: person's own SW POST passes again.
        {
            let mut inner = chrome.watch.inner.lock().unwrap();
            let old = Instant::now() - RETIRED_SITE_FOR - Duration::from_secs(1);
            inner.targets.insert("p_agent_app".into(), TargetOwner::Retired(old));
            inner.retired_sites.clear();
        }
        push.send(fetch_paused_ev("s1", "r_sw_later", "", "sw_app", "POST", "https://app.example/save", app)).unwrap();
        let ans = wait_reply(&replies, "r_sw_later").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.continueRequest", "owner SW POST must pass once retired agent expires");
    }

    #[tokio::test]
    async fn same_site_subframe_pass_token_prevents_double_judging_while_closing_popup_beacon_stays_held() {
        let replies = Arc::new(Mutex::new(Vec::new()));
        let seen = replies.clone();
        let (chrome, push) = crate::browser_pipe::test_chrome_bus(move |asked| {
            if asked["method"].as_str().is_some_and(|m| m.starts_with("Fetch.continue") || m.starts_with("Fetch.fail")) {
                seen.lock().unwrap().push(asked.clone());
            }
            json!({ "result": {} })
        });
        chrome.watch.start(&chrome, false).await.unwrap();

        let gate = Arc::new(Gate::default());
        gate.bind_chrome(&chrome);
        chrome.watch.register_agent("p1", &gate, Arc::default());
        gate.guard().sources.insert("page".into(), source("p1", "p1", Kind::Page));
        gate.guard().turn_on(doing(By::Hand, false), "p1", SHOP.into());

        // 1. Per-target Fetch allowed one same-site subframe POST (e.g. user clicked Allow): ChromeWatch consumes
        //    the single pass token without re-judging even though Chrome 151 omits `networkId`.
        chrome.watch.attach_frame("p1", "f_same");
        gate.guard().note_browser_pass("f_same", "POST", "https://shop.example/order/same");
        push.send(fetch_paused_ev("s1", "r_same_ok", "", "f_same", "POST", "https://shop.example/order/same", SHOP)).unwrap();
        let ans = wait_reply(&replies, "r_same_ok").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.continueRequest", "allowed same-site subframe POST must not be double-judged");
        assert!(!gate.holds_something());

        // 2. A second identical POST without a pass token is NOT blindly passed — it is held.
        push.send(fetch_paused_ev("s1", "r_same_2", "", "f_same", "POST", "https://shop.example/order/same", SHOP)).unwrap();
        tokio::time::timeout(Duration::from_secs(2), gate.until_held()).await.unwrap();
        assert_eq!(gate.settle(None).await, 1);
        let ans = wait_reply(&replies, "r_same_2").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "unapproved second POST must be held");

        // 3. Once that same-site subframe detaches (removed by script), late browser-level POSTs are refused.
        chrome.watch.detach_frame("f_same");
        push.send(fetch_paused_ev("s1", "r_same_dead", "", "f_same", "POST", "https://shop.example/order/removed", SHOP)).unwrap();
        let ans = wait_reply(&replies, "r_same_dead").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "detached agent subframe must be refused");

        // 4. Closing popup beacon arriving BEFORE `Target.detachedFromTarget` removes `p2` from `sources` has NO
        //    pass token, so it is held (never leaked unasked!).
        gate.guard().turn_on(doing(By::Script, false), "p1", SHOP.into());
        gate.guard().sources.insert("pop".into(), source("p2", "p2", Kind::Opened));
        gate.guard().opened.insert("p2".into());
        chrome.watch.register_target_for_gate("p2", gate.id);
        let beacon = json!({
            "method": "Fetch.requestPaused",
            "sessionId": "s1",
            "params": {
                "requestId": "r_close_beacon",
                "frameId": "p2",
                "resourceType": "Ping",
                "request": { "url": "https://shop.example/order/closed-beacon", "method": "POST", "headers": { "Origin": SHOP } }
            }
        });
        push.send(beacon).unwrap();
        tokio::time::timeout(Duration::from_secs(2), gate.until_held()).await.unwrap();
        assert_eq!(gate.settle(None).await, 1);
        let ans = wait_reply(&replies, "r_close_beacon").await;
        assert_eq!(ans.len(), 1);
        assert_eq!(ans[0]["method"], "Fetch.failRequest", "closing popup beacon must never leak before detach");
    }

    #[test]
    fn tracked_frame_maps_stay_bounded_and_clean_up_gone_pages() {
        let mut inner = WatchInner { headed: true, ..Default::default() };
        inner.targets.insert("p_live".into(), TargetOwner::Owner);
        inner.target_origins.insert("p_live".into(), SHOP.into());
        for i in 0..(MAX_TRACKED_FRAMES + 400) {
            let fid = format!("f_ad_{i}");
            inner.remember_frame_parent(&fid, "p_live");
            inner.targets.insert(fid.clone(), TargetOwner::Owner);
            inner.target_origins.insert(fid, "https://ads.example".into());
        }
        inner.bound_maps();
        assert!(inner.targets.len() <= MAX_TRACKED_FRAMES, "targets len={}", inner.targets.len());
        assert!(inner.frame_parents.len() <= MAX_TRACKED_FRAMES, "frame_parents len={}", inner.frame_parents.len());
        assert!(inner.target_origins.len() <= MAX_TRACKED_FRAMES, "target_origins len={}", inner.target_origins.len());
        assert!(matches!(inner.targets.get("p_live"), Some(TargetOwner::Owner)), "live root must not be evicted");

        // Closing an owner page transitions its remaining children to OwnerGone and drops their parent/origin entries.
        inner.remember_frame_parent("f_child", "p_live");
        inner.targets.insert("f_child".into(), TargetOwner::Owner);
        inner.target_origins.insert("f_child".into(), SHOP.into());
        inner.record_target_destroyed("p_live");
        assert!(matches!(inner.targets.get("p_live"), Some(TargetOwner::OwnerGone(_))));
        assert!(matches!(inner.targets.get("f_child"), Some(TargetOwner::OwnerGone(_))));
        assert!(!inner.frame_parents.contains_key("f_child"));
        assert!(!inner.target_origins.contains_key("f_child"));
    }

    #[tokio::test]
    async fn turn_on_does_not_hold_preexisting_frame_requests_before_sources_attach() {
        let saw_on_during_setup = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = saw_on_during_setup.clone();
        let page = page_with(&[("video", "iframe")], move |session, method| {
            if session == "video" && method == "Fetch.enable" {
                std::thread::sleep(Duration::from_millis(30));
            }
            json!({ "result": {} })
        })
        .await;
        // Register the pre-existing OOPIF on ChromeWatch before `turn_on` starts (just like real Chrome).
        page.cdp.place.chrome.watch.attach_frame(page.cdp.target(), "video");
        let gate = page.cdp.gate.clone();
        let probe = tokio::spawn(async move {
            for _ in 0..20 {
                if gate.is_on() && !gate.guard().knows("video") {
                    flag.store(true, Ordering::SeqCst);
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        });
        page.cdp.gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
        let _ = probe.await;
        assert!(!saw_on_during_setup.load(Ordering::SeqCst), "guard.on must not flip true before pre-existing frames attach");
        assert!(page.cdp.gate.is_on() && page.cdp.gate.guard().knows("video"));
    }

    #[tokio::test]
    async fn question_stays_open_after_left_page_worker_never_ends() {
        let replies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let rec = replies.clone();
        let page = page_with(&[("w1", "worker")], move |_, method| {
            rec.lock().unwrap().push(json!({ "method": method }));
            json!({ "result": {} })
        })
        .await;
        let gate = &page.cdp.gate;
        gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
        // Scripted page is left; worker w1 never ends.
        gate.page_left("page", "https://shop.example/next", "doc2");
        // Agent acts in the next page and a request is held for a question.
        gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
        assert_eq!(gate.guard().judge("page", &paused("r_next", "POST", "https://shop.example/order", "", "Fetch")), Verdict::Waits);
        let ask = gate.claim(SHOP).expect("question should be claimed");
        // Question stays open longer than LAST_WORDS * 3.
        tokio::time::sleep(LAST_WORDS * 3 + Duration::from_millis(300)).await;
        assert!(!gate.is_closed(), "page must not be marked closed while a question is open");
        assert!(gate.holds_something(), "held question must still be present");
        let sent = gate.settle(ask.held).await;
        assert_eq!(sent, 1, "yes must send exactly that request");
        assert!(replies.lock().unwrap().iter().any(|v| v["method"] == "Fetch.continueRequest"));
    }

    #[tokio::test]
    async fn question_stays_open_when_next_page_is_too_busy_to_answer() {
        let replies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let rec = replies.clone();
        let page = page_with(&[], move |_, method| {
            if method == "Runtime.evaluate" {
                // Simulate a page too busy to answer `until_all_known`.
                std::thread::sleep(SAYS_WITHIN + Duration::from_millis(200));
            }
            rec.lock().unwrap().push(json!({ "method": method }));
            json!({ "result": {} })
        })
        .await;
        let gate = &page.cdp.gate;
        gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
        gate.page_left("page", "https://shop.example/next", "doc2");
        gate.turn_on(&page.cdp, &["page".into()], doing(By::Script, false)).await.unwrap();
        assert_eq!(gate.guard().judge("page", &paused("r_busy", "POST", "https://shop.example/order", "", "Fetch")), Verdict::Waits);
        let ask = gate.claim(SHOP).expect("question should be claimed");
        tokio::time::sleep(LAST_WORDS * 3 + Duration::from_millis(300)).await;
        assert!(!gate.is_closed(), "busy page must not be marked closed while a question is open");
        assert!(gate.holds_something(), "held question must still be present on busy page");
        let sent = gate.settle(ask.held).await;
        assert_eq!(sent, 1, "yes must send exactly that request");
        assert!(replies.lock().unwrap().iter().any(|v| v["method"] == "Fetch.continueRequest"));
    }
}
