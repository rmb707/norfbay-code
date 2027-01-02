//! Replaces a thread's older history with a written summary. The messages stay in the thread for
//! people to read; the model reads the summary and whatever came after it.

use crate::api::{CutOffBy, fail, is_stopped, resumable_session, resume_chat};
use crate::fleet_harness::fleet_proxy_origin;
use crate::orchestrator::{AppState, PendingResumeThread, ThreadHold};
use crate::step_words::preparing;
use anyhow::{Context, Result, bail};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig, Thread, TimelineItem, TurnMode, new_id};
use nb_providers::sandbox::SandboxPolicy;
use nb_providers::{ChatMessage, ContextSize, ModelRequest, SUMS_UP, SessionPoint, StreamEvent, TurnOutcome, is_finished};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SUMMARY_MODEL: &str = "local-coder";
/// Reasoning models take minutes on a long transcript.
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(600);
/// How many rows since the last summary a model is given.
pub const HISTORY_ROWS: usize = 200;
/// Summarise before rows start falling out of that window unread.
pub const AUTO_ROWS: usize = 160;
const MAX_ROWS: usize = 400;
const MAX_ROW_CHARS: usize = 6_000;
/// About 90k tokens, inside every local node that takes long prompts.
const MAX_TRANSCRIPT_CHARS: usize = 320_000;
const MIN_MESSAGES: usize = 4;
const MIN_SUMMARY_CHARS: usize = 120;

const INSTRUCTIONS: &str = "You compress a software-engineering conversation so another agent can continue it without \
the original. Write Markdown under these headings, leaving out any that would be empty:\n\
## Goal\n## Decisions and constraints\n## Done (with file paths, commands and results)\n## State right now\n## Next steps\n\
Keep exact names, paths, commands, numbers, error messages and every instruction the user gave. \
State only what the conversation says. Do not address the reader or add commentary.";

/// Context measurements captured at the end of a reply for the unified automatic compaction check.
#[derive(Debug, Clone, Default)]
pub struct AutoCompactCheck {
    pub measured: Option<ContextSize>,
    pub window: i64,
    /// Remaining room for history when NB Code runs the turn itself (`nb_code_runs_the_turn`).
    pub room: Option<i64>,
    /// True if the agent already compacted its own session during this reply.
    pub already_compacted: bool,
}

#[derive(Default)]
pub struct CompactionState {
    /// Threads where the person asked for "Compact now" while a reply or ACP background work ran.
    pending_manual: Mutex<HashSet<String>>,
    /// Threads where automatic compaction is waiting for ACP background work to finish.
    pending_auto: Mutex<HashMap<String, AutoCompactCheck>>,
    /// Last timeline item id at which automatic compaction ran or failed, to enforce `WORK_BETWEEN`.
    last_auto: Mutex<HashMap<String, String>>,
}

impl CompactionState {
    pub fn is_manual_pending(&self, thread_id: &str) -> bool {
        self.pending_manual.lock().expect("pending_manual lock").contains(thread_id)
    }

