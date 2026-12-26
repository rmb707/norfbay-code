//! What the browser panel asks for beyond the pages themselves (`api.rs`): a closer look at something for a note, what
//! went wrong on a page, and a place for the files someone gives it.

use crate::api::fail;
use crate::orchestrator::AppState;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use futures::TryStreamExt;
use nb_providers::browser_notes::Spot;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/browser/sessions/{id}/closer", post(closer_api))
        .route("/api/browser/sessions/{id}/problems", post(problems_api))
        .route("/api/browser/sessions/{id}/files", post(file_api))
}

/// Where a chat of a project works: in its own copy of the files, or in the project's folder.
pub(crate) fn folder(state: &AppState, project_id: &str, chat: Option<&nb_core::Thread>) -> Option<String> {
    let copy = chat.and_then(|chat| chat.worktree_path.clone()).filter(|path| !path.trim().is_empty());
    copy.or_else(|| Some(state.store.get_project(project_id).ok()??.workspace_root))
}

/// The project and chat whose panel shows the page.
#[derive(Deserialize)]
struct Beside {
    project_id: String,
    thread_id: Option<String>,
}

impl Beside {
    fn folder(&self, state: &AppState) -> Option<String> {
        let chat = self.thread_id.as_deref().and_then(|id| state.store.get_thread(id).ok().flatten());
        folder(state, &self.project_id, chat.as_ref())
    }
}

#[derive(Deserialize)]
struct CloserReq {
    #[serde(flatten)]
    beside: Beside,
    spot: Spot,
}

/// A picture of what someone pointed at, and the file and line it comes from.
async fn closer_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<CloserReq>) -> Response {
    let folder = req.beside.folder(&state);
    match state.browser.look_closer(&id, &req.spot, folder.as_deref().map(std::path::Path::new)).await {
        Ok(closer) => Json(closer).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// The errors of a page, with the lines of the project they come from.
async fn problems_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(beside): Json<Beside>) -> Response {
    let folder = beside.folder(&state);
    match state.browser.problems(&id, folder.as_deref().map(std::path::Path::new)).await {
        Ok(problems) => Json(json!({ "problems": problems })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct FileName {
    name: String,
}

/// Takes a file from the device of someone whose page asked for one, however large it is.
async fn file_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(FileName { name }): Query<FileName>,
    file: Body,
) -> Response {
    let keep = async {
        let path = state.browser.place_for(&id, &name)?;
        let mut kept = tokio::fs::File::create(&path).await?;
        let mut parts = file.into_data_stream();
        while let Some(part) = parts.try_next().await? {
            kept.write_all(&part).await?;
        }
        kept.flush().await?;
        anyhow::Ok(path)
    };
    match keep.await {
        Ok(path) => Json(json!({ "path": path })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}
