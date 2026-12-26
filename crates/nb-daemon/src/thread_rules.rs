//! What NB Code does with threads by itself, once somebody asked for it: settling finished ones, and removing the
//! folders of settled ones. Each run is written down, told once, and what can be taken back can be.

use crate::api::fail;
use crate::orchestrator::AppState;
use crate::thread_worktrees::remove_idle_worktree;
use anyhow::{Context, Result};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Duration as Span, Utc};
use nb_core::organize::Organize;
use nb_core::{ThreadRules, edit_user_settings, load_user_settings, save_user_settings};
use serde_json::{Map, Value, json};
use std::path::Path as FsPath;
use std::sync::Arc;
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(60 * 60);
/// Starting up is busy enough.
const FIRST: Duration = Duration::from_secs(90);
/// A thread that was settled a moment ago may be opened again.
const FOLDER_STAYS: i64 = 24;

pub const SETTLED: &str = "settled";
pub const TIDIED: &str = "tidied";

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/threads/rules", get(rules_api).put(change_rules_api))
        .route("/api/threads/rules/told", post(told_api))
        .route("/api/threads/rules/runs/{id}/undo", post(undo_api))
}

fn rules_json(state: &AppState, rules: &ThreadRules) -> Result<Value> {
    Ok(json!({ "rules": rules, "runs": state.store.rule_runs()? }))
}