    pub fn queue_manual(&self, state: &AppState, thread: &Thread) {
        let added = self.pending_manual.lock().expect("pending_manual lock").insert(thread.id.clone());
        if added {
            state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "thread_updated" }));
        }
    }

    pub fn cancel_manual(&self, state: &AppState, thread_id: &str) -> bool {
        let removed = self.pending_manual.lock().expect("pending_manual lock").remove(thread_id);
        if removed && let Ok(Some(thread)) = state.store.get_thread(thread_id) {
            state.emit_ws_event(thread_id, &thread.project_id, json!({ "type": "thread_updated" }));
        }
        removed
    }

    pub fn take_manual(&self, thread_id: &str) -> bool {
        self.pending_manual.lock().expect("pending_manual lock").remove(thread_id)
    }

    pub fn clear_pending(&self, state: &AppState, thread_id: &str) {
        let was_manual = self.pending_manual.lock().expect("pending_manual lock").remove(thread_id);
        self.pending_auto.lock().expect("pending_auto lock").remove(thread_id);
        if was_manual && let Ok(Some(thread)) = state.store.get_thread(thread_id) {
            state.emit_ws_event(thread_id, &thread.project_id, json!({ "type": "thread_updated" }));
        }
    }

    fn defer_auto(&self, thread_id: &str, check: AutoCompactCheck) {
        self.pending_auto.lock().expect("pending_auto lock").insert(thread_id.into(), check);
    }

    fn take_deferred_auto(&self, thread_id: &str) -> Option<AutoCompactCheck> {
        self.pending_auto.lock().expect("pending_auto lock").remove(thread_id)
    }

    fn record_auto_attempt(&self, thread_id: &str, marker_id: String) {
        self.last_auto.lock().expect("last_auto lock").insert(thread_id.into(), marker_id);
    }

    fn last_auto_marker(&self, thread_id: &str) -> Option<String> {
        self.last_auto.lock().expect("last_auto lock").get(thread_id).cloned()
    }

    fn clear_auto_mark(&self, thread_id: &str) {
        self.last_auto.lock().expect("last_auto lock").remove(thread_id);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CompactMode {
    Manual,
    Auto,
    AtAnyCost,
}

/// Non-actionable reasons to skip automatic compaction quietly (a reply began or the thread moved on).
#[derive(Debug)]
struct CompactSkipped(&'static str);

impl std::fmt::Display for CompactSkipped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for CompactSkipped {}

pub async fn compact_api(State(state): State<Arc<AppState>>, Path(thread_id): Path<String>) -> Response {
    let Ok(Some(thread)) = state.store.get_thread(&thread_id) else {
        return fail(StatusCode::NOT_FOUND, "thread not found");
    };
    // During a reply, another between-replies task, or ACP background work, remember the request instead of failing.
    if state.is_busy(&thread_id) || crate::going_on::what(&state, &thread_id).is_some() || nb_providers::has_acp_background_work(&thread_id)
    {
        state.compaction.queue_manual(&state, &thread);
        return (StatusCode::ACCEPTED, Json(json!({ "ok": true, "queued": true, "pending": true }))).into_response();
    }
    state.compaction.take_manual(&thread_id);
    state.compaction.clear_auto_mark(&thread_id);
    let previous = saved_activity(&state, &thread_id);
    let (done, result) = tokio::sync::oneshot::channel();
    crate::going_on::start(&state.clone(), &thread_id.clone(), preparing(SUMS_UP), async move {
        let result = compact(&state, &thread, CompactMode::Manual).await;
        if matches!(&result, Err(e) if e.is::<nb_providers::KeptWentOn>()) {
            // The kept agent started a continuation reply before /compact ran; compact right after it finishes.
            state.compaction.queue_manual(&state, &thread);
        }
        restore_activity(&state, &thread_id, previous);
        let _ = done.send(result);
    });
    match result.await {
        Ok(Ok((summary_chars, compacted_messages))) => Json(json!({
            "ok": true, "summary_chars": summary_chars, "compacted_messages": compacted_messages,
        }))
        .into_response(),
        Ok(Err(e)) if e.is::<nb_providers::KeptWentOn>() => {
            (StatusCode::ACCEPTED, Json(json!({ "ok": true, "queued": true, "pending": true }))).into_response()
        }
        Ok(Err(e)) => fail(StatusCode::CONFLICT, format!("Nothing was changed: {e:#}")),
        Err(_) => fail(StatusCode::CONFLICT, "Nothing was changed: it was stopped"),
    }
}

/// Takes back a remembered "Compact now" request.
pub async fn cancel_compact_api(State(state): State<Arc<AppState>>, Path(thread_id): Path<String>) -> Response {
    let Ok(Some(_)) = state.store.get_thread(&thread_id) else {
        return fail(StatusCode::NOT_FOUND, "thread not found");
    };
    let cancelled = state.compaction.cancel_manual(&state, &thread_id);
    Json(json!({ "ok": true, "cancelled": cancelled })).into_response()
}

/// Runs a remembered manual "Compact now" right after a reply finishes, before queued messages go out.
/// Returns `true` if compaction ran (whether it succeeded or failed).
pub async fn run_pending_manual(state: &Arc<AppState>, thread: &Thread) -> bool {
    if !state.compaction.take_manual(&thread.id) {
        return false;
    }
    if is_stopped(state, &thread.id) || state.stop_was_asked(&thread.id) {
        state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "thread_updated" }));
        return false;
    }
    if nb_providers::has_acp_background_work(&thread.id) {
        // ACP session replacement would lose running workflows; keep waiting until they finish.
        state.compaction.queue_manual(state, thread);
        return false;
    }
    state.compaction.clear_auto_mark(&thread.id);
    state.compaction.take_deferred_auto(&thread.id);
    state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "thread_updated" }));
    // Reload the thread so compaction sees the provider_session_id saved by the reply that just ended.
    let Ok(Some(fresh_thread)) = state.store.get_thread(&thread.id) else {
        return false;
    };
    if let Ok(items) = state.store.list_thread_context(&thread.id, MAX_ROWS)
        && let Some(last_id) = items.last().map(|i| i.id.clone())
    {
        state.compaction.record_auto_attempt(&thread.id, last_id);
    }
    let previous = saved_activity(state, &thread.id);
    let (done, result) = tokio::sync::oneshot::channel();
    let tid = thread.id.clone();
    let state_owned = state.clone();
    crate::going_on::start(state, &thread.id, preparing(SUMS_UP), async move {
        let res = compact(&state_owned, &fresh_thread, CompactMode::Manual).await;
        if matches!(&res, Err(e) if e.is::<nb_providers::KeptWentOn>()) {
            state_owned.compaction.clear_auto_mark(&tid);
            state_owned.compaction.queue_manual(&state_owned, &fresh_thread);
        }
        restore_activity(&state_owned, &tid, previous);
        let _ = done.send(res);
    });
    match result.await {
        Ok(Err(e)) if e.is::<nb_providers::KeptWentOn>() => return false,
        Ok(Err(e)) if !is_stopped(state, &thread.id) => {
            state.say(&thread.id, &format!("Could not compact: {e:#}"), json!({ "kind": "auto_compact_failed" }));
        }
        _ => {}
    }
    true
}

/// Called when ACP background work ends; runs any deferred manual or automatic compaction if no continuation reply took over.
pub fn after_acp_background_ended(state: Arc<AppState>, thread: Thread) {
    let tid = thread.id.clone();
    let has_manual = state.compaction.is_manual_pending(&tid);
    let has_auto = state.compaction.pending_auto.lock().expect("pending_auto lock").contains_key(&tid);
    if !has_manual && !has_auto {
        return;
    }
    tokio::spawn(async move {
        // Let any immediately-following `GoesOn` continuation reply claim the thread first.
        tokio::time::sleep(Duration::from_millis(250)).await;
        if state.is_busy(&tid) || nb_providers::has_acp_background_work(&tid) || is_stopped(&state, &tid) {
            return;
        }
        if state.compaction.is_manual_pending(&tid) {
            run_pending_manual(&state, &thread).await;
        } else if let Some(check) = state.compaction.take_deferred_auto(&tid) {
            run_auto_if_needed(&state, &tid, check).await;
        }
    });
}

fn saved_activity(state: &AppState, thread_id: &str) -> Option<(String, String)> {
    state.live_threads.read().expect("live_threads lock").get(thread_id).filter(|(status, _)| status != "working").cloned()
}

fn restore_activity(state: &AppState, thread_id: &str, previous: Option<(String, String)>) {
    if state.is_busy(thread_id) {
        return;
    }
    if is_stopped(state, thread_id) {
        state.clear_thread_activity(thread_id);
        return;
    }
    match previous {
        Some((status, detail)) => state.set_thread_activity(thread_id, &status, detail),
        None => state.clear_thread_activity(thread_id),
    }
}

