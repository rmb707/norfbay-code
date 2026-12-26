//! Messages put aside with ⌘S, the same on every device of this server.

use crate::api::fail;
use crate::orchestrator::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/stash", get(list_api).post(add_api)).route("/api/stash/{id}", delete(delete_api))
}

async fn list_api(State(state): State<Arc<AppState>>) -> Response {
    match state.store.list_stashed_drafts() {
        Ok(drafts) => Json(json!({ "drafts": drafts })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("The messages put aside could not be read: {e:#}")),
    }
}

#[derive(Deserialize)]
struct AddReq {
    thread_id: Option<String>,
    draft: Value,
}

async fn add_api(State(state): State<Arc<AppState>>, Json(req): Json<AddReq>) -> Response {
    match state.store.stash_draft(req.thread_id.as_deref(), &req.draft) {
        Ok(id) => Json(json!({ "id": id })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// Bringing a draft back reads the list first and deletes it here once it is in the box, so that a lost answer
/// never loses the text.
async fn delete_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match state.store.delete_stashed_draft(&id) {
        Ok(deleted) => Json(json!({ "deleted": deleted })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}