async fn rules_api(State(state): State<Arc<AppState>>) -> Response {
    match rules_json(&state, &load_user_settings().thread_rules) {
        Ok(body) => Json(body).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// Changes the rules that are named, and applies them at once: whoever turns one on wants to see what it does.
async fn change_rules_api(State(state): State<Arc<AppState>>, Json(changes): Json<Map<String, Value>>) -> Response {
    let rules = {
        let mut settings = edit_user_settings();
        let mut next = json!(settings.thread_rules);
        next.as_object_mut().expect("rules are an object").extend(changes);
        match serde_json::from_value::<ThreadRules>(next) {
            Ok(rules) => settings.thread_rules = rules,
            Err(e) => return fail(StatusCode::BAD_REQUEST, e),
        }
        if let Err(e) = save_user_settings(&settings) {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
        }
        settings.finish().thread_rules
    };
    apply(&state, &rules).await;
    match rules_json(&state, &rules) {
        Ok(body) => Json(body).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn told_api(State(state): State<Arc<AppState>>) -> Response {
    match state.store.tell_rule_runs() {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// Opens the threads again that a run settled. They count as used now, so the rule leaves them alone.
fn undo(state: &AppState, id: &str) -> Result<usize> {
    let run = state.store.take_rule_run(id, SETTLED)?.context("This was already undone.")?;
    let mut reopened = 0;
    for thread_id in run.threads.iter().map(|(id, _)| id) {
        // One that was deleted or archived since stays that way.
        if state.store.get_thread(thread_id)?.is_some_and(|thread| thread.status == "completed") {
            crate::organize::organize(state, thread_id, &Organize::Reopen)?;
            reopened += 1;
        }
    }
    Ok(reopened)
}

async fn undo_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match undo(&state, &id) {
        Ok(reopened) => Json(json!({ "reopened": reopened })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, e),
    }
}

fn settle_quiet(state: &AppState, days: u32) -> Result<Vec<(String, String)>> {
    let mut settled = Vec::new();
    for thread in state.store.threads_quiet_since(Utc::now() - Span::days(days.into()))? {
        let waits = state.live_threads.read().expect("live_threads lock").contains_key(&thread.id);
        if waits || crate::organize::is_working(state, &thread) {
            continue;
        }
        crate::organize::organize(state, &thread.id, &Organize::Settle)?;
        settled.push((thread.id, thread.title));
    }
    Ok(settled)
}

pub async fn tidy_folders(state: &Arc<AppState>, unused_for: Span) -> Result<Vec<(String, String)>> {
    let mut tidied = Vec::new();
    for thread in state.store.settled_worktree_threads(Utc::now() - unused_for)? {
        let (Some(folder), Some(branch)) = (thread.worktree_path.as_deref(), thread.branch.as_deref()) else {
            continue;
        };
        let Some(project) = state.store.get_project(&thread.project_id)? else {
            continue;
        };
        let used = crate::organize::is_working(state, &thread)
            || nb_providers::has_background_work(&thread.id)
            || crate::pty::has_shell_in(FsPath::new(folder));
        // What its container still has could not come here without the folder.
        if used || !FsPath::new(folder).is_dir() || crate::environments::only_there(state, &thread).await.is_some() {
            continue;
        }
        let comes_again = crate::copy_setup::comes_again(&project, folder);
        // One folder that can't be removed must not keep the others.
        let tidy_up = crate::copy_setup::tidy_up(state, &project, Some(&thread.id), folder);
        match remove_idle_worktree(FsPath::new(&project.workspace_root), FsPath::new(folder), branch, comes_again, tidy_up).await {
            Ok(true) => tidied.push((thread.id, thread.title)),
            Ok(false) => {}
            Err(e) => tracing::info!("the folder of thread {} stays: {e:#}", thread.id),
        }
    }
    Ok(tidied)
}

/// Runs what is turned on and tells every open window what it did.
async fn apply(state: &Arc<AppState>, rules: &ThreadRules) {
    let settled = rules.settle_after_days.map_or(Ok(Vec::new()), |days| settle_quiet(state, days.max(1)));
    let tidied = if rules.tidy_worktrees { tidy_folders(state, Span::hours(FOLDER_STAYS)).await } else { Ok(Vec::new()) };
    for (rule, done) in [(SETTLED, settled), (TIDIED, tidied)] {
        let written = done.and_then(|threads| {
            if threads.is_empty() {
                return Ok(());
            }
            state.store.add_rule_run(rule, &threads)?;
            state.emit_ws_event("", "", json!({ "type": "rule_ran" }));
            Ok(())
        });
        if let Err(e) = written {
            tracing::warn!("the rule for {rule} threads: {e:#}");
        }
    }
}

pub fn spawn(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + FIRST, EVERY);
        loop {
            interval.tick().await;
            apply(&state, &load_user_settings().thread_rules).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::tests::make_test_state;

    #[test]
    fn settling_can_be_undone_and_is_not_repeated() {
        let (state, project, _) = make_test_state();
        let add = |title: &str, reply: bool| {
            let id = state.store.create_thread(&project.id, nb_core::ThreadKind::Task, title.into(), None, None, None, None).unwrap().id;
            let epoch = state.store.get_active_epoch(&project.id).unwrap().id;
            let message = json!({
                "id": nb_core::new_id("msg"), "project_id": project.id, "epoch_id": epoch, "thread_id": id,
                "role": if reply { "assistant" } else { "user" }, "content": "x", "metadata_json": "{}", "tokens_in": 0,
                "tokens_out": 0, "cached_tokens": 0, "created_at": Utc::now(),
            });
            state.store.append_timeline(&serde_json::from_value(message).unwrap()).unwrap();
            id
        };
        let (done, pinned, asked, unanswered) = (add("Done", true), add("Pinned", true), add("Asked", true), add("Unanswered", false));
        crate::organize::organize(&state, &pinned, &Organize::Pin).unwrap();
        state.set_thread_activity(&asked, "input", "Which one?");
        let status = |id: &str| state.store.get_thread(id).unwrap().unwrap().status;

        assert_eq!(settle_quiet(&state, 1).unwrap(), [], "they were used today");
        let settled = settle_quiet(&state, 0).unwrap();
        assert_eq!(settled, [(done.clone(), "Done".to_string())]);
        assert_eq!([&pinned, &asked, &unanswered].map(|id| status(id)), ["active"; 3]);

        let run = state.store.add_rule_run(SETTLED, &settled).unwrap();
        assert!(!state.store.rule_runs().unwrap()[0].told);
        state.store.tell_rule_runs().unwrap();
        assert!(state.store.rule_runs().unwrap()[0].told);
        assert_eq!(undo(&state, &run).unwrap(), 1);
        assert_eq!(status(&done), "active");
        assert!(undo(&state, &run).is_err() && state.store.rule_runs().unwrap().is_empty());
        assert_eq!(settle_quiet(&state, 1).unwrap(), [], "a thread that was taken back is in use");
    }
}
