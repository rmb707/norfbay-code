//! A Claude Code that has answered stays while a command it left running goes on, such as a build. When that ends,
//! Claude goes on by itself, and NB Code opens a new reply for it. A message sent before that reaches the same process.

use crate::cli_bridges::text_of;
use crate::cli_process::CliProcess;
use crate::outside_commands::StepsAtWork;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{Notify, broadcast, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until};

/// Something an agent left running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackgroundTask {
    pub id: String,
    pub what: String,
    pub started_at_ms: i64,
    /// A helper of the agent, not a command.
    #[serde(skip)]
    pub(crate) helper: bool,
}

impl BackgroundTask {
    /// Reads the list Claude Code prints each time it changes.
    pub(crate) fn listed(event: &Value) -> Vec<Self> {
        let one = |task: &Value| {
            let kind = text_of(task, "task_type");
            Self {
                id: text_of(task, "task_id").into(),
                what: nb_core::clip(&nb_core::redact_text(text_of(task, "description")), 200),
                started_at_ms: task["start_time"].as_i64().unwrap_or_else(|| chrono::Utc::now().timestamp_millis()),
                helper: kind.contains("agent") || kind.contains("workflow"),
            }
        };
        event["tasks"].as_array().into_iter().flatten().map(one).collect()
    }
}

/// What happened to an agent between two replies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundNews {
    /// Something ended, or everything did.
    Changed,
    /// The agent goes on by itself and needs a reply to do it in. `ended` says what has finished since the last one.
    GoesOn { ended: Vec<String> },
}

/// The thread, and what is new there.
static NEWS: LazyLock<broadcast::Sender<(String, BackgroundNews)>> = LazyLock::new(|| broadcast::channel(2048).0);

/// Maximum idle kept Claude CLI processes kept warm simultaneously.
const MAX_KEPT: usize = 8;

static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

pub fn background_news() -> broadcast::Receiver<(String, BackgroundNews)> {
    NEWS.subscribe()
}

pub(crate) fn announce(chat: String, news: BackgroundNews) {
    let _ = NEWS.send((chat, news));
}

/// How long to wait for Claude to go on after the last task has ended. It does so within a second.
const GOES_ON_WITHIN: Duration = Duration::from_secs(8);

/// How long nothing may be heard of a task. Claude Code itself ends a command after two hours at most.
pub(crate) const LONGEST_QUIET: Duration = Duration::from_secs(3 * 60 * 60);

/// How long a Claude that goes on waits for its reply.
const REPLY_WITHIN: Duration = Duration::from_secs(60);

pub(crate) struct Kept {
    pub cli: CliProcess,
    pub tasks: Vec<BackgroundTask>,
    /// With what it began to go on. The rest follows when somebody reads it.
    pub began: Option<Value>,
    /// Tasks that ended while this process was held outside `idle` (such as during `/compact`).
    pub ended: Vec<String>,
    /// Its commands that bring in files of others now.
    pub coming: StepsAtWork,
}

/// Lets go of the commands that have ended with this event. One that takes long goes on in the background, under a name of its own.
pub(crate) fn heed_ended(event: &Value, coming: &mut StepsAtWork) {
    if coming.is_empty() {
        return;
    }
    if event["subtype"] == "background_tasks_changed" {
        let left = BackgroundTask::listed(event);
        coming.retain(|step, _| step.strip_prefix(IN_BACKGROUND).is_none_or(|id| left.iter().any(|task| task.id == id)));
    }
    let results = event["message"]["content"].as_array().into_iter().flatten().filter(|block| block["type"] == "tool_result");
    for result in results {
        if let Some(files) = coming.remove(text_of(result, "tool_use_id"))
            && let Some(id) = event["tool_use_result"]["backgroundTaskId"].as_str()
        {
            coming.insert(format!("{IN_BACKGROUND}{id}"), files);
        }
    }
}

const IN_BACKGROUND: &str = "background ";

struct Waiting {
    generation: u64,
    kept_at: Instant,
    /// What it was started with. A reply that needs something else gets a new process.
    setup: String,
    tasks: Vec<BackgroundTask>,
    /// One of its tasks has ended, so it goes on by itself in a moment, or has begun to.
    goes_on: bool,
    wanted: oneshot::Sender<()>,
    claude: JoinHandle<Option<Kept>>,
}

enum Entry {
    Idle(Waiting),
    /// Currently running `/compact` on the same kept process; background tasks stay visible and
    /// concurrent `take` callers wait on `done` rather than starting a second process on the session.
    Compacting {
        tasks: Vec<BackgroundTask>,
        done: Arc<Notify>,
    },
}

