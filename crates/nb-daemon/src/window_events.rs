//! Which events a window hears. What happens in the threads that it shows, it hears at once. With 200 chats and their
//! helpers at work the others say thousands of things a second, so of each kind it hears only the newest, a few times a
//! second. Nothing that lasts gets lost that way: the last word about a thread always arrives.

use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

const PAUSE: Duration = Duration::from_millis(400);
/// How many helpers can say in one go what they do right now. They say it again soon.
const MOST_HELPERS: usize = 64;

/// Pieces of a reply that is being written. Whoever opens the thread later gets all of it so far.
const PIECES: [&str; 15] = [
    "text_delta",
    "reasoning_delta",
    "tool_draft",
    "tool_call",
    "tool_result",
    "btw_delta",
    "usage",
    "context",
    "note",
    "plan_update",
    "meta",
    "done",
    "call_started",
    "session",
    "helper_usage",
];
/// Of these the newest says it all.
const NEWS: [&str; 9] = [
    "activity",
    "lane_updated",
    "thread_updated",
    "turn_complete",
    "turn_waits",
    "list_changed",
    "board_changed",
    "swarm_updated",
    "workspace_diff_updated",
];

#[derive(Default)]
pub struct WindowEvents {
    /// None until the window has said it. Until then it hears everything.
    shown: Option<HashSet<String>>,
    /// The newest event of each kind about each thing, with a number, because they go out in the order they came in.
    waiting: HashMap<(String, String), (u64, Arc<Value>)>,
    count: u64,
    /// How many of them are helpers that say what they do.
    helpers: usize,
    due: Option<Instant>,
}

impl WindowEvents {
    /// Gives `event` back if the window hears it now.
    pub fn take(&mut self, event: Arc<Value>) -> Option<Arc<Value>> {
        let Some(shown) = &self.shown else { return Some(event) };
        let what = &event["event"];
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        let (kind, thread) = (text(&what["type"]), text(&event["thread_id"]));
        let thread = if thread.is_empty() { text(&what["of"]) } else { thread };
        if shown.contains(&thread) {
            return Some(event);
        }
        if PIECES.contains(&kind.as_str()) && !thread.is_empty() {
            // A reply that began somewhere else shows in the list.
            return (kind == "meta" && what["started"] == true).then_some(event);
        }
        if !NEWS.contains(&kind.as_str()) {
            return Some(event);
        }
        let about = ["lane_id", "root"].iter().find_map(|name| what[name].as_str()).map_or(thread, str::to_string);
        // With a model it begins something, and with another status it ends.
        let is_step = kind == "lane_updated" && what["status"] == "running" && what["provider_id"].is_null();
        let key = (kind, about);
        let is_new = !self.waiting.contains_key(&key);
        if is_step && is_new && self.helpers >= MOST_HELPERS {
            return None;
        }
        self.helpers += usize::from(is_step && is_new);
        self.count += 1;
        self.waiting.insert(key, (self.count, event));
        self.due.get_or_insert_with(|| Instant::now() + PAUSE);
        None
    }

    /// When `rest` has to go out.
    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    /// What waited, in the order it came in.
    pub fn rest(&mut self) -> Vec<Arc<Value>> {
        (self.due, self.helpers) = (None, 0);
        let mut rest: Vec<_> = self.waiting.drain().map(|(_, waited)| waited).collect();
        rest.sort_unstable_by_key(|(number, _)| *number);
        rest.into_iter().map(|(_, event)| event).collect()
    }

