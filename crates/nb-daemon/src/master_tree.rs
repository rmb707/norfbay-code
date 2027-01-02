//! A Master, the threads it leads and the subagents of all of them, as one tree: what each does, what it used and what it
//! waits for. And one message to many of them.

use crate::access::ByAgent;
use crate::api::{MasterMessageReq, fail};
use crate::git_diff::Use;
use crate::in_sandbox::Asker;
use crate::leading::{Need, led_below, needs};
use crate::orchestrator::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use nb_core::{ApprovalRequest, SubagentLane, Thread, TimelineItem, is_quiet_reply};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

const REPLY_CHARS: usize = 280;
/// What an agent gets to read of a subagent, in its answer and in its messages.
pub const MOST_OF_SUBAGENT: usize = 16_000;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/threads/{thread_id}/tree", get(tree_api))
        .route("/api/threads/{thread_id}/subagents", get(subagents_api))
        .route("/api/threads/{thread_id}/broadcast", post(broadcast_api))
        .route("/api/subagents/{lane_id}", get(subagent_api))
        .route("/api/projects/{id}/subagents/{lane_id}", get(project_subagent_api))
}

#[derive(Serialize)]
struct Node {
    thread_id: String,
    project_id: String,
    title: String,
    kind: nb_core::ThreadKind,
    mode: nb_core::TurnMode,
    led_by: Option<String>,
    status: String,
    live_status: String,
    live_detail: Option<String>,
    provider_id: String,
    model: String,
    effort: String,
    branch: Option<String>,
    worktree_path: Option<String>,
    /// How long the reply at work takes so far, or how long the last one took.
    elapsed_secs: i64,
    added_lines: usize,
    removed_lines: usize,
    /// What the thread itself used. Its subagents have their own.
    tokens_in: i64,
    tokens_out: i64,
    price_usd: f64,
    latest_reply: String,
    needs_input: Option<Need>,
    subagents: Vec<Subagent>,
    children: Vec<Node>,
}

#[derive(Serialize)]
struct Subagent {
    lane_id: String,
    title: String,
    role: &'static str,
    /// The name of a named agent.
    agent: Option<String>,
    status: String,
    provider_id: String,
    model: String,
    effort: String,
    activity_detail: Option<String>,
    depth: u8,
    parent_lane_id: Option<String>,
    elapsed_secs: i64,
    tokens_in: i64,
    tokens_out: i64,
    price_usd: f64,
    summary: Option<String>,
}

/// Everything below the first thread, and that one too.
#[derive(Serialize, Default)]
struct Totals {
    threads: usize,
    working_threads: usize,
    needs_input_threads: usize,
    failed_threads: usize,
    subagents: usize,
    working_subagents: usize,
    tokens_in: i64,
    tokens_out: i64,
    price_usd: f64,
}

#[derive(Serialize)]
struct Pending {
    thread_id: String,
    thread_title: String,
    #[serde(flatten)]
    need: Need,
}

#[derive(Deserialize)]
struct TreeQuery {
    include_completed_subagents: Option<bool>,
    #[serde(default)]
    scope: Option<String>,
}

