//! Keeping many threads in order: the changes a person makes to one or several of them, how each is
//! taken back, and snoozed threads that return.

use crate::access::ByAgent;
use crate::api::fail;
use crate::in_sandbox::Asker;
use crate::orchestrator::AppState;
use anyhow::{Result, bail};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{post, put};
use axum::{Json, Router};
use chrono::Utc;
use nb_core::goals::GoalStatus;
use nb_core::organize::{Before, Organize, UNTIL_FINISHED};
use nb_core::{SidebarConfig, Thread, edit_user_settings, load_user_settings, save_user_settings};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// How late a snoozed thread may come back.
const TICK: Duration = Duration::from_secs(5);

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/threads/organize", post(organize_api))
        .route("/api/threads/put-back", post(put_back_api))
        .route("/api/threads/pinned-order", put(pinned_order_api))
        .route("/api/sidebar", put(sidebar_api).get(sidebar_get_api))
}

#[derive(Deserialize)]
struct OrganizeReq {
    thread_ids: Vec<String>,
    #[serde(flatten)]
    change: Organize,
}

/// A thread as it was, with what was unread in it.
#[derive(Serialize, Deserialize)]
pub struct Undo {
    #[serde(flatten)]
    before: Before,
    #[serde(default)]
    unread: Option<(String, String)>,
}

#[derive(Deserialize)]
struct PutBackReq {
    before: Vec<Undo>,
    #[serde(flatten)]
    change: Organize,
}

/// Also while a subagent of the thread is at work.
pub fn is_working(state: &AppState, thread: &Thread) -> bool {
    let lanes = || state.store.list_lanes_by_parent_thread(&thread.project_id, &thread.id).unwrap_or_default();
    // Between two turns for a goal the app checks the work.
    let checked = || state.store.goal(&thread.id).ok().flatten().is_some_and(|goal| goal.status == GoalStatus::Active && !goal.waiting);
    state.is_busy(&thread.id) || !nb_providers::left_running(&thread.id).is_empty() || checked() || lanes().iter().any(crate::api::is_live)
}

/// Ends what its agent keeps running for a thread, such as a dev server, once the thread has another folder. It waits for
/// that, so threads are only moved where that is allowed, as in `spawn_blocking`.
fn leave_folder(thread_id: &str) {
    tokio::runtime::Handle::current().block_on(nb_providers::end_background_work(thread_id));
}

/// Changes one thread, for a person or for an agent they asked.
pub fn organize(state: &AppState, thread_id: &str, change: &Organize) -> Result<Undo> {
    if let Some(thread) = state.store.get_thread(thread_id)? {
        let working = is_working(state, &thread);
        match change {
            Organize::Archive | Organize::Move { .. } if working => {
                bail!("The agent is still working. Stop it first, or wait until it is done.")
            }
            Organize::Snooze { until } if until == UNTIL_FINISHED && !working => bail!("The agent has already finished."),
            _ => {}
        }
    }
    let before = state.store.organize_thread(thread_id, change)?;
    let mut unread = None;
    match change {
        Organize::Settle | Organize::Archive => {
            // A question it ended with can be answered after settling. An archived thread needs nobody.
            if *change == Organize::Archive {
                crate::alerts::put_off(state, thread_id)
            } else {
                state.alerts.looked_at(thread_id)
            }
            unread = state
                .live_threads
                .read()
                .expect("live_threads lock")
                .get(thread_id)
                .filter(|(status, _)| is_read_by_looking(status))
                .cloned();
            if unread.is_some() {
                state.clear_thread_activity(thread_id);
            }
            state.away.put_away.notify_one();
        }
        Organize::Snooze { .. } => crate::alerts::put_off(state, thread_id),
        Organize::Move { .. } => leave_folder(thread_id),
        _ => {}
    }
    let project = if let Organize::Move { project_id } = change { project_id } else { &before.project_id };
    state.emit_ws_event(thread_id, project, json!({ "type": "thread_updated" }));
    Ok(Undo { before, unread })
}