/// `room` is what the model's window leaves for the conversation, in tokens.
fn nearly_full(items: &[TimelineItem], room: i64, percent: u8) -> bool {
    let percent = nb_core::sanitize_auto_compact_percent(percent) as i128;
    let tokens: usize = items.iter().map(|i| i.told().len() / 4).sum();
    // With no room at all, a shorter conversation doesn't fit either.
    items.len() >= AUTO_ROWS || (room > 0 && (tokens as i128) * 100 >= (room as i128) * percent)
}

/// Decides whether the measured context (or estimated room for API/local models) has reached `percent`.
fn needs_auto_compact(items: &[TimelineItem], check: &AutoCompactCheck, percent: u8) -> bool {
    let pct = nb_core::sanitize_auto_compact_percent(percent) as i128;
    if let Some(ctx) = check.measured
        && ctx.tokens > 0
    {
        let whole_window = match (ctx.window > 0, check.window > 0) {
            (true, true) => ctx.window.min(check.window),
            (true, false) => ctx.window,
            (false, true) => check.window,
            (false, false) => 0,
        };
        // Match the UI context bar: count to `sums_up_at` when the agent compacts before the full window.
        let window = if ctx.sums_up_at > 0 && (whole_window == 0 || ctx.sums_up_at < whole_window) { ctx.sums_up_at } else { whole_window };
        if window > 0 {
            return (ctx.tokens as i128) * 100 >= (window as i128) * pct || (check.room.is_some() && items.len() >= AUTO_ROWS);
        }
    }
    check.room.is_some_and(|room| nearly_full(items, room, percent))
}

/// Ensures at least `WORK_BETWEEN` steps of real work happened since the last compaction or failed auto-compact attempt.
fn enough_work_since_last(state: &AppState, thread_id: &str, items: &[TimelineItem]) -> bool {
    let last_auto = state.compaction.last_auto_marker(thread_id);
    let marker = items.iter().rposition(|item| {
        item.role == "summary" || last_auto.as_deref() == Some(item.id.as_str()) || item.metadata_json.contains("\"compacted_at\"")
    });
    let Some(idx) = marker else { return true };
    let work: usize = items[idx + 1..]
        .iter()
        .map(|item| match item.role.as_str() {
            "assistant" => {
                let calls =
                    serde_json::from_str::<Value>(&item.metadata_json).ok().and_then(|v| v["tool_calls"].as_u64()).unwrap_or(0) as usize;
                calls.max(1)
            }
            "user" => 1,
            _ => 0,
        })
        .sum();
    work >= WORK_BETWEEN
}

fn has_open_approval_or_question(state: &AppState, thread_id: &str) -> bool {
    if state.pending_inputs.read().expect("pending_inputs lock").contains_key(thread_id) {
        return true;
    }
    state.store.list_pending_approvals().unwrap_or_default().iter().any(|a| a.thread_id.as_deref() == Some(thread_id))
}

/// Checks every guard and prepares a thread for automatic compaction. Returns `None` when nothing should run now.
fn prepare_auto_compact(state: &AppState, thread_id: &str, mut check: AutoCompactCheck) -> Option<(Thread, String)> {
    let harness = nb_core::load_user_settings().harness;
    if !harness.auto_compact {
        state.compaction.take_deferred_auto(thread_id);
        return None;
    }
    if let Some(deferred) = state.compaction.take_deferred_auto(thread_id) {
        if check.measured.is_none_or(|c| c.tokens <= 0) {
            check.measured = deferred.measured;
        }
        if check.window <= 0 {
            check.window = deferred.window;
        }
        if check.room.is_none() {
            check.room = deferred.room;
        }
    }
    if is_stopped(state, thread_id)
        || state.stop_was_asked(thread_id)
        || state.is_busy(thread_id)
        || crate::going_on::what(state, thread_id).is_some()
        || has_open_approval_or_question(state, thread_id)
    {
        return None;
    }
    let thread = state.store.get_thread(thread_id).ok()??;
    // The person's next message always goes first.
    if !state.store.list_queued_thoughts_for_thread(&thread.project_id, thread_id).unwrap_or_default().is_empty() {
        return None;
    }
    let items = state.store.list_thread_context(thread_id, MAX_ROWS).ok()?;
    let last_id = items.last().map(|i| i.id.clone())?;
    if check.already_compacted {
        state.compaction.record_auto_attempt(thread_id, last_id);
        return None;
    }
    let provider_id = own_model(state, &thread, &items).map(|(p, _)| p.id).unwrap_or_else(|_| thread.provider_id.clone());
    if crate::retries::waits(state, thread_id) || crate::retries::provider_waits_for_quota(state, &provider_id) {
        return None;
    }
    if !needs_auto_compact(&items, &check, harness.auto_compact_percent) {
        return None;
    }
    if !enough_work_since_last(state, thread_id, &items) {
        return None;
    }
    if nb_providers::has_acp_background_work(thread_id) {
        // ACP compaction replaces the session and would lose running workflows; wait until they finish.
        state.compaction.defer_auto(thread_id, check);
        return None;
    }
    Some((thread, last_id))
}

struct CancelGoingOn {
    state: Arc<AppState>,
    thread_id: String,
    active: bool,
}

impl Drop for CancelGoingOn {
    fn drop(&mut self) {
        if self.active {
            crate::going_on::cancel(&self.state, &self.thread_id);
        }
    }
}

