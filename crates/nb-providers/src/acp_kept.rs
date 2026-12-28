//! A Muse Code that has answered stays while a workflow it left running goes on. When that ends, Muse
//! goes on by itself, and NB Code opens a new reply for it. A message sent before that reaches the same
//! process. Stopping the process is what Muse records as "cancelled by runtime client".
//!
//! Muse shows a running workflow as a step of its own, "Workflow <name>", which it closes when the
//! workflow ends. That step outlives the reply that started it.

use crate::claude_kept::{self, BackgroundNews, BackgroundTask, LONGEST_QUIET};
use crate::cli_process::CliProcess;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until};

/// How long Muse that goes on waits for its reply.
const REPLY_WITHIN: Duration = Duration::from_secs(60);

/// Maximum idle kept ACP processes held simultaneously.
const MAX_KEPT: usize = 8;

static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Kept {
    pub cli: CliProcess,
    pub last_id: u64,
    pub session: String,
    pub takes_images: bool,
    /// The workflows still running.
    pub tasks: Vec<BackgroundTask>,
    /// Muse goes on by itself, and the reply for that is not open yet.
    pub goes_on: bool,
    /// What it has said since.
    pub heard: Vec<Value>,
}

struct Waiting {
    generation: u64,
    kept_at: Instant,
    setup: String,
    tasks: Vec<BackgroundTask>,
    /// A workflow has ended, so it goes on by itself in a moment, or has begun to.
    goes_on: bool,
    wanted: oneshot::Sender<()>,
    muse: JoinHandle<Option<Kept>>,
}

impl Waiting {
    fn has_nothing_to_do(&self) -> bool {
        self.tasks.is_empty() && !self.goes_on
    }
}

static WAITING: LazyLock<Mutex<HashMap<String, Waiting>>> = LazyLock::new(Mutex::default);

fn waiting() -> MutexGuard<'static, HashMap<String, Waiting>> {
    WAITING.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn keep(kept: Kept, chat: String, setup: String) {
    let mut evicted = Vec::new();
    {
        let mut waiting = waiting();
        let generation = NEXT_GEN.fetch_add(1, Ordering::Relaxed);
        let (wanted, wait) = oneshot::channel();
        let (tasks, goes_on) = (kept.tasks.clone(), kept.goes_on);
        let muse = tokio::spawn(idle(kept, chat.clone(), generation, wait));
        if let Some(old) = waiting.insert(chat, Waiting { generation, kept_at: Instant::now(), setup, tasks, goes_on, wanted, muse }) {
            evicted.push(old);
        }
        while waiting.len() > MAX_KEPT {
            let victim = waiting.iter().filter(|(_, w)| w.has_nothing_to_do()).min_by_key(|(_, w)| w.kept_at).map(|(k, _)| k.clone());
            let Some(k) = victim else { break };
            if let Some(old) = waiting.remove(&k) {
                evicted.push(old);
            }
        }
    }
    for old in evicted {
        drop(old.wanted);
    }
}

/// Evicts idle kept ACP processes with no running background tasks under memory pressure.
pub(crate) async fn evict_idle(aggressive: bool) -> usize {
    let min_age = if aggressive { Duration::from_secs(5) } else { Duration::from_secs(60) };
    let now = Instant::now();
    let victims: Vec<(String, Waiting)> = {
        let mut waiting = waiting();
        let keys: Vec<String> = waiting
            .iter()
            .filter(|(_, w)| w.has_nothing_to_do() && now.saturating_duration_since(w.kept_at) >= min_age)
            .map(|(k, _)| k.clone())
            .collect();
        keys.into_iter().filter_map(|k| waiting.remove(&k).map(|w| (k, w))).collect()
    };
    let count = victims.len();
    for (chat, Waiting { wanted, muse, .. }) in victims {
        drop(wanted);
        let _ = muse.await;
        claude_kept::announce(chat, BackgroundNews::Changed);
    }
    count + crate::acp::pool::evict_idle(aggressive).await
}