    /// The window shows these threads from now on, and gets this first. Of a thread that is new on screen it missed the
    /// pieces, so it hears that it has to ask for what is there.
    pub fn show(&mut self, threads: HashSet<String>) -> Vec<Arc<Value>> {
        let before = self.shown.replace(threads);
        let mut first = self.rest();
        if let (Some(before), Some(now)) = (before, &self.shown) {
            let new = now.difference(&before);
            first.extend(new.map(|id| Arc::new(json!({ "thread_id": id, "project_id": "", "event": { "type": "thread_shown" } }))));
        }
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn about(thread: &str, event: Value) -> Arc<Value> {
        Arc::new(json!({ "thread_id": thread, "project_id": "p", "event": event }))
    }

    fn activity(thread: &str, status: &str) -> Arc<Value> {
        Arc::new(json!({ "thread_id": "", "project_id": "", "event": { "type": "activity", "of": thread, "status": status } }))
    }

    fn step(lane: usize, status: &str) -> Arc<Value> {
        about("far", json!({ "type": "lane_updated", "lane_id": format!("lane_{lane}"), "status": status, "live_activity": "Reads" }))
    }

    fn showing(thread: &str) -> WindowEvents {
        let mut events = WindowEvents::default();
        assert!(events.show([thread.to_string()].into()).is_empty(), "it has missed nothing yet");
        events
    }

    fn kinds(events: &[Arc<Value>]) -> Vec<&str> {
        events.iter().map(|event| event["event"]["type"].as_str().unwrap()).collect()
    }

    #[test]
    fn a_window_that_has_not_said_what_it_shows_hears_everything() {
        let mut events = WindowEvents::default();
        assert!(events.take(about("far", json!({ "type": "text_delta", "text": "a" }))).is_some());
        assert!(events.take(activity("far", "working")).is_some() && events.due().is_none());
    }

    #[test]
    fn what_is_on_screen_comes_at_once_and_the_last_word_of_the_others_soon() {
        let mut events = showing("here");
        for event in [about("here", json!({ "type": "text_delta", "text": "a" })), activity("here", "working")] {
            assert!(events.take(event).is_some());
        }
        assert!(events.due().is_none());
        for event in [
            activity("far", "working"),
            about("far", json!({ "type": "text_delta", "text": "a" })),
            about("", json!({ "type": "list_changed" })),
            activity("near", "working"),
            about("far", json!({ "type": "turn_complete" })),
            activity("far", "done"),
            about("", json!({ "type": "list_changed" })),
        ] {
            assert!(events.take(event).is_none());
        }
        assert!(events.due().is_some_and(|due| due <= Instant::now() + PAUSE));
        let rest = events.rest();
        assert_eq!(kinds(&rest), ["activity", "turn_complete", "activity", "list_changed"]);
        assert_eq!((rest[0]["event"]["of"].as_str(), rest[2]["event"]["status"].as_str()), (Some("near"), Some("done")));
        assert!(events.due().is_none() && events.rest().is_empty());
    }

    #[test]
    fn questions_and_new_replies_of_other_threads_do_not_wait() {
        let mut events = showing("here");
        for event in
            [json!({ "type": "approval_required" }), json!({ "type": "user_input_required" }), json!({ "type": "meta", "started": true })]
        {
            assert!(events.take(about("far", event)).is_some());
        }
        assert!(events.take(about("far", json!({ "type": "meta" }))).is_none() && events.due().is_none());
    }

    #[test]
    fn thousands_of_helpers_say_a_little_and_each_end_arrives() {
        let mut events = showing("here");
        for round in 0..3 {
            for lane in 0..2000 {
                assert!(events.take(step(lane, "running")).is_none(), "{round}");
            }
        }
        for lane in 1000..1500 {
            assert!(events.take(step(lane, "completed")).is_none());
        }
        let rest = events.rest();
        assert_eq!(rest.iter().filter(|event| event["event"]["status"] == "running").count(), MOST_HELPERS);
        assert_eq!(rest.iter().filter(|event| event["event"]["status"] == "completed").count(), 500);
        events.take(step(1, "running"));
        assert_eq!(events.rest().len(), 1, "the next round has room again");
    }

    #[test]
    fn a_thread_that_comes_on_screen_is_asked_for_again() {
        let mut events = showing("here");
        events.take(activity("far", "working"));
        let first = events.show(["here".to_string(), "far".to_string()].into());
        assert_eq!(kinds(&first), ["activity", "thread_shown"]);
        assert_eq!(first[1]["thread_id"], "far");
        assert!(events.show(["here".to_string(), "far".to_string()].into()).is_empty(), "both were there");
        assert!(events.take(about("far", json!({ "type": "text_delta", "text": "b" }))).is_some());
    }
}
