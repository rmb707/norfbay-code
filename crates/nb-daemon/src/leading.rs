//! A thread whose agent opens others leads them: it hears by itself what becomes of each, so it never has to wait or look.
//! The person sees them under it, and answers there what they ask.

use crate::access::ByAgent;
use crate::api::{MasterMessageReq, fail};
use crate::orchestrator::AppState;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use nb_core::{ApprovalRequest, SubagentLane, Thread, ThreadTreeNode, TimelineItem, TurnMode, is_quiet_reply, new_id};
use nb_providers::outside_tools;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::broadcast::{Receiver, error::RecvError};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// Threads that end at nearly the same moment are one message. Whoever waits for one with a tool has it by then.
const TOGETHER: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 4 });
/// The rest is there to read. Many threads together must not fill the conversation of the one that leads them.
const REPLY_CHARS: usize = 6_000;
/// So many messages of its threads in a row, without a word of the person, look like two agents that answer each other.
const WITHOUT_THE_PERSON: usize = 80;

/// Who stopped a thread, in the details of its last message.
pub const STOPPED_BY: &str = "stopped_by";

/// The `kind` of what an agent says to the person while it works.
pub const TOLD: &str = "told";

pub struct Leading {
    changed: UnboundedSender<String>,
    heard: std::sync::Mutex<Option<UnboundedReceiver<String>>>,
    /// The threads that an update stopped and that haven't gone on yet. Many take their turn, which can last minutes.
    come_back: std::sync::Mutex<HashSet<String>>,
    /// The app is about to be replaced. What it stopped for that is not done, and a leader that hears of it now would
    /// start a reply that is cut off as well. The next start tells what is left to tell.
    closes: AtomicBool,
}

impl Default for Leading {
    fn default() -> Self {
        let (changed, heard) = unbounded_channel();
        Self { changed, heard: std::sync::Mutex::new(Some(heard)), come_back: Default::default(), closes: AtomicBool::new(false) }
    }
}

/// What a leader hears of one of its threads.
struct News {
    /// A name for it, so that nothing is told twice.
    what: String,
    words: String,
    /// The thread waits for an answer. That can't wait until its own threads are through.
    asks: bool,
    blocked: bool,
}

/// Something a thread can't go on without: a question of its agent, or an approval that it or one of its helpers waits for.
#[derive(Debug, Clone, Serialize)]
pub struct Need {
    pub kind: &'static str,
    pub id: String,
    pub summary: String,
    pub created_at: DateTime<Utc>,
}

/// Something ended in a thread, or it waits for someone.
pub fn changed(state: &AppState, thread_id: &str) {
    let _ = state.leading.changed.send(thread_id.into());
}

/// Tells nobody anything until the app has started again.
pub fn app_closes(state: &AppState) {
    state.leading.closes.store(true, Ordering::Release);
}

/// The app starts. These threads go on by themselves in a moment, so what an update cut off is not their last word.
pub fn come_back(state: &AppState, threads: impl IntoIterator<Item = String>) {
    state.leading.closes.store(false, Ordering::Release);
    state.leading.come_back.lock().expect("come_back lock").extend(threads);
}

/// The thread went on after the update, or it could not.
pub fn is_back(state: &AppState, thread_id: &str) {
    if state.leading.come_back.lock().expect("come_back lock").remove(thread_id) {
        changed(state, thread_id);
    }
}

/// Nothing is left to go on with, for example because the update took too long.
pub fn all_are_back(state: &AppState) {
    let left = std::mem::take(&mut *state.leading.come_back.lock().expect("come_back lock"));
    left.iter().for_each(|id| changed(state, id));
}

/// Tells every leader what its threads did, for as long as the app runs. First comes what happened while it was closed.
pub fn watch(state: Arc<AppState>) {
    let Some(mut heard) = state.leading.heard.lock().expect("leading lock").take() else { return };
    for thread in state.store.threads_with_a_leader().unwrap_or_default() {
        changed(&state, &thread.id);
    }
    tokio::spawn(hear_of_helpers(state.clone(), state.events_tx.subscribe()));
    tokio::spawn(async move {
        while let Some(first) = heard.recv().await {
            tokio::time::sleep(TOGETHER).await;
            let mut ids = vec![first];
            while let Ok(more) = heard.try_recv() {
                if !ids.contains(&more) {
                    ids.push(more);
                }
            }
            pass_on(&state, ids).await;
        }
    });
}

