//! What NB Code does outside its window: notifications, the number on its icon and the menu bar item. The daemon
//! decides all of it. This keeps asking, and each answer comes as soon as something is different.

use crate::{append_daemon_log, daemon_port, http_local_request, menu_bar, notifications, open_window};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Manager};

/// The daemon answers after 25 seconds even when nothing is new.
const ANSWER_LIMIT: Duration = Duration::from_secs(35);
const TRY_AGAIN: Duration = Duration::from_secs(3);

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
struct View {
    version: String,
    notices: Vec<Notice>,
    /// Someone wants notifications from this app.
    notify: bool,
    /// Threads in which an agent works or waits.
    threads: Vec<Thread>,
    badge: i64,
    menu_bar: bool,
    go_to: Option<GoTo>,
}

/// The person wants to see this now, and asked for it outside of the app.
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct GoTo {
    id: String,
    path: String,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Notice {
    pub id: String,
    pub thread_id: String,
    pub title: String,
    pub body: String,
    pub path: String,
    pub actions: Vec<Action>,
    pub silent: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Action {
    pub action: String,
    pub title: String,
    /// "text" for one that takes an answer in words.
    #[serde(rename = "type")]
    pub kind: String,
    pub placeholder: String,
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Thread {
    pub id: String,
    pub title: String,
    pub project: String,
    pub waits: bool,
}

/// Set once the page can be told to open something.
pub static PAGE_IS_THERE: AtomicBool = AtomicBool::new(false);

pub fn start(app: &AppHandle) {
    notifications::listen(app);
    let app = app.clone();
    std::thread::spawn(move || {
        let mut view = View::default();
        // By thread, which notice it is that the system shows.
        let mut shown = HashMap::new();
        let mut is_first = true;
        let mut went_to = None;
        loop {
            let access = if view.notify { notifications::ask() } else { notifications::Access::Allowed };
            let blocked = access == notifications::Access::Denied;
            let path = format!("/api/alerts/desktop?seen={}&blocked={blocked}", view.version);
            let answer = http_local_request(daemon_port(), "GET", &path, None, ANSWER_LIMIT);
            let Some(next) = answer.and_then(|answer| serde_json::from_value::<View>(answer).ok()).filter(|next| !next.version.is_empty())
            else {
                // It restarts or is gone. What was shown still counts, but nobody knows who works.
                view.version.clear();
                view.threads.clear();
                menu_bar::update(&app, view.menu_bar, &view.threads);
                std::thread::sleep(TRY_AGAIN);
                continue;
            };
            if std::mem::take(&mut is_first) {
                notifications::remove_all();
            }
            if let Some(go) = next.go_to.as_ref().filter(|go| went_to.as_ref() != Some(&go.id)) {
                went_to = Some(go.id.clone());
                let (handle, path) = (app.clone(), go.path.clone());
                // Windows belong to the main thread.
                let _ = app.run_on_main_thread(move || open(&handle, Some(&path)));
            }
            let (over, new) = changes(&shown, &next.notices);
            notifications::remove(&over);
            notifications::show(&next.notices, &new, access);
            shown = next.notices.iter().map(|notice| (notice.thread_id.clone(), notice.id.clone())).collect();
            if next.badge != view.badge
                && let Some(window) = app.webview_windows().values().next()
            {
                let _ = window.set_badge_count((next.badge > 0).then_some(next.badge));
            }
            if (next.menu_bar, &next.threads) != (view.menu_bar, &view.threads) || view.version.is_empty() {
                menu_bar::update(&app, next.menu_bar, &next.threads);
            }
            view = next;
        }
    });
}

/// Threads whose notice is over, and notices that the system doesn't show yet.
fn changes(shown: &HashMap<String, String>, notices: &[Notice]) -> (Vec<String>, Vec<Notice>) {
    let over = shown.keys().filter(|thread| !notices.iter().any(|notice| notice.thread_id == **thread)).cloned().collect();
    let new = notices.iter().filter(|notice| shown.get(&notice.thread_id) != Some(&notice.id)).cloned().collect();
    (over, new)
}

/// Brings the main window to the front, at `path` when there is one. It may have been closed while a thread's own
/// window stayed open.
pub fn open(app: &AppHandle, path: Option<&str>) {
    let window = match app.get_webview_window("main").map_or_else(|| open_window(app, "main", &[]), Ok) {
        Ok(window) => window,
        Err(e) => return append_daemon_log(&format!("could not open the main window: {e}")),
    };
    #[cfg(target_os = "macos")]
    let _ = app.show();
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
    let Some(path) = path else { return };
    let done = if PAGE_IS_THERE.load(Ordering::Relaxed) {
        let path = serde_json::Value::from(path);
        window.eval(format!("window.dispatchEvent(new CustomEvent('nb-open-path', {{ detail: {path} }}));"))
    } else {
        // The window was opened by a click on the notification.
        window.url().and_then(|url| url.join(path).map_or(Ok(()), |url| window.navigate(url)))
    };
    if let Err(e) = done {
        append_daemon_log(&format!("could not open {path}: {e}"));
    }
}

/// Passes an answer from a notification on. `Err` says why it did not count.
#[cfg(target_os = "macos")]
pub fn answer(thread_id: &str, notice_id: &str, action: &str, text: &str) -> Result<(), String> {
    let body = serde_json::json!({ "notice": notice_id, "action": action, "text": text }).to_string();
    let path = format!("/api/alerts/threads/{thread_id}/answer");
    let answer = http_local_request(daemon_port(), "POST", &path, Some(&body), Duration::from_secs(20));
    read_answer(answer)
}

#[cfg(any(target_os = "macos", test))]
fn read_answer(answer: Option<serde_json::Value>) -> Result<(), String> {
    let Some(answer) = answer else {
        return Err("NB Code did not answer. Open it and answer there.".into());
    };
    match &answer["error"] {
        serde_json::Value::Null => Ok(()),
        error => Err(error.as_str().unwrap_or("Open NB Code and answer there.").to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn notice(thread: &str, id: &str) -> Notice {
        Notice { id: id.into(), thread_id: thread.into(), ..Default::default() }
    }

    #[test]
    fn shows_each_notice_once_and_takes_away_what_is_over() {
        let shown = HashMap::from([("a".to_string(), "1".to_string()), ("b".to_string(), "2".to_string())]);
        let (over, new) = changes(&shown, &[notice("a", "1"), notice("c", "4")]);
        assert_eq!((over, new), (vec!["b".to_string()], vec![notice("c", "4")]));
        let (over, new) = changes(&shown, &[notice("a", "3"), notice("b", "2")]);
        assert_eq!((over, new), (vec![], vec![notice("a", "3")]), "a newer one takes the place of the one before");
    }

    #[test]
    fn reads_what_the_daemon_says_and_nothing_from_an_older_one() {
        let view: View = serde_json::from_value(json!({
            "version": "v1", "notify": true, "go_to": { "id": "go_1", "path": "/?thread=t" }, "badge": 2, "menu_bar": true,
            "threads": [{ "id": "t", "title": "Fix login", "project": "Site", "waits": true }],
            "notices": [{ "id": "n", "thread_id": "t", "title": "T", "body": "B", "path": "/?thread=t", "silent": false,
                "actions": [{ "action": "approve", "title": "Approve" }, { "action": "reply", "type": "text", "title": "Reply", "placeholder": "Your answer" }] }],
        }))
        .unwrap();
        assert!(view.menu_bar && view.threads[0].waits);
        assert_eq!(view.go_to.unwrap().path, "/?thread=t");
        assert_eq!((view.notices[0].actions[0].kind.as_str(), view.notices[0].actions[1].kind.as_str()), ("", "text"));
        let older: View = serde_json::from_value(json!({ "error": "not found" })).unwrap();
        assert!(older.version.is_empty() && !older.menu_bar && older.go_to.is_none());
    }

    #[test]
    fn an_answer_that_did_not_count_says_why() {
        assert_eq!(read_answer(Some(json!({ "ok": true }))), Ok(()));
        assert_eq!(read_answer(Some(json!({ "error": "Already answered" }))), Err("Already answered".into()));
        assert!(read_answer(None).is_err());
    }
}