async fn tree_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    by: ByAgent,
    headers: axum::http::HeaderMap,
    asker: Asker,
    Query(q): Query<TreeQuery>,
) -> Response {
    let root = match state.store.get_thread(&id) {
        Ok(Some(root)) => root,
        Ok(None) => return fail(StatusCode::NOT_FOUND, "thread not found"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    let project_id = root.project_id.clone();
    // Someone else may lead it. Here it is the top, and those below come before the ones under them.
    let below = led_below(&state, &id).into_iter().filter(|thread| asker.stays_in(&thread.project_id).is_ok());
    let threads: Vec<Thread> = std::iter::once(root).chain(below).collect();
    let seen: std::collections::HashSet<String> = threads.iter().map(|t| t.id.clone()).collect();
    let approvals = state.store.list_pending_approvals().unwrap_or_default();
    let (mut totals, mut pending) = (Totals::default(), Vec::new());
    let with_completed = q.include_completed_subagents.unwrap_or(true);
    let mut nodes = Vec::with_capacity(threads.len());
    for thread in &threads {
        nodes.push(node(&state, thread, &approvals, with_completed, &mut totals, &mut pending).await);
    }
    // From the end, so that a thread has all of its own by the time it goes under its leader.
    let mut below: HashMap<String, Vec<Node>> = HashMap::new();
    let mut top = None;
    while let Some(mut node) = nodes.pop() {
        node.children = below.remove(&node.thread_id).unwrap_or_default();
        node.children.reverse();
        match node.led_by.clone().filter(|_| !nodes.is_empty()) {
            Some(leader) => below.entry(leader).or_default().push(node),
            None => top = Some(node),
        }
    }
    let project_scope = q.scope.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("project"));
    if project_scope {
        if by.0 {
            let Ok(Some(caller)) = crate::memory_api::chat_of_agent(&state, &headers, None) else {
                return fail(StatusCode::FORBIDDEN, "Project scope requires a project chat.");
            };
            if caller.project_id != project_id || state.store.quotes_strangers(&caller.id) {
                return fail(StatusCode::FORBIDDEN, "This chat cannot read project-wide threads.");
            }
        }
        if asker.stays_in(&project_id).is_err() || state.store.quotes_strangers(&id) {
            return fail(StatusCode::FORBIDDEN, "This thread cannot read project-wide threads.");
        }
        let mut other_totals = Totals::default();
        let mut other_threads = Vec::new();
        for thread in state.store.list_threads(&project_id, false).unwrap_or_default() {
            if thread.status == "archived" || seen.contains(&thread.id) || state.store.quotes_strangers(&thread.id) {
                continue;
            }
            other_threads.push(node(&state, &thread, &approvals, with_completed, &mut other_totals, &mut pending).await);
        }
        pending.sort_by_key(|it| it.need.created_at);
        let mission = state.store.mission(&project_id).ok().flatten();
        let directions = state.store.direction_summary(&project_id).unwrap_or_else(|_| json!({}));
        let bots = state.store.list_project_bots(&project_id).unwrap_or_default();
        let manager = bots.first();
        let project_pulse = json!({
            "milestone": mission.as_ref().and_then(|m| m["milestone"].as_str()),
            "done": mission.as_ref().and_then(|m| m["done"].as_u64()).unwrap_or(0),
            "total_tasks": mission.as_ref().and_then(|m| m["tasks"].as_array()).map_or(0, Vec::len),
            "active_directions": directions["total"].as_i64().unwrap_or(0),
            "pinned_directions": directions["pinned"].as_i64().unwrap_or(0),
            "manager_thread_id": manager.map(|m| m.thread_id.as_str()),
            "bots": bots.iter().map(|b| json!({"id": b.id, "name": b.name, "role": b.role, "thread_id": b.thread_id, "enabled": b.enabled, "mood": b.mood, "cadence_minutes": b.cadence_minutes})).collect::<Vec<_>>(),
            "other_threads_count": other_threads.len(),
        });
        return Json(json!({
            "root": top,
            "totals": totals,
            "pending_inputs": pending,
            "other_threads": other_threads,
            "project_pulse": project_pulse
        }))
        .into_response();
    }
    pending.sort_by_key(|it| it.need.created_at);
    Json(json!({ "root": top, "totals": totals, "pending_inputs": pending })).into_response()
}

async fn node(
    state: &AppState,
    thread: &Thread,
    approvals: &[ApprovalRequest],
    with_completed: bool,
    totals: &mut Totals,
    pending: &mut Vec<Pending>,
) -> Node {
    let lanes = state.store.lanes_of_thread(&thread.id).unwrap_or_default();
    let used: HashMap<Option<String>, (i64, i64, f64)> =
        state.store.usage_by_lane(&thread.id).unwrap_or_default().into_iter().map(|(lane, i, o, usd)| (lane, (i, o, usd))).collect();
    let live = state.live_threads.read().expect("live_threads lock").get(&thread.id).cloned();
    let waits_for = needs(state, thread, approvals, &lanes);
    let at_work = lanes.iter().filter(|lane| matches!(lane.status.as_str(), "running" | "queued")).count();
    let (live_status, live_detail) = match (live, waits_for.first()) {
        (Some((status, detail)), _) if status != "working" => (status, Some(detail)),
        (_, Some(need)) => (if need.kind == "approval" { "approval" } else { "input" }.into(), Some(need.summary.clone())),
        (Some((status, detail)), _) => (status, Some(detail)),
        _ if state.is_busy(&thread.id) || at_work > 0 => ("working".into(), None),
        _ => ("idle".into(), None),
    };

    let all = state.store.list_thread_timeline(&thread.id, 60).unwrap_or_default();
    let reply = all.iter().rfind(|item| item.role == "assistant" && !is_quiet_reply(&item.content));
    let elapsed_secs = match state.get_active_run(&thread.id) {
        Some(run) => (Utc::now().timestamp_millis() - run.started_at_ms) / 1000,
        None => all.iter().rfind(|item| item.role == "assistant").and_then(|item| item.latency_ms).unwrap_or(0) / 1000,
    };
    // Nobody knows which of several threads in the project's own folder made its changes.
    let changed = match thread.worktree_path.as_deref().filter(|folder| !folder.is_empty()) {
        Some(folder) => {
            let used = if state.alerts.on_screen().contains(&thread.id) {
                Use::Open
            } else if live_status == "working" {
                Use::Working
            } else {
                Use::Nobody
            };
            crate::git_diff::cached_diff_stats(std::path::Path::new(folder), used, None).await
        }
        None => Default::default(),
    };

    totals.threads += 1;
    totals.working_threads += usize::from(live_status == "working");
    totals.needs_input_threads += usize::from(!waits_for.is_empty());
    totals.failed_threads += usize::from(live_status == "error");
    totals.subagents += lanes.len();
    totals.working_subagents += at_work;
    for (tokens_in, tokens_out, price_usd) in used.values() {
        totals.tokens_in += tokens_in;
        totals.tokens_out += tokens_out;
        totals.price_usd += price_usd;
    }
    let needs_input = waits_for.first().cloned();
    pending.extend(waits_for.into_iter().map(|need| Pending { thread_id: thread.id.clone(), thread_title: thread.title.clone(), need }));

    let of = |lane: Option<&String>| used.get(&lane.cloned()).copied().unwrap_or_default();
    let (tokens_in, tokens_out, price_usd) = of(None);
    let shown = lanes.iter().filter(|lane| with_completed || lane.is_at_work() || lane.status == "needs_verification");
    Node {
        thread_id: thread.id.clone(),
        project_id: thread.project_id.clone(),
        title: thread.title.clone(),
        kind: thread.kind.clone(),
        mode: thread.mode,
        led_by: thread.led_by.clone(),
        status: thread.status.clone(),
        live_status,
        live_detail,
        provider_id: thread.provider_id.clone(),
        model: thread.model.clone(),
        effort: thread.effort.clone(),
        branch: thread.branch.clone(),
        worktree_path: thread.worktree_path.clone(),
        elapsed_secs,
        added_lines: changed.additions,
        removed_lines: changed.deletions,
        tokens_in,
        tokens_out,
        price_usd,
        latest_reply: reply.map_or_else(String::new, |item| beginning(&item.content, REPLY_CHARS)),
        needs_input,
        subagents: shown.map(|lane| subagent(state, lane, of(Some(&lane.id)))).collect(),
        children: Vec::new(),
    }
}

fn subagent(state: &AppState, lane: &SubagentLane, (tokens_in, tokens_out, price_usd): (i64, i64, f64)) -> Subagent {
    let took = |until: chrono::DateTime<Utc>| (until - lane.created_at).num_seconds().max(0);
    let elapsed_secs = match &lane.receipt {
        _ if lane.is_at_work() => took(Utc::now()),
        Some(receipt) if receipt.elapsed_ms > 0 => receipt.elapsed_ms / 1000,
        _ => took(lane.updated_at),
    };
    Subagent {
        lane_id: lane.id.clone(),
        title: lane.title.clone(),
        role: lane.agent_role.as_str(),
        agent: lane.crew_id.as_deref().and_then(|id| state.store.crew_member(id).ok().flatten()).map(|member| member.name),
        status: lane.status.clone(),
        provider_id: lane.provider_id.clone(),
        model: lane.model.clone(),
        effort: lane.effort.clone(),
        activity_detail: lane.activity_detail.clone(),
        depth: lane.depth,
        parent_lane_id: lane.parent_lane_id.clone(),
        elapsed_secs,
        tokens_in,
        tokens_out,
        price_usd,
        summary: lane.receipt.as_ref().map(|receipt| receipt.summary.clone()),
    }
}

fn beginning(text: &str, limit: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(limit) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.into(),
    }
}