/// A thread isn't done while its helpers work, so the end of each of them is looked at like that of a reply.
async fn hear_of_helpers(state: Arc<AppState>, mut events: Receiver<Arc<Value>>) {
    loop {
        match events.recv().await {
            Ok(it) => {
                let event = &it["event"];
                let still_works = matches!(event["status"].as_str(), Some("running" | "queued"));
                if event["type"] == "lane_updated"
                    && !still_works
                    && let Some(thread) = it["thread_id"].as_str()
                {
                    changed(&state, thread);
                }
            }
            Err(RecvError::Lagged(_)) => {
                for thread in state.store.threads_with_a_leader().unwrap_or_default() {
                    changed(&state, &thread.id);
                }
            }
            Err(RecvError::Closed) => return,
        }
    }
}

/// Tells the leaders of these threads what is new of them.
pub(crate) async fn pass_on(state: &Arc<AppState>, mut ids: Vec<String>) {
    if state.leading.closes.load(Ordering::Acquire) {
        return;
    }
    let mut news: BTreeMap<String, Vec<(String, String, bool)>> = BTreeMap::new();
    let mut at = 0;
    while let Some(id) = ids.get(at).cloned() {
        at += 1;
        let Ok(Some(thread)) = state.store.get_thread(&id) else { continue };
        let leader = if state.store.is_mission_worker(&id) {
            state
                .store
                .mission_master(&thread.project_id)
                .and_then(|id| state.store.get_thread(&id).ok().flatten())
                .filter(|t| t.id != thread.id)
        } else {
            None
        };
        let Some(leader) = leader.or_else(|| leader_of(state, &thread)) else { continue };
        // A paused Project Manager Bot stays quiet for ordinary managed threads,
        // but never drops a mission worker's return if the same thread is also Master.
        if !state.store.is_mission_worker(&thread.id)
            && state.store.project_manager_by_thread(&leader.id).ok().flatten().is_some_and(|m| !m.enabled)
        {
            continue;
        }
        // One of its own can have ended a moment ago, and its message is still on the way.
        for led in state.store.led_threads(&id).unwrap_or_default() {
            if !ids.contains(&led.id) {
                ids.push(led.id);
            }
        }
        let Some(it) = news_of(state, &thread) else { continue };
        // One the person stopped doesn't go on with this, so with the last of its threads it is done.
        if crate::api::is_stopped(state, &leader.id) && !ids.contains(&leader.id) {
            ids.push(leader.id.clone());
        }
        if state.store.leader_knows(&thread.id, &it.what).unwrap_or(false) {
            if !it.asks && state.store.is_mission_worker(&thread.id) {
                let blocked = it.blocked;
                if let Err(error) = state.store.mission_return(&thread.id, blocked, &it.words) {
                    tracing::warn!("Could not file worker result: {error}");
                    let _ = state.store.leader_knows(&thread.id, "");
                    continue;
                }
                state.board_changed(&thread.project_id);
                if crate::project_work::held(state, &leader.id)
                    || (!blocked && state.store.mission_busy(&thread.project_id) && !crate::project_work::running(state, &leader.id))
                {
                    continue;
                }
                let summary = if blocked {
                    format!("[From Vision & Tracker] Worker {} needs attention. Read its blocker on the shared board.", thread.id)
                } else {
                    "[From Vision & Tracker] Work returned. Review and integrate the current milestone on the shared board.".into()
                };
                let events = news.entry(leader.id).or_default();
                if !events.iter().any(|(_, s, _)| s == &summary) {
                    events.push((thread.id, summary, blocked));
                }
                continue;
            }
            let note = outside_tools::note_on(&state.store, [thread.id.as_str()]);
            let message = crate::fleet_harness::from_thread(&thread.id, &thread.title) + &note + &it.words;
            news.entry(leader.id).or_default().push((thread.id, message, it.asks));
        }
    }
    // One that is about to hear from its own threads goes on, so it isn't done yet.
    let goes_on: Vec<String> = news.keys().filter(|leader| !crate::api::is_stopped(state, leader)).cloned().collect();
    for (leader, mut messages) in news {
        messages.retain(|(thread, _, asks)| *asks || !goes_on.contains(thread) || state.store.leader_knows(thread, "").is_err());
        if !messages.is_empty() {
            tell(state, &leader, messages).await;
        }
    }
}

