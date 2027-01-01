//! Who may use this computer: browsers here, and browsers and programs on the owner's other devices.
//!
//! `access::guard` lets in only devices of the owner's own Tailscale account. That alone would give a shell here to
//! everything on each of them: any app on a phone, a container, a rented server. So every browser needs a key of its own.
//! It gets one when the owner lets it in at this computer: with a code that works once, or by answering when it asks.
//! Programs on another device have no such key. The owner lets in all those of a device, or none.
//!
//! A browser keeps its key where only NB Code's own pages can read it, and they send it along (`apps/web/src/key.ts`).
//! It isn't a cookie, because a browser sends those to every port of a computer, also to a stranger's project in a container.
//!
//! A device is known by the ID that Tailscale gives it, not by a name it chose. One that is removed is cut off at once,
//! open connections too.

mod approvals;
use crate::access::ByAgent;
use crate::access::owner::{self, VerifiedOwner};
use crate::api::fail;
use crate::orchestrator::AppState;
use anyhow::{Context, Result, bail};
use axum::extract::{Path as UrlPath, Request, State};
use axum::http::StatusCode;
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use chrono::{DateTime, TimeDelta, Utc};
use nb_core::access_key;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::sync::watch;

const CODE_LIFE: Duration = Duration::from_secs(600);
/// A code on the screen is replaced while there is still time to scan it.
const CODE_RENEWED: Duration = Duration::from_secs(300);
/// Someone who asked and went away is not shown for ever.
const ASKED_LATELY: Duration = Duration::from_secs(600);
const MAX_WAITING: usize = 20;
/// Of one device, so that an app there can't take the place of all others.
const MAX_WAITING_THERE: usize = 3;
/// A page that waits asks again every two seconds. Nobody else takes its place meanwhile.
const STILL_ASKS: Duration = Duration::from_secs(10);
/// Of one device. A private window counts as a new browser each time.
const MAX_BROWSERS: usize = 30;
const LAST_SEEN_STEP: TimeDelta = TimeDelta::minutes(10);
/// Anybody on this computer can have NB Code opened in its owner's browser, but not in a hundred tabs.
const OPEN_AGAIN: Duration = Duration::from_secs(3);
const MAX_OPENED: usize = 5;
const OPENED_LATELY: Duration = Duration::from_secs(600);
/// Stands for this computer itself, in place of an ID from Tailscale.
const HERE: &str = "here";

/// A browser that was let in. The list has no key in it, only what tells whether one is right.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Browser {
    key: String,
    /// The same for the addresses of files, see `access_key::address_tag`.
    links: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub address: IpAddr,
    pub allowed_at: DateTime<Utc>,
    pub last_seen: Option<DateTime<Utc>>,
    /// Those on it that were let in. The one that was used last is at the end.
    #[serde(default)]
    browsers: Vec<Browser>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    owner_browsers: Vec<Browser>,
    // Before owner trust, every device row was approved by a person. A
    // paired website still requires that decision, even after programs stop.
    #[serde(default)]
    automatic_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approver: Option<Browser>,
    /// Whether everything else on it is let in too, such as agents that work there.
    #[serde(default)]
    programs: bool,
}

impl Device {
    fn browser(&self, by: &By) -> Option<usize> {
        Self::matching(&self.browsers, by)
    }

    fn matching(list: &[Browser], by: &By) -> Option<usize> {
        list.iter().position(|browser| match by {
            By::Browser(shown) => browser == shown,
            By::Link { address, tag } => is_same(tag, &access_key::address_tag(&browser.links, address)),
            By::Program | By::Website => false,
        })
    }

    /// Whether this is a browser that was let in itself, by an answer or as the owner's, and not through Programs.
    fn own_browser(&self, client: &AllowedDevice) -> bool {
        // With Programs on, the owner's browser comes in through that, so its own entry has to be looked for.
        self.id != HERE
            && self.id == client.id
            && matches!(client.by, By::Browser(_))
            && [&self.browsers, &self.owner_browsers].into_iter().any(|list| Self::matching(list, &client.by).is_some())
    }

    fn lets_in(&self, by: &By) -> bool {
        self.programs || (*by == By::Website && !self.automatic_only) || self.browser(by).is_some()
    }
}

/// What tells who is asking.
#[derive(Debug, Clone, PartialEq)]
pub enum By {
    Browser(Browser),
    /// The address of a file, and what a browser made of it with its key.
    Link {
        address: String,
        tag: String,
    },
    Program,
    /// The pairing of a website, which is a key of its own and was checked before.
    Website,
}

fn digest(text: &str) -> String {
    hex::encode(Sha256::digest(text))
}

pub fn is_same(shown: &str, known: &str) -> bool {
    shown.as_bytes().ct_eq(known.as_bytes()).into()
}

impl By {
    pub fn browser(key: &str) -> Self {
        Self::Browser(Browser { key: digest(key), links: access_key::for_links(key) })
    }

    /// Four digits that the page and the question both show. They tell the owner's own page from an app that asks too.
    fn number(&self) -> Option<String> {
        let Self::Browser(browser) = self else { return None };
        Some(format!("{:04}", u32::from_str_radix(browser.key.get(..8)?, 16).ok()? % 10_000))
    }
}

/// What Tailscale says about the device at an address.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub address: IpAddr,
}

impl Node {
    pub fn read(device: &Value, address: IpAddr) -> Option<Self> {
        let id = device["ID"].as_str().filter(|id| !id.is_empty())?;
        let name = device["HostName"].as_str().filter(|name| !name.is_empty()).unwrap_or(id);
        Some(Self { id: id.into(), name: name.chars().take(60).collect(), address })
    }

