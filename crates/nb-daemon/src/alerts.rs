//! Tells people that an agent needs them, on the devices they chose and only while nobody is looking.
//!
//! Every thread, and every helper that asks for something, has at most one open notice, and devices show a copy of it. An installed app or a browser gets
//! it through the push service of its maker (`web_push`), the desktop app asks for it (`desktop_api`), and an
//! open page that has neither shows it itself. When the notice is dealt with in one place it goes away in the others.

use crate::account::LinkedDevice;
use crate::api::{DecideApprovalReq, ThreadInputReq, decide_approval, fail, submit_thread_input_api};
use crate::devices::AllowedDevice;
use crate::orchestrator::AppState;
use crate::web_pairing::PairedWebsite;
use crate::web_push::{self, Failure, Message};
use anyhow::Result;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use chrono::{Local, NaiveTime, Utc};
use nb_core::{AlertDevice, AlertKind, AlertRules, AlertSettings, PushAddress, new_id};
use nb_providers::permission::{ALLOW, DENY};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::{self, error::RecvError};

const TICK: Duration = Duration::from_secs(1);
/// Someone who has not touched a window for this long is no longer looking at it.
const LOOKING: Duration = Duration::from_secs(180);
/// A window reports at least every 20 seconds. One that stopped is asleep or gone.
const WINDOW_GONE: Duration = Duration::from_secs(50);
/// Time for the next message in the queue to start, or for the page to say that someone is looking.
const SETTLE: Duration = Duration::from_millis(1200);
const LONGEST_TEXT: usize = 300;
/// What a phone shows of a notice without cutting it. Nobody should approve what they can't read to its end.
const SHOWN_WHOLE: (usize, usize) = (180, 5);
/// How long a push service keeps a notice for a device that is off.
const KEPT: Duration = Duration::from_secs(12 * 3600);
/// A question from a running reply closes by itself after ten minutes.
const KEPT_QUESTION: Duration = Duration::from_secs(600);
const RETRIES: [Duration; 3] = [Duration::from_secs(5), Duration::from_secs(30), Duration::from_secs(120)];
const LONG_POLL: Duration = Duration::from_secs(25);
/// An app that was not there by then opens nothing: the person has gone on.
const GO_TO: Duration = Duration::from_secs(10);
/// A test in the desktop app is cleared away after this.
const TEST: Duration = Duration::from_secs(60);
const BLOCKED: &str = "The system doesn't let NB Code show notifications. Allow them in the system's settings, under Notifications.";
const OUT_OF_DATE: &str = "This was answered elsewhere or has changed. Open NB Code to see what is needed now.";

/// What an open page says about itself over its event connection.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct WindowReport {
    window: String,
    device: String,
    /// Threads it has on screen.
    #[serde(default)]
    threads: Vec<String>,
    /// It is in front and has the keyboard.
    #[serde(default)]
    focused: bool,
    /// Minimised, or behind another tab.
    #[serde(default)]
    hidden: bool,
    /// Milliseconds since someone last touched it.
    #[serde(default)]
    idle_ms: u64,
    /// It may show notices and nothing else on that device does.
    #[serde(default)]
    shows: bool,
    #[serde(default)]
    sound: bool,
}

struct Window {
    report: WindowReport,
    heard: Instant,
    touched: Instant,
}

impl Window {
    fn in_use(&self, now: Instant) -> bool {
        self.report.focused && now.duration_since(self.touched) < LOOKING
    }

    fn shows_thread(&self, thread_id: &str) -> bool {
        self.report.threads.iter().any(|id| id == thread_id)
    }
}

/// How an answer from a notice reaches the agent.
#[derive(Debug, Clone, PartialEq)]
enum Ask {
    /// The reply ended with a question, so the answer is the next message.
    Reply {
        id: String,
    },
    Question {
        request_id: String,
        options: Vec<String>,
    },
    Permission {
        request_id: String,
    },
    /// `digest` is the exact call that was shown.
    Approval {
        id: String,
        digest: String,
    },
}

#[derive(Debug, Clone)]
struct Notice {
    id: String,
    thread_id: String,
    lane_id: Option<String>,
    kind: AlertKind,
    title: String,
    text: String,
    /// Everything there is to read fits.
    whole: bool,
    ask: Option<Ask>,
    since: Instant,
    /// Someone was looking at the thread after this happened.
    seen: bool,
    shown: bool,
    /// Devices that have it on screen.
    told: HashSet<String>,
}

#[derive(Default)]
struct Inner {
    settings: AlertSettings,
    windows: HashMap<u64, Window>,
    /// By what they are about.
    open: BTreeMap<String, Notice>,
    /// When the running reply of a thread began.
    started: HashMap<String, Instant>,
    /// What the desktop app should open: a name, so that it opens it once, the path, and since when.
    go_to: Option<(String, String, Instant)>,
    /// When someone asked for a test in the desktop app.
    test: Option<Instant>,
    /// When a window last came into view.
    came_into_view: Option<Instant>,
}

#[derive(Default)]
pub struct Alerts {
    file: Option<PathBuf>,
    inner: Mutex<Inner>,
    /// The desktop app has to hear of something now.
    hurry: tokio::sync::Notify,
    connections: AtomicU64,
}

/// What `settle` wants done once the lock is released.
#[derive(Debug, Clone, PartialEq)]
enum Act {
    Push { device: AlertDevice, notice: Option<String>, about: String, body: Value, keep: Duration, urgent: bool },
    Pages(Value),
}

impl Alerts {
    pub fn open(file: PathBuf, had_an_older_version: bool) -> Self {
        let is_first_time = !file.exists();
        let mut settings = AlertSettings::load(&file);
        if is_first_time {
            settings.desktop_app_from_before = had_an_older_version;
            if let Err(e) = settings.save(&file) {
                tracing::warn!("notification settings: {e:#}");
            }
        }
        Self { inner: Mutex::new(Inner { settings, ..Default::default() }), file: Some(file), ..Default::default() }
    }