/// The thread that leads this one, as long as it is there.
pub fn leader_of(state: &AppState, thread: &Thread) -> Option<Thread> {
    state.store.get_thread(thread.led_by.as_deref()?).ok().flatten().filter(|leader| leader.status != "archived")
}

/// What its leader has to know of a thread. `None` while it works.
fn news_of(state: &AppState, thread: &Thread) -> Option<News> {
    let lanes = state.store.lanes_of_thread(&thread.id).unwrap_or_default();
    // The oldest comes first, so one that was told stays the news until it is answered.
    if let Some(need) = open_needs(state, thread, &state.store.list_pending_approvals().unwrap_or_default(), &lanes).into_iter().next() {
        let words = if need.kind == "approval" {
            format!(
                "I wait for an approval (`{}`, thread `{}`): {}\n\nOnly the person can give it, and they see it in the app. Go on with \
                 what doesn't depend on it.",
                need.id, thread.id, need.summary
            )
        } else {
            format!(
                "I can't go on without an answer (question `{}`, thread `{}`): {}\n\nThe person sees it in your chat and answers it \
                 there. If you know what settles it, send me that as a message.",
                need.id, thread.id, need.summary
            )
        };
        return Some(News { what: format!("{}:{}", need.kind, need.id), words, asks: true, blocked: true });
    }
    let live = state.live_threads.read().expect("live_threads lock").get(&thread.id).cloned();
    if works(state, &thread.id, &lanes) || live.as_ref().is_some_and(|(status, _)| status == "approval") {
        return None;
    }
    let all = state.store.list_thread_timeline(&thread.id, 60).ok()?;
    let last = all.last()?;
    // What a helper reports can come after the end of the last reply.
    let end = all.iter().rfind(|item| item.role != "receipt").unwrap_or(last);
    let details: Value = serde_json::from_str(&end.metadata_json).unwrap_or_default();
    // One that leads others can end with nothing to say.
    let said_at = all.iter().rposition(|item| item.role == "assistant" && !is_quiet_reply(&item.content));
    let since: Vec<&str> =
        all[said_at.map_or(0, |at| at + 1)..].iter().filter(|item| item.role == "receipt").map(|item| item.content.as_str()).collect();
    let mut said = said_at.map_or("", |at| &all[at].content).to_string();
    if !since.is_empty() {
        said = format!("{said}\n\nWhat my subagents reported after that:\n\n{}", since.join("\n\n"));
    }
    let said = clip(&said);
    // Once the error of a refused reply is no longer shown, someone ended the wait for another try.
    let gave_up = details["failure"].is_object() && live.as_ref().is_none_or(|(status, _)| status != "error");
    let was_stopped =
        thread.stopped_by_person || details["stopped_by_user"] == true || details["kind"] == "stopped" || end.role == "user" || gave_up;
    let words = match live.as_ref().map(|(status, detail)| (status.as_str(), detail.as_str())) {
        Some(("error", why)) => format!("I could not go on: {why}\n\n{said}"),
        _ if was_stopped && !thread.stopped_by_person && details[STOPPED_BY] == "leader" => {
            "An agent stopped me before I was done, not the person. A message starts me again.".into()
        }
        _ if was_stopped => "The person stopped me before I was done. Leave it at that unless they ask for it again.".into(),
        Some(("input", _)) => {
            format!("I ended with a question. Answer it if you can. If only the person can, it shows in your chat.\n\n{said}")
        }
        _ => format!("I'm done.\n\n{said}"),
    };
    let what = if was_stopped { &end.id } else { &last.id };
    let blocked = was_stopped || live.is_some_and(|(status, _)| matches!(status.as_str(), "error" | "input"));
    Some(News { what: what.clone(), words, asks: false, blocked })
}

/// Its leader needs no word of what the thread did so far.
pub fn nothing_new(state: &AppState, thread: &Thread) {
    if let Some(it) = news_of(state, thread) {
        if !it.asks && state.store.mission_return(&thread.id, it.blocked, &it.words).unwrap_or(false) {
            state.board_changed(&thread.project_id);
        }
        let _ = state.store.leader_knows(&thread.id, &it.what);
    }
}