/// Unified automatic compaction path shared by end-of-reply (`api/turns_pump.rs`) and goal steps (`goals.rs`).
pub async fn run_auto_if_needed(state: &Arc<AppState>, thread_id: &str, check: AutoCompactCheck) {
    let check_for_retry = check.clone();
    let Some((thread, marker_id)) = prepare_auto_compact(state, thread_id, check) else { return };
    state.compaction.record_auto_attempt(thread_id, marker_id);
    let previous = saved_activity(state, thread_id);
    let (done, wait) = tokio::sync::oneshot::channel();
    let tid = thread_id.to_string();
    let state_owned = state.clone();
    let mut cancel_on_drop = CancelGoingOn { state: state.clone(), thread_id: thread_id.to_string(), active: true };
    crate::going_on::start(state, thread_id, preparing(SUMS_UP), async move {
        let res = if is_stopped(&state_owned, &tid)
            || state_owned.is_busy(&tid)
            || !state_owned.store.list_queued_thoughts_for_thread(&thread.project_id, &tid).unwrap_or_default().is_empty()
            || nb_providers::has_acp_background_work(&tid)
        {
            Ok((0, 0))
        } else {
            compact(&state_owned, &thread, CompactMode::Auto).await
        };
        match res {
            Ok(_) => restore_activity(&state_owned, &tid, previous),
            Err(e) if e.is::<nb_providers::KeptWentOn>() => {
                // The kept agent started a continuation reply before /compact ran; retry after it finishes.
                state_owned.compaction.clear_auto_mark(&tid);
                state_owned.compaction.defer_auto(&tid, check_for_retry);
                restore_activity(&state_owned, &tid, previous);
            }
            Err(e) => {
                if !state_owned.is_busy(&tid) && !is_stopped(&state_owned, &tid) {
                    if !e.is::<CompactSkipped>() {
                        tracing::warn!("thread {tid} was not compacted automatically: {e:#}");
                        state_owned.say(
                            &tid,
                            &format!("Automatic compaction did not run: {e:#}"),
                            json!({ "kind": "auto_compact_failed" }),
                        );
                    }
                    restore_activity(&state_owned, &tid, previous);
                }
            }
        }
        let _ = done.send(());
    });
    let _ = wait.await;
    cancel_on_drop.active = false;
}

/// Runs the unified automatic compaction check in the background after a reply finishes.
pub fn spawn_auto_if_needed(state: Arc<AppState>, thread_id: String, check: AutoCompactCheck) {
    tokio::spawn(async move { run_auto_if_needed(&state, &thread_id, check).await });
}

fn is_message(item: &TimelineItem) -> bool {
    matches!(item.role.as_str(), "user" | "assistant" | "receipt" | "summary")
}

/// The first message (the original request) plus as many of the latest ones as fit.
fn transcript(items: &[TimelineItem], limit: usize) -> String {
    let rows: Vec<String> = items
        .iter()
        .filter(|i| is_message(i))
        .map(|i| format!("[{}]\n{}", i.role, nb_core::clip(&nb_core::redact_text(&i.told()), MAX_ROW_CHARS)))
        .collect();
    let Some((first, rest)) = rows.split_first() else {
        return String::new();
    };
    let mut used = first.len();
    let mut kept = Vec::new();
    for row in rest.iter().rev() {
        used += row.len();
        if used > limit {
            break;
        }
        kept.push(row.as_str());
    }
    let mut out = vec![first.as_str()];
    if kept.len() < rest.len() {
        out.push("[older messages left out]");
    }
    out.extend(kept.into_iter().rev());
    out.join("\n\n")
}

/// How much of a conversation its own model can read at once: `chosen` is the window the user picked, `last` the
/// model's latest reply. Two characters for each token leave room for the summary, also when it is mostly code.
fn transcript_limit(chosen: Option<usize>, last: Option<&TimelineItem>) -> usize {
    let measured = last
        .and_then(|item| serde_json::from_str::<Value>(&item.metadata_json).ok())
        .and_then(|saved| saved["context"]["window"].as_u64())
        .filter(|window| *window > 0)
        .map(|window| window as usize);
    let window = measured.into_iter().chain(chosen).min();
    window.map_or(MAX_TRANSCRIPT_CHARS, |tokens| (tokens * 2).min(MAX_TRANSCRIPT_CHARS))
}

async fn summarize(text: &str) -> Result<String> {
    let router = fleet_proxy_origin().context("no local model router is set up")?;
    let reply = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(SUMMARY_TIMEOUT)
        .build()?
        .post(format!("{router}/v1/chat/completions"))
        .json(&json!({
            "model": SUMMARY_MODEL,
            "messages": [
                { "role": "system", "content": INSTRUCTIONS },
                { "role": "user", "content": format!("<conversation>\n{text}\n</conversation>") },
            ],
        }))
        .send()
        .await
        .context("the local model is not reachable")?
        .error_for_status()
        .context("the local model refused the request")?
        .json::<Value>()
        .await?;
    accept_summary(&reply["choices"][0])
}

/// Lets the model that answers in this thread write the summary: most people have no model router.
async fn summarize_with_own_model(state: &Arc<AppState>, thread: &Thread, items: &[TimelineItem]) -> Result<(String, String)> {
    let last = items.iter().rev().find(|i| i.role == "assistant");
    let text = transcript(items, transcript_limit(thread.context_window_override, last));
    let message = format!("{INSTRUCTIONS}\n\n<conversation>\n{text}\n</conversation>");
    let (provider, model) = own_model(state, thread, items)?;
    let outcome = ask_once(state, &provider, thread, &model, INSTRUCTIONS, message, SUMMARY_TIMEOUT).await?;
    let summary = accept_summary(&json!({
        "finish_reason": outcome.finish_reason,
        "message": { "content": outcome.assistant_text },
    }))?;
    Ok((summary, outcome.model.unwrap_or(model)))
}

/// The model that answers in this thread: the one of the last reply.
pub fn own_model(state: &AppState, thread: &Thread, items: &[TimelineItem]) -> Result<(ProviderInstanceConfig, String)> {
    let last = items.iter().rev().find(|i| i.role == "assistant");
    let (provider_id, model) =
        last.and_then(|i| i.provider_id.clone().zip(i.model.clone())).unwrap_or_else(|| (thread.provider_id.clone(), thread.model.clone()));
    let provider =
        state.find_provider(&provider_id).filter(|p| p.enabled).context("the model of this conversation is turned off in Settings")?;
    Ok((provider, model))
}

