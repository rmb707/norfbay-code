//! Sent messages: going back through them with ↑, and editing the conversation from one of them.

use crate::api::{RewindCheckpointReq, busy_neighbour, fail, rewind_thread_checkpoint_api};
use crate::orchestrator::{AppState, ThreadHold};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use nb_core::TimelineItem;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/threads/{thread_id}/messages", get(list_api))
        .route("/api/threads/{thread_id}/messages/{message_id}/rewind", get(preview_api).post(rewind_api))
}

#[derive(Deserialize)]
struct ListQuery {
    before: Option<String>,
    limit: Option<usize>,
}

/// Newest first, without what NB Code keeps with a message for itself.
async fn list_api(State(state): State<Arc<AppState>>, Path(thread_id): Path<String>, Query(q): Query<ListQuery>) -> Response {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    match state.store.list_sent_messages(&thread_id, q.before.as_deref(), limit) {
        Ok(messages) => Json(json!({ "messages": messages })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("Earlier messages could not be read: {e:#}")),
    }
}

fn sent_message(state: &AppState, thread_id: &str, message_id: &str) -> Result<TimelineItem, Response> {
    let item = state.store.get_message(message_id).map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    item.filter(|item| item.thread_id.as_deref() == Some(thread_id) && item.role == "user")
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "This message is no longer in the thread. Someone may have gone back already."))
}

/// What going back to a message would do, for the person to decide on the files.
async fn preview_api(State(state): State<Arc<AppState>>, Path((thread_id, message_id)): Path<(String, String)>) -> Response {
    let item = match sent_message(&state, &thread_id, &message_id) {
        Ok(item) => item,
        Err(gone) => return gone,
    };
    let later = state.store.count_after_message(&thread_id, &item.id).unwrap_or(0);
    Json(json!({ "later": later, "files": files_changed_since(&state, &thread_id, &item.id).await })).into_response()
}

/// `null` when there is nothing to put back: no checkpoint, or the files are as they were.
async fn files_changed_since(state: &AppState, thread_id: &str, message_id: &str) -> Value {
    let Ok(Some(checkpoint)) = state.store.checkpoint_of_message(message_id) else { return Value::Null };
    let folder = std::path::Path::new(&checkpoint.workspace_path);
    match crate::git_diff::changes_back_to(folder, &checkpoint.tree_sha).await {
        Ok(changes) if changes.is_empty() => Value::Null,
        Ok(changes) => json!({
            "changes": changes.iter().map(|(path, change)| json!({ "path": path, "change": change })).collect::<Vec<_>>(),
            "blocked": busy_neighbour(state, thread_id, &checkpoint.workspace_path)
                .map(|title| format!("\"{title}\" is working in the same folder. Wait for it to finish, or stop it, to put files back.")),
        }),
        Err(e) => json!({ "changes": [], "blocked": format!("The files can't be put back: {e:#}") }),
    }
}

#[derive(Deserialize)]
struct RewindReq {
    /// Also puts the files back to how they were before the message.
    files: bool,
}

async fn rewind_api(
    State(state): State<Arc<AppState>>,
    Path((thread_id, message_id)): Path<(String, String)>,
    Json(req): Json<RewindReq>,
) -> Response {
    let item = match sent_message(&state, &thread_id, &message_id) {
        Ok(item) => item,
        Err(gone) => return gone,
    };
    if req.files {
        let Ok(Some(checkpoint)) = state.store.checkpoint_of_message(&item.id) else {
            return fail(StatusCode::BAD_REQUEST, "The files from before this message are not saved, so they can't be put back.");
        };
        let mode = RewindCheckpointReq { mode: Some("code_and_chat".into()) };
        return rewind_thread_checkpoint_api(State(state), Path((thread_id, checkpoint.id)), Json(mode)).await.into_response();
    }
    let Some(_hold) = ThreadHold::take(&state, &thread_id) else {
        return fail(StatusCode::CONFLICT, "Wait for the current reply to finish, or stop it, before you go back.");
    };
    match state.store.rewind_thread_timeline(&thread_id, Some(&item.id), item.created_at) {
        Ok((deleted, _)) => {
            crate::goals::rewound(&state, &thread_id, item.created_at);
            state.emit_ws_event(&thread_id, &item.project_id, json!({ "type": "resync" }));
            Json(json!({ "ok": true, "deleted_items": deleted })).into_response()
        }
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("The conversation could not be changed: {e:#}")),
    }
}