    pub fn here() -> Self {
        Self { id: HERE.into(), name: "This computer".into(), address: Ipv4Addr::LOCALHOST.into() }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Saved {
    devices: Vec<Device>,
    #[serde(default)]
    excluded: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    damaged: bool,
}

struct Waiting {
    node: Node,
    by: By,
    asked: Instant,
}

/// The owner said no. The device stays quiet for a while, so nobody says yes only to be left alone.
struct Refused {
    id: String,
    by: By,
    at: Instant,
}

impl Refused {
    fn is_for(&self, node: &Node, by: &By) -> bool {
        // On this computer, anything can ask. A no to one says nothing about the owner's next browser.
        self.id == node.id && if node.id == HERE { self.by == *by } else { (self.by == By::Program) == (*by == By::Program) }
    }
}

struct Code {
    text: String,
    made: Instant,
    on_screen: bool,
}

pub struct Devices {
    /// None in tests, which save nothing.
    file: Option<PathBuf>,
    saved: Mutex<Saved>,
    waiting: Mutex<HashMap<String, Waiting>>,
    refused: Mutex<Vec<Refused>>,
    codes: Mutex<Vec<Code>>,
    invitation: Mutex<Option<approvals::Invitation>>,
    decisions: Mutex<()>,
    opened: Mutex<Vec<Instant>>,
    /// Signalled when a device is removed.
    changes: watch::Sender<()>,
}

impl Default for Devices {
    fn default() -> Self {
        Self {
            file: None,
            saved: Mutex::default(),
            waiting: Mutex::default(),
            refused: Mutex::default(),
            codes: Mutex::default(),
            invitation: Mutex::default(),
            decisions: Mutex::default(),
            opened: Mutex::default(),
            changes: watch::Sender::new(()),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Devices {
    /// With a file that can't be read, every device has to ask again.
    pub fn open(file: PathBuf) -> Self {
        let saved = match std::fs::read(&file) {
            Ok(raw) => serde_json::from_slice(&raw).unwrap_or_else(|e| {
                tracing::error!("{} is damaged, so each device has to be allowed again: {e}", file.display());
                Saved { damaged: true, ..Default::default() }
            }),
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::error!("{} could not be read, so each device has to be allowed again: {e}", file.display());
                }
                Saved { damaged: e.kind() != std::io::ErrorKind::NotFound, ..Default::default() }
            }
        };
        Self { file: Some(file), saved: Mutex::new(saved), ..Default::default() }
    }

    fn save(&self, saved: &Saved) -> Result<()> {
        self.file.as_ref().map_or(Ok(()), |file| nb_core::files::write(file, saved)).context("could not save which devices are allowed")
    }

    /// What lets this one in, if the owner did.
    pub fn pass(self: &Arc<Self>, node: &Node, by: By) -> Option<AllowedDevice> {
        let now = Utc::now();
        let mut saved = lock(&self.saved);
        saved.devices.iter().find(|device| device.id == node.id && device.lets_in(&by))?;
        self.mark_seen(&mut saved, node, &by, now);
        Some(AllowedDevice { id: node.id.clone(), by, devices: self.clone(), owner: None })
    }

    fn mark_seen(&self, saved: &mut Saved, node: &Node, by: &By, now: DateTime<Utc>) {
        let Some(device) = saved.devices.iter_mut().find(|device| device.id == node.id) else { return };
        if device.last_seen.is_none_or(|seen| now - seen >= LAST_SEEN_STEP) {
            (device.last_seen, device.name, device.address) = (Some(now), node.name.clone(), node.address);
            if let Some(at) = device.browser(by) {
                let used = device.browsers.remove(at);
                device.browsers.push(used);
            }
            if let Err(e) = self.save(saved) {
                tracing::warn!("{e:#}");
            }
        }
    }

    pub(crate) fn pass_owner(self: &Arc<Self>, node: &Node, by: By) -> Option<AllowedDevice> {
        let mut saved = lock(&self.saved);
        if saved.damaged || saved.excluded.contains_key(&node.id) {
            return None;
        }
        let device = saved.devices.iter().find(|d| d.id == node.id)?;
        Device::matching(&device.owner_browsers, &by)?;
        self.mark_seen(&mut saved, node, &by, Utc::now());
        Some(AllowedDevice { id: node.id.clone(), by, devices: self.clone(), owner: Some(node.clone()) })
    }

    fn known_owner_browser(&self, node: &Node, by: &By) -> bool {
        let saved = lock(&self.saved);
        !saved.damaged
            && !saved.excluded.contains_key(&node.id)
            && saved.devices.iter().any(|d| d.id == node.id && Device::matching(&d.owner_browsers, by).is_some())
    }

    fn owner_enabled(&self, id: &str) -> bool {
        let saved = lock(&self.saved);
        !saved.damaged && id != HERE && !saved.excluded.contains_key(id)
    }

    fn recover_owner_trust(&self) -> Result<()> {
        let _serial = lock(&self.decisions);
        let mut saved = lock(&self.saved);
        anyhow::ensure!(saved.damaged, "Automatic access is already available.");
        let mut next = saved.clone();
        next.damaged = false;
        self.save(&next)?;
        *saved = next;
        self.changes.send_replace(());
        Ok(())
    }

    fn owner_setting(&self, id: &str, enabled: bool) -> Result<()> {
        let _serial = lock(&self.decisions);
        let mut saved = lock(&self.saved);
        let mut next = saved.clone();
        if enabled {
            next.excluded.remove(id).context("This device is not excluded.")?;
        } else {
            let device = next.devices.iter_mut().find(|d| d.id == id && id != HERE).context("Choose a remote device.")?;
            device.owner_browsers.clear();
            // That device may have switched it on itself, and it would let the same browsers in again.
            device.programs = false;
            next.excluded.insert(id.to_owned(), device.name.clone());
        }
        self.save(&next)?;
        *saved = next;
        self.changes.send_replace(());
        Ok(())
    }

    /// Remembers that someone asked. True when they weren't waiting already.
    pub fn ask(&self, node: Node, by: By) -> bool {
        let mut refused = lock(&self.refused);
        refused.retain(|no| no.at.elapsed() < ASKED_LATELY);
        if refused.iter().any(|no| no.is_for(&node, &by)) {
            return false;
        }
        let mut waiting = lock(&self.waiting);
        waiting.retain(|_, w| w.asked.elapsed() < ASKED_LATELY);
        let id = match &by {
            By::Browser(browser) => format!("{}.{}", node.id, &browser.key[..12]),
            By::Link { .. } => return false,
            By::Program => format!("{}.programs", node.id),
            By::Website => format!("{}.website", node.id),
        };
        if let Some(known) = waiting.get_mut(&id) {
            known.asked = Instant::now();
            return false;
        }
        let there: Vec<_> = waiting.iter().filter(|(_, w)| w.node.id == node.id).map(|(id, w)| (w.asked, id.clone())).collect();
        if there.len() >= MAX_WAITING_THERE
            && let Some((asked, oldest)) = there.into_iter().min()
        {
            if asked.elapsed() < STILL_ASKS {
                return false;
            }
            waiting.remove(&oldest);
        }
        if waiting.len() >= MAX_WAITING {
            return false;
        }
        waiting.insert(id, Waiting { node, by, asked: Instant::now() });
        true
    }

    fn is_refused(&self, node: &Node, by: &By) -> bool {
        lock(&self.refused).iter().any(|no| no.at.elapsed() < ASKED_LATELY && no.is_for(node, by))
    }

    fn is_waiting(&self, node: &Node, by: &By) -> bool {
        lock(&self.waiting).values().any(|w| w.node.id == node.id && w.by == *by)
    }

    fn allow(&self, node: Node, by: By) -> Result<()> {
        self.save_grant(node, by, false)
    }

    fn save_grant(&self, node: Node, by: By, automatic: bool) -> Result<()> {
        let mut saved = lock(&self.saved);
        let mut next = saved.clone();
        if automatic && (next.damaged || node.id == HERE || next.excluded.contains_key(&node.id) || !matches!(by, By::Browser(_))) {
            bail!("Automatic access is disabled for this device.");
        }
        let at = next.devices.iter().position(|device| device.id == node.id).unwrap_or_else(|| {
            let (id, name, address) = (node.id.clone(), node.name.clone(), node.address);
            next.devices.push(Device {
                id,
                name,
                address,
                allowed_at: Utc::now(),
                last_seen: None,
                browsers: vec![],
                owner_browsers: vec![],
                automatic_only: automatic,
                approver: None,
                programs: false,
            });
            next.devices.len() - 1
        });
        let device = &mut next.devices[at];
        if !automatic {
            device.automatic_only = false;
        }
        match &by {
            By::Browser(browser) => {
                let entries = if automatic { &mut device.owner_browsers } else { &mut device.browsers };
                entries.push(browser.clone());
                let too_many = entries.len().saturating_sub(MAX_BROWSERS);
                entries.drain(..too_many);
            }
            By::Program => device.programs = true,
            By::Link { .. } | By::Website => {}
        }
        self.save(&next)?;
        *saved = next;
        lock(&self.waiting).retain(|_, w| w.node.id != node.id || w.by != by);
        lock(&self.refused).retain(|no| no.id != node.id);
        tracing::info!("allowed the device {}", node.id);
        Ok(())
    }

    pub(crate) fn allow_waiting(&self, id: &str) -> Result<()> {
        let _serial = lock(&self.decisions);
        let Some((node, by)) = lock(&self.waiting).get(id).map(|w| (w.node.clone(), w.by.clone())) else {
            bail!("That device is no longer waiting. Open NB Code there again.");
        };
        self.allow(node, by)
    }

    /// Lets everything else on a device in too, or no longer.
    fn set_programs(&self, id: &str, allowed: bool) -> Result<()> {
        self.change_programs(id, allowed, None)
    }

    fn change_programs(&self, id: &str, allowed: bool, remote: Option<&AllowedDevice>) -> Result<()> {
        let _serial = lock(&self.decisions);
        if id == HERE {
            bail!("Programs on this computer use the key in NB Code's folder.");
        }
        let mut saved = lock(&self.saved);
        let mut next = saved.clone();
        let target = next.devices.iter_mut().find(|device| device.id == id).context("That device is no longer in the list.")?;
        if let Some(client) = remote {
            anyhow::ensure!(target.own_browser(client), "Only a browser of this device that was let in itself can change Programs.");
        }
        target.programs = allowed;
        self.save(&next)?;
        *saved = next;
        drop(saved);
        if allowed {
            lock(&self.waiting).retain(|_, w| w.node.id != id || w.by != By::Program);
        }
        self.changes.send_replace(());
        Ok(())
    }

    /// Says no to one that asks, or removes a device. That takes effect at once, also when it can't be saved.
    fn remove(&self, id: &str) -> Result<()> {
        let _serial = lock(&self.decisions);
        {
            // In the same order as `ask`, or the two could wait for each other for ever.
            let (mut refused, mut waiting) = (lock(&self.refused), lock(&self.waiting));
            if let Some(Waiting { node, by, .. }) = waiting.remove(id) {
                refused.push(Refused { id: node.id, by, at: Instant::now() });
                return Ok(());
            }
        }
        let mut saved = lock(&self.saved);
        if let Some(device) = saved.devices.iter().find(|d| d.id == id && id != HERE) {
            let name = device.name.clone();
            saved.excluded.insert(id.into(), name);
        }
        saved.devices.retain(|device| device.id != id);
        let written = self.save(&saved);
        drop(saved);
        // Nobody has to be asked about this computer itself again.
        if id != HERE {
            lock(&self.refused).extend([By::Website, By::Program].map(|by| Refused { id: id.into(), by, at: Instant::now() }));
        }
        lock(&self.waiting).retain(|_, w| w.node.id != id);
        self.changes.send_replace(());
        written
    }

    fn new_code(&self, on_screen: bool) -> Result<String> {
        let mut codes = lock(&self.codes);
        codes.retain(|code| code.made.elapsed() < CODE_LIFE);
        if on_screen {
            if let Some(code) = codes.iter().find(|code| code.on_screen && code.made.elapsed() < CODE_RENEWED) {
                return Ok(code.text.clone());
            }
            codes.retain(|code| !code.on_screen);
        }
        let text = access_key::random()?[..32].to_string();
        codes.push(Code { text: text.clone(), made: Instant::now(), on_screen });
        Ok(text)
    }

    /// The code that lets in the browser that opens it. The same one for a while, because the screen asks again and again.
    pub fn code(&self) -> Result<String> {
        self.new_code(true)
    }

    /// The address that lets one browser on this computer in. What follows a `#` stays in the browser.
    pub fn link(&self) -> Result<String> {
        Ok(format!("{}/#allow={}", crate::app_view::internal_url(), self.new_code(false)?))
    }

    /// Whether to open NB Code in the owner's browser now. None when that happened too often lately.
    fn may_open(&self, now: Instant) -> Option<bool> {
        let mut opened = lock(&self.opened);
        opened.retain(|at| now.duration_since(*at) < OPENED_LATELY);
        // Two clicks are one wish.
        if opened.last().is_some_and(|last| now.duration_since(*last) < OPEN_AGAIN) {
            return Some(false);
        }
        if opened.len() >= MAX_OPENED {
            return None;
        }
        opened.push(now);
        Some(true)
    }

    /// A key for the browser that shows a code, if it is one of ours. The code then stops working.
    fn redeem(&self, code: &str, node: Node) -> Option<String> {
        {
            let mut codes = lock(&self.codes);
            codes.retain(|code| code.made.elapsed() < CODE_LIFE);
            let at = codes.iter().position(|known| is_same(code, &known.text))?;
            codes.remove(at);
        }
        let key = access_key::random().and_then(|key| self.allow(node, By::browser(&key)).map(|()| key));
        key.inspect_err(|e| tracing::error!("{e:#}")).ok()
    }

    /// What the owner knows the device at this address by.
    pub fn name_at(&self, address: IpAddr) -> Option<String> {
        lock(&self.saved).devices.iter().find(|device| device.address == address).map(|device| device.name.clone())
    }

    pub(crate) fn list(&self) -> Value {
        let mut waiting: Vec<_> = lock(&self.waiting)
            .iter()
            .filter(|(_, w)| w.asked.elapsed() < ASKED_LATELY)
            .map(|(id, w)| {
                json!({
                    "id": id, "name": w.node.name, "address": w.node.address, "is_here": w.node.id == HERE,
                    "is_program": w.by == By::Program, "number": w.by.number(),
                })
            })
            .collect();
        waiting.sort_by_key(|w| w["id"].to_string());
        let saved = lock(&self.saved);
        let devices = saved.devices.iter().map(|device| {
            json!({
                "id": device.id, "name": device.name, "address": device.address, "is_here": device.id == HERE,
                "last_seen": device.last_seen, "programs": device.programs, "approver":device.approver.is_some(),
                "trusted_by_owner":!device.owner_browsers.is_empty(), "excluded":saved.excluded.contains_key(&device.id),
            })
        });
        let excluded: Vec<_> = saved
            .excluded
            .iter()
            .filter(|(id, _)| !saved.devices.iter().any(|d| d.id == **id))
            .map(|(id, name)| json!({"id":id,"name":name}))
            .collect();
        json!({ "devices": devices.collect::<Vec<_>>(), "waiting": waiting, "excluded":excluded, "damaged":saved.damaged })
    }
}

/// Goes with each request of a browser or device that was let in, so its open connections end when it is removed.
#[derive(Clone)]
pub struct AllowedDevice {
    pub id: String,
    by: By,
    devices: Arc<Devices>,
    owner: Option<Node>,
}

impl AllowedDevice {
    pub(crate) fn owner_only(&self) -> bool {
        self.owner.is_some()
    }

    /// Whether this browser was let in itself, on a device that the owner didn't exclude.
    pub(crate) fn is_trusted_browser(&self) -> bool {
        let saved = lock(&self.devices.saved);
        !saved.damaged && !saved.excluded.contains_key(&self.id) && saved.devices.iter().any(|device| device.own_browser(self))
    }

    /// Whether only the owner's trust stands behind this browser, also while Programs lets it in.
    pub(crate) fn from_owner_trust(&self) -> bool {
        let saved = lock(&self.devices.saved);
        self.owner_only() || saved.devices.iter().any(|device| device.own_browser(self) && device.browser(&self.by).is_none())
    }

    pub async fn ended(&self) {
        if let Some(node) = &self.owner {
            let mut changes = self.devices.changes.subscribe();
            loop {
                if self.devices.pass_owner(node, self.by.clone()).is_none() || owner::check(node).await != owner::Identity::Owner {
                    return;
                }
                if let Ok(Err(_)) = tokio::time::timeout(Duration::from_secs(15), changes.changed()).await {
                    return;
                }
            }
        }
        let mut changes = self.devices.changes.subscribe();
        while lock(&self.devices.saved).devices.iter().any(|device| device.id == self.id && device.lets_in(&self.by)) {
            if changes.changed().await.is_err() {
                return;
            }
        }
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    let decisions = Router::new()
        .route("/api/devices", get(list_api))
        .route("/api/devices/recover-owner", post(recover_owner_api))
        .route("/api/devices/link", post(link_api))
        .route("/api/devices/approver-code", post(approvals::invitation))
        .route("/api/devices/{id}/approver", delete(approvals::revoke))
        .merge(approvals::routes())
        .route("/api/devices/{id}/allow", post(allow_api))
        .route("/api/devices/{id}/programs", put(programs_api))
        .route("/api/devices/{id}/owner", put(owner_api))
        .route("/api/devices/{id}", delete(remove_api))
        .route_layer(from_fn(people_only));
    // `access::guard` lets a browser without a key do these three.
    let asking = Router::new()
        .route("/api/key/ask", post(ask_api))
        .route("/api/key/redeem", post(redeem_api))
        .route("/api/key/open", post(open_api));
    decisions.merge(asking)
}

async fn people_only(ByAgent(by_agent): ByAgent, req: Request, next: Next) -> Response {
    if by_agent || req.extensions().get::<crate::access::Held>().is_some() {
        return fail(StatusCode::FORBIDDEN, "Only the person at this computer decides who gets in.");
    }
    next.run(req).await
}

fn changed(state: &AppState) {
    state.emit_ws_event("", "", json!({ "type": "devices_changed" }));
}

#[derive(Deserialize)]
struct AskReq {
    /// What it got when it asked before.
    key: Option<String>,
}

/// A browser without a key asks for one, and asks again until it has the answer. What it gets works after a yes.
async fn ask_api(
    State(state): State<Arc<AppState>>,
    Extension(node): Extension<Node>,
    verified: Option<Extension<VerifiedOwner>>,
    Json(req): Json<AskReq>,
) -> Response {
    if verified.is_some() && state.devices.owner_enabled(&node.id) {
        if let Some(key) = req.key.as_deref().filter(|k| !k.is_empty()) {
            let by = By::browser(key);
            if state.devices.pass(&node, by.clone()).is_some() || state.devices.pass_owner(&node, by).is_some() {
                return Json(json!({"state":"allowed"})).into_response();
            }
        }
        if state.devices.pass(&node, By::Program).is_none() {
            let result = access_key::random().and_then(|key| state.devices.save_grant(node.clone(), By::browser(&key), true).map(|_| key));
            return match result {
                Ok(key) => {
                    changed(&state);
                    Json(json!({"state":"allowed","key":key})).into_response()
                }
                Err(e) => fail(StatusCode::FORBIDDEN, e),
            };
        }
    }
    // Programs may already use this node. Give its WebView a unique identity
    // rather than treating every fresh browser as the same empty key. This
    // does not register the browser or grant approval rights.
    if req.key.as_deref().is_none_or(str::is_empty) && state.devices.pass(&node, By::Program).is_some() {
        return match access_key::random() {
            Ok(key) => Json(json!({"state":"allowed","key":key})).into_response(),
            Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
        };
    }
    let known = req.key.map(|key| (By::browser(&key), key));
    if let Some((by, _)) = &known
        && state.devices.pass(&node, by.clone()).is_some()
    {
        return Json(json!({ "state": "allowed" })).into_response();
    }
    // Keep the original key while ownership is unavailable. No new grant or pairing.
    if let Some((by, _)) = &known
        && state.devices.known_owner_browser(&node, by)
    {
        return fail(StatusCode::SERVICE_UNAVAILABLE, "Could not confirm device ownership. Retrying Tailscale…");
    }
    let known = known.filter(|(by, _)| state.devices.is_waiting(&node, by) || state.devices.is_refused(&node, by));
    let (by, key) = match known.map_or_else(|| access_key::random().map(|key| (By::browser(&key), key)), Ok) {
        Ok(asks) => asks,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    if state.devices.ask(node.clone(), by.clone()) {
        changed(&state);
    }
    let is_waiting = state.devices.is_waiting(&node, &by);
    Json(json!({
        "state": if is_waiting { "waiting" } else { "refused" },
        "key": key, "number": by.number(), "name": node.name, "is_here": node.id == HERE,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct RedeemReq {
    code: String,
}

async fn redeem_api(State(state): State<Arc<AppState>>, Extension(node): Extension<Node>, Json(req): Json<RedeemReq>) -> Response {
    let Some(key) = state.devices.redeem(&req.code, node) else {
        return fail(StatusCode::FORBIDDEN, "This link was used already, or it is too old.");
    };
    changed(&state);
    Json(json!({ "key": key })).into_response()
}

/// Opens NB Code in the owner's own browser. Whoever asks for it learns nothing, also not from an error, which could name
/// the address with the code. So nobody needs a key for this.
async fn open_api(State(state): State<Arc<AppState>>) -> Response {
    match state.devices.may_open(Instant::now()) {
        Some(true) => {}
        Some(false) => return Json(json!({ "ok": true })).into_response(),
        None => {
            return fail(
                StatusCode::TOO_MANY_REQUESTS,
                "NB Code was opened in your browser several times just now. Look for it there, or run `nb open` in a terminal on that computer.",
            );
        }
    }
    let opening = async { crate::opener::open_web(&state.devices.link()?.parse()?).await };
    match tokio::time::timeout(Duration::from_secs(5), opening).await {
        Ok(Err(_)) => fail(
            StatusCode::BAD_GATEWAY,
            "No browser opened there. Run `nb open` in a terminal on that computer and open the address it shows.",
        ),
        // Where the opener is the browser itself, it goes on until someone closes it.
        _ => Json(json!({ "ok": true })).into_response(),
    }
}

/// For `nb open`, which shows the address where no browser can be opened. The one for a phone is there once it is shared.
async fn link_api(State(state): State<Arc<AppState>>) -> Response {
    let links = async {
        let phone = match crate::phone::shared_address().await {
            Some(address) => Some(format!("{address}/#allow={}", state.devices.new_code(false)?)),
            None => None,
        };
        anyhow::Ok(json!({ "address": state.devices.link()?, "phone": phone }))
    };
    match links.await {
        Ok(links) => Json(links).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn list_api(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.devices.list())
}

fn answer(state: &AppState, done: Result<()>) -> Response {
    // The question closes in the other windows, also after one of them answered it in the meantime.
    changed(state);
    match done {
        Ok(()) => Json(state.devices.list()).into_response(),
        Err(e) => fail(StatusCode::CONFLICT, e),
    }
}

async fn allow_api(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>) -> Response {
    answer(&state, state.devices.allow_waiting(&id))
}

#[derive(Deserialize)]
struct ProgramsReq {
    allowed: bool,
}

async fn recover_owner_api(State(state): State<Arc<AppState>>) -> Response {
    answer(&state, state.devices.recover_owner_trust())
}

async fn owner_api(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>, Json(req): Json<ProgramsReq>) -> Response {
    let changed = state.devices.owner_setting(&id, req.allowed);
    let forgotten = if !req.allowed && changed.is_ok() { state.alerts.forget_owner_access(&id) } else { Ok(()) };
    answer(&state, changed.and(forgotten))
}

async fn programs_api(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>, Json(req): Json<ProgramsReq>) -> Response {
    answer(&state, state.devices.set_programs(&id, req.allowed))
}

async fn remove_api(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>) -> Response {
    // Both, also when one can't be saved.
    let (removed, forgotten) = (state.devices.remove(&id), state.alerts.forget_node(&id));
    answer(&state, removed.and(forgotten))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str) -> Node {
        Node { id: id.into(), name: format!("{id}'s phone"), address: "100.64.0.9".parse().unwrap() }
    }

    fn browser(name: &str) -> By {
        By::browser(&digest(name))
    }

    #[tokio::test]
    async fn owner_access_is_distinct_from_granted_access_and_removal_persists() {
        let folder = std::env::temp_dir();
        let file = folder.join(nb_core::new_id("devices-test"));
        let d = Arc::new(Devices::open(file.clone()));
        let client = node("owned");
        let browser = browser("new-webview");
        d.save_grant(client.clone(), browser.clone(), true).unwrap();
        assert!(d.pass(&client, browser.clone()).is_none());
        assert!(d.pass(&client, By::Program).is_none());
        assert!(d.pass(&client, By::Website).is_none());
        assert!(d.pass_owner(&client, By::Program).is_none());
        let session = d.pass_owner(&client, browser.clone()).unwrap();
        assert!(session.owner_only());
        assert!(d.list()["devices"][0]["last_seen"].is_string());
        assert_eq!(d.list()["devices"][0]["trusted_by_owner"], true);
        d.owner_setting("owned", false).unwrap();
        assert!(d.pass_owner(&client, browser.clone()).is_none());
        assert!(d.save_grant(client.clone(), browser.clone(), true).is_err());
        d.owner_setting("owned", true).unwrap();
        d.save_grant(client.clone(), browser.clone(), true).unwrap();
        d.remove("owned").unwrap();
        let restored = Arc::new(Devices::open(file.clone()));
        std::fs::remove_file(file).unwrap();
        assert!(!restored.owner_enabled("owned"));
        assert!(restored.pass_owner(&client, browser.clone()).is_none());
        assert!(restored.save_grant(client, browser, true).is_err());
    }

    #[test]
    fn damaged_exclusions_cannot_be_reset_by_a_normal_save() {
        let file = std::env::temp_dir().join(nb_core::new_id("damaged-devices-test"));
        std::fs::write(&file, b"{").unwrap();
        let devices = Devices::open(file.clone());
        assert!(!devices.owner_enabled("other"));
        devices.allow(node("one"), browser("explicit")).unwrap();
        let reopened = Devices::open(file.clone());
        assert!(!reopened.owner_enabled("other"));
        assert_eq!(reopened.list()["damaged"], true);
        reopened.owner_setting("one", false).unwrap();
        reopened.recover_owner_trust().unwrap();
        let restored = Devices::open(file.clone());
        assert!(restored.owner_enabled("other"));
        assert!(!restored.owner_enabled("one"));
        assert!(restored.recover_owner_trust().is_err());
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn nobody_can_fill_the_owners_browser_with_tabs() {
        let (devices, start) = (Devices::default(), Instant::now());
        let at = |seconds| devices.may_open(start + Duration::from_secs(seconds));
        assert_eq!((at(0), at(1)), (Some(true), Some(false)), "two clicks open it once");
        assert_eq!([at(10), at(20), at(30), at(40)], [Some(true); 4]);
        assert_eq!([at(50), at(500)], [None; 2]);
        assert_eq!(at(605), Some(true), "and later it opens again");
    }

    #[tokio::test]
    async fn a_browser_is_let_in_by_answer_or_code_and_its_device_can_be_removed() {
        let devices = Arc::new(Devices::default());
        let (safari, chrome) = (browser("safari"), browser("chrome"));
        assert!(devices.pass(&node("a"), safari.clone()).is_none());
        assert!(devices.ask(node("a"), safari.clone()) && !devices.ask(node("a"), safari.clone()), "it is told once");
        assert!(devices.is_waiting(&node("a"), &safari) && !devices.is_waiting(&node("b"), &safari));
        let asked = devices.list()["waiting"][0].clone();
        assert_eq!(asked["number"].as_str(), safari.number().as_deref());
        assert!(devices.allow_waiting("a").is_err(), "nobody asked for the whole device");
        devices.allow_waiting(asked["id"].as_str().unwrap()).unwrap();
        let open = devices.pass(&node("a"), safari.clone()).unwrap();
        assert!(devices.pass(&node("a"), chrome.clone()).is_none(), "another browser on the same phone");
        assert!(devices.pass(&node("a"), By::Program).is_none(), "another app on it");
        assert!(devices.pass(&node("b"), safari.clone()).is_none(), "the same key on another device");

        let code = devices.code().unwrap();
        assert_eq!(code, devices.code().unwrap());
        assert!(devices.redeem("", node("b")).is_none() && devices.redeem(&"0".repeat(32), node("b")).is_none());
        let key = devices.redeem(&code, node("b")).unwrap();
        assert!(devices.pass(&node("b"), By::browser(&key)).is_some());
        assert!(devices.redeem(&code, node("c")).is_none(), "a code works once");
        assert_ne!(code, devices.code().unwrap());

        let ending = tokio::spawn(async move { open.ended().await });
        tokio::task::yield_now().await;
        assert!(!ending.is_finished());
        devices.remove("a").unwrap();
        tokio::time::timeout(Duration::from_secs(5), ending).await.unwrap().unwrap();
        assert!(devices.pass(&node("a"), safari.clone()).is_none() && devices.pass(&node("b"), By::browser(&key)).is_some());

        // It isn't asked about again for a while, and a code still lets it in.
        assert!(!devices.ask(node("a"), safari) && !devices.ask(node("a"), chrome) && devices.list()["waiting"] == json!([]));
        assert!(devices.redeem(&devices.code().unwrap(), node("a")).is_some());
    }

    #[tokio::test]
    async fn programs_are_let_in_apart_from_browsers() {
        let devices = Arc::new(Devices::default());
        assert!(devices.ask(node("a"), By::Program));
        assert_eq!(devices.list()["waiting"][0]["is_program"], true);
        devices.allow_waiting("a.programs").unwrap();
        assert!(devices.pass(&node("a"), browser("any")).is_some(), "a browser is a program too");
        let open = devices.pass(&node("a"), By::Program).unwrap();
        devices.set_programs("a", false).unwrap();
        tokio::time::timeout(Duration::from_secs(5), open.ended()).await.unwrap();
        assert!(devices.pass(&node("a"), By::Program).is_none());
        assert!(devices.pass(&node("a"), By::Website).is_some(), "the device itself is still allowed");
        // A no to its programs says nothing about its browsers.
        assert!(devices.ask(node("a"), By::Program));
        devices.set_programs("a", true).unwrap();
        assert_eq!(devices.list()["waiting"], json!([]), "that was the answer");
        devices.set_programs("a", false).unwrap();
        assert!(devices.ask(node("a"), By::Program));
        devices.remove("a.programs").unwrap();
        assert!(!devices.ask(node("a"), By::Program) && devices.ask(node("a"), browser("safari")));
        assert!(devices.pass(&node("a"), By::Website).is_some());
        assert!(devices.set_programs(HERE, true).is_err());
    }

    #[test]
    fn the_address_of_a_file_opens_that_file_and_nothing_else() {
        let devices = Arc::new(Devices::default());
        let key = devices.redeem(&devices.code().unwrap(), node("a")).unwrap();
        let tag = access_key::address_tag(&access_key::for_links(&key), "/api/fs/raw?path=a.png");
        let link = |address: &str| By::Link { address: address.into(), tag: tag.clone() };
        assert!(devices.pass(&node("a"), link("/api/fs/raw?path=a.png")).is_some());
        assert!(devices.pass(&node("a"), link("/api/fs/raw?path=b.png")).is_none(), "another file");
        assert!(devices.pass(&node("b"), link("/api/fs/raw?path=a.png")).is_none(), "another device");
        assert!(devices.pass(&node("a"), By::browser(&tag)).is_none(), "it was taken for a key");
        assert!(!devices.ask(node("b"), link("/api/fs/raw?path=a.png")), "a picture can't ask");
    }

    #[test]
    fn one_device_cannot_crowd_out_the_others() {
        let devices = Devices::default();
        assert!(devices.ask(node("quiet"), browser("safari")));
        for n in 0..50 {
            devices.ask(node("loud"), browser(&n.to_string()));
        }
        let waiting = |name: &str| devices.list()["waiting"].as_array().unwrap().iter().filter(|w| w["name"] == name).count();
        assert_eq!((waiting("quiet's phone"), waiting("loud's phone")), (1, MAX_WAITING_THERE));
        let first = devices.list()["waiting"].to_string();
        assert!(["0", "1", "2"].iter().all(|n| first.contains(&browser(n).number().unwrap())), "those that still ask stay");
        for n in 0..50 {
            devices.ask(node(&n.to_string()), By::Program);
        }
        assert_eq!(devices.list()["waiting"].as_array().unwrap().len(), MAX_WAITING);
    }

    #[test]
    fn a_container_that_asks_again_and_again_takes_nobodys_place() {
        let devices = Arc::new(Devices::default());
        let (here, real) = (Node::here(), browser("the owner's second browser"));
        devices.ask(here.clone(), real.clone());
        let number = real.number().unwrap();
        for n in 0..30 {
            devices.ask(here.clone(), browser(&format!("container {n}")));
            devices.ask(here.clone(), real.clone());
            assert!(devices.is_waiting(&here, &real), "round {n}");
        }
        // The owner says no to what they don't know. That is not a no to their own browser.
        for asked in devices.list()["waiting"].as_array().unwrap() {
            assert_eq!(asked["is_here"], true);
            if asked["number"] != number.as_str() {
                devices.remove(asked["id"].as_str().unwrap()).unwrap();
            }
        }
        assert!(devices.is_refused(&here, &browser("container 0")) && !devices.ask(here.clone(), browser("container 0")));
        let mine = devices.list()["waiting"][0].clone();
        assert_eq!(mine["number"], number.as_str());
        devices.allow_waiting(mine["id"].as_str().unwrap()).unwrap();
        assert!(devices.pass(&here, real).is_some() && devices.pass(&here, browser("container 1")).is_none());

        // One that stopped asking makes room.
        for waiting in lock(&devices.waiting).values_mut() {
            waiting.asked = Instant::now().checked_sub(STILL_ASKS).unwrap();
        }
        for n in 0..MAX_WAITING_THERE {
            assert!(devices.ask(here.clone(), browser(&format!("later {n}"))));
        }
    }

    /// Each of them needs the list of those that wait and the list of those that got a no.
    #[test]
    fn a_no_while_many_ask_stops_nothing() {
        let devices = Arc::new(Devices::default());
        let (done, all_done) = std::sync::mpsc::channel();
        for thread in 0..6 {
            let (devices, done) = (devices.clone(), done.clone());
            std::thread::spawn(move || {
                for n in 0..3000 {
                    if thread % 2 == 0 {
                        devices.ask(Node::here(), browser(&format!("{thread} {n}")));
                        devices.ask(node("a"), By::Program);
                    } else {
                        for asked in devices.list()["waiting"].as_array().unwrap() {
                            devices.remove(asked["id"].as_str().unwrap()).unwrap();
                        }
                        // As if ten minutes had passed.
                        lock(&devices.refused).clear();
                    }
                }
                done.send(()).unwrap();
            });
        }
        for _ in 0..6 {
            all_done.recv_timeout(Duration::from_secs(60)).expect("they wait for each other");
        }
    }

    #[test]
    fn a_container_that_came_first_can_be_sent_away() {
        let (devices, here, real) = (Devices::default(), Node::here(), browser("the owner's second browser"));
        for n in 0..MAX_WAITING_THERE {
            assert!(devices.ask(here.clone(), browser(&format!("container {n}"))));
        }
        assert!(!devices.ask(here.clone(), real.clone()) && !devices.is_waiting(&here, &real), "all places are taken");
        assert!(!devices.is_refused(&here, &real), "nobody said no to it");
        let theirs = devices.list()["waiting"][0]["id"].as_str().unwrap().to_string();
        devices.remove(&theirs).unwrap();
        assert!(devices.ask(here.clone(), real.clone()) && devices.is_waiting(&here, &real));
    }

    #[test]
    fn a_damaged_list_lets_nobody_in() {
        let folder = std::env::temp_dir().join(nb_core::new_id("devices"));
        let file = folder.join("devices.json");
        let devices = Arc::new(Devices::open(file.clone()));
        let key = devices.redeem(&devices.code().unwrap(), node("a")).unwrap();
        let again = || Arc::new(Devices::open(file.clone())).pass(&node("a"), By::browser(&key)).is_some();
        let list = std::fs::read_to_string(&file).unwrap();
        assert!(again() && !list.contains(&key[..32]) && !list.contains(&key[32..]), "the list has a key in it");
        std::fs::write(&file, "{").unwrap();
        assert!(!again());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_browsers_that_are_used_stay() {
        let devices = Arc::new(Devices::default());
        let first = devices.redeem(&devices.code().unwrap(), Node::here()).unwrap();
        devices.redeem(&devices.code().unwrap(), Node::here()).unwrap();
        assert!(devices.pass(&Node::here(), By::browser(&first)).is_some(), "it was used last now");
        for _ in 2..=MAX_BROWSERS {
            devices.redeem(&devices.code().unwrap(), Node::here()).unwrap();
        }
        assert!(devices.pass(&Node::here(), By::browser(&first)).is_some());
        assert_eq!(lock(&devices.saved).devices[0].browsers.len(), MAX_BROWSERS);
    }
}