    /// Brings the desktop app to the front at `path`.
    pub fn go_to(&self, path: String) {
        self.lock().go_to = Some((nb_core::new_id("go"), path, Instant::now()));
        self.hurry.notify_waiters();
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn settings(&self) -> AlertSettings {
        self.lock().settings.clone()
    }

    /// Nothing changes when it can't be saved.
    fn change<T>(&self, change: impl FnOnce(&mut AlertSettings) -> T) -> Result<T> {
        let mut inner = self.lock();
        let mut settings = inner.settings.clone();
        let out = change(&mut settings);
        if let Some(file) = &self.file {
            settings.save(file)?;
        }
        inner.settings = settings;
        Ok(out)
    }

    pub fn new_connection(&self) -> u64 {
        self.connections.fetch_add(1, Ordering::Relaxed)
    }

    pub fn window_said(&self, connection: u64, text: &str) {
        let Ok(report) = serde_json::from_str::<WindowReport>(text) else {
            return;
        };
        let now = Instant::now();
        let touched = now.checked_sub(Duration::from_millis(report.idle_ms)).unwrap_or(now);
        let mut inner = self.lock();
        // Also a new connection: after sleep, a page comes back on one.
        if !report.hidden && inner.windows.get(&connection).is_none_or(|window| window.report.hidden) {
            inner.came_into_view = Some(now);
        }
        inner.windows.insert(connection, Window { report, heard: now, touched });
    }

    pub fn window_closed(&self, connection: u64) {
        self.lock().windows.remove(&connection);
    }

    /// The threads in windows that can be seen.
    pub fn on_screen(&self) -> HashSet<String> {
        let inner = self.lock();
        inner.windows.values().filter(|window| !window.report.hidden).flat_map(|window| window.report.threads.clone()).collect()
    }

    pub fn came_into_view(&self) -> Option<Instant> {
        self.lock().came_into_view
    }

    /// Someone marked the thread as read.
    pub fn looked_at(&self, thread_id: &str) {
        for notice in self.lock().open.values_mut().filter(|notice| notice.thread_id == thread_id) {
            notice.seen = true;
        }
    }

    pub fn is_muted(&self, thread_id: &str, project_id: &str) -> bool {
        self.lock().settings.is_muted(thread_id, project_id)
    }
}

/// Text for a notice: without what could make it read as something else, and cut where a phone would.
fn readable(text: &str) -> (String, bool) {
    let hidden = |c: char| {
        (c.is_control() && !c.is_whitespace())
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    let honest = !text.contains(hidden);
    let safe = nb_core::redact_text(&text.replace(hidden, ""));
    let lines: Vec<String> =
        safe.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|line| !line.is_empty()).collect();
    let text = lines.join("\n");
    let whole = honest && text.chars().count() <= SHOWN_WHOLE.0 && lines.len() <= SHOWN_WHOLE.1;
    if text.chars().count() <= LONGEST_TEXT {
        return (text, whole);
    }
    (text.chars().take(LONGEST_TEXT - 1).chain(['…']).collect(), false)
}

/// The first words of a reply, without its Markdown.
fn first_words(reply: &str) -> String {
    let line = reply
        .lines()
        .map(|line| line.trim().trim_start_matches(['#', '>', '-', '*', ' ']))
        .find(|line| !line.is_empty() && !line.starts_with("```"));
    line.unwrap_or_default().replace("**", "").replace('`', "")
}

struct News {
    thread_id: String,
    lane_id: Option<String>,
    id: Option<String>,
    kind: AlertKind,
    title: Option<String>,
    text: String,
    ask: Option<Ask>,
}

impl News {
    fn new(thread_id: &str, kind: AlertKind, text: &str) -> Self {
        Self { thread_id: thread_id.into(), lane_id: None, id: None, kind, title: None, text: text.into(), ask: None }
    }
}

/// Reads one event of the app. Whatever ends a wait closes the notice about it.
fn take_in(state: &AppState, message: &Value) {
    let (event, thread_id) = (&message["event"], message["thread_id"].as_str().unwrap_or(""));
    if thread_id.is_empty() {
        return;
    }
    let text = |key: &str| event[key].as_str().unwrap_or("");
    let alerts = &state.alerts;
    match text("type") {
        "meta" if event["started"] == true => {
            alerts.lock().started.insert(thread_id.into(), Instant::now());
            // A helper's request stays: this reply has nothing to do with it.
            close(state, thread_id, |notice| notice.lane_id.is_none());
        }
        "user_input_required" => {
            let options: Vec<String> = serde_json::from_value(event["options"].clone()).unwrap_or_default();
            let request_id = text("request_id").to_string();
            // A yes for the rest of the reply isn't always on offer between them.
            let is_permission = options.first().is_some_and(|it| it == ALLOW) && options.last().is_some_and(|it| it == DENY);
            let kind = if is_permission { AlertKind::Approval } else { AlertKind::Question };
            let ask = if is_permission {
                Ask::Permission { request_id: request_id.clone() }
            } else {
                Ask::Question { request_id: request_id.clone(), options }
            };
            add(state, News { id: Some(request_id), ask: Some(ask), ..News::new(thread_id, kind, text("question")) });
        }
        "approval_required" => match serde_json::from_value(event["approval"].clone()) {
            Ok(approval) => add_approval(state, thread_id, approval),
            Err(e) => tracing::warn!("an approval could not be read: {e}"),
        },
        "lane_updated" if text("status") == "awaiting_approval" => {
            let lane_id = text("lane_id");
            let pending = state.store.list_pending_approvals().unwrap_or_default();
            if let Some(approval) = pending.into_iter().find(|approval| approval.lane_id.as_deref() == Some(lane_id)) {
                add_approval(state, thread_id, approval);
            }
        }
        "lane_updated" => close(state, thread_id, |notice| notice.lane_id.as_deref() == event["lane_id"].as_str()),
        "crew_answered" => {
            let (kind, name) = (if event["failed"] == true { AlertKind::Failed } else { AlertKind::Finished }, text("name"));
            let title = state.store.get_thread(thread_id).ok().flatten().map(|thread| format!("{name} in {}", thread.title));
            let lane_id = Some(text("lane_id").to_string());
            add(state, News { lane_id, title, ..News::new(thread_id, kind, &first_words(text("text"))) });
        }
        "secret_prompt_requested" => {
            let id = event["prompt"]["id"].as_str().map(String::from);
            add(state, News { id, ..News::new(thread_id, AlertKind::Question, "It needs a key. Open NB Code to enter it.") });
        }
        "sign_in_asked" => {
            let ask = &event["ask"];
            let how = match ask["keeper"].as_str() {
                Some(mac) => format!("Confirm it on the screen of {mac}."),
                None if ask["by_fingerprint"] == true => "Give your fingerprint on your computer.".into(),
                None => "Open NB Code to sign in.".to_string(),
            };
            let text = format!("It needs you for {}. {how}", ask["site"].as_str().unwrap_or("a site"));
            let id = ask["id"].as_str().map(String::from);
            add(state, News { id, ..News::new(thread_id, AlertKind::Question, &text) });
        }
        "sign_in_answered" => close(state, thread_id, |notice| notice.id == text("id")),
        "secret_prompt_resolved" => close(state, thread_id, |notice| notice.id == text("prompt_id")),
        "user_input_resolved" | "question_closed" => close(state, thread_id, |notice| notice.id == text("request_id")),
        "stopped" | "approval_decided" => close(state, thread_id, |notice| notice.lane_id.is_none()),
        "turn_complete" => {
            let took = alerts.lock().started.remove(thread_id).map(|start| start.elapsed());
            match text("attention") {
                // Its request came just before this.
                "approval" => {}
                "input" => {
                    let reply = last_reply(state, thread_id);
                    let question = reply.trim().lines().last().unwrap_or_default().to_string();
                    let id = crate::api::last_reply_of(state, thread_id).map(|reply| reply.id).unwrap_or_default();
                    add(state, News { ask: Some(Ask::Reply { id }), ..News::new(thread_id, AlertKind::Question, &question) });
                }
                "error" => add(state, News::new(thread_id, AlertKind::Failed, text("detail"))),
                _ => {
                    let least = Duration::from_secs(alerts.lock().settings.rules().finished_after_secs);
                    if took.is_none_or(|took| took >= least) {
                        let words = first_words(&last_reply(state, thread_id));
                        add(state, News::new(thread_id, AlertKind::Finished, &words));
                    }
                }
            }
        }
        // What was held back is told now. Without that, the time itself is the news.
        "thread_woke" if event["timed"] == true => {
            let has_news = alerts.lock().open.values().any(|notice| notice.thread_id == thread_id);
            if !has_news {
                add(state, News { title: Some("Back from snooze".into()), ..News::new(thread_id, AlertKind::Watched, "") });
            }
        }
        "watched" => add(state, News { title: Some(text("title").into()), ..News::new(thread_id, AlertKind::Watched, text("text")) }),
        _ => {}
    }
}

fn add_approval(state: &AppState, thread_id: &str, approval: nb_core::ApprovalRequest) {
    let ask = Ask::Approval { id: approval.id.clone(), digest: approval.call_digest };
    let news = News::new(thread_id, AlertKind::Approval, &approval.reason);
    add(state, News { lane_id: approval.lane_id, id: Some(approval.id), ask: Some(ask), ..news });
}

fn last_reply(state: &AppState, thread_id: &str) -> String {
    let latest = state.store.list_thread_timeline(thread_id, 6).unwrap_or_default();
    latest.into_iter().rev().find(|item| item.role == "assistant").map(|item| item.content).unwrap_or_default()
}

fn add(state: &AppState, news: News) {
    let Ok(Some(thread)) = state.store.get_thread(&news.thread_id) else {
        return;
    };
    if news.kind.waits() {
        // Also for a helper of the thread, whose request shows nowhere else.
        crate::organize::wake(state, &thread.id, false);
    }
    let project = state.store.get_project(&thread.project_id).ok().flatten().map(|project| project.title).unwrap_or_default();
    let mut inner = state.alerts.lock();
    let rules = inner.settings.rules();
    let quiet = rules.quiet_hours.cover(Local::now().time());
    // What is over when the night ends needs nobody any more.
    if !rules.want(news.kind) || inner.settings.is_muted(&thread.id, &thread.project_id) || (quiet && news.kind == AlertKind::Finished) {
        return;
    }
    if inner.open.values().any(|open| Some(&open.id) == news.id.as_ref()) {
        return;
    }
    let (text, whole) = readable(&news.text);
    let name = if thread.kind == nb_core::ThreadKind::Master { project.clone() } else { thread.title.clone() };
    let title = match (news.kind, &news.title) {
        (_, Some(title)) => readable(title).0,
        (AlertKind::Question, _) => format!("{name} needs an answer"),
        (AlertKind::Approval, _) => format!("{name} needs approval"),
        (AlertKind::Failed, _) => format!("{name} failed"),
        (AlertKind::Finished, _) => format!("{name} is finished"),
        (AlertKind::Watched, None) => name.clone(),
    };
    let place = if news.title.is_some() { format!("{name} · {project}") } else { project };
    let notice = Notice {
        id: news.id.unwrap_or_else(|| new_id("note")),
        thread_id: thread.id.clone(),
        lane_id: news.lane_id,
        kind: news.kind,
        title,
        text: [text, place].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n"),
        whole,
        ask: news.ask,
        since: Instant::now(),
        seen: false,
        shown: false,
        told: HashSet::new(),
    };
    let badge = badge(state, &inner.settings);
    let acts = inner.close(notice.about(), badge);
    inner.open.insert(notice.about().into(), notice);
    drop(inner);
    carry_out(state, acts);
}

fn close(state: &AppState, thread_id: &str, when: impl Fn(&Notice) -> bool) {
    let mut inner = state.alerts.lock();
    let over: Vec<String> =
        inner.open.values().filter(|notice| notice.thread_id == thread_id && when(notice)).map(|notice| notice.about().into()).collect();
    if over.is_empty() {
        return;
    }
    let badge = badge(state, &inner.settings);
    let acts = over.iter().flat_map(|about| inner.close(about, badge)).collect();
    drop(inner);
    carry_out(state, acts);
}

/// Someone snoozed the thread, so they know what it said. Until it wakes, nothing more is told.
pub fn put_off(state: &AppState, thread_id: &str) {
    close(state, thread_id, |_| true);
}

fn is_put_off(state: &AppState, thread_id: &str) -> bool {
    state.store.get_thread(thread_id).is_ok_and(|thread| thread.is_some_and(|thread| thread.place.snoozed_until.is_some()))
}

fn live_with(state: &AppState, is_it: impl Fn(&str) -> bool) -> HashSet<String> {
    let live = state.live_threads.read().expect("live_threads lock");
    live.iter().filter(|(_, (status, _))| is_it(status)).map(|(id, _)| id.clone()).collect()
}

fn lane(state: &AppState, lane_id: &str) -> Option<nb_core::SubagentLane> {
    state.store.get_lane(lane_id).ok().flatten()
}

/// The requests of helpers, each with the thread it works for.
fn helpers_that_wait(state: &AppState) -> Vec<(String, nb_core::ApprovalRequest)> {
    let pending = state.store.list_pending_approvals().unwrap_or_default().into_iter();
    let of = |approval: &nb_core::ApprovalRequest| {
        lane(state, approval.lane_id.as_ref()?).filter(|lane| lane.status == "awaiting_approval")?.parent_thread_id
    };
    pending.filter_map(|approval| Some((of(&approval)?, approval))).collect()
}

/// Threads that wait for someone or went wrong, themselves or a helper of theirs, as the app shows them.
fn waiting(state: &AppState) -> HashSet<String> {
    let mut waiting = live_with(state, |status| matches!(status, "input" | "approval" | "attention" | "error"));
    waiting.extend(helpers_that_wait(state).into_iter().map(|(thread_id, _)| thread_id));
    waiting.retain(|id| !is_put_off(state, id));
    waiting
}

/// How many threads need someone. Muted ones don't count.
fn badge(state: &AppState, settings: &AlertSettings) -> usize {
    let needs_someone = |id: &String| {
        let thread = state.store.get_thread(id).ok().flatten();
        thread.is_some_and(|thread| thread.status != "archived" && !settings.is_muted(id, &thread.project_id))
    };
    waiting(state).iter().filter(|id| needs_someone(id)).count()
}

impl Notice {
    /// The helper that asks, otherwise the thread. A helper's request must not push away what the thread itself or
    /// another helper waits for.
    fn about(&self) -> &str {
        self.lane_id.as_ref().unwrap_or(&self.thread_id)
    }