/// The questions and approvals that a thread or one of its helpers waits for in the middle of its work, oldest first.
/// `approvals` are all that are open and `lanes` the helpers of the thread.
fn open_needs(state: &AppState, thread: &Thread, approvals: &[ApprovalRequest], lanes: &[SubagentLane]) -> Vec<Need> {
    let mut found = Vec::new();
    if let Some((asked, _)) = state.pending_inputs.read().expect("pending_inputs lock").get(&thread.id) {
        let options = if asked.options.is_empty() { String::new() } else { format!(" ({})", asked.options.join(" / ")) };
        found.push(Need {
            kind: "question",
            id: asked.request_id.clone(),
            summary: format!("{}{options}", asked.question),
            created_at: DateTime::from_timestamp_millis(asked.created_at_ms).unwrap_or_default(),
        });
    }
    let own: Vec<&ApprovalRequest> =
        approvals.iter().filter(|it| it.lane_id.is_none() && it.thread_id.as_deref() == Some(&thread.id)).collect();
    if !own.is_empty() && !state.is_busy(&thread.id) {
        // Someone who wrote something else instead of an answer left the request behind.
        let all = state.store.list_thread_timeline(&thread.id, 60).unwrap_or_default();
        let ended_so = all.iter().rfind(|item| item.role != "receipt").is_some_and(|item| {
            let details: Value = serde_json::from_str(&item.metadata_json).unwrap_or_default();
            details["awaiting_approval"] == true
        });
        let asked = all.iter().rfind(|item| item.role == "user").map(|item| item.created_at);
        let of_this_reply = own.into_iter().filter(|it| ended_so && asked.is_none_or(|asked| it.created_at >= asked));
        found.extend(of_this_reply.map(|it| approval_need(it, None)));
    }
    let waiting =
        |it: &ApprovalRequest| lanes.iter().find(|lane| it.lane_id.as_ref() == Some(&lane.id) && lane.status == "awaiting_approval");
    found.extend(approvals.iter().filter_map(|it| Some(approval_need(it, Some(waiting(it)?)))));
    found.sort_by_key(|need| need.created_at);
    found
}

fn approval_need(it: &ApprovalRequest, lane: Option<&SubagentLane>) -> Need {
    let who = lane.map(|lane| format!("subagent “{}”: ", lane.title)).unwrap_or_default();
    let summary = nb_core::clip(&format!("{who}{}: {}", it.tool_name, it.reason), 600);
    Need { kind: "approval", id: it.id.clone(), summary, created_at: it.created_at }
}

/// Everything a thread waits for, with the question its last reply ended with.
pub fn needs(state: &AppState, thread: &Thread, approvals: &[ApprovalRequest], lanes: &[SubagentLane]) -> Vec<Need> {
    let mut found = open_needs(state, thread, approvals, lanes);
    let waits = state.live_threads.read().expect("live_threads lock").get(&thread.id).is_some_and(|(status, _)| status == "input");
    if found.is_empty()
        && waits
        && !state.is_busy(&thread.id)
        && let Some(last) = state.store.list_thread_timeline(&thread.id, 1).unwrap_or_default().pop()
        && last.role == "assistant"
    {
        let summary = nb_core::clip(last.content.trim(), 600);
        found.push(Need { kind: "question", id: last.id, summary, created_at: last.created_at });
    }
    found
}

/// Whether a thread works, waits for an answer in the middle of its work, or has helpers or threads of its own that do.
fn goes_on(state: &AppState, id: &str) -> bool {
    works(state, id, &state.store.lanes_of_thread(id).unwrap_or_default())
}

fn works(state: &AppState, id: &str, lanes: &[SubagentLane]) -> bool {
    state.is_busy(id)
        || state.leading.come_back.lock().expect("come_back lock").contains(id)
        || state.pending_inputs.read().expect("pending_inputs lock").contains_key(id)
        || crate::going_on::what(state, id).is_some()
        || crate::retries::waits(state, id)
        || !nb_providers::left_running(id).is_empty()
        || crate::goals::active(state, id).is_some()
        || crate::api::next_message_goes_out(state, id)
        || others_work(state, id, lanes)
}

fn others_work(state: &AppState, id: &str, lanes: &[SubagentLane]) -> bool {
    // Between the end of the last helper and the reply about it, the thread isn't done either.
    lanes.iter().any(SubagentLane::is_at_work)
        || crate::orchestrator::hears_of_helpers_soon(id)
        || state.store.led_threads(id).unwrap_or_default().iter().any(|led| goes_on(state, &led.id))
}