/// One question about a thread to a model, outside its conversation and without tools.
pub(crate) async fn ask_once(
    state: &Arc<AppState>,
    provider: &ProviderInstanceConfig,
    thread: &Thread,
    model: &str,
    instructions: &str,
    question: String,
    patience: Duration,
) -> Result<TurnOutcome> {
    // Command-line agents bring their own tools. In an empty folder there is nothing to use them on.
    let folder = nb_core::nb_home_dir().join("cache/summary");
    std::fs::create_dir_all(&folder)?;
    let request = ModelRequest {
        project_id: thread.project_id.clone(),
        epoch_id: String::new(),
        lane_id: None,
        cwd: folder.to_string_lossy().into_owned(),
        model: model.into(),
        effort: "low".into(),
        system_prompt: instructions.into(),
        messages: vec![ChatMessage { role: "user".into(), content: question, reasoning: None, tool_calls: None, tool_call_id: None }],
        tools: Vec::new(),
        extra_body: provider.extra_body.clone(),
        max_output_tokens: None,
        context_window_override: thread.context_window_override,
        resume_session_id: None,
        mode: TurnMode::Ask,
        speed: String::new(),
        agent_mode: String::new(),
        steering_inbox: None,
        goal: None,
        goes_on: false,
    };
    let (events, mut unused) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move { while unused.recv().await.is_some() {} });
    let whose = crate::metering::Whose { project_id: &thread.project_id, thread_id: Some(&thread.id), lane_id: None };
    tokio::time::timeout(patience, crate::metering::run_metered(state, whose, provider, request, None, events))
        .await
        .context("the model took too long")?
}

fn accept_summary(choice: &Value) -> Result<String> {
    match choice["finish_reason"].as_str().unwrap_or_default() {
        // Some local models give no reason.
        "" => {}
        "length" | "max_tokens" => bail!("the summary was cut off"),
        reason if !is_finished(reason) => bail!("the model stopped before the summary was done ({reason})"),
        _ => {}
    }
    let content = choice["message"]["content"].as_str().unwrap_or("");
    let summary = content.rsplit("</think>").next().unwrap_or("").trim();
    if summary.chars().count() < MIN_SUMMARY_CHARS {
        bail!("the summary came back too short to trust");
    }
    Ok(summary.to_string())
}

/// So many steps after a summary, the next one is worth it again.
pub const WORK_BETWEEN: usize = 12;

/// What the line is called that tells the person that room is being made.
pub const MAKING_ROOM: &str = "room_checkpoint";

/// After a reply that ended because the conversation is longer than the model can read: sums up its older part and goes
/// on with the work. `since` is when that began, if NB Code was closed before it was done.
pub fn make_room_and_go_on(state: Arc<AppState>, cut_off: PendingResumeThread, since: Option<DateTime<Utc>>) {
    let chat = cut_off.thread_id.clone();
    // Room is already being made here; drop any standing "Compact now" or deferred auto request so it doesn't run twice.
    state.compaction.clear_pending(&state, &chat);
    let ended_at = since.unwrap_or_else(Utc::now).timestamp_millis() - 60_000;
    if since.is_none() {
        let text = "The conversation got too long for the model. Its older part is summed up, then the work goes on.";
        state.say(&chat, text, json!({ "kind": MAKING_ROOM, "goes_on": &cut_off }));
    }
    crate::going_on::start(&state.clone(), &cut_off.thread_id.clone(), preparing(SUMS_UP), async move {
        let newest = || {
            state
                .store
                .list_thread_timeline(&chat, 5)
                .ok()
                .and_then(|items| items.into_iter().rev().find(|i| !i.metadata_json.contains("\"background_stopped\"")).map(|i| i.id))
        };
        let before = newest();
        let done = match state.store.get_thread(&chat) {
            Ok(Some(thread)) => compact(&state, &thread, CompactMode::AtAnyCost).await,
            Ok(None) => return,
            Err(e) => Err(e),
        };
        match done {
            Ok(_) => resume_chat(&state, cut_off, ended_at, CutOffBy::NoRoom).await,
            // The person or kept agent went on meanwhile.
            Err(e) if state.is_busy(&chat) || e.is::<CompactSkipped>() || e.is::<nb_providers::KeptWentOn>() || newest() != before => {}
            Err(e) => {
                let text = format!("The older messages could not be summed up: {e:#}. Pick a model with more room, or start a new thread.");
                state.say(&chat, &text, json!({ "interrupted": true }));
                state.set_thread_activity(&chat, "error", "The conversation is too long for the model");
            }
        }
    });
}

/// Ends kept background work before starting a fresh session under `AtAnyCost` and notes what was stopped.
async fn end_background_for_new_session(state: &AppState, thread_id: &str) {
    let running = nb_providers::left_running(thread_id);
    nb_providers::end_background_work(thread_id).await;
    if running.is_empty() {
        return;
    }
    let names: Vec<&str> = running.iter().map(|t| t.what.as_str()).filter(|s| !s.trim().is_empty()).collect();
    let text = match names.as_slice() {
        [] => "Stopped background work so the conversation could continue in a fresh session.".to_string(),
        [one] => format!("Stopped background work so the conversation could continue in a fresh session: {one}."),
        many => format!("Stopped background work so the conversation could continue in a fresh session: {}.", many.join(", ")),
    };
    state.say(thread_id, &text, json!({ "kind": "background_stopped" }));
}

fn retired_request(entry: &str, retired: &HashSet<String>) -> bool {
    entry.strip_prefix('[').and_then(|s| s.split_once("] ")).is_some_and(|(id, _)| retired.contains(id))
}

/// An owner can replace a direction *after* a checkpoint was written. Filter
/// only its identified request in the model input, leaving history intact.
pub(crate) fn current_summary(mut item: TimelineItem, retired: &HashSet<String>) -> String {
    if !retired.is_empty()
        && let Ok(meta) = serde_json::from_str::<Value>(&item.metadata_json)
        && meta["kind"] == "project_handoff"
        && let Some(entries) = meta["requests"].as_array()
    {
        for entry in entries.iter().filter_map(Value::as_str).filter(|s| retired_request(s, retired)) {
            item.content = item.content.replace(entry, "[Earlier project instruction withdrawn or replaced.]");
        }
    }
    item.content
}