    /// What can be answered right in the notice. Nothing when it hides or cuts what would be answered.
    fn actions(&self, rules: &AlertRules) -> Value {
        let button = |action: &str, title: &str| json!({ "action": action, "title": title });
        match &self.ask {
            _ if rules.hide_text => json!([]),
            Some(Ask::Permission { .. } | Ask::Approval { .. }) if self.whole => {
                json!([button("approve", "Approve"), button("deny", DENY)])
            }
            Some(Ask::Question { options, .. }) if (1..=2).contains(&options.len()) && self.whole => {
                let buttons = options.iter().enumerate().map(|(at, option)| button(&format!("option:{at}"), option));
                buttons.collect()
            }
            Some(Ask::Question { .. } | Ask::Reply { .. }) => {
                json!([{ "action": "reply", "type": "text", "title": "Reply", "placeholder": "Your answer" }])
            }
            _ => json!([]),
        }
    }

    fn words(&self, rules: &AlertRules) -> (String, String) {
        if !rules.hide_text {
            return (self.title.clone(), self.text.clone());
        }
        let what = match self.kind {
            AlertKind::Question => "An agent needs your answer",
            AlertKind::Approval => "An agent needs approval",
            AlertKind::Failed => "A reply failed",
            AlertKind::Finished => "A reply is finished",
            AlertKind::Watched => "There is news in a thread",
        };
        ("NB Code".into(), what.into())
    }

    fn path(&self) -> String {
        let lane = self.lane_id.as_ref().map(|lane| format!("&lane={lane}")).unwrap_or_default();
        format!("/?thread={}{lane}", self.thread_id)
    }

    fn view(&self, rules: &AlertRules, silent: bool) -> Value {
        let (title, body) = self.words(rules);
        json!({
            "id": self.id,
            // Devices tell notices apart by this and send the answer to it.
            "thread_id": self.about(),
            "title": title,
            "body": body,
            "path": self.path(),
            "actions": self.actions(rules),
            "silent": silent,
        })
    }
}

fn test_view(sound: bool) -> Value {
    json!({
        "id": "test",
        "thread_id": "nb-test",
        "title": "Notifications work",
        "body": "This is how NB Code tells you that an agent needs you.",
        "path": "/",
        "actions": [],
        "silent": !sound,
    })
}

/// The form that Apple's devices can show without running anything. The others read the same.
fn push_body(origin: &str, view: &Value, open: &[&String], badge: usize) -> Value {
    json!({
        "web_push": 8030,
        "mutable": true,
        "app_badge": badge,
        "notification": {
            "title": view["title"],
            "body": view["body"],
            "tag": view["thread_id"],
            "silent": view["silent"],
            "navigate": format!("{origin}{}", view["path"].as_str().unwrap_or("/")),
            "data": { "notice": view, "open": open, "badge": badge },
        },
    })
}

impl Inner {
    fn shown_on(&self, device: &str) -> Vec<&String> {
        self.open.iter().filter(|(_, notice)| notice.told.contains(device)).map(|(about, _)| about).collect()
    }

    fn close(&mut self, about: &str, badge: usize) -> Vec<Act> {
        let Some(notice) = self.open.remove(about).filter(|notice| notice.shown) else {
            return Vec::new();
        };
        let mut acts = vec![Act::Pages(json!({ "type": "notice_closed", "threads": [about] }))];
        for device in self.settings.devices.iter().filter(|device| notice.told.contains(&device.id)) {
            // An open page there does it. Apple takes the permission away from an app that gets a message and shows nothing.
            let has_page = self.windows.values().any(|window| window.report.device == device.id);
            let silence_costs = device.push.as_ref().is_none_or(|push| push.endpoint.contains(".push.apple.com/"));
            if !has_page && !silence_costs {
                acts.push(Act::Push {
                    device: device.clone(),
                    notice: None,
                    about: about.into(),
                    body: json!({ "open": self.shown_on(&device.id), "badge": badge }),
                    keep: KEPT,
                    urgent: false,
                });
            }
        }
        acts
    }

    /// Decides who is told now. `now` and `clock` are the same moment, for measuring and on the wall.
    fn settle(
        &mut self,
        now: Instant,
        clock: NaiveTime,
        badge: impl Fn(&AlertSettings) -> usize,
        is_put_off: impl Fn(&str) -> bool,
    ) -> Vec<Act> {
        self.windows.retain(|_, window| now.duration_since(window.heard) < WINDOW_GONE);
        if self.open.is_empty() {
            return Vec::new();
        }
        let rules = self.settings.rules();
        let quiet = rules.quiet_hours.cover(clock);
        let mut acts = Vec::new();
        for about in self.open.keys().cloned().collect::<Vec<_>>() {
            let (mut looked, mut looking) = (false, false);
            let notice = &self.open[&about];
            for window in self.windows.values().filter(|window| window.report.focused && window.shows_thread(&notice.thread_id)) {
                looked |= window.touched > notice.since;
                looking |= window.in_use(now);
            }
            let notice = self.open.get_mut(&about).expect("just listed");
            notice.seen |= looked;
            if notice.seen && !notice.kind.waits() {
                acts.extend(self.close(&about, badge(&self.settings)));
            } else if !notice.shown
                && !notice.seen
                && !looking
                && !quiet
                && now.duration_since(notice.since) >= SETTLE
                && !is_put_off(&notice.thread_id)
            {
                acts.extend(self.show(&about, now, &rules, badge(&self.settings)));
            }
        }
        acts
    }

    fn show(&mut self, about: &str, now: Instant, rules: &AlertRules, badge: usize) -> Vec<Act> {
        // Only one window makes the sound: the one someone used last.
        let latest = |windows: &mut dyn Iterator<Item = &Window>| {
            windows.max_by_key(|w| w.touched).map(|w| (w.report.window.clone(), w.report.device.clone()))
        };
        let chime = latest(&mut self.windows.values().filter(|window| window.report.sound));
        let is_used = |device: &str| self.windows.values().any(|window| window.report.device == device && window.in_use(now));
        let told: Vec<AlertDevice> = self.settings.devices.iter().filter(|device| !is_used(&device.id)).cloned().collect();
        let mut show_in: Vec<String> = Vec::new();
        let pages: HashSet<&String> =
            self.windows.values().filter(|window| window.report.shows).map(|window| &window.report.device).collect();
        for device in pages.into_iter().filter(|device| !is_used(device) && !told.iter().any(|known| known.id == **device)) {
            let window = latest(&mut self.windows.values().filter(|window| window.report.shows && window.report.device == *device));
            show_in.extend(window.map(|(window, _)| window));
        }

        let notice = self.open.get_mut(about).expect("an open notice");
        notice.shown = true;
        notice.told.extend(told.iter().map(|device| device.id.clone()));
        let notice = notice.clone();
        let (keep, urgent) = (
            if matches!(notice.ask, Some(Ask::Question { .. } | Ask::Permission { .. })) { KEPT_QUESTION } else { KEPT },
            notice.kind != AlertKind::Finished,
        );
        let mut acts = Vec::new();
        for device in told {
            let Some(push) = &device.push else { continue };
            let silent = !device.sound || chime.as_ref().is_some_and(|(_, at)| *at == device.id);
            let body = push_body(&push.origin, &notice.view(rules, silent), &self.shown_on(&device.id), badge);
            acts.push(Act::Push { notice: Some(notice.id.clone()), about: about.into(), body, keep, urgent, device });
        }
        acts.push(Act::Pages(json!({
            "type": "notice",
            "notice": notice.view(rules, true),
            "kind": notice.kind,
            "show_in": show_in,
            "chime_in": chime.map(|(window, _)| window),
        })));
        acts
    }
}

fn carry_out(state: &AppState, acts: Vec<Act>) {
    for act in acts {
        match act {
            Act::Pages(event) => state.emit_ws_event("", "", event),
            Act::Push { device, .. } if device.website.as_ref().is_some_and(|pairing| !state.web.is_paired(pairing)) => {
                if let Err(e) = state.alerts.forget(&device.id) {
                    tracing::warn!("notification settings: {e:#}");
                }
            }
            Act::Push { device, notice, about, body, keep, urgent } => {
                let alerts = state.alerts.clone();
                let events = state.events_tx.clone();
                tokio::spawn(async move {
                    let message = Message { body, about, keep, urgent };
                    alerts.deliver(device, notice, message, &events, &RETRIES).await;
                });
            }
        }
    }
}

impl Alerts {
    /// For a device that may no longer use this computer.
    pub fn forget_owner_access(&self, node: &str) -> Result<()> {
        self.change(|settings| settings.forget_owner_access(node))
    }

    pub fn forget_node(&self, node: &str) -> Result<()> {
        self.change(|settings| settings.forget_node(node))
    }

    fn forget(&self, id: &str) -> Result<()> {
        self.change(|settings| settings.devices.retain(|device| device.id != id))
    }

    fn push_key(&self) -> Result<String> {
        if let Some(key) = self.settings().push_key {
            return Ok(key);
        }
        let new = web_push::new_key()?;
        self.change(|settings| settings.push_key.get_or_insert(new).clone())
    }

    /// Sends one message and remembers what became of it. A notice is tried again for as long as it is open.
    async fn deliver(
        &self,
        device: AlertDevice,
        notice: Option<String>,
        message: Message,
        events: &broadcast::Sender<Arc<Value>>,
        waits: &[Duration],
    ) {
        let (Some(address), Ok(key)) = (&device.push, self.push_key()) else {
            return;
        };
        let mut left = waits.iter();
        let problem = loop {
            match web_push::send(&key, address, &message).await {
                Ok(()) => break None,
                Err(Failure::Gone) => {
                    tracing::info!("{} no longer takes notifications", device.name);
                    let forgotten = self.change(|settings| settings.devices.retain(|known| known.push != device.push));
                    if let Err(e) = forgotten {
                        tracing::warn!("notification settings: {e:#}");
                    }
                    return;
                }
                Err(Failure::Refused(why)) => break Some(why),
                Err(Failure::Later(why)) => {
                    // Without internet, an open page on this computer still gets its notice.
                    if left.len() == waits.len()
                        && let Some(window) = self.page_of(&device.id)
                    {
                        let view = &message.body["notification"]["data"]["notice"];
                        let event = json!({ "type": "notice", "notice": view, "show_in": [window], "chime_in": null });
                        let _ = events.send(Arc::new(json!({ "thread_id": "", "project_id": "", "event": event })));
                    }
                    let Some(wait) = left.next() else { break Some(why) };
                    tokio::time::sleep(*wait).await;
                    let is_open = notice.as_ref().is_none_or(|id| self.lock().open.get(&message.about).is_some_and(|open| open.id == *id));
                    if !is_open || self.lock().settings.devices.iter().all(|known| known.id != device.id) {
                        return;
                    }
                }
            }
        };
        if let Some(why) = &problem {
            tracing::warn!("a notification did not reach {}: {why}", device.name);
        }
        self.note_problem(&device.id, problem, events);
    }