#[derive(Deserialize)]
struct SubagentsQuery {
    #[serde(default)]
    include_descendants: bool,
}

/// The subagents of a thread, and of those it leads when that is asked for.
async fn subagents_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    asker: Asker,
    Query(q): Query<SubagentsQuery>,
) -> Response {
    let mut lanes = state.store.lanes_of_thread(&id).unwrap_or_default();
    if q.include_descendants {
        for thread in led_below(&state, &id).into_iter().filter(|thread| asker.stays_in(&thread.project_id).is_ok()) {
            lanes.extend(state.store.lanes_of_thread(&thread.id).unwrap_or_default());
        }
    }
    Json(json!({ "lanes": lanes })).into_response()
}

#[derive(Deserialize)]
struct ReadQuery {
    limit: Option<usize>,
}

async fn subagent_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Query(q): Query<ReadQuery>) -> Response {
    read_subagent(&state, None, &id, q.limit)
}

async fn project_subagent_api(
    State(state): State<Arc<AppState>>,
    Path((project_id, id)): Path<(String, String)>,
    Query(q): Query<ReadQuery>,
) -> Response {
    read_subagent(&state, Some(&project_id), &id, q.limit)
}

fn read_subagent(state: &AppState, project_id: Option<&str>, id: &str, limit: Option<usize>) -> Response {
    let lane = match state.store.get_lane(id) {
        Ok(lane) => lane.filter(|lane| project_id.is_none_or(|project| project == lane.project_id)),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    let Some(lane) = lane else { return fail(StatusCode::NOT_FOUND, format!("There is no subagent `{id}`.")) };
    let mut items = state.store.list_timeline(&lane.project_id, None, Some(id), 200).unwrap_or_default();
    state.add_unsaved(&mut items, |message| message.lane_id.as_deref() == Some(id));
    items.retain(|item| matches!(item.role.as_str(), "user" | "assistant"));
    // The receipt keeps only the beginning of the answer. One that failed or was stopped has the reason there instead.
    let mut receipt = lane.receipt.clone();
    if let Some(receipt) = &mut receipt
        && let Some(answer) = items.iter().rfind(|item| item.role == "assistant").map(TimelineItem::told)
        && answer.starts_with(receipt.summary.as_str())
    {
        receipt.summary = nb_core::clip(&answer, MOST_OF_SUBAGENT);
    }
    // The newest first, for as long as there is room.
    let mut room = MOST_OF_SUBAGENT;
    let mut messages: Vec<Value> = Vec::new();
    for item in items.iter().rev().take(limit.unwrap_or(10).clamp(1, 100)) {
        if room == 0 {
            break;
        }
        let content = nb_core::clip(&item.told(), room);
        room = room.saturating_sub(content.chars().count());
        messages.push(json!({ "role": item.role, "content": content, "created_at": item.created_at }));
    }
    messages.reverse();
    let left_out = items.len() - messages.len();
    Json(json!({ "lane": lane, "messages": messages, "earlier_messages": left_out, "receipt": receipt })).into_response()
}

#[derive(Deserialize, Default)]
struct BroadcastReq {
    #[serde(default)]
    content: String,
    #[serde(default)]
    thread_ids: Vec<String>,
    #[serde(default)]
    include_descendants: bool,
    provider_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    #[serde(default)]
    when_busy: WhenBusy,
}

#[derive(Deserialize, Default, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum WhenBusy {
    #[default]
    Deliver,
    Steer,
    Queue,
}