/// Whether helpers of a thread, or threads it leads, are still at work.
pub fn others_work_for(state: &AppState, id: &str) -> bool {
    others_work(state, id, &state.store.lanes_of_thread(id).unwrap_or_default())
}

/// The threads this one leads, and those they lead, each before the ones under it.
pub fn led_below(state: &AppState, id: &str) -> Vec<Thread> {
    let mut found = Vec::new();
    for thread in state.store.led_threads(id).unwrap_or_default() {
        let below = led_below(state, &thread.id);
        found.push(thread);
        found.extend(below);
    }
    found
}

/// What the person can answer in the chat of the leader.
pub fn asks(state: &AppState, tn: &ThreadTreeNode) -> Option<Value> {
    tn.thread.led_by.as_ref()?;
    if let Some((asked, _)) = state.pending_inputs.read().expect("pending_inputs lock").get(&tn.thread.id) {
        return serde_json::to_value(asked).ok();
    }
    if tn.live_status != "input" || state.is_busy(&tn.thread.id) {
        return None;
    }
    let last = state.store.list_thread_timeline(&tn.thread.id, 1).ok()?.pop()?;
    (last.role == "assistant").then(|| json!({ "id": last.id, "reply": last.content }))
}

fn clip(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(REPLY_CHARS) {
        Some((at, _)) => format!("{}\n\n(It goes on. `nb_thread_read` has the rest.)", &text[..at]),
        None => text.into(),
    }
}

/// Hands messages to the agent that leads. One at work reads them at its next step, and one the person stopped once they go on.
async fn tell(state: &Arc<AppState>, leader: &str, news: Vec<(String, String, bool)>) {
    if !crate::api::is_stopped(state, leader) && talk_among_themselves(state, leader) {
        state.set_thread_activity(leader, "input", "Its threads went on for long without you. Say “go on”.");
        return;
    }
    let (threads, messages): (Vec<_>, Vec<_>) = news.into_iter().map(|(thread, message, _)| (thread, message)).unzip();
    let content = messages.join("\n\n");
    let req = MasterMessageReq { content, by_agent: true, never_stop: true, ..Default::default() };
    if let Err((_, Json(why))) = crate::api::hand_over(state, leader, req).await {
        tracing::warn!("thread {leader} could not be told what its threads did: {}", why["error"]);
        for thread in threads {
            let _ = state.store.leader_knows(&thread, "");
        }
        // It doesn't go on after all, which whoever leads it has to know.
        changed(state, leader);
    }
}

fn talk_among_themselves(state: &AppState, leader: &str) -> bool {
    let all = state.store.list_thread_timeline(leader, WITHOUT_THE_PERSON * 4).unwrap_or_default();
    let messages = all.iter().rev().filter(|item| item.role == "user");
    messages.take_while(|item| is_of_an_agent(&item.content)).count() >= WITHOUT_THE_PERSON
}

/// Two messages that arrive together can be one of an agent and one of the person.
fn is_of_an_agent(message: &str) -> bool {
    message.starts_with("[From ") && !message.contains("[From the person]: ")
}

/// Whether there is nothing for the person in a reply: work for the thread that leads this one, or news of its own threads
/// that an agent only took note of.
pub fn is_between_threads(state: &AppState, thread: &Thread, asked: &str) -> bool {
    let is_led = leader_of(state, thread).is_some();
    if thread.mode != TurnMode::Lead && !is_led {
        return false;
    }
    let all = state.store.list_thread_timeline(&thread.id, 200).unwrap_or_default();
    let Some(at) = all.iter().rposition(|item| item.id == asked) else { return false };
    // After a restart or a refusal, or once something in the background has ended, the work goes on for whoever it was for.
    let start = all[..=at].iter().rposition(|item| item.role == "user" && !is_going_on(item)).unwrap_or(at);
    let is_theirs = |item: &TimelineItem| item.role == "user" && !is_of_an_agent(&item.content) && !is_going_on(item);
    let has_news = || all[start..].iter().rfind(|item| item.role == "assistant").is_none_or(|item| !is_quiet_reply(&item.content));
    !all[start..].iter().any(|item| is_theirs(item) || is_told(item)) && (is_led || !has_news())
}