/// A project already has an owner-written brief and a durable queue. Only carry forward
/// the latest steering and decision here. Re-read assignments and evidence on the next turn.
fn checkpoint_project(state: &Arc<AppState>, thread: &Thread, items: &[TimelineItem], revision: i64, mode: CompactMode) -> Result<usize> {
    let _hold = ThreadHold::take(state, &thread.id).ok_or(CompactSkipped("The chat is busy."))?;
    if !nb_providers::can_retire_session(&thread.id) {
        return Err(CompactSkipped("Background work is still running.").into());
    }
    let last = items.last().ok_or(CompactSkipped("No messages to carry forward."))?;
    if last.role == "summary"
        || is_stopped(state, &thread.id)
        || state.stop_was_asked(&thread.id)
        || has_open_approval_or_question(state, &thread.id)
        // At the hard limit the interrupted turn must resume before the normal queue pump can run.
        || (mode==CompactMode::Auto && !state.store.list_queued_thoughts_for_thread(&thread.project_id,&thread.id)?.is_empty())
    {
        return Err(CompactSkipped("The project is waiting for a reply.").into());
    }
    let mut summary = String::from(
        "The project continues in this chat. The current vision, acceptance test and task states are on Vision & Tracker. Read nb_swarm_read before dispatching. Check existing assignments before repeating work.",
    );
    let recent = items.iter().rev().take_while(|item| item.role != "summary");
    // Carry the original request and recent corrections independently from agent chatter.
    // Never recursively include an entire previous checkpoint.
    let prior = items
        .iter()
        .rev()
        .find(|i| i.role == "summary")
        .and_then(|i| serde_json::from_str::<Value>(&i.metadata_json).ok())
        .filter(|m| m["kind"] == "project_handoff" && m["revision"] == revision)
        .unwrap_or_default();
    let mut requests: Vec<String> = serde_json::from_value(prior["requests"].clone()).unwrap_or_default();
    let mut corrections: Vec<String> = serde_json::from_value(prior["corrections"].clone()).unwrap_or_default();
    let retired = state.store.retired_sources(&thread.project_id, &thread.id)?;
    requests.retain(|s| !retired_request(s, &retired));
    let mut additions: Vec<_> = recent.clone().filter(|i| i.role == "user").collect();
    additions.reverse();
    for item in additions {
        if retired.contains(&item.id) {
            continue;
        }
        let Some(text) = crate::sent_messages::project_request(item) else { continue };
        if text.trim().is_empty() {
            continue;
        }
        let steering = serde_json::from_str::<Value>(&item.metadata_json).is_ok_and(|meta| meta["kind"] == "steer");
        let duplicate = requests.iter().position(|s| s.split_once("] ").map_or(s.as_str(), |(_, words)| words) == text);
        if let Some(n) = duplicate {
            if steering && !corrections.contains(&requests[n]) {
                corrections.push(requests[n].clone());
            }
            continue;
        }
        let words = format!("[{}] {}", item.id, nb_core::clip(&text, 800));
        if steering {
            corrections.push(words.clone());
        }
        requests.push(words);
    }
    // Keep the first request and give corrections priority over routine follow-ups.
    // The full set remains searchable in the original timeline.
    while requests.len() > 6 {
        let remove = (1..requests.len() - 1).find(|&n| !corrections.contains(&requests[n])).unwrap_or(1);
        requests.remove(remove);
    }
    corrections.retain(|c| requests.contains(c));
    if !requests.is_empty() {
        summary.push_str(&format!("\n\n**Project requests, oldest first**\nFor the original wording use nb_thread_read with thread_id={} and message_id from the brackets. Follow next_offset when present. Search earlier directions with request_query and use next_before for older results. Later corrections take priority.\n",thread.id));
        summary.push_str(&requests.join("\n\n"));
    }
    if let Some(item) = recent.clone().find(|item| item.role == "assistant" && !nb_core::is_quiet_reply(&item.content)) {
        summary.push_str(&format!("\n\n**Last report**\n{}", nb_core::clip(&nb_core::redact_text(&item.told()), 1200)));
    }
    let checkpoint = TimelineItem {
        id: new_id("msg"),
        project_id: thread.project_id.clone(),
        thread_id: Some(thread.id.clone()),
        epoch_id: state.store.get_active_epoch(&thread.project_id)?.id,
        lane_id: None,
        role: "summary".into(),
        metadata_json: json!({"kind":"project_handoff","revision":revision,"requests":requests,"corrections":corrections,"compacted_messages":items.len()})
            .to_string(),
        tokens_in: 0,
        tokens_out: 0,
        cached_tokens: 0,
        provider_id: None,
        model: None,
        node: None,
        latency_ms: None,
        content: summary,
        created_at: Utc::now(),
    };
    state.store.checkpoint_project_chat(thread, &last.id, revision, &checkpoint)?;
    nb_providers::release_idle_chat(&thread.id);
    state.emit_ws_event(&thread.id, &thread.project_id, json!({"type":"thread_compacted"}));
    Ok(checkpoint.content.chars().count())
}