/// Sends one message to threads that this one leads, or lets them go on with another model, or both.
async fn broadcast_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    by: ByAgent,
    asker: Asker,
    Json(req): Json<BroadcastReq>,
) -> Response {
    if !matches!(state.store.get_thread(&id), Ok(Some(_))) {
        return fail(StatusCode::NOT_FOUND, "thread not found");
    }
    let content = req.content.trim();
    let reroutes = [&req.provider_id, &req.model, &req.effort].iter().any(|it| it.as_deref().is_some_and(|it| !it.trim().is_empty()));
    if content.is_empty() && !reroutes {
        return fail(
            StatusCode::BAD_REQUEST,
            "Say what to send with `content`, or what they go on with (`provider_id`, `model`, `effort`).",
        );
    }
    let below = led_below(&state, &id);
    let targets: Vec<&Thread> = if req.thread_ids.is_empty() {
        let is_meant = |thread: &&Thread| thread.status == "active" && (req.include_descendants || thread.led_by.as_deref() == Some(&id));
        below.iter().filter(is_meant).collect()
    } else {
        // All or none: half a message to the wrong threads is hard to take back.
        let strangers: Vec<&str> =
            req.thread_ids.iter().map(String::as_str).filter(|wanted| !below.iter().any(|it| it.id == *wanted)).collect();
        if !strangers.is_empty() {
            let why = format!("Nothing was sent, because this thread doesn't lead `{}`.", strangers.join("`, `"));
            return fail(StatusCode::FORBIDDEN, why);
        }
        below.iter().filter(|it| req.thread_ids.contains(&it.id)).collect()
    };
    if targets.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "This thread leads no active threads.");
    }
    let mut sent = Vec::with_capacity(targets.len());
    for thread in targets {
        let message = MasterMessageReq {
            content: content.into(),
            provider_id: req.provider_id.clone(),
            model: req.model.clone(),
            effort: req.effort.clone(),
            never_stop: req.when_busy != WhenBusy::Steer,
            by_agent: by.0,
            ..Default::default()
        };
        let (status, error) = match send_one(&state, thread, message, req.when_busy, by, &asker).await {
            Ok(status) => (status, None),
            Err(why) => ("error", Some(why)),
        };
        sent.push(json!({ "thread_id": thread.id, "title": thread.title, "status": status, "error": error }));
    }
    let ok = sent.iter().all(|it| it["status"] != "error");
    Json(json!({ "ok": ok, "sent": sent })).into_response()
}

