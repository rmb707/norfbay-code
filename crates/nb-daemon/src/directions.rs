//! The owner chooses which original messages should guide the whole project.
use crate::{access::ByAgent, api::fail, orchestrator::AppState};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/projects/{id}/directions", get(list).post(change))
}

#[derive(Deserialize, Default)]
struct Browse {
    #[serde(default)]
    view: String,
    #[serde(default)]
    q: String,
    kind: Option<String>,
    before: Option<String>,
    id: Option<String>,
}

async fn list(State(state): State<Arc<AppState>>, Path(project): Path<String>, by: ByAgent, Query(filter): Query<Browse>) -> Response {
    if let Err(no) = crate::memory_api::only_the_person(by) {
        return no;
    }
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        if let Some(id) = filter.id {
            if filter.view == "messages" {
                return Ok(match store.owner_source(&project, &id)? {
                    Some((item, body)) => json!({"id":id,"body":body,"thread":item.thread_id,"created_at":item.created_at}),
                    None => Value::Null,
                });
            }
            return Ok(serde_json::to_value(store.direction(&project, &id, filter.view == "history")?)?);
        }
        if filter.view == "messages" {
            store.project_requests(&project, &filter.q, filter.before.as_deref())
        } else {
            store.direction_list_filtered(&project, filter.view == "history", filter.kind.as_deref(), &filter.q, filter.before.as_deref())
        }
    })
    .await;
    match result {
        Ok(Ok(Value::Null)) => fail(StatusCode::NOT_FOUND, "This source is no longer available."),
        Ok(Ok(body)) => Json(body).into_response(),
        Ok(Err(e)) => fail(StatusCode::BAD_REQUEST, e),
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "The project directions could not be read."),
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Change {
    Save {
        title: String,
        source_message: Option<String>,
        body: Option<String>,
        replaces: Option<String>,
        kind: Option<String>,
        pinned: Option<bool>,
        references: Option<Vec<String>>,
    },
    Pin {
        id: String,
        pinned: bool,
    },
    Retire {
        id: String,
    },
}

async fn change(State(state): State<Arc<AppState>>, Path(project): Path<String>, by: ByAgent, Json(change): Json<Change>) -> Response {
    if let Err(no) = crate::memory_api::only_the_person(by) {
        return no;
    }
    let store = state.store.clone();
    let pid = project.clone();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
        match change {
            Change::Save { title, source_message, body, replaces, kind, pinned, references } => store.save_direction_with(
                &pid,
                &title,
                source_message.as_deref(),
                body.as_deref(),
                replaces.as_deref(),
                kind.as_deref(),
                pinned,
                references.as_deref(),
            ),
            Change::Pin { id, pinned } => {
                anyhow::ensure!(store.set_direction_pinned(&pid, &id, pinned)?, "That direction is no longer current.");
                Ok(id)
            }
            Change::Retire { id } => {
                anyhow::ensure!(store.retire_direction(&pid, &id)?, "That direction is no longer current.");
                Ok(id)
            }
        }
    })
    .await;
    match result {
        Ok(Ok(id)) => {
            state.board_changed(&project);
            Json(json!({"id":id})).into_response()
        }
        Ok(Err(e)) => fail(StatusCode::CONFLICT, e),
        _ => fail(StatusCode::INTERNAL_SERVER_ERROR, "The change could not be saved."),
    }
}