async fn idle(mut kept: Kept, chat: String, generation: u64, mut wanted: oneshot::Receiver<()>) -> Option<Kept> {
    let news = |news| claude_kept::announce(chat.clone(), news);
    let mut until = Instant::now() + LONGEST_QUIET;
    let mut ended = Vec::new();
    loop {
        tokio::select! {
            asked = &mut wanted => return asked.is_ok().then_some(kept),
            event = kept.cli.next(), if !kept.goes_on => {
                let Ok(Some(event)) = event else { break };
                until = Instant::now() + LONGEST_QUIET;
                if event["id"].is_number() || event["id"].is_string() {
                    if event["method"].as_str().is_some() {
                        answer_alone(&kept.cli, &event);
                    }
                    continue;
                }
                if event["method"] != "session/update" {
                    continue;
                }
                let update = &event["params"]["update"];
                if let Some(task) = follow(update, &mut kept.tasks) {
                    ended.push(task.what);
                    if let Some(waiting) = waiting().get_mut(&chat).filter(|w| w.generation == generation) {
                        waiting.tasks.clone_from(&kept.tasks);
                        waiting.goes_on = true;
                    }
                    news(BackgroundNews::Changed);
                }
                // It speaks, or the last workflow has ended and it is about to.
                let speaks = matches!(update["sessionUpdate"].as_str(), Some("agent_message_chunk" | "agent_thought_chunk"));
                if speaks {
                    kept.heard.push(event);
                }
                if speaks || (kept.tasks.is_empty() && !ended.is_empty()) {
                    kept.goes_on = true;
                    until = Instant::now() + REPLY_WITHIN;
                    if let Some(waiting) = waiting().get_mut(&chat).filter(|w| w.generation == generation) {
                        waiting.goes_on = true;
                    }
                    news(BackgroundNews::GoesOn { ended: std::mem::take(&mut ended) });
                }
            }
            () = sleep_until(until) => break,
        }
    }
    let removed_self = {
        let mut map = waiting();
        if map.get(&chat).is_some_and(|w| w.generation == generation) {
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
    kept.cli.stop().await;
    None
}

/// Keeps the list of running workflows up to date with one update, and hands back one that ended.
pub(crate) fn follow(update: &Value, running: &mut Vec<BackgroundTask>) -> Option<BackgroundTask> {
    let id = update["toolCallId"].as_str()?;
    let over = matches!(update["status"].as_str(), Some("completed" | "failed" | "cancelled" | "error"));
    if let Some(at) = running.iter().position(|task| task.id == id) {
        return over.then(|| running.remove(at));
    }
    let name = update["title"].as_str()?.strip_prefix("Workflow ")?;
    if !over && update["sessionUpdate"] == "tool_call" {
        running.push(BackgroundTask {
            id: id.into(),
            what: nb_core::clip(&nb_core::redact_text(name), 200),
            started_at_ms: chrono::Utc::now().timestamp_millis(),
            helper: true,
        });
    }
    None
}

/// Nobody can answer a question between replies.
fn answer_alone(cli: &CliProcess, event: &Value) {
    let result = match event["method"].as_str() {
        Some("session/request_permission") => json!({ "outcome": { "outcome": "cancelled" } }),
        _ => json!({}),
    };
    cli.send(format!("{}\n", json!({ "jsonrpc": "2.0", "id": event["id"], "result": result })));
}

pub(crate) enum Taken {
    None,
    Kept(Box<Kept>),
    Ended(Vec<BackgroundTask>),
}

pub(crate) async fn take(chat: &str, setup: &str) -> Taken {
    let fits = waiting().get(chat).map(|waiting| waiting.setup == setup);
    match fits {
        None => return Taken::None,
        Some(false) => {
            let tasks = left_running(chat);
            end(chat).await;
            return Taken::Ended(tasks);
        }
        Some(true) => {}
    }
    let Some(found) = waiting().remove(chat) else { return Taken::None };
    if found.wanted.send(()).is_err() {
        return Taken::None;
    }
    match found.muse.await {
        Ok(Some(kept)) if kept.cli.is_listening() => Taken::Kept(Box::new(kept)),
        _ => Taken::None,
    }
}

pub fn left_running(chat: &str) -> Vec<BackgroundTask> {
    waiting().get(chat).map(|waiting| waiting.tasks.clone()).unwrap_or_default()
}

pub fn threads_with_background_work() -> Vec<String> {
    waiting().keys().cloned().collect()
}

/// Ends kept Muse background workflows for `chat` without closing warm pooled sessions of other ACP providers.
pub(crate) async fn end_workflows(chat: &str) {
    let found = waiting().remove(chat);
    if let Some(Waiting { wanted, muse, .. }) = found {
        drop(wanted);
        let _ = muse.await;
        claude_kept::announce(chat.into(), BackgroundNews::Changed);
    }
}

/// Ends both kept Muse background workflows and all warm pooled ACP sessions for `chat`.
pub(crate) async fn end(chat: &str) {
    end_workflows(chat).await;
    crate::acp::pool::close_chat_sessions(chat).await;
}

pub(crate) fn is_waiting(chat: &str) -> bool {
    waiting().contains_key(chat)
}
