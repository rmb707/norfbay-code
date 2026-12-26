//! What a chat does between two replies: it waits for its connection, or its older messages are summed up. No reply runs
//! meanwhile, so Stop and the page have to find it here.

use crate::orchestrator::AppState;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::task::AbortHandle;

#[derive(Default)]
pub struct GoingOn {
    chats: Mutex<HashMap<String, Doing>>,
    next: AtomicU64,
}

struct Doing {
    id: u64,
    words: String,
    task: AbortHandle,
}

/// Does `work` for a chat, which the page calls `words`. It may end with the next reply.
pub fn start(state: &std::sync::Arc<AppState>, chat: &str, words: impl Into<String>, work: impl Future<Output = ()> + Send + 'static) {
    let id = state.going_on.next.fetch_add(1, Ordering::Relaxed);
    let (all, of) = (state.clone(), chat.to_string());
    let words = words.into();
    state.set_thread_activity(chat, "working", &words);
    // Held until it is written down, so that it can't be over before that.
    let mut chats = state.going_on.chats.lock().expect("going_on lock");
    let task = tokio::spawn(async move {
        work.await;
        let is_last = {
            let mut chats = all.going_on.chats.lock().expect("going_on lock");
            let is_last = chats.get(&of).is_some_and(|doing| doing.id == id);
            if is_last {
                chats.remove(&of);
            }
            is_last
        };
        if is_last {
            changed(&all, &of);
        }
    });
    if let Some(before) = chats.insert(chat.into(), Doing { id, words, task: task.abort_handle() }) {
        before.task.abort();
    }
    drop(chats);
    changed(state, chat);
}

fn changed(state: &AppState, chat: &str) {
    if let Ok(Some(thread)) = state.store.get_thread(chat) {
        state.emit_ws_event(chat, &thread.project_id, json!({ "type": "thread_updated" }));
    }
}

/// In words, until its next reply begins.
pub fn what(state: &AppState, chat: &str) -> Option<String> {
    let words = state.going_on.chats.lock().expect("going_on lock").get(chat).map(|doing| doing.words.clone());
    words.filter(|_| !state.turn_runs(chat))
}

/// Ends that, and says `why` in the chat. What stands there last also decides whether it goes on after a restart.
pub fn stop(state: &AppState, chat: &str, why: &str) -> bool {
    let Some(doing) = state.going_on.chats.lock().expect("going_on lock").remove(chat) else { return false };
    // Its next reply has just begun, and is stopped like any other.
    if state.turn_runs(chat) {
        return false;
    }
    doing.task.abort();
    state.say(chat, why, json!({ "kind": "stopped" }));
    state.clear_thread_activity(chat);
    true
}

/// Ends between-replies work quietly (for example when a goal is paused mid-summary).
/// Leaves the caller to update thread activity so it never flashes empty between states.
pub fn cancel(state: &AppState, chat: &str) -> bool {
    let Some(doing) = state.going_on.chats.lock().expect("going_on lock").remove(chat) else { return false };
    if state.turn_runs(chat) {
        return false;
    }
    doing.task.abort();
    changed(state, chat);
    true
}
