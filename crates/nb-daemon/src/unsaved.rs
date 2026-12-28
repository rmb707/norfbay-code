//! Replies the database would not take, for instance because the disk is full. They stay in their chat, marked, and
//! are saved as soon as that works again.
use crate::orchestrator::AppState;
use nb_core::TimelineItem;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// A database that was only busy takes the reply a moment later.
const SOON: Duration = Duration::from_secs(2);
const LATER: Duration = Duration::from_secs(20);

pub struct UnsavedReply {
    messages: Vec<TimelineItem>,
    reason: String,
}

impl AppState {
    /// Saves what an agent wrote. `Err` says why that failed twice. The messages are then in the chat all the same,
    /// and this goes on trying.
    pub async fn save_reply(self: &Arc<Self>, messages: Vec<TimelineItem>) -> Result<(), String> {
        if self.store.append_together_async(messages.clone()).await.is_ok() {
            return Ok(());
        }
        tokio::time::sleep(SOON).await;
        let Err(e) = self.store.append_together_async(messages.clone()).await else {
            return Ok(());
        };
        tracing::error!("could not save a reply: {e:#}");
        let reason = reason(&format!("{e:#}"));
        let mut unsaved = self.unsaved.lock().expect("unsaved lock");
        unsaved.push(UnsavedReply { messages, reason: reason.clone() });
        self.bump_ui_version();
        if unsaved.len() == 1 {
            let state = self.clone();
            tokio::spawn(async move {
                while state.save_what_waits() {
                    tokio::time::sleep(LATER).await;
                }
            });
        }
        Err(reason)
    }

    /// Tries again to save what could not be saved. `false` when nothing is left.
    pub fn save_what_waits(&self) -> bool {
        let mut unsaved = self.unsaved.lock().expect("unsaved lock");
        let before = unsaved.len();
        unsaved.retain(|reply| {
            let Some(message) = reply.messages.first() else {
                return false;
            };
            // Its thread may have been deleted meanwhile.
            if let Some(id) = &message.thread_id
                && matches!(self.store.get_thread(id), Ok(None))
            {
                return false;
            }
            if self.store.append_together(&reply.messages).is_err() {
                return true;
            }
            let thread_id = message.thread_id.as_deref().unwrap_or_default();
            if self
                .live_threads
                .read()
                .expect("live_threads lock")
                .get(thread_id)
                .is_some_and(|(_, detail)| *detail == not_saved(&reply.reason))
            {
                self.set_thread_activity(thread_id, "done", "Reply ready");
            }
            let event = if message.lane_id.is_some() { "lane_updated" } else { "thread_updated" };
            self.emit_ws_event(thread_id, &message.project_id, json!({ "type": event }));
            false
        });
        if unsaved.len() != before {
            self.bump_ui_version();
        }
        !unsaved.is_empty()
    }

    /// Adds the messages of a chat that are not saved yet, each with the reason.
    pub fn add_unsaved(&self, timeline: &mut Vec<TimelineItem>, belongs: impl Fn(&TimelineItem) -> bool) {
        for reply in self.unsaved.lock().expect("unsaved lock").iter() {
            for message in reply.messages.iter().filter(|message| belongs(message)) {
                let mut details: Value = serde_json::from_str(&message.metadata_json).unwrap_or_default();
                details["unsaved"] = json!(reply.reason);
                timeline.push(TimelineItem { metadata_json: details.to_string(), ..message.clone() });
            }
        }
        timeline.sort_by_key(|message| message.created_at);
    }
}

/// What the thread list says about such a reply.
pub fn not_saved(reason: &str) -> String {
    format!("The reply is not saved: {reason}")
}

/// SQLite's words for the usual causes, in plain ones.
fn reason(error: &str) -> String {
    match error {
        e if e.contains("is full") => "the disk is full".into(),
        e if e.contains("readonly") => "NB Code may not write to its database".into(),
        e if e.contains("locked") => "another program is using its database".into(),
        e => e.to_string(),
    }
}