impl Entry {
    fn is(&self, generation: u64) -> bool {
        matches!(self, Self::Idle(waiting) if waiting.generation == generation)
    }

    fn has_nothing_to_do(&self) -> Option<&Waiting> {
        match self {
            Self::Idle(waiting) if waiting.tasks.is_empty() && !waiting.goes_on => Some(waiting),
            _ => None,
        }
    }
}

/// The waiting processes by the thread they serve in NB Code.
static WAITING: LazyLock<Mutex<HashMap<String, Entry>>> = LazyLock::new(Mutex::default);

fn waiting() -> MutexGuard<'static, HashMap<String, Entry>> {
    WAITING.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn keep(kept: Kept, chat: String, setup: String) {
    let mut evicted = Vec::new();
    {
        let mut waiting = waiting();
        let generation = NEXT_GEN.fetch_add(1, Ordering::Relaxed);
        let (wanted, wait) = oneshot::channel();
        let tasks = kept.tasks.clone();
        let goes_on = kept.began.is_some() || !kept.ended.is_empty();
        let claude = tokio::spawn(idle(kept, chat.clone(), generation, wait));
        let entry = Waiting { generation, kept_at: Instant::now(), setup, tasks, goes_on, wanted, claude };
        if let Some(Entry::Idle(old)) = waiting.insert(chat, Entry::Idle(entry)) {
            evicted.push(old);
        }
        // Evict oldest task-free idle processes first if we exceed MAX_KEPT so RAM stays bounded.
        while waiting.len() > MAX_KEPT {
            let victim = waiting
                .iter()
                .filter_map(|(k, e)| Some((k, e.has_nothing_to_do()?)))
                .min_by_key(|(_, w)| w.kept_at)
                .map(|(k, _)| k.clone());
            let Some(k) = victim else { break };
            if let Some(Entry::Idle(old)) = waiting.remove(&k) {
                evicted.push(old);
            }
        }
    }
    for old in evicted {
        drop(old.wanted);
    }
}

/// Evicts idle kept Claude processes with no running background tasks under memory pressure.
pub(crate) async fn evict_idle(aggressive: bool) -> usize {
    let min_age = if aggressive { Duration::from_secs(5) } else { Duration::from_secs(60) };
    let now = Instant::now();
    let victims: Vec<(String, Waiting)> = {
        let mut waiting = waiting();
        let keys: Vec<String> = waiting
            .iter()
            .filter(|(_, e)| e.has_nothing_to_do().is_some_and(|w| now.saturating_duration_since(w.kept_at) >= min_age))
            .map(|(k, _)| k.clone())
            .collect();
        let idle = |entry| match entry {
            Entry::Idle(waiting) => Some(waiting),
            Entry::Compacting { .. } => None,
        };
        keys.into_iter().filter_map(|k| waiting.remove(&k).and_then(idle).map(|w| (k, w))).collect()
    };
    let count = victims.len();
    for (chat, Waiting { wanted, claude, .. }) in victims {
        drop(wanted);
        let _ = claude.await;
        let _ = NEWS.send((chat, BackgroundNews::Changed));
    }
    count
}

/// Returns the process once a reply wants it.
async fn idle(mut kept: Kept, chat: String, generation: u64, mut wanted: oneshot::Receiver<()>) -> Option<Kept> {
    let news = |news| NEWS.send((chat.clone(), news)).ok();
    let mut ended = std::mem::take(&mut kept.ended);
    let mut until = if kept.began.is_some() {
        Instant::now() + REPLY_WITHIN
    } else if kept.tasks.is_empty() {
        Instant::now() + GOES_ON_WITHIN
    } else {
        Instant::now() + LONGEST_QUIET
    };
    loop {
        tokio::select! {
            asked = &mut wanted => return asked.is_ok().then_some(kept),
            // What it prints once it goes on waits in the pipe for the reply.
            event = kept.cli.next(), if kept.began.is_none() => {
                let Ok(Some(event)) = event else { break };
                until = Instant::now() + LONGEST_QUIET;
                heed_ended(&event, &mut kept.coming);
                if event["type"] == "control_request" {
                    turn_down(&kept.cli, &event);
                } else if event["subtype"] == "background_tasks_changed" {
                    let left = BackgroundTask::listed(&event);
                    let over = kept.tasks.iter().filter(|task| !left.iter().any(|other| other.id == task.id));
                    ended.extend(over.map(|task| task.what.clone()));
                    kept.tasks = left;
                    if let Some(Entry::Idle(waiting)) = waiting().get_mut(&chat).filter(|entry| entry.is(generation)) {
                        waiting.tasks.clone_from(&kept.tasks);
                        waiting.goes_on = !ended.is_empty();
                    }
                    news(BackgroundNews::Changed);
                } else if goes_on(&event) {
                    kept.began = Some(event);
                    until = Instant::now() + REPLY_WITHIN;
                    if let Some(Entry::Idle(waiting)) = waiting().get_mut(&chat).filter(|entry| entry.is(generation)) {
                        waiting.goes_on = true;
                    }
                    news(BackgroundNews::GoesOn { ended: std::mem::take(&mut ended) });
                }
                if kept.tasks.is_empty() && kept.began.is_none() {
                    until = Instant::now() + GOES_ON_WITHIN;
                }
            }
            () = sleep_until(until) => break,
        }
    }
    // Remove only if our generation is still the live entry; otherwise a reply took or replaced it.
    let removed_self = {
        let mut map = waiting();
        if map.get(&chat).is_some_and(|entry| entry.is(generation)) {
            map.remove(&chat);
            true
        } else {
            false
        }
    };
    if !removed_self {
        return wanted.await.ok().map(|()| kept);
    }
    news(BackgroundNews::Changed);
    if kept.tasks.is_empty() {
        kept.cli.stop().await;
    }
    None
}