    fn page_of(&self, device: &str) -> Option<String> {
        let inner = self.lock();
        inner
            .windows
            .values()
            .filter(|window| window.report.device == device)
            .max_by_key(|window| window.touched)
            .map(|window| window.report.window.clone())
    }

    fn note_problem(&self, device: &str, problem: Option<String>, events: &broadcast::Sender<Arc<Value>>) {
        if !self.settings().devices.iter().any(|known| known.id == device && known.problem != problem) {
            return;
        }
        let saved = self.change(|settings| {
            for known in settings.devices.iter_mut().filter(|known| known.id == device) {
                known.problem = problem.clone();
            }
        });
        if let Err(e) = saved {
            tracing::warn!("notification settings: {e:#}");
        }
        let _ = events.send(Arc::new(json!({ "thread_id": "", "project_id": "", "event": { "type": "alerts_changed" } })));
    }
}

pub fn spawn(state: Arc<AppState>) {
    let mut events = state.events_tx.subscribe();
    tokio::spawn(async move {
        add_what_waits(&state);
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    Ok(message) => take_in(&state, &message),
                    Err(RecvError::Lagged(missed)) => {
                        tracing::warn!("notifications missed {missed} events");
                        forget_answered(&state);
                        add_what_waits(&state);
                    }
                    Err(RecvError::Closed) => return,
                },
                _ = tick.tick() => {
                    close_deleted(&state);
                    let acts = state.alerts.lock().settle(Instant::now(), Local::now().time(), |settings| badge(&state, settings), |id| is_put_off(&state, id));
                    carry_out(&state, acts);
                }
            }
        }
    });
}

/// A notice about a thread that was deleted, or is not in a restored backup, would lead nowhere.
fn close_deleted(state: &AppState) {
    let open: HashSet<String> = state.alerts.lock().open.values().map(|notice| notice.thread_id.clone()).collect();
    for thread_id in open.iter().filter(|id| matches!(state.store.get_thread(id), Ok(None))) {
        close(state, thread_id, |_| true);
    }
}

/// Opens the notices that are missing after a restart, or after events were lost. One that was held back until the
/// morning would otherwise never be told, and an answer given in one from before would not count.
fn add_what_waits(state: &AppState) {
    let is_wanted = |id: &str| {
        state
            .store
            .get_thread(id)
            .is_ok_and(|thread| thread.is_some_and(|thread| thread.status != "archived" && thread.place.snoozed_until.is_none()))
    };
    let questions: Vec<_> =
        state.pending_inputs.read().expect("pending_inputs lock").values().map(|(question, _)| question.clone()).collect();
    for question in questions.into_iter().filter(|question| is_wanted(&question.thread_id)) {
        let event = json!({ "type": "user_input_required", "request_id": question.request_id, "question": question.question, "options": question.options });
        take_in(state, &json!({ "thread_id": question.thread_id, "event": event }));
    }
    // Nobody wants to hear of one from last week at every start. The number on the icon still counts it.
    let recent = Utc::now() - KEPT;
    for (thread_id, approval) in helpers_that_wait(state).into_iter().filter(|(id, approval)| approval.created_at > recent && is_wanted(id))
    {
        add_approval(state, &thread_id, approval);
    }
}