fn put_back(state: &AppState, undo: &Undo, change: &Organize) -> Result<()> {
    if matches!(change, Organize::Move { .. })
        && let Some(thread) = state.store.get_thread(&undo.before.id)?
        && is_working(state, &thread)
    {
        bail!("The agent is working in it by now. Stop it first, or wait until it is done.");
    }
    state.store.put_thread_back(&undo.before, change)?;
    if matches!(change, Organize::Move { .. }) {
        leave_folder(&undo.before.id);
    }
    // What the agent did since then counts more than what was unread before.
    let since = state.live_threads.read().expect("live_threads lock").contains_key(&undo.before.id);
    if let Some((status, detail)) = undo.unread.as_ref().filter(|(status, _)| !since && is_read_by_looking(status)) {
        state.set_thread_activity(&undo.before.id, status, detail.as_str());
    }
    state.emit_ws_event(&undo.before.id, &undo.before.project_id, json!({ "type": "thread_updated" }));
    Ok(())
}

/// What opening a thread takes care of. A question or an approval stays until it is answered.
pub fn is_read_by_looking(status: &str) -> bool {
    matches!(status, "done" | "attention" | "error" | crate::check_in::UPDATE)
}

/// Runs `change` for every item. Those that could not be changed are named with the reason, the others go on.
async fn for_each<T: Send + 'static, U: Serialize + Send + 'static>(
    state: Arc<AppState>,
    items: Vec<T>,
    id: fn(&T) -> &str,
    change: impl Fn(&AppState, &T) -> Result<U> + Send + 'static,
) -> Response {
    let work = tokio::task::spawn_blocking(move || {
        let (mut before, mut failed) = (Vec::new(), Vec::new());
        for item in &items {
            match change(&state, item) {
                Ok(was) => before.push(was),
                Err(e) => {
                    let title = state.store.get_thread(id(item)).ok().flatten().map(|t| t.title);
                    failed.push(json!({ "id": id(item), "title": title, "error": format!("{e:#}") }));
                }
            }
        }
        json!({ "before": before, "failed": failed })
    });
    match work.await {
        Ok(answer) => Json(answer).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// Archiving or restoring the Master also turns the project's Master agent off or on.
pub(crate) fn refuse_agent_master_change(state: &AppState, id: &str) -> Option<Response> {
    match state.store.get_thread(id) {
        Ok(Some(thread)) if thread.kind == nb_core::ThreadKind::Master => {
            Some(fail(StatusCode::FORBIDDEN, "Only a person can turn a project's Master on or off."))
        }
        Err(e) => Some(fail(StatusCode::INTERNAL_SERVER_ERROR, e)),
        _ => None,
    }
}

async fn organize_api(State(state): State<Arc<AppState>>, asker: Asker, ByAgent(agent): ByAgent, Json(req): Json<OrganizeReq>) -> Response {
    let project_of = |thread: &String| state.store.get_thread(thread).ok().flatten().map(|thread| thread.project_id);
    if let Err(refused) = req.thread_ids.iter().filter_map(project_of).try_for_each(|project| asker.stays_in(&project)) {
        return refused.into_response();
    }
    if agent
        && req.change == Organize::Archive
        && let Some(refused) = req.thread_ids.iter().find_map(|id| refuse_agent_master_change(&state, id))
    {
        return refused;
    }
    if let Organize::Move { project_id } = &req.change
        && let Err(refused) = req.thread_ids.iter().try_for_each(|thread| asker.may_use(&state, project_id, Some(thread)))
    {
        return refused.into_response();
    }
    // A new pin goes first, so the last one in the list is pinned first.
    let mut ids = req.thread_ids;
    if req.change == Organize::Pin {
        ids.reverse();
    }
    for_each(state, ids, |id| id, move |state, id| organize(state, id, &req.change)).await
}

async fn put_back_api(State(state): State<Arc<AppState>>, ByAgent(agent): ByAgent, Json(req): Json<PutBackReq>) -> Response {
    if agent && let Some(refused) = req.before.iter().find_map(|undo| refuse_agent_master_change(&state, &undo.before.id)) {
        return refused;
    }
    for_each(state, req.before, |undo| &undo.before.id, move |state, undo| put_back(state, undo, &req.change)).await
}

#[derive(Deserialize)]
struct PinnedOrderReq {
    thread_ids: Vec<String>,
}

async fn pinned_order_api(State(state): State<Arc<AppState>>, Json(req): Json<PinnedOrderReq>) -> Response {
    match state.store.order_pinned_threads(&req.thread_ids) {
        Ok(()) => {
            state.emit_ws_event("", "", json!({ "type": "thread_updated" }));
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn sidebar_get_api() -> Json<SidebarConfig> {
    Json(load_user_settings().sidebar)
}

/// Changes the settings that are named and leaves the others.
async fn sidebar_api(State(state): State<Arc<AppState>>, Json(changes): Json<serde_json::Map<String, Value>>) -> Response {
    let mut settings = edit_user_settings();
    let mut next = json!(settings.sidebar);
    next.as_object_mut().expect("settings are an object").extend(changes);
    match serde_json::from_value::<SidebarConfig>(next) {
        Ok(sidebar) => settings.sidebar = sidebar,
        Err(e) => return fail(StatusCode::BAD_REQUEST, e),
    }
    if let Err(e) = save_user_settings(&settings) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    state.emit_ws_event("", "", json!({ "type": "thread_updated" }));
    Json(settings.finish().sidebar).into_response()
}

/// Brings a snoozed thread back to the top of its project, for everyone who has the app open. `timed` when only the
/// clock did it: otherwise what the agent did is already being told.
pub fn wake(state: &AppState, thread_id: &str, timed: bool) {
    match state.store.wake_thread(thread_id) {
        Ok(false) => {}
        Ok(true) => {
            if let Ok(Some(thread)) = state.store.get_thread(thread_id) {
                state.emit_ws_event(thread_id, &thread.project_id, json!({ "type": "thread_woke", "title": thread.title, "timed": timed }));
            }
        }
        Err(e) => tracing::warn!("thread {thread_id} could not be brought back: {e:#}"),
    }
}

/// Keeps what waits for the person for the next start, and ends a snooze that would hide it.
pub fn activity_changed(state: &AppState, thread_id: &str, before: Option<&str>, status: &str, detail: &str) {
    let waits = status != "working";
    if waits || before.is_some_and(|before| before != "working") {
        remember_unread(state, thread_id, waits.then_some((status, detail)));
    }
    if waits && !matches!(status, "done" | crate::retries::WAITING | crate::check_in::UPDATE) {
        wake(state, thread_id, false);
    }
    if waits {
        crate::leading::changed(state, thread_id);
    }
}

pub fn remember_unread(state: &AppState, thread_id: &str, unread: Option<(&str, &str)>) {
    if let Err(e) = state.store.set_thread_unread(thread_id, unread) {
        tracing::warn!("could not save what is unread in thread {thread_id}: {e:#}");
    }
}

/// The agent is done and nothing is queued: a thread that was put off until then comes back.
pub fn turn_finished(state: &AppState, thread_id: &str) {
    if let Ok(Some(thread)) = state.store.get_thread(thread_id)
        && thread.place.snoozed_until.as_deref() == Some(UNTIL_FINISHED)
        && !is_working(state, &thread)
    {
        wake(state, thread_id, false);
    }
}

fn wake_due(state: &AppState) -> Result<()> {
    for thread in state.store.threads_to_wake(Utc::now())? {
        if thread.place.snoozed_until.as_deref() == Some(UNTIL_FINISHED) {
            turn_finished(state, &thread.id);
        } else {
            wake(state, &thread.id, true);
        }
    }
    Ok(())
}

pub fn spawn_ticker(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(TICK);
        let mut still = crate::check_in::Still::new();
        loop {
            interval.tick().await;
            crate::check_in::tick(&state, &mut still);
            if let Err(e) = wake_due(&state) {
                tracing::warn!("snoozed threads: {e:#}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::tests::make_test_state;
    use chrono::Duration as Span;

    fn thread(state: &AppState, project: &nb_core::Project) -> String {
        state.store.create_thread(&project.id, nb_core::ThreadKind::Task, "T".into(), None, None, None, None).unwrap().id
    }

    fn snoozed(state: &AppState, id: &str) -> Option<String> {
        state.store.get_thread(id).unwrap().unwrap().place.snoozed_until
    }

    fn tomorrow() -> Organize {
        Organize::Snooze { until: (Utc::now() + Span::days(1)).to_rfc3339() }
    }

    #[test]
    fn a_question_or_an_error_ends_a_snooze_and_a_reply_does_not() {
        let (state, project, _) = make_test_state();
        for (status, wakes) in
            [("working", false), ("done", false), ("update", false), ("error", true), ("approval", true), ("input", true)]
        {
            let id = thread(&state, &project);
            organize(&state, &id, &tomorrow()).unwrap();
            state.set_thread_activity(&id, status, "");
            assert_eq!(snoozed(&state, &id).is_none(), wakes, "{status}");
        }
    }

    #[test]
    fn a_thread_waits_for_its_agent_only_while_there_is_one() {
        let (state, project, _) = make_test_state();
        let id = thread(&state, &project);
        let until_finished = Organize::Snooze { until: UNTIL_FINISHED.into() };
        assert!(organize(&state, &id, &until_finished).is_err(), "nothing to wait for");
        let run = state.begin_run(&id, "p", "m").unwrap();
        organize(&state, &id, &until_finished).unwrap();
        wake_due(&state).unwrap();
        assert!(snoozed(&state, &id).is_some(), "still at work");
        assert!(organize(&state, &id, &Organize::Archive).is_err(), "not while it works");
        state.end_run(&id, run);
        turn_finished(&state, &id);
        assert!(snoozed(&state, &id).is_none());
        assert!(state.store.get_thread(&id).unwrap().unwrap().place.woke_at.is_some());
    }

    #[test]
    fn unread_replies_are_kept_for_the_next_start_until_somebody_looks() {
        let (state, project, _) = make_test_state();
        let id = thread(&state, &project);
        state.set_thread_activity(&id, "working", "Thinking");
        assert!(state.store.unread_threads().unwrap().is_empty());
        state.set_thread_activity(&id, "done", "Reply ready");
        assert_eq!(state.store.unread_threads().unwrap().len(), 1);
        let undo = organize(&state, &id, &Organize::Settle).unwrap();
        assert!(state.store.unread_threads().unwrap().is_empty(), "settling a thread means it was read");
        put_back(&state, &undo, &Organize::Settle).unwrap();
        assert_eq!(state.live_threads.read().unwrap().get(&id).unwrap().1, "Reply ready");
        let undo = organize(&state, &id, &Organize::Settle).unwrap();
        state.set_thread_activity(&id, "working", "Thinking");
        assert!(state.store.unread_threads().unwrap().is_empty(), "answered");
        put_back(&state, &undo, &Organize::Settle).unwrap();
        assert_eq!(state.live_threads.read().unwrap().get(&id).unwrap().0, "working", "the agent is at it again");
    }

    #[tokio::test]
    async fn one_thread_that_cannot_change_does_not_stop_the_others() {
        let (state, project, master) = make_test_state();
        let (busy, free) = (thread(&state, &project), thread(&state, &project));
        state.begin_run(&busy, "p", "m").unwrap();
        let ids = vec![busy.clone(), master.id.clone(), "gone".into(), free.clone()];
        let answer = organize_api(
            State(state.clone()),
            Asker::FREE,
            ByAgent(false),
            Json(OrganizeReq { thread_ids: ids, change: Organize::Archive }),
        )
        .await;
        let body: Value = serde_json::from_slice(&axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(body["before"].as_array().unwrap().len(), 2);
        assert_eq!(body["before"][0]["id"], master.id);
        assert_eq!(body["before"][1]["id"], free);
        assert_eq!(body["failed"].as_array().unwrap().len(), 2);
        assert_eq!(body["failed"][0]["id"], busy);
        assert_eq!(body["failed"][1]["id"], "gone");
        assert_eq!(state.store.get_thread(&master.id).unwrap().unwrap().status, "archived");
        assert!(!state.store.get_project(&project.id).unwrap().unwrap().master_enabled);
        assert_eq!(state.store.get_thread(&busy).unwrap().unwrap().status, "active");
        // What the page sends back is what it was given.
        let back: PutBackReq = serde_json::from_value(json!({ "before": body["before"], "action": "archive" })).unwrap();
        put_back_api(State(state.clone()), ByAgent(false), Json(back)).await;
        assert_eq!(state.store.get_thread(&free).unwrap().unwrap().status, "active");
        assert_eq!(state.store.get_thread(&master.id).unwrap().unwrap().status, "active");
        assert!(state.store.get_project(&project.id).unwrap().unwrap().master_enabled);
    }
}