/// Whether Claude itself began to work, not one of its helpers.
fn goes_on(event: &Value) -> bool {
    match text_of(event, "type") {
        "system" => event["subtype"] == "session_state_changed" && event["state"] == "running",
        "stream_event" | "assistant" => event["parent_tool_use_id"].is_null(),
        _ => false,
    }
}

/// Something asks for permission, and there is no reply in which the user could answer.
pub(crate) fn turn_down(cli: &CliProcess, event: &Value) {
    let answer = json!({ "behavior": "deny", "message": "Nobody can answer now. Ask again in your next reply." });
    let reply = json!({ "subtype": "success", "request_id": event["request_id"], "response": answer });
    cli.send(format!("{}\n", json!({ "type": "control_response", "response": reply })));
}

/// The process that waits for this thread's next message.
pub(crate) enum Taken {
    None,
    Kept(Box<Kept>),
    /// It didn't fit. It was ended with what it ran, because two must not write to the same session.
    Ended(Vec<BackgroundTask>),
}

pub(crate) async fn take(chat: &str, setup: &str) -> Taken {
    loop {
        let wait = {
            let map = waiting();
            match map.get(chat) {
                None => return Taken::None,
                Some(Entry::Compacting { done, .. }) => Some(done.clone().notified_owned()),
                Some(Entry::Idle(_)) => None,
            }
        };
        if let Some(notified) = wait {
            notified.await;
            continue;
        }
        let fits = match waiting().get(chat) {
            None => return Taken::None,
            Some(Entry::Compacting { .. }) => continue,
            Some(Entry::Idle(waiting)) => waiting.setup == setup,
        };
        if !fits {
            let tasks = left_running(chat);
            end(chat).await;
            return Taken::Ended(tasks);
        }
        let found = {
            let mut map = waiting();
            match map.get(chat) {
                Some(Entry::Idle(_)) => match map.remove(chat) {
                    Some(Entry::Idle(found)) => found,
                    _ => return Taken::None,
                },
                Some(Entry::Compacting { .. }) => continue,
                None => return Taken::None,
            }
        };
        if found.wanted.send(()).is_err() {
            return Taken::None;
        }
        return match found.claude.await {
            Ok(Some(kept)) if kept.cli.is_listening() => Taken::Kept(Box::new(kept)),
            _ => Taken::None,
        };
    }
}

/// Holds a kept Claude process during `/compact` so background tasks stay visible and an abort
/// (Stop) cleans up the entry cleanly, while a normal completion returns it via `put_back`.
pub(crate) struct CompactingKept {
    chat: String,
    setup: String,
    kept: Option<Kept>,
    done: Option<Arc<Notify>>,
}

impl CompactingKept {
    pub(crate) fn kept_mut(&mut self) -> &mut Kept {
        self.kept.as_mut().expect("kept present until put_back or drop")
    }

    pub(crate) fn update_tasks(&mut self, tasks: Vec<BackgroundTask>) {
        if let Some(kept) = self.kept.as_mut() {
            kept.tasks.clone_from(&tasks);
        }
        if let Some(Entry::Compacting { tasks: shown, .. }) = waiting().get_mut(&self.chat) {
            *shown = tasks;
        }
        announce(self.chat.clone(), BackgroundNews::Changed);
    }