async fn send_one(
    state: &Arc<AppState>,
    thread: &Thread,
    message: MasterMessageReq,
    when_busy: WhenBusy,
    by: ByAgent,
    asker: &Asker,
) -> Result<&'static str, String> {
    let why = |(_, Json(refused)): (StatusCode, Json<Value>)| refused["error"].as_str().unwrap_or("It was not sent.").to_string();
    asker.may_direct(state, &thread.id).map_err(why)?;
    if message.content.is_empty() {
        return crate::api::reroute(state, thread, &message).map(|_| "rerouted").map_err(why);
    }
    if when_busy == WhenBusy::Queue {
        let _kept_first = if by.0 { None } else { crate::api::person_goes_on(state, &thread.id) };
        let queued = crate::api::send_or_queue(state, &thread.id, message).await.map_err(why)?;
        return Ok(match queued {
            Some(_) => "delivered",
            None if crate::api::is_stopped(state, &thread.id) => crate::api::KEPT,
            None => "queued",
        });
    }
    let Json(answer) = crate::api::send_by_steer(state, &thread.id, message, by, asker.clone()).await.map_err(why)?;
    Ok(match answer["mode"].as_str() {
        Some("queued") => "queued",
        Some("kept") => crate::api::KEPT,
        Some("checkpoint_handoff") => "steered",
        Some("live_inject") if when_busy == WhenBusy::Steer => "steered",
        _ => "delivered",
    })
}