/// Whether the message a turn answers was written by the person, and not by the app, an automation or another thread. Also
/// what the agent told the person since then.
pub fn asked_and_told(state: &AppState, thread: &Thread, asked: &str) -> (bool, String) {
    let all = state.store.list_thread_timeline(&thread.id, 200).unwrap_or_default();
    let Some(at) = all.iter().rposition(|item| item.id == asked) else { return (true, String::new()) };
    let message = &all[at];
    let by_person = !is_of_an_agent(&message.content) && !is_going_on(message) && kind(message) != "automation";
    let told: Vec<_> = all[at..].iter().filter(|item| is_told(item)).map(|item| item.content.as_str()).collect();
    (by_person, told.join("\n"))
}

pub(crate) fn is_going_on(item: &TimelineItem) -> bool {
    let kind = kind(item);
    kind.ends_with("_resume") || [crate::background::KIND, crate::retries::KIND, "goal_check"].contains(&kind.as_str())
}

pub(crate) fn is_told(item: &TimelineItem) -> bool {
    kind(item) == TOLD
}

fn kind(item: &TimelineItem) -> String {
    let details: Value = serde_json::from_str(&item.metadata_json).unwrap_or_default();
    details["kind"].as_str().unwrap_or_default().into()
}

/// What the agent of a thread with a leader is told about it.
pub fn about_leader(state: &AppState, thread: &Thread) -> String {
    let Some(leader) = leader_of(state, thread) else { return String::new() };
    let title = if leader.kind == nb_core::ThreadKind::Master { "Master" } else { &leader.title };
    format!(
        "\n\nThis thread belongs to a larger piece of work that the thread “{}” leads. It gets your last message by itself when you \
         are done: say there what you changed, how you checked it and what is left. Settle yourself what the code, the rules or a look \
         at the documentation settle. Ask the person only what is theirs to decide, such as money, publishing, sign-ins or taste.",
        title.replace(['\n', '“', '”'], " ")
    )
}

#[derive(Deserialize)]
pub struct Led {
    /// The thread that leads from now on, or null for none.
    led_by: Option<String>,
}

pub async fn lead_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<Led>) -> Response {
    let thread = match state.store.set_leader(&id, req.led_by.as_deref()) {
        Ok(Some(thread)) => thread,
        Ok(None) => return fail(StatusCode::NOT_FOUND, "thread not found"),
        Err(e) => return fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    };
    // What it did before is no news.
    nothing_new(&state, &thread);
    state.emit_ws_event(&id, &thread.project_id, json!({ "type": "thread_updated" }));
    Json(json!({ "thread": thread })).into_response()
}

#[derive(Deserialize)]
pub struct Heard {
    by: String,
}

/// The leader has read the thread itself.
pub async fn heard_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<Heard>) -> Response {
    if let Ok(Some(thread)) = state.store.get_thread(&id)
        && thread.led_by.as_deref() == Some(&req.by)
    {
        nothing_new(&state, &thread);
    }
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
pub struct Told {
    text: String,
}

/// Something the agent says to the person right now, while it goes on.
pub async fn tell_api(State(state): State<Arc<AppState>>, _by: ByAgent, Path(id): Path<String>, Json(req): Json<Told>) -> Response {
    let text = req.text.trim();
    if text.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "there is nothing to say");
    }
    let Ok(Some(thread)) = state.store.get_thread(&id) else { return fail(StatusCode::NOT_FOUND, "thread not found") };
    let epoch = match state.store.get_active_epoch(&thread.project_id) {
        Ok(epoch) => epoch,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    let run = state.get_active_run(&id);
    let message = TimelineItem {
        id: new_id("msg"),
        project_id: thread.project_id.clone(),
        epoch_id: epoch.id,
        thread_id: Some(id.clone()),
        lane_id: None,
        role: "assistant".into(),
        content: text.into(),
        metadata_json: json!({ "kind": TOLD }).to_string(),
        tokens_in: 0,
        tokens_out: 0,
        cached_tokens: 0,
        provider_id: Some(run.as_ref().map_or(thread.provider_id, |run| run.provider_id.clone())),
        model: Some(run.map_or(thread.model, |run| run.model)),
        node: None,
        latency_ms: None,
        created_at: chrono::Utc::now(),
    };
    if let Err(e) = state.store.append_timeline(&message) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
    }
    state.emit_ws_event(&id, &thread.project_id, json!({ "type": "told", "message": message }));
    Json(json!({ "ok": true })).into_response()
}