    /// Returns the process to `WAITING` with its background tasks intact. Updates the setup suffix
    /// only if Claude Code moved the session id during `/compact`.
    pub(crate) fn put_back(mut self, old_session: &str, new_session: Option<&str>) {
        let Some(kept) = self.kept.take() else { return };
        let done = self.done.take();
        let setup = match new_session.filter(|s| !s.is_empty() && *s != old_session) {
            Some(new) => match self.setup.strip_suffix(&format!(" {old_session}")) {
                Some(prefix) => format!("{prefix} {new}"),
                None => self.setup.clone(),
            },
            None => self.setup.clone(),
        };
        if kept.cli.is_listening() {
            keep(kept, self.chat.clone(), setup);
        } else {
            let mut map = waiting();
            if matches!(map.get(&self.chat), Some(Entry::Compacting { .. })) {
                map.remove(&self.chat);
            }
            drop(map);
            announce(self.chat.clone(), BackgroundNews::Changed);
        }
        if let Some(done) = done {
            done.notify_waiters();
        }
    }

    /// Returns the process to `WAITING` with `began = Some(event)` and announces `GoesOn` so an
    /// autonomous reply that started before `/compact` was read streams into the chat intact.
    pub(crate) fn put_back_going_on(mut self, event: Value) {
        let Some(mut kept) = self.kept.take() else { return };
        let done = self.done.take();
        let ended = std::mem::take(&mut kept.ended);
        kept.began = Some(event);
        if kept.cli.is_listening() {
            keep(kept, self.chat.clone(), self.setup.clone());
            if let Some(done) = done {
                done.notify_waiters();
            }
            announce(self.chat.clone(), BackgroundNews::GoesOn { ended });
        } else {
            let mut map = waiting();
            if matches!(map.get(&self.chat), Some(Entry::Compacting { .. })) {
                map.remove(&self.chat);
            }
            drop(map);
            if let Some(done) = done {
                done.notify_waiters();
            }
            announce(self.chat.clone(), BackgroundNews::Changed);
        }
    }
}

impl Drop for CompactingKept {
    fn drop(&mut self) {
        if self.kept.take().is_some() {
            let mut map = waiting();
            if matches!(map.get(&self.chat), Some(Entry::Compacting { .. })) {
                map.remove(&self.chat);
            }
            drop(map);
            if let Some(done) = self.done.take() {
                done.notify_waiters();
            }
            announce(self.chat.clone(), BackgroundNews::Changed);
        } else if let Some(done) = self.done.take() {
            done.notify_waiters();
        }
    }
}