/// Returns `(summary length, messages it replaces)`. With `AtAnyCost` an agent that can't shorten its own session
/// gets a new one that starts with the summary.
async fn compact(state: &Arc<AppState>, thread: &Thread, mode: CompactMode) -> Result<(usize, usize)> {
    if state.is_busy(&thread.id) {
        return Err(CompactSkipped("wait for the current reply to finish, or stop it, first").into());
    }
    let items = state.store.list_thread_context(&thread.id, MAX_ROWS)?;
    let messages = items.iter().filter(|i| is_message(i) && i.role != "summary").count();
    if mode != CompactMode::Manual
        && thread.kind == nb_core::ThreadKind::Master
        && nb_providers::can_retire_session(&thread.id)
        && let Some(m) = state.store.mission(&thread.project_id)?
        && m["accepted"].is_null()
        && let Some(revision) = m["revision"].as_i64()
    {
        let size = checkpoint_project(state, thread, &items, revision, mode)?;
        return Ok((size, messages));
    }
    // A single message can keep an agent busy until its session is full.
    match compact_own_session(state, thread, &items).await {
        Ok(true) => return Ok((0, messages)),
        Ok(false) => {}
        Err(e) if mode == CompactMode::AtAnyCost && !e.is::<nb_providers::KeptWentOn>() => {
            tracing::warn!("thread {} gets a new session: {e:#}", thread.id);
            end_background_for_new_session(state, &thread.id).await;
        }
        Err(e) => return Err(e),
    }
    if nb_providers::has_acp_background_work(&thread.id) {
        if mode == CompactMode::AtAnyCost {
            end_background_for_new_session(state, &thread.id).await;
        } else {
            bail!("the agent still runs work in the background; compaction waits until it finishes");
        }
    }
    let min_messages = match mode {
        CompactMode::Manual => MIN_MESSAGES,
        CompactMode::Auto => 2,
        CompactMode::AtAnyCost => 0,
    };
    if messages < min_messages {
        bail!("this conversation is already short");
    }
    let _hold = ThreadHold::take(state, &thread.id).ok_or(CompactSkipped("wait for the current reply to finish, or stop it, first"))?;
    let last_id = state.store.list_thread_timeline(&thread.id, 1)?.pop().map(|i| i.id);
    let (summary, model) = match summarize(&transcript(&items, MAX_TRANSCRIPT_CHARS)).await {
        Ok(summary) => (summary, SUMMARY_MODEL.to_string()),
        Err(router) => {
            tracing::debug!("summarizing with the model of the conversation: {router:#}");
            summarize_with_own_model(state, thread, &items).await?
        }
    };

    // Summaries take a while. Anything said in the meantime isn't covered by this one.
    let latest = state.store.list_thread_timeline(&thread.id, 1)?.pop().map(|i| i.id);
    if latest != last_id || state.turn_runs(&thread.id) {
        return Err(CompactSkipped("the conversation moved on while it was being summarized; try again").into());
    }
    record_summary(state, thread, &summary, json!({ "compacted_messages": messages, "model": model }))?;
    Ok((summary.chars().count(), messages))
}

/// Lets Claude Code or Codex shorten its own session, which keeps more than a summary from outside would. Returns
/// `false` when it has no session of this thread. The messages and what other models read of them stay as they are.
async fn compact_own_session(state: &Arc<AppState>, thread: &Thread, items: &[TimelineItem]) -> Result<bool> {
    let Some(last) = items.iter().rev().find(|i| i.role == "assistant") else { return Ok(false) };
    let provider = last.provider_id.as_deref().and_then(|id| state.find_provider(id));
    let shortens = |p: &ProviderInstanceConfig| matches!(p.driver, ProviderDriverKind::CodexCli | ProviderDriverKind::ClaudeCli);
    let Some(provider) = provider.filter(|p| p.enabled && shortens(p)) else { return Ok(false) };
    let session = resumable_session(thread, &provider);
    let project = state.store.get_project(&thread.project_id)?.context("project not found")?;
    // Its session on another computer can't be reached between two replies.
    if session.is_none() || crate::environments::Environment::of(thread).is_elsewhere() {
        return Ok(false);
    }
    let _hold = ThreadHold::take(state, &thread.id).ok_or(CompactSkipped("wait for the current reply to finish, or stop it, first"))?;
    let request = ModelRequest {
        project_id: thread.project_id.clone(),
        epoch_id: String::new(),
        lane_id: None,
        cwd: thread.worktree_path.clone().filter(|path| !path.trim().is_empty()).unwrap_or_else(|| project.workspace_root.clone()),
        model: last.model.clone().unwrap_or_default(),
        effort: String::new(),
        mode: thread.mode,
        speed: thread.speed.clone(),
        agent_mode: String::new(),
        system_prompt: String::new(),
        messages: Vec::new(),
        tools: Vec::new(),
        extra_body: None,
        max_output_tokens: None,
        context_window_override: thread.context_window_override,
        resume_session_id: session,
        steering_inbox: None,
        goal: None,
        goes_on: false,
    };
    // It reads the settings of the project, which the agent can have changed.
    let sandbox = SandboxPolicy::new(project.effective_sandbox_mode(Some(thread)), request.cwd.clone().into())
        .with_ports(project.sandbox_ports.clone());
    let (events, mut sent) = tokio::sync::mpsc::channel(64);
    let point = tokio::spawn(async move {
        let mut point = None;
        while let Some(event) = sent.recv().await {
            if let StreamEvent::Session { id, turn: Some(turn) } = event {
                point = Some((id, turn));
            }
        }
        point
    });
    let now = Utc::now().to_rfc3339();
    if provider.driver == ProviderDriverKind::ClaudeCli {
        let Some(outcome) = nb_providers::compact_claude_session(&provider, &request, &thread.id, sandbox, &events).await? else {
            return Ok(false);
        };
        if let Some(session) = &outcome.provider_session_id {
            state.store.set_thread_provider_session(&thread.id, session, thread.provider_session_driver.as_deref())?;
        }
        let mut patch = json!({ "compacted_at": now });
        if outcome.context.is_some() {
            patch["context"] = what_is_known(outcome.context)?;
        }
        state.store.update_message_details(&last.id, &patch)?;
    } else {
        let bypass = state.store.autonomy_in(&project, Some(&thread.id)).allows_bypass();
        let done = nb_providers::compact_codex_session(&provider, &request, &thread.id, bypass, sandbox, &events).await;
        drop(events);
        let (Some(outcome), Some((session, turn))) = (done?, point.await?) else { return Ok(false) };
        state.store.set_thread_provider_session(&thread.id, &session, Some("codex"))?;
        let point = SessionPoint { driver: "codex".into(), at: format!("{session}#{turn}") };
        // Forks and rewinds that keep this reply start from the shorter session too.
        let mut patch = json!({ "session": point, "compacted_at": now });
        if outcome.context.is_some() {
            patch["context"] = what_is_known(outcome.context)?;
        }
        state.store.update_message_details(&last.id, &patch)?;
    }
    state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "thread_compacted" }));
    Ok(true)
}

/// The agent doesn't always say how much there is room for. Then what it said before stays.
fn what_is_known(context: Option<ContextSize>) -> Result<Value> {
    let mut context = serde_json::to_value(context)?;
    if let Some(sizes) = context.as_object_mut() {
        sizes.retain(|name, size| *size != 0 || !["window", "sums_up_at"].contains(&name.as_str()));
    }
    Ok(context)
}

