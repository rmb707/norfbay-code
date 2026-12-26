//! `/api/shortcuts`: which keys run which command.
use crate::orchestrator::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use nb_core::shortcuts::{Outcome, reset_shortcuts, set_shortcut, shortcut_table, shortcuts, shortcuts_path};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/shortcuts", get(all).delete(reset_all)).route("/api/shortcuts/{id}", put(change))
}

fn current() -> Json<Value> {
    let found = shortcuts();
    Json(json!({ "changed": found.changed, "problems": found.problems, "file": shortcuts_path(), "commands": shortcut_table() }))
}

async fn all() -> Json<Value> {
    current()
}

#[derive(Deserialize)]
struct Change {
    /// Empty for no keys at all, nothing for the standard ones.
    keys: Option<String>,
    /// Take the keys from the command that has them.
    #[serde(default)]
    take: bool,
}

async fn change(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(change): Json<Change>) -> Response {
    match set_shortcut(&id, change.keys.as_deref(), change.take) {
        Ok(Outcome::Saved) => tell(&state).into_response(),
        Ok(Outcome::Belongs { id, label }) => {
            let error = format!("“{label}” has these keys already.");
            (StatusCode::CONFLICT, Json(json!({ "error": error, "belongs_to": { "id": id, "label": label } }))).into_response()
        }
        Err(error) => (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("{error:#}") }))).into_response(),
    }
}

async fn reset_all(State(state): State<Arc<AppState>>) -> Response {
    match reset_shortcuts() {
        Ok(()) => tell(&state).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("{error:#}") }))).into_response(),
    }
}

/// Every open window follows at once.
fn tell(state: &AppState) -> Json<Value> {
    state.emit_ws_event("", "", json!({ "type": "shortcuts_changed" }));
    current()
}