/// Result of asking to borrow a kept Claude process for `/compact`. Never kills the process.
pub(crate) enum CompactTake {
    /// No kept process exists for this thread.
    None,
    /// Borrowed safely; caller must return it with `put_back` when finished.
    Taken(Box<CompactingKept>),
    /// A kept process exists, but compacting it now is unsafe; everything was left intact.
    Unsafe(&'static str),
}

pub(crate) async fn take_for_compact(chat: &str, session: &str) -> CompactTake {
    let done = Arc::new(Notify::new());
    let found = {
        let mut map = waiting();
        match map.get(chat) {
            None => return CompactTake::None,
            Some(Entry::Compacting { .. }) => return CompactTake::Unsafe("the agent is already compacting"),
            Some(Entry::Idle(w)) if !w.setup.ends_with(&format!(" {session}")) => {
                return CompactTake::Unsafe("the running process belongs to another session");
            }
            Some(Entry::Idle(w)) => {
                let tasks = w.tasks.clone();
                match map.insert(chat.into(), Entry::Compacting { tasks, done: done.clone() }) {
                    Some(Entry::Idle(found)) => found,
                    _ => return CompactTake::None,
                }
            }
        }
    };
    if found.wanted.send(()).is_err() {
        let mut map = waiting();
        if matches!(map.get(chat), Some(Entry::Compacting { .. })) {
            map.remove(chat);
        }
        drop(map);
        done.notify_waiters();
        announce(chat.into(), BackgroundNews::Changed);
        return CompactTake::None;
    }
    match found.claude.await {
        Ok(Some(kept)) if kept.cli.is_listening() => {
            if kept.began.is_some() {
                // Background work just finished and Claude already started continuing: put it right back.
                keep(kept, chat.into(), found.setup);
                done.notify_waiters();
                return CompactTake::Unsafe("the background command just ended and the agent is continuing");
            }
            CompactTake::Taken(Box::new(CompactingKept { chat: chat.into(), setup: found.setup, kept: Some(kept), done: Some(done) }))
        }
        _ => {
            let mut map = waiting();
            if matches!(map.get(chat), Some(Entry::Compacting { .. })) {
                map.remove(chat);
            }
            drop(map);
            done.notify_waiters();
            announce(chat.into(), BackgroundNews::Changed);
            CompactTake::None
        }
    }
}

/// What the agent of this thread left running after its reply.
pub fn left_running(chat: &str) -> Vec<BackgroundTask> {
    match waiting().get(chat) {
        Some(Entry::Idle(waiting)) => waiting.tasks.clone(),
        Some(Entry::Compacting { tasks, .. }) => tasks.clone(),
        None => Vec::new(),
    }
}

/// The threads whose agent left something running.
pub fn threads_with_background_work() -> Vec<String> {
    waiting().keys().cloned().collect()
}

/// Ends the process that waits for this thread, with everything it started.
pub(crate) async fn end(chat: &str) {
    let found = waiting().remove(chat);
    match found {
        Some(Entry::Idle(Waiting { wanted, claude, .. })) => {
            drop(wanted);
            let _ = claude.await;
            let _ = NEWS.send((chat.into(), BackgroundNews::Changed));
        }
        Some(Entry::Compacting { done, .. }) => {
            done.notify_waiters();
            let _ = NEWS.send((chat.into(), BackgroundNews::Changed));
        }
        None => {}
    }
}

pub(crate) fn is_waiting(chat: &str) -> bool {
    waiting().contains_key(chat)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tokio::process::Command;

    #[tokio::test]
    async fn one_whose_work_has_ended_makes_no_room_before_it_goes_on() {
        let chat = nb_core::new_id("kept-goes-on");
        let mut cmd = Command::new("/bin/sh");
        let ends = r#"until [ -e "$0/over" ]; do sleep 0.02; done
echo '{"type":"system","subtype":"background_tasks_changed","tasks":[]}'
until [ -e "$0/goes-on" ]; do sleep 0.02; done
echo '{"type":"system","subtype":"session_state_changed","state":"running"}'; read -r _"#;
        let folder = nb_core::files::Temporary::at(std::env::temp_dir().join(&chat));
        std::fs::create_dir_all(&*folder).unwrap();
        cmd.args(["-c", ends]).arg(&*folder);
        let cli = CliProcess::start(&mut cmd).unwrap();
        let build = json!({ "tasks": [{ "task_id": "build", "description": "make" }] });
        let kept = Kept { cli, tasks: BackgroundTask::listed(&build), began: None, ended: Vec::new(), coming: StepsAtWork::new() };
        let mut news = background_news();
        keep(kept, chat.clone(), "s1".into());
        let may_end = || waiting().get(&chat).expect("it waits").has_nothing_to_do().is_some();
        let mut heard = async || {
            loop {
                let (from, news) = tokio::time::timeout(Duration::from_secs(5), news.recv()).await.unwrap().unwrap();
                if from == chat {
                    return news;
                }
            }
        };
        assert!(!may_end());
        std::fs::write(folder.join("over"), "").unwrap();
        assert_eq!(heard().await, BackgroundNews::Changed);
        assert!(left_running(&chat).is_empty() && !may_end(), "it says what came of it in a moment");
        std::fs::write(folder.join("goes-on"), "").unwrap();
        assert_eq!(heard().await, BackgroundNews::GoesOn { ended: vec!["make".into()] });
        assert!(!may_end(), "its reply is about to open");
        end(&chat).await;
    }

    #[tokio::test]
    async fn take_waits_while_kept_claude_is_compacting() {
        let chat = nb_core::new_id("kept-compact-wait");
        let setup = "fp true  s1".to_string();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "while read -r _; do :; done"]);
        let cli = CliProcess::start(&mut cmd).unwrap();
        keep(Kept { cli, tasks: Vec::new(), began: None, ended: Vec::new(), coming: StepsAtWork::new() }, chat.clone(), setup.clone());

        let guard = match take_for_compact(&chat, "s1").await {
            CompactTake::Taken(g) => g,
            _ => panic!("expected Taken"),
        };

        // A concurrent caller arriving without ThreadHold must wait for compaction, never get Taken::None.
        let chat2 = chat.clone();
        let setup2 = setup.clone();
        let taker = tokio::spawn(async move { take(&chat2, &setup2).await });

        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(!taker.is_finished(), "take() must wait while Entry::Compacting, not return None");

        guard.put_back("s1", None);
        let taken = tokio::time::timeout(Duration::from_secs(5), taker).await.expect("unblocked").unwrap();
        match taken {
            Taken::Kept(kept) => kept.cli.stop().await,
            Taken::None => panic!("take() must not return None after put_back"),
            Taken::Ended(_) => panic!("setup matched, must not end"),
        }
    }
}