/// Makes `summary` the start of what the model reads in this thread.
pub fn record_summary(state: &AppState, thread: &Thread, summary: &str, metadata: Value) -> Result<()> {
    state.store.append_timeline(&TimelineItem {
        id: new_id("msg"),
        project_id: thread.project_id.clone(),
        epoch_id: state.store.get_active_epoch(&thread.project_id)?.id,
        thread_id: Some(thread.id.clone()),
        lane_id: None,
        role: "summary".into(),
        content: summary.to_string(),
        metadata_json: metadata.to_string(),
        tokens_in: 0,
        tokens_out: 0,
        cached_tokens: 0,
        provider_id: None,
        model: None,
        node: None,
        latency_ms: None,
        created_at: Utc::now(),
    })?;
    state.store.clear_thread_provider_session(&thread.id)?;
    state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "thread_compacted" }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(role: &str, content: &str) -> TimelineItem {
        TimelineItem {
            id: new_id("msg"),
            project_id: "p".into(),
            epoch_id: "e".into(),
            thread_id: Some("t".into()),
            lane_id: None,
            role: role.into(),
            content: content.into(),
            metadata_json: "{}".into(),
            tokens_in: 0,
            tokens_out: 0,
            cached_tokens: 0,
            provider_id: None,
            model: None,
            node: None,
            latency_ms: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn long_transcripts_keep_the_request_and_the_latest_messages() {
        let mut items = vec![row("user", "ORIGINAL GOAL"), row("reasoning", "private thoughts")];
        items.extend((0..50).map(|i| row("assistant", &format!("step {i} {}", "x".repeat(100)))));
        let text = transcript(&items, 1_000);
        assert!(text.starts_with("[user]\nORIGINAL GOAL"));
        assert!(text.contains("[older messages left out]"));
        assert!(text.contains("step 49 ") && !text.contains("step 3 "));
        assert!(!text.contains("private thoughts"));
        assert!(transcript(&items, 100_000).contains("step 3 "));
    }

    #[test]
    fn full_histories_are_noticed_by_length_and_by_size() {
        let short: Vec<_> = (0..10).map(|_| row("user", "hello")).collect();
        assert!(!nearly_full(&short, 200_000, 80));
        let many: Vec<_> = (0..AUTO_ROWS).map(|_| row("user", "hello")).collect();
        assert!(nearly_full(&many, 200_000, 80));
        assert!(nearly_full(&[row("user", &"x".repeat(70_000))], 20_000, 80));
        assert!(!nearly_full(&[row("user", &"x".repeat(52_000))], 20_000, 80));
        assert!(nearly_full(&[row("user", &"x".repeat(52_000))], 20_000, 60));
        assert!(!nearly_full(&short, -2_000, 80), "a summary can't make room that isn't there");
    }

    #[test]
    fn measured_context_respects_configured_percent() {
        let items = vec![row("user", "hi"), row("assistant", "ok")];
        let check = AutoCompactCheck {
            measured: Some(ContextSize { tokens: 70_000, window: 100_000, ..Default::default() }),
            window: 100_000,
            room: None,
            already_compacted: false,
        };
        assert!(!needs_auto_compact(&items, &check, 80));
        assert!(needs_auto_compact(&items, &check, 70));
        assert!(needs_auto_compact(&items, &check, 65));

        let below_sums_up = AutoCompactCheck {
            measured: Some(ContextSize { tokens: 293_000, window: 1_000_000, sums_up_at: 367_000, ..Default::default() }),
            window: 1_000_000,
            room: None,
            already_compacted: false,
        };
        let at_sums_up = AutoCompactCheck {
            measured: Some(ContextSize { tokens: 294_000, window: 1_000_000, sums_up_at: 367_000, ..Default::default() }),
            window: 1_000_000,
            room: None,
            already_compacted: false,
        };
        assert!(!needs_auto_compact(&items, &below_sums_up, 80));
        assert!(needs_auto_compact(&items, &at_sums_up, 80));
    }

    #[test]
    fn a_small_model_is_not_sent_more_than_it_can_read() {
        let mut reply = row("assistant", "done");
        assert_eq!(transcript_limit(None, Some(&reply)), MAX_TRANSCRIPT_CHARS);
        reply.metadata_json = json!({ "context": { "tokens": 9, "window": 32_000 } }).to_string();
        assert_eq!(transcript_limit(None, Some(&reply)), 64_000);
        assert_eq!(transcript_limit(Some(16_000), Some(&reply)), 32_000);
        assert_eq!(transcript_limit(Some(1_000_000), None), MAX_TRANSCRIPT_CHARS);
    }

    #[test]
    fn unusable_summaries_are_refused() {
        let good = format!("## Goal\n{}", "Ship the release. ".repeat(12));
        let choice = |text: &str, reason: &str| json!({ "finish_reason": reason, "message": { "content": text } });
        assert_eq!(accept_summary(&choice(&format!("<think>hmm</think>\n{good}"), "stop")).unwrap(), good.trim());
        for finished in ["end_turn", "stop_sequence", "eos", ""] {
            assert!(accept_summary(&choice(&good, finished)).is_ok(), "{finished}");
        }
        assert!(accept_summary(&json!({ "message": { "content": good } })).is_ok(), "a local model that gives no reason");
        for cut_off in ["length", "max_tokens"] {
            assert_eq!(accept_summary(&choice(&good, cut_off)).unwrap_err().to_string(), "the summary was cut off");
        }
        for unfinished in ["refusal", "pause_turn", "content_filter", "max_turn_requests", "something_new"] {
            let said = accept_summary(&choice(&good, unfinished)).unwrap_err().to_string();
            assert_eq!(said, format!("the model stopped before the summary was done ({unfinished})"));
        }
        assert!(accept_summary(&choice("ok", "stop")).is_err());
        assert!(accept_summary(&Value::Null).is_err());
    }
}