/// Closes what was dealt with while events were lost.
fn forget_answered(state: &AppState) {
    let open: Vec<Notice> = state.alerts.lock().open.values().cloned().collect();
    let asked: HashSet<String> =
        state.pending_inputs.read().expect("pending_inputs lock").values().map(|(question, _)| question.request_id.clone()).collect();
    let pending: HashSet<String> =
        state.store.list_pending_approvals().unwrap_or_default().into_iter().map(|approval| approval.id).collect();
    for notice in open {
        let is_over = match &notice.ask {
            Some(Ask::Question { request_id, .. } | Ask::Permission { request_id }) => !asked.contains(request_id),
            Some(Ask::Approval { id, .. }) => !pending.contains(id),
            _ => state.is_busy(&notice.thread_id),
        };
        if is_over {
            close(state, &notice.thread_id, |open| open.id == notice.id);
        }
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/alerts", get(settings_api))
        .route("/api/alerts/rules", put(rules_api))
        .route("/api/alerts/muted", put(muted_api))
        .route("/api/alerts/menu-bar", put(menu_bar_api))
        .route("/api/alerts/key", get(key_api))
        .route("/api/alerts/devices/renew", post(renew_api))
        .route("/api/alerts/devices/{id}", put(device_api).delete(forget_device_api))
        .route("/api/alerts/devices/{id}/test", post(test_api))
        .route("/api/alerts/threads/{about}/answer", post(answer_api))
        .route("/api/alerts/threads/{thread_id}/tell", post(tell_api))
        .route("/api/alerts/desktop", get(desktop_api))
}

fn saved(state: &AppState, change: Result<()>) -> Response {
    match change {
        Ok(()) => {
            state.emit_ws_event("", "", json!({ "type": "alerts_changed" }));
            settings_view(state).into_response()
        }
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

fn settings_view(state: &AppState) -> Json<Value> {
    let settings = state.alerts.settings();
    let threads: Vec<Value> = settings
        .muted_threads
        .iter()
        .filter_map(|id| state.store.get_thread(id).ok().flatten())
        .map(|t| json!({ "id": t.id, "title": t.title }))
        .collect();
    let projects: Vec<Value> = settings
        .muted_projects
        .iter()
        .filter_map(|id| state.store.get_project(id).ok().flatten())
        .map(|p| json!({ "id": p.id, "title": p.title }))
        .collect();
    let devices: Vec<Value> = settings
        .devices
        .iter()
        .map(|device| json!({ "id": device.id, "name": device.name, "sound": device.sound, "added_at": device.added_at, "problem": device.problem, "desktop_app": device.push.is_none() }))
        .collect();
    Json(json!({
        "rules": settings.rules(),
        "rules_saved": settings.rules.is_some(),
        "muted_threads": threads,
        "muted_projects": projects,
        "devices": devices,
        "desktop_app_from_before": settings.desktop_app_from_before,
        "menu_bar": !settings.no_menu_bar,
        // Whatever else a device still shows is over.
        "open": state.alerts.lock().open.values().filter(|notice| notice.shown).map(Notice::about).collect::<Vec<_>>(),
    }))
}

async fn settings_api(State(state): State<Arc<AppState>>) -> Json<Value> {
    settings_view(&state)
}

async fn rules_api(State(state): State<Arc<AppState>>, Json(rules): Json<AlertRules>) -> Response {
    if let Err(e) = rules.validate() {
        return fail(StatusCode::BAD_REQUEST, e);
    }
    saved(&state, state.alerts.change(|settings| settings.rules = Some(rules)))
}

#[derive(Deserialize)]
struct MutedReq {
    thread_id: Option<String>,
    project_id: Option<String>,
    muted: bool,
}

async fn muted_api(State(state): State<Arc<AppState>>, Json(req): Json<MutedReq>) -> Response {
    let known = match (&req.thread_id, &req.project_id) {
        (Some(id), _) => matches!(state.store.get_thread(id), Ok(Some(_))),
        (None, Some(id)) => matches!(state.store.get_project(id), Ok(Some(_))),
        (None, None) => false,
    };
    if !known {
        return fail(StatusCode::NOT_FOUND, "There is no such thread or project.");
    }
    let changed = state.alerts.change(|settings| {
        let (list, id) = match (req.thread_id, req.project_id) {
            (Some(id), _) => (&mut settings.muted_threads, id),
            (None, id) => (&mut settings.muted_projects, id.unwrap_or_default()),
        };
        if req.muted {
            list.insert(id)
        } else {
            list.remove(&id)
        };
        // Deleted ones only take up room.
        settings.muted_threads.retain(|id| !matches!(state.store.get_thread(id), Ok(None)));
        settings.muted_projects.retain(|id| !matches!(state.store.get_project(id), Ok(None)));
    });
    let open: Vec<String> = state.alerts.lock().open.values().map(|notice| notice.thread_id.clone()).collect();
    for thread_id in open {
        let project = state.store.get_thread(&thread_id).ok().flatten().map(|thread| thread.project_id).unwrap_or_default();
        if state.alerts.is_muted(&thread_id, &project) {
            close(&state, &thread_id, |_| true);
        }
    }
    saved(&state, changed)
}

#[derive(Deserialize)]
struct MenuBarReq {
    on: bool,
}

async fn menu_bar_api(State(state): State<Arc<AppState>>, Json(req): Json<MenuBarReq>) -> Response {
    saved(&state, state.alerts.change(|settings| settings.no_menu_bar = !req.on))
}

async fn key_api(State(state): State<Arc<AppState>>) -> Response {
    match state.alerts.push_key().and_then(|key| web_push::public_key(&key)) {
        Ok(key) => Json(json!({ "key": key })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct DeviceReq {
    name: String,
    sound: bool,
    push: Option<PushAddress>,
}

async fn device_api(
    State(state): State<Arc<AppState>>,
    from: Option<Extension<AllowedDevice>>,
    linked: Option<Extension<LinkedDevice>>,
    website: Option<Extension<PairedWebsite>>,
    Path(id): Path<String>,
    Json(req): Json<DeviceReq>,
) -> Response {
    if let Some(Err(e)) = req.push.as_ref().map(web_push::check) {
        return fail(StatusCode::BAD_REQUEST, e);
    }
    let device = AlertDevice {
        id,
        name: crate::app_view::clip(&req.name, 60),
        owner_only: from.as_ref().is_some_and(|d| d.owner_only()),
        node: from.map(|Extension(device)| device.id).or(linked.map(|Extension(device)| device.id)),
        website: website.map(|Extension(website)| website.token_id),
        push: req.push,
        sound: req.sound,
        added_at: Utc::now(),
        problem: None,
    };
    saved(&state, state.alerts.change(|settings| settings.put_device(device)))
}

async fn forget_device_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    saved(&state, state.alerts.forget(&id))
}

#[derive(Deserialize)]
struct RenewReq {
    old_endpoint: String,
    push: PushAddress,
}

/// A browser gave its copy of the app a new address, which can happen at any time.
async fn renew_api(
    State(state): State<Arc<AppState>>,
    from: Option<Extension<AllowedDevice>>,
    linked: Option<Extension<LinkedDevice>>,
    Json(req): Json<RenewReq>,
) -> Response {
    if let Err(e) = web_push::check(&req.push) {
        return fail(StatusCode::BAD_REQUEST, e);
    }
    let changed = state.alerts.change(|settings| {
        for device in &mut settings.devices {
            if device.push.as_ref().is_some_and(|push| push.endpoint == req.old_endpoint) {
                device.push = Some(req.push.clone());
                device.owner_only = from.as_ref().is_some_and(|d| d.owner_only());
                device.node = from
                    .as_ref()
                    .map(|Extension(device)| device.id.clone())
                    .or_else(|| linked.as_ref().map(|Extension(device)| device.id.clone()));
            }
        }
    });
    saved(&state, changed)
}

async fn test_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let Some(device) = state.alerts.settings().devices.into_iter().find(|device| device.id == id) else {
        return fail(StatusCode::NOT_FOUND, "Notifications are off on this device.");
    };
    let Some(address) = &device.push else {
        state.alerts.lock().test = Some(Instant::now());
        return Json(json!({ "ok": true })).into_response();
    };
    let number = badge(&state, &state.alerts.settings());
    let body = push_body(&address.origin, &test_view(device.sound), &state.alerts.lock().shown_on(&device.id), number);
    let key = match state.alerts.push_key() {
        Ok(key) => key,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    let problem = match web_push::send(
        &key,
        address,
        &Message { body, about: "nb-test".into(), keep: Duration::from_secs(60), urgent: true },
    )
    .await
    {
        Ok(()) => None,
        Err(Failure::Gone) => {
            let forgotten = state.alerts.change(|settings| settings.devices.retain(|known| known.id != device.id));
            let _ = saved(&state, forgotten);
            return fail(StatusCode::GONE, "This device no longer takes notifications from NB Code. Turn them on again.");
        }
        Err(Failure::Later(why) | Failure::Refused(why)) => Some(why),
    };
    state.alerts.note_problem(&device.id, problem.clone(), &state.events_tx);
    match problem {
        None => Json(json!({ "ok": true })).into_response(),
        Some(why) => fail(StatusCode::BAD_GATEWAY, why),
    }
}

#[derive(Deserialize)]
struct AnswerReq {
    notice: String,
    action: String,
    #[serde(default)]
    text: String,
}

/// An answer given in a notice. It counts once, and only for the request that the notice showed.
async fn answer_api(State(state): State<Arc<AppState>>, Path(about): Path<String>, Json(req): Json<AnswerReq>) -> Response {
    if req.action == "reply" && req.text.trim().is_empty() {
        return fail(StatusCode::BAD_REQUEST, "Nothing was written, so nothing was sent.");
    }
    let number = badge(&state, &state.alerts.settings());
    // Taken away before anything is done with it, so a second answer finds nothing to answer.
    let taken = {
        let mut inner = state.alerts.lock();
        let rules = inner.settings.rules();
        let offers = |notice: &&Notice| {
            notice.actions(&rules).as_array().is_some_and(|all| all.iter().any(|offer| offer["action"] == req.action.as_str()))
        };
        let notice = inner.open.get(&about).filter(|notice| notice.id == req.notice && notice.shown).filter(offers);
        notice
            .and_then(|notice| Some((notice.ask.clone()?, notice.thread_id.clone())))
            .map(|(ask, thread_id)| (ask, thread_id, inner.close(&about, number)))
    };
    let Some((ask, thread_id, acts)) = taken else {
        return fail(StatusCode::CONFLICT, OUT_OF_DATE);
    };
    carry_out(&state, acts);
    let approve = req.action == "approve";
    let reply_id = if let Ask::Reply { id } = &ask { Some(id.clone()) } else { None };
    let (request_id, answer) = match ask {
        Ask::Approval { id, digest } => {
            let is_same = state
                .store
                .list_pending_approvals()
                .unwrap_or_default()
                .iter()
                .any(|pending| pending.id == id && pending.call_digest == digest);
            if !is_same {
                return fail(StatusCode::CONFLICT, OUT_OF_DATE);
            }
            return decide_approval(State(state), Path(id), Json(DecideApprovalReq { approved: approve })).await.into_response();
        }
        Ask::Permission { request_id } => (Some(request_id), if approve { ALLOW } else { DENY }.to_string()),
        Ask::Question { request_id, options } => {
            let option = req.action.strip_prefix("option:").and_then(|at| options.get(at.parse::<usize>().ok()?));
            (Some(request_id), option.cloned().unwrap_or(req.text))
        }
        Ask::Reply { .. } => (None, req.text),
    };
    submit_thread_input_api(State(state), Path(thread_id), Json(ThreadInputReq { answer, request_id, reply_id })).await.into_response()
}

#[derive(Deserialize)]
struct TellReq {
    title: String,
    #[serde(default)]
    text: String,
}

/// For agents: something happened that a person wanted to hear about.
async fn tell_api(State(state): State<Arc<AppState>>, Path(thread_id): Path<String>, Json(req): Json<TellReq>) -> Response {
    let Ok(Some(thread)) = state.store.get_thread(&thread_id) else {
        return fail(StatusCode::NOT_FOUND, "thread not found");
    };
    if req.title.trim().is_empty() {
        return fail(StatusCode::BAD_REQUEST, "say in the title what happened");
    }
    let settings = state.alerts.settings();
    let outcome = if !settings.rules().watched {
        "Not sent: the user turned off notifications like this one."
    } else if settings.is_muted(&thread.id, &thread.project_id) {
        "Not sent: the user muted this thread."
    } else if settings.devices.is_empty() {
        "Shown in NB Code only: the user has not turned on notifications on any device."
    } else {
        "The user is told, unless they are looking at this thread right now or have quiet hours."
    };
    state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "watched", "title": req.title.trim(), "text": req.text.trim() }));
    Json(json!({ "ok": true, "outcome": outcome })).into_response()
}

#[derive(Debug, Serialize, PartialEq)]
struct DesktopThread {
    id: String,
    title: String,
    project: String,
    waits: bool,
}

#[derive(Deserialize)]
struct DesktopQuery {
    #[serde(default)]
    seen: String,
    /// The system does not let the desktop app show anything.
    #[serde(default)]
    blocked: bool,
}

/// What the desktop app shows outside its window: notices, the number on its icon and the menu bar item. The
/// answer waits until something is different from what the app has `seen`.
async fn desktop_api(State(state): State<Arc<AppState>>, Query(query): Query<DesktopQuery>) -> Json<Value> {
    let until = Instant::now() + LONG_POLL;
    if let Some(device) = state.alerts.settings().devices.into_iter().find(|device| device.push.is_none()) {
        state.alerts.note_problem(&device.id, query.blocked.then(|| BLOCKED.into()), &state.events_tx);
    }
    loop {
        // Heard from here on, so that nothing gets lost while the view is made.
        let mut hurry = std::pin::pin!(state.alerts.hurry.notified());
        hurry.as_mut().enable();
        let mut view = desktop_view(&state);
        let version = hex::encode(&<sha2::Sha256 as sha2::Digest>::digest(view.to_string())[..8]);
        if version != query.seen || Instant::now() > until {
            view["version"] = version.into();
            return Json(view);
        }
        let _ = tokio::time::timeout(TICK, hurry).await;
    }
}

fn desktop_view(state: &AppState) -> Value {
    let settings = state.alerts.settings();
    let waiting = waiting(state);
    let mut busy = live_with(state, |status| status == "working");
    let helpers: Vec<String> = state.running_lanes.read().expect("running_lanes lock").keys().cloned().collect();
    busy.extend(helpers.iter().filter_map(|id| lane(state, id)?.parent_thread_id));
    let mut threads: Vec<DesktopThread> = busy
        .union(&waiting)
        .filter_map(|id| {
            let thread = state.store.get_thread(id).ok().flatten().filter(|thread| thread.status != "archived")?;
            let project = state.store.get_project(&thread.project_id).ok().flatten()?.title;
            Some(DesktopThread { id: thread.id, title: thread.title, project, waits: waiting.contains(id) })
        })
        .collect();
    // A steady order, so that the answer is only new when something is.
    threads.sort_by(|a, b| (&a.project, &a.title, &a.id).cmp(&(&b.project, &b.title, &b.id)));
    let badge = badge(state, &settings);
    let rules = settings.rules();
    let inner = state.alerts.lock();
    let now = Instant::now();
    let device = settings.devices.iter().find(|device| device.push.is_none());
    let mut notices = Vec::new();
    if let Some(device) = device {
        let chimes = inner
            .windows
            .values()
            .any(|window| window.report.device == device.id && window.report.sound && now.duration_since(window.heard) < WINDOW_GONE);
        let silent = !device.sound || chimes;
        notices.extend(inner.open.values().filter(|notice| notice.told.contains(&device.id)).map(|notice| notice.view(&rules, silent)));
        notices.extend(inner.test.filter(|asked| now.duration_since(*asked) < TEST).map(|_| test_view(device.sound)));
    }
    let go_to = inner.go_to.as_ref().filter(|(_, _, since)| now.duration_since(*since) < GO_TO);
    let go_to = go_to.map(|(id, path, _)| json!({ "id": id, "path": path }));
    json!({ "go_to": go_to, "notices": notices, "notify": device.is_some(), "threads": threads, "badge": badge, "menu_bar": !settings.no_menu_bar })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::tests::make_test_state;
    use crate::web_push::tests::Copy;
    use axum::body::Bytes;
    use nb_core::ApprovalRequest;

    const PHONE: &str = "https://web.push.apple.com/phone";
    const LAPTOP: &str = "https://push.example/laptop";

    fn device(id: &str, endpoint: Option<&str>) -> AlertDevice {
        let push = endpoint.map(|endpoint| Copy::new().address(endpoint));
        AlertDevice {
            id: id.into(),
            name: id.into(),
            node: None,
            owner_only: false,
            website: None,
            push,
            sound: true,
            added_at: Utc::now(),
            problem: None,
        }
    }

    fn notice(thread: &str, kind: AlertKind, since: Instant) -> Notice {
        Notice {
            id: format!("note-{thread}"),
            thread_id: thread.into(),
            lane_id: None,
            kind,
            title: format!("{thread} says"),
            text: "Which one?".into(),
            whole: true,
            ask: None,
            since,
            seen: false,
            shown: false,
            told: HashSet::new(),
        }
    }

    /// A day in which only the times given to `at` pass.
    struct Day {
        inner: Inner,
        start: Instant,
    }

    impl Day {
        fn new(devices: Vec<AlertDevice>) -> Self {
            let inner = Inner { settings: AlertSettings { devices, ..Default::default() }, ..Default::default() };
            Self { inner, start: Instant::now() + Duration::from_secs(3600) }
        }

        fn time(&self, secs: u64) -> Instant {
            self.start + Duration::from_secs(secs)
        }

        fn happens(&mut self, secs: u64, thread: &str, kind: AlertKind) {
            self.inner.open.insert(thread.into(), notice(thread, kind, self.time(secs)));
        }

        fn window(&mut self, secs: u64, connection: u64, device: &str, on_screen: &str, focused: bool, idle_secs: u64) {
            let report = WindowReport {
                window: format!("w{connection}"),
                device: device.into(),
                threads: vec![on_screen.into()],
                focused,
                hidden: false,
                idle_ms: 0,
                shows: false,
                sound: true,
            };
            let touched = self.time(secs) - Duration::from_secs(idle_secs);
            self.inner.windows.insert(connection, Window { report, heard: self.time(secs), touched });
        }

        fn at(&mut self, secs: u64, clock: &str) -> Told {
            let clock = NaiveTime::parse_from_str(clock, "%H:%M").unwrap();
            Told::from(self.inner.settle(self.time(secs), clock, |_| 1, |_| false))
        }
    }

    #[derive(Debug, Default, PartialEq)]
    struct Told {
        /// Device, thread and whether it makes a sound.
        pushed: Vec<(String, String, bool)>,
        /// Devices told that a notice is over.
        closed: Vec<String>,
        shows: Vec<String>,
        chimes: Option<String>,
        pages_close: Vec<String>,
    }

    impl From<Vec<Act>> for Told {
        fn from(acts: Vec<Act>) -> Self {
            let mut told = Self::default();
            for act in acts {
                match act {
                    Act::Push { device, body, about, notice: Some(_), .. } => {
                        told.pushed.push((device.id, about, body["notification"]["silent"] == false));
                    }
                    Act::Push { device, .. } => told.closed.push(device.id),
                    Act::Pages(event) if event["type"] == "notice" => {
                        told.shows.extend(serde_json::from_value::<Vec<String>>(event["show_in"].clone()).unwrap());
                        told.chimes = event["chime_in"].as_str().map(String::from);
                    }
                    Act::Pages(event) => told.pages_close.extend(serde_json::from_value::<Vec<String>>(event["threads"].clone()).unwrap()),
                }
            }
            told
        }
    }

    fn sent(device: &str, thread: &str, sound: bool) -> (String, String, bool) {
        (device.into(), thread.into(), sound)
    }

    #[test]
    fn a_thread_someone_looks_at_needs_no_notice() {
        let mut day = Day::new(vec![device("phone", Some(PHONE))]);
        day.window(0, 1, "laptop", "a", true, 0);
        day.happens(10, "a", AlertKind::Finished);
        assert_eq!(day.at(15, "12:00"), Told::default());
        day.window(16, 1, "laptop", "a", true, 0);
        assert_eq!(day.at(17, "12:00"), Told::default());
        assert!(day.inner.open.is_empty(), "they saw it");
    }

    #[test]
    fn someone_who_walked_away_is_told_after_all() {
        let mut day = Day::new(vec![device("phone", Some(PHONE))]);
        day.window(0, 1, "laptop", "a", true, 0);
        day.happens(10, "a", AlertKind::Question);
        assert_eq!(day.at(40, "12:00"), Told::default());
        day.window(170, 1, "laptop", "a", true, 170);
        assert_eq!(day.at(171, "12:00"), Told::default());
        day.window(182, 1, "laptop", "a", true, 182);
        assert_eq!(day.at(183, "12:00").pushed, [sent("phone", "a", true)]);
        assert_eq!(day.at(184, "12:00"), Told::default(), "once is enough");
    }

    #[test]
    fn a_window_that_fell_asleep_does_not_count() {
        let mut day = Day::new(vec![device("phone", Some(PHONE))]);
        day.window(0, 1, "laptop", "a", true, 0);
        day.happens(10, "a", AlertKind::Finished);
        assert_eq!(day.at(45, "12:00"), Told::default());
        assert_eq!(day.at(51, "12:00").pushed, [sent("phone", "a", true)]);
    }

    #[test]
    fn every_device_is_told_and_one_window_makes_the_sound() {
        let mut day = Day::new(vec![device("phone", Some(PHONE)), device("laptop", Some(LAPTOP)), device("desk", None)]);
        day.window(0, 1, "laptop", "b", false, 60);
        day.window(0, 2, "laptop", "c", false, 30);
        day.happens(0, "a", AlertKind::Failed);
        assert_eq!(day.at(1, "12:00"), Told::default(), "the next message may be about to start");
        let told = day.at(2, "12:00");
        assert_eq!(told.pushed, [sent("phone", "a", true), sent("laptop", "a", false)]);
        assert_eq!(told.chimes.as_deref(), Some("w2"));
        assert!(told.shows.is_empty());
        assert_eq!(day.inner.shown_on("desk"), ["a"]);
    }

    #[test]
    fn a_device_in_use_shows_it_in_the_app() {
        let mut day = Day::new(vec![device("phone", Some(PHONE)), device("laptop", Some(LAPTOP))]);
        day.window(0, 1, "laptop", "b", true, 5);
        day.happens(0, "a", AlertKind::Question);
        let told = day.at(2, "12:00");
        assert_eq!(told.pushed, [sent("phone", "a", true)]);
        assert_eq!(told.chimes.as_deref(), Some("w1"));
    }

    #[test]
    fn an_open_page_shows_it_when_nothing_else_on_that_device_does() {
        let mut day = Day::new(vec![device("phone", Some(PHONE))]);
        for (connection, idle) in [(1, 60), (2, 30)] {
            day.window(0, connection, "tablet", "b", false, idle);
            day.window(0, connection + 2, "phone", "b", false, idle);
        }
        day.inner.windows.values_mut().for_each(|window| window.report.shows = true);
        day.happens(0, "a", AlertKind::Failed);
        let told = day.at(2, "12:00");
        assert_eq!(told.shows, ["w2"]);
        assert_eq!(told.pushed.len(), 1);
    }

    #[test]
    fn what_still_waits_after_quiet_hours_is_told_then() {
        let mut day = Day::new(vec![device("phone", Some(PHONE))]);
        let mut rules = AlertRules::default();
        rules.quiet_hours.on = true;
        day.inner.settings.rules = Some(rules);
        day.happens(0, "a", AlertKind::Question);
        assert_eq!(day.at(5, "22:00"), Told::default());
        assert_eq!(day.at(30_000, "07:59"), Told::default());
        assert_eq!(day.at(30_060, "08:00").pushed, [sent("phone", "a", true)]);
    }

    #[test]
    fn a_notice_goes_away_everywhere_and_never_costs_a_phone_its_permission() {
        let mut day = Day::new(vec![device("phone", Some(PHONE)), device("laptop", Some(LAPTOP)), device("tablet", Some(LAPTOP))]);
        for thread in ["a", "b"] {
            day.happens(0, thread, AlertKind::Question);
        }
        assert_eq!(day.at(2, "12:00").pushed.len(), 6);
        day.window(3, 1, "tablet", "c", false, 0);
        let acts = day.inner.close("a", 1);
        let Some(Act::Push { body, .. }) = acts.iter().find(|act| matches!(act, Act::Push { .. })) else { panic!("{acts:?}") };
        assert_eq!(body["open"], json!(["b"]));
        let told = Told::from(acts);
        assert_eq!(told.closed, ["laptop"], "the tablet has a page open, and Apple counts messages that show nothing");
        assert_eq!(told.pages_close, ["a"]);

        day.happens(4, "c", AlertKind::Question);
        assert!(day.inner.close("c", 1).is_empty(), "nobody was told about it");
    }

    #[test]
    fn only_what_can_be_read_to_its_end_can_be_approved() {
        assert_eq!(readable("Run  `ls`\n\n in  src"), ("Run `ls`\nin src".into(), true));
        for hidden in ["rm -rf / \u{202e}sl", "ls\u{200b} -l", &"x".repeat(181), &"a\n".repeat(6)] {
            assert!(!readable(hidden).1, "{hidden:?}");
        }
        assert_eq!(readable(&"é".repeat(400)).0.chars().count(), LONGEST_TEXT);
        assert!(!readable("rm \u{202e}x").0.contains('\u{202e}'));

        let rules = AlertRules::default();
        let actions = |notice: &Notice, rules: &AlertRules| {
            let actions = notice.actions(rules);
            actions.as_array().unwrap().iter().map(|action| action["action"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        let ask = Some(Ask::Permission { request_id: "r".into() });
        let approval = Notice { ask, ..notice("a", AlertKind::Approval, Instant::now()) };
        assert_eq!(actions(&approval, &rules), ["approve", "deny"]);
        assert!(actions(&Notice { whole: false, ..approval.clone() }, &rules).is_empty());
        let hiding = AlertRules { hide_text: true, ..Default::default() };
        assert!(actions(&approval, &hiding).is_empty());
        assert!(!approval.view(&hiding, false).to_string().contains("a says"));

        let question = |options: &[&str]| Notice {
            ask: Some(Ask::Question { request_id: "r".into(), options: options.iter().map(|o| o.to_string()).collect() }),
            ..approval.clone()
        };
        assert_eq!(actions(&question(&["Yes", "No"]), &rules), ["option:0", "option:1"]);
        assert_eq!(actions(&question(&["Red", "Green", "Blue"]), &rules), ["reply"]);
        assert_eq!(actions(&question(&[]), &rules), ["reply"]);
    }

    #[test]
    fn the_first_words_of_a_reply_come_without_its_marks() {
        assert_eq!(first_words("\n## **Done**\n\nAll `42` tests pass."), "Done");
        assert_eq!(first_words("- Fixed the `login` page"), "Fixed the login page");
        assert_eq!(first_words(""), "");
    }

    #[test]
    fn only_a_desktop_app_from_before_signs_up_by_itself() {
        let dir = std::env::temp_dir().join(new_id("nb-alerts"));
        let file = |name: &str| dir.join(name);
        assert!(Alerts::open(file("old"), true).settings().desktop_app_from_before);
        assert!(!Alerts::open(file("new"), false).settings().desktop_app_from_before);
        assert!(!Alerts::open(file("new"), true).settings().desktop_app_from_before, "used before, but not before this version");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn open(state: &AppState, thread: &str) -> Option<Notice> {
        state.alerts.lock().open.get(thread).cloned()
    }

    fn told(state: &AppState, thread: &str, event: Value) -> Option<AlertKind> {
        take_in(state, &json!({ "thread_id": thread, "event": event }));
        open(state, thread).map(|notice| notice.kind)
    }

    #[tokio::test]
    async fn each_event_opens_or_closes_the_notice_of_its_thread() {
        let (state, project, thread) = make_test_state();
        let id = thread.id.as_str();
        let started = json!({ "type": "meta", "started": true });
        let done = json!({ "type": "turn_complete", "attention": "done" });
        assert_eq!(told(&state, id, started.clone()), None);
        assert_eq!(told(&state, id, done.clone()), None, "it took no time");
        state.alerts.lock().started.insert(id.into(), Instant::now().checked_sub(Duration::from_secs(21)).unwrap());
        assert_eq!(told(&state, id, done.clone()), Some(AlertKind::Finished));
        assert_eq!(told(&state, id, started.clone()), None, "the next reply runs");
        assert_eq!(
            told(&state, id, json!({ "type": "turn_complete", "attention": "error", "detail": "No credit" })),
            Some(AlertKind::Failed)
        );
        assert!(open(&state, id).unwrap().text.starts_with("No credit\n"));

        let ask = json!({ "type": "user_input_required", "request_id": "q1", "question": "Which?", "options": [] });
        assert_eq!(told(&state, id, ask.clone()), Some(AlertKind::Question));
        assert_eq!(told(&state, id, json!({ "type": "user_input_resolved", "request_id": "q0" })), Some(AlertKind::Question));
        assert_eq!(told(&state, id, json!({ "type": "user_input_resolved", "request_id": "q1" })), None);
        for options in [&nb_providers::permission::OPTIONS[..], &[ALLOW, DENY]] {
            let permission =
                json!({ "type": "user_input_required", "request_id": "q2", "question": "Claude wants to run ls", "options": options });
            assert_eq!(told(&state, id, permission), Some(AlertKind::Approval), "{options:?}");
            assert_eq!(told(&state, id, json!({ "type": "stopped" })), None);
        }
        assert_eq!(told(&state, id, json!({ "type": "watched", "title": "CI failed" })), Some(AlertKind::Watched));
        state.alerts.looked_at(id);
        assert!(open(&state, id).unwrap().seen);

        state.alerts.change(|settings| settings.muted_projects.insert(project.id.clone())).unwrap();
        told(&state, id, started);
        assert_eq!(told(&state, id, ask.clone()), None, "muted");
        state.alerts.change(|settings| settings.muted_projects.clear()).unwrap();
        state.alerts.change(|settings| settings.rules = Some(AlertRules { needs_you: false, ..Default::default() })).unwrap();
        assert_eq!(told(&state, id, ask), None, "turned off");
        assert_eq!(told(&state, "gone", done), None);
    }

    #[tokio::test]
    async fn a_snoozed_thread_is_silent_until_it_wakes() {
        use nb_core::organize::Organize;
        let (state, project, _) = make_test_state();
        let id = state.store.create_thread(&project.id, nb_core::ThreadKind::Task, "Header".into(), None, None, None, None).unwrap().id;
        let id = id.as_str();
        state.alerts.change(|settings| settings.put_device(device("desk", None))).unwrap();
        let mut events = state.events_tx.subscribe();
        // What the notice of the thread says a moment later, after everything that happened reached it.
        let mut shown = || {
            while let Ok(message) = events.try_recv() {
                take_in(&state, &message);
            }
            let acts = state.alerts.lock().settle(Instant::now() + SETTLE, NaiveTime::MIN, |_| 1, |id| is_put_off(&state, id));
            carry_out(&state, acts);
            desktop_view(&state)["notices"][0]["title"].as_str().map(String::from)
        };
        let happens = |event: Value| state.emit_ws_event(id, &project.id, event);
        let snooze = || {
            crate::organize::organize(&state, id, &Organize::Snooze { until: (Utc::now() + chrono::Duration::hours(1)).to_rfc3339() })
                .unwrap()
        };
        let time_comes = || crate::organize::wake(&state, id, true);
        let failed = json!({ "type": "watched", "title": "CI failed" });

        happens(failed.clone());
        assert_eq!(shown().as_deref(), Some("CI failed"));
        state.set_thread_activity(id, "error", "No credit");
        assert_eq!(desktop_view(&state)["badge"], 1);
        snooze();
        assert_eq!((shown(), &desktop_view(&state)["badge"]), (None, &json!(0)), "they know");
        happens(failed.clone());
        assert_eq!(shown(), None, "held back");
        time_comes();
        assert_eq!(shown().as_deref(), Some("CI failed"));

        snooze();
        time_comes();
        assert_eq!(shown().as_deref(), Some("Back from snooze"));

        snooze();
        let approval = ApprovalRequest { lane_id: Some("helper".into()), ..pending(&state, &project.id, id, "one") };
        happens(json!({ "type": "approval_required", "approval": approval }));
        assert_eq!(shown().as_deref(), Some("Header needs approval"), "its helper can't go on");
        assert!(!is_put_off(&state, id));

        state.alerts.change(|settings| settings.muted_threads.insert(id.into())).unwrap();
        snooze();
        time_comes();
        assert_eq!(shown(), None, "still muted");
    }

    fn request(project: &str, thread: &str, digest: &str) -> ApprovalRequest {
        ApprovalRequest {
            id: new_id("appr"),
            project_id: project.into(),
            thread_id: Some(thread.into()),
            lane_id: None,
            tool_name: "bash".into(),
            canonical_args_json: "{}".into(),
            observation_digest: None,
            call_digest: digest.into(),
            reason: "Run `make deploy`".into(),
            status: "pending".into(),
            created_at: Utc::now(),
            decided_at: None,
        }
    }

    fn pending(state: &AppState, project: &str, thread: &str, digest: &str) -> ApprovalRequest {
        let request = request(project, thread, digest);
        state.store.create_approval(&request).unwrap();
        request
    }

    #[tokio::test]
    async fn every_helper_that_waits_is_told_about() {
        let (state, project, thread) = make_test_state();
        let id = thread.id.as_str();
        let ask = |lane: &str| {
            let approval = ApprovalRequest { lane_id: Some(lane.into()), ..pending(&state, &project.id, id, lane) };
            told(&state, id, json!({ "type": "approval_required", "approval": approval }));
            approval.id
        };
        let waits = |id: &str| state.alerts.lock().open.values().any(|notice| notice.id == id);
        let (first, second) = (ask("one"), ask("two"));
        assert!(waits(&first) && waits(&second), "the second helper pushed the first one's request away");
        told(&state, id, json!({ "type": "turn_complete", "attention": "error", "detail": "No credit" }));
        assert!(waits(&first) && waits(&second), "their parent's own news did");
        told(&state, id, json!({ "type": "lane_updated", "lane_id": "one", "status": "running" }));
        assert!(!waits(&first) && waits(&second));
    }

    #[tokio::test]
    async fn what_waits_is_told_after_a_restart() {
        use nb_core::organize::Organize;
        let (state, project, _) = make_test_state();
        let epoch = state.store.get_active_epoch(&project.id).unwrap().id;
        let asked = |title: &str, hours_ago: i64| {
            let thread =
                state.store.create_thread(&project.id, nb_core::ThreadKind::Task, title.into(), None, None, None, None).unwrap().id;
            let lane = nb_core::SubagentLane {
                id: format!("lane-{title}"),
                project_id: project.id.clone(),
                parent_epoch_id: epoch.clone(),
                parent_thread_id: Some(thread.clone()),
                parent_lane_id: None,
                depth: 0,
                crew_id: None,
                by_agent: false,
                start_commit: None,
                start_tree: None,
                agent_role: nb_core::AgentRole::Builder,
                title: title.into(),
                prompt: String::new(),
                provider_id: "p".into(),
                model: "m".into(),
                effort: "high".into(),
                worktree_path: None,
                branch: None,
                status: "awaiting_approval".into(),
                activity_detail: None,
                gates: vec![],
                receipt: None,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            state.store.create_lane(&lane).unwrap();
            let request = ApprovalRequest {
                id: new_id("appr"),
                lane_id: Some(lane.id),
                created_at: Utc::now() - chrono::Duration::hours(hours_ago),
                ..request(&project.id, &thread, title)
            };
            state.store.create_approval(&request).unwrap();
            (thread, request.id)
        };
        let ((_, new), (_, old), (snoozed, later)) = (asked("new", 9), asked("old", 30), asked("snoozed", 1));
        let until = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
        crate::organize::organize(&state, &snoozed, &Organize::Snooze { until }).unwrap();
        assert_eq!(waiting(&state).len(), 2);

        add_what_waits(&state);
        let told = |id: &str| state.alerts.lock().open.values().any(|notice| notice.id == id);
        assert!(told(&new) && !told(&old) && !told(&later));
        assert!(is_put_off(&state, &snoozed));
        let before = open(&state, "lane-new").unwrap().since;
        add_what_waits(&state);
        assert_eq!(open(&state, "lane-new").unwrap().since, before, "once is enough");
    }

    #[tokio::test]
    async fn a_thread_that_is_deleted_or_archived_takes_its_notice_along() {
        let (state, project, _) = make_test_state();
        let [gone, kept] = ["Gone", "Kept"].map(|title| {
            state.store.create_thread(&project.id, nb_core::ThreadKind::Task, title.into(), None, None, None, None).unwrap().id
        });
        for id in [&gone, &kept] {
            told(&state, id, json!({ "type": "watched", "title": "CI failed" }));
        }
        state.store.delete_thread(&gone).unwrap();
        close_deleted(&state);
        assert!(open(&state, &gone).is_none() && open(&state, &kept).is_some());

        told(&state, &kept, json!({ "type": "turn_complete", "attention": "input" }));
        crate::organize::organize(&state, &kept, &nb_core::organize::Organize::Settle).unwrap();
        assert!(open(&state, &kept).is_some(), "its question can still be answered");
        crate::organize::organize(&state, &kept, &nb_core::organize::Organize::Archive).unwrap();
        assert!(open(&state, &kept).is_none());
    }

    async fn answer(state: &Arc<AppState>, thread: &str, notice: &str, action: &str) -> StatusCode {
        let req = AnswerReq { notice: notice.into(), action: action.into(), text: "blue".into() };
        answer_api(State(state.clone()), Path(thread.into()), Json(req)).await.status()
    }

    fn show(state: &AppState, thread: &str) {
        state.alerts.lock().open.get_mut(thread).unwrap().shown = true;
    }

    #[tokio::test]
    async fn an_approval_by_notice_counts_once_and_only_for_what_it_showed() {
        let (state, project, thread) = make_test_state();
        let id = thread.id.as_str();
        let ask = |request: &ApprovalRequest| {
            told(&state, id, json!({ "type": "approval_required", "approval": request }));
        };
        let first = pending(&state, &project.id, id, "one");
        ask(&first);
        assert_eq!(answer(&state, id, &first.id, "deny").await, StatusCode::CONFLICT, "nobody has seen it");
        show(&state, id);
        assert_eq!(answer(&state, id, "another", "deny").await, StatusCode::CONFLICT);
        assert_eq!(answer(&state, id, &first.id, "option:0").await, StatusCode::CONFLICT, "not offered");
        assert_eq!(answer(&state, id, &first.id, "deny").await, StatusCode::OK);
        assert_eq!(answer(&state, id, &first.id, "approve").await, StatusCode::CONFLICT, "a second answer");
        assert!(state.store.list_pending_approvals().unwrap().is_empty());

        // The notice names another call than the one that waits under this id.
        let second = pending(&state, &project.id, id, "two");
        ask(&ApprovalRequest { call_digest: "other".into(), ..second.clone() });
        show(&state, id);
        assert_eq!(answer(&state, id, &second.id, "approve").await, StatusCode::CONFLICT);
        assert_eq!(state.store.list_pending_approvals().unwrap().len(), 1);

        // Answered in the app while the notice was on its way.
        ask(&second);
        show(&state, id);
        state.store.decide_approval(&second.id, false).unwrap();
        assert_eq!(answer(&state, id, &second.id, "approve").await, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn a_reply_in_a_notice_reaches_the_question_it_belongs_to() {
        let (state, _, thread) = make_test_state();
        let id = thread.id.as_str();
        let (question, given) = state.request_thread_input(id, "Which colour?".into(), vec![], None);
        let event = json!({ "type": "user_input_required", "request_id": question.request_id, "question": "Which colour?", "options": [] });
        told(&state, id, event);
        show(&state, id);
        let empty = AnswerReq { notice: question.request_id.clone(), action: "reply".into(), text: " ".into() };
        assert_eq!(answer_api(State(state.clone()), Path(id.into()), Json(empty)).await.status(), StatusCode::BAD_REQUEST);
        assert_eq!(answer(&state, id, &question.request_id, "reply").await, StatusCode::OK, "it can still be answered");
        assert_eq!(given.await.unwrap(), "blue");
        assert_eq!(answer(&state, id, &question.request_id, "reply").await, StatusCode::CONFLICT);

        // The reply ended with a question, and before the answer came the agent asked another one.
        told(&state, id, json!({ "type": "turn_complete", "attention": "input" }));
        let notice = open(&state, id).unwrap().id;
        show(&state, id);
        let (_, mut newer) = state.request_thread_input(id, "Delete the branch?".into(), vec![], None);
        assert_eq!(answer(&state, id, &notice, "reply").await, StatusCode::CONFLICT);
        assert!(newer.try_recv().is_err(), "it would have answered the wrong question");
    }

    /// A push service that answers with the given codes, one after the other, and keeps what it got.
    async fn push_service(codes: &[u16]) -> (String, Arc<Mutex<Vec<Bytes>>>) {
        let (codes, got) = (Arc::new(Mutex::new(codes.to_vec())), Arc::new(Mutex::new(Vec::new())));
        let keeps = got.clone();
        let take = move |body: Bytes| {
            keeps.lock().unwrap().push(body);
            let code = codes.lock().unwrap().remove(0);
            async move { StatusCode::from_u16(code).unwrap() }
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/send/1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, Router::new().route("/send/1", post(take))).await });
        (address, got)
    }

    #[tokio::test]
    async fn a_notice_is_tried_again_and_a_device_that_is_gone_is_forgotten() {
        let (state, _, _) = make_test_state();
        let waits = [Duration::from_millis(1); 2];
        let (service, got) = push_service(&[429, 503, 201, 403, 500, 410]).await;
        let copy = Copy::new();
        let phone = AlertDevice { push: Some(copy.address(&service)), ..device("phone", None) };
        state.alerts.change(|settings| settings.put_device(phone.clone())).unwrap();
        state.alerts.lock().open.insert("a".into(), notice("a", AlertKind::Question, Instant::now()));
        let send = |notice: &str| {
            let message = Message { body: json!({ "hello": 1 }), about: "a".into(), keep: KEPT, urgent: true };
            state.alerts.deliver(phone.clone(), Some(notice.into()), message, &state.events_tx, &waits)
        };
        let problem = || state.alerts.settings().devices[0].problem.clone();

        send("note-a").await;
        assert_eq!((got.lock().unwrap().len(), problem()), (3, None));
        let body = got.lock().unwrap()[2].clone();
        assert_eq!(copy.read(&body), json!({ "hello": 1 }));

        send("note-a").await;
        assert!(problem().unwrap().contains("403"), "told in Settings");
        send("answered meanwhile").await;
        assert_eq!(got.lock().unwrap().len(), 5, "no second try for what is over");
        send("note-a").await;
        assert!(state.alerts.settings().devices.is_empty());
    }

    #[tokio::test]
    async fn a_website_hears_nothing_more_once_its_pairing_ended() {
        let (state, _, _) = make_test_state();
        state.web.configure(Some(true), None).unwrap();
        let (_, pairing) = state.web.create_token("Laptop", &crate::web_pairing::Scope::ALL, 1).unwrap();
        let (service, got) = push_service(&[201]).await;
        let push = Some(Copy::new().address(&service));
        let website = AlertDevice { website: Some(pairing.id.clone()), push, ..device("website", None) };
        state.alerts.change(|settings| settings.put_device(website.clone())).unwrap();
        let tell = || {
            let (device, about) = (website.clone(), "a".into());
            carry_out(&state, vec![Act::Push { device, notice: None, about, body: json!({}), keep: KEPT, urgent: true }]);
        };
        tell();
        while got.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        state.web.revoke_token(&pairing.id).unwrap();
        tell();
        assert!(state.alerts.settings().devices.is_empty(), "it stays signed up");
    }

    #[tokio::test]
    async fn without_a_connection_an_open_page_shows_it() {
        let (state, _, _) = make_test_state();
        let phone = AlertDevice { push: Some(Copy::new().address("http://127.0.0.1:9/")), ..device("laptop", None) };
        state.alerts.change(|settings| settings.put_device(phone.clone())).unwrap();
        state.alerts.window_said(1, r#"{ "window": "w1", "device": "laptop" }"#);
        let mut events = state.events_tx.subscribe();
        let view = notice("a", AlertKind::Failed, Instant::now()).view(&AlertRules::default(), false);
        let message = Message { body: push_body("", &view, &[], 0), about: "a".into(), keep: KEPT, urgent: true };
        state.alerts.deliver(phone, None, message, &state.events_tx, &[]).await;
        let event = events.recv().await.unwrap();
        assert_eq!((&event["event"]["show_in"], &event["event"]["notice"]["title"]), (&json!(["w1"]), &json!("a says")));
        assert!(state.alerts.settings().devices[0].problem.is_some());
        state.alerts.window_closed(1);
        assert!(state.alerts.page_of("laptop").is_none());
    }

    #[tokio::test]
    async fn the_desktop_app_hears_at_once_what_to_open() {
        let (state, ..) = make_test_state();
        let ask = |seen: &str| desktop_api(State(state.clone()), Query(DesktopQuery { seen: seen.into(), blocked: false }));
        let Json(before) = ask("").await;
        assert_eq!(before["go_to"], Value::Null);
        let since = Instant::now();
        let (Json(after), ()) = tokio::join!(ask(before["version"].as_str().unwrap()), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            state.alerts.go_to("/?thread=a".into());
        });
        assert!(since.elapsed() < TICK, "{:?}", since.elapsed());
        assert_eq!(after["go_to"]["path"], "/?thread=a");
        let first = after["go_to"]["id"].clone();
        state.alerts.go_to("/?thread=a".into());
        assert_ne!(desktop_view(&state)["go_to"]["id"], first, "asked again, it opens again");
        state.alerts.lock().go_to.as_mut().unwrap().2 = Instant::now() - GO_TO;
        assert_eq!(desktop_view(&state)["go_to"], Value::Null, "too late");
    }

    #[tokio::test]
    async fn the_desktop_app_hears_of_notices_and_who_works() {
        let (state, _, thread) = make_test_state();
        let id = thread.id.as_str();
        state.set_thread_activity(id, "approval", "Needs approval");
        let view = desktop_view(&state);
        assert_eq!((&view["notify"], &view["badge"], &view["threads"][0]["waits"]), (&json!(false), &json!(1), &json!(true)));
        state.alerts.change(|settings| settings.put_device(device("desk", None))).unwrap();
        told(&state, id, json!({ "type": "watched", "title": "CI failed" }));
        assert_eq!(desktop_view(&state)["notices"], json!([]), "not decided yet");
        let acts = state.alerts.lock().settle(Instant::now() + SETTLE, Local::now().time(), |_| 1, |_| false);
        carry_out(&state, acts);
        assert_eq!(desktop_view(&state)["notices"][0]["title"], "CI failed");
        state.alerts.change(|settings| settings.muted_threads.insert(id.into())).unwrap();
        assert_eq!(desktop_view(&state)["badge"], 0);
    }
}
