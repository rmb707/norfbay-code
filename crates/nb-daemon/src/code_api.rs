//! What the app and the agents of other programs ask about a project's code.

use crate::api::{fail, resolve_git_target_root};
use crate::environments::Environment;
use crate::in_sandbox::Asker;
use crate::orchestrator::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/projects/{id}/symbols", get(project_symbols_api))
        .route("/api/projects/{id}/references", get(project_references_api))
        .route("/api/projects/{id}/codemap", get(project_codemap_api))
        .route("/api/projects/{id}/diagnostics", get(project_diagnostics_api))
}

/// Asks the index of a project's code. Reading a large project for the first time takes a moment.
async fn from_code_index<T: serde::Serialize + Send + 'static>(
    state: &AppState,
    id: &str,
    thread_id: Option<&str>,
    ask: impl FnOnce(&nb_context::CodeIndexManager, &std::path::Path) -> T + Send + 'static,
) -> axum::response::Response {
    let Ok(Some(project)) = state.store.get_project(id) else {
        return fail(StatusCode::NOT_FOUND, "project not found");
    };
    let root = resolve_git_target_root(state, &project, thread_id);
    match tokio::task::spawn_blocking(move || ask(nb_context::shared_code_index(), &root)).await {
        Ok(answer) => Json(answer).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Serialize, Deserialize)]
pub struct Found<T> {
    pub found: Vec<T>,
    /// What was not searched, because nothing found is only an answer together with that.
    pub not_read: String,
}

#[derive(Deserialize)]
struct ProjectSymbolsQuery {
    #[serde(default)]
    q: String,
    limit: Option<usize>,
    thread_id: Option<String>,
}

async fn project_symbols_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<ProjectSymbolsQuery>,
) -> impl IntoResponse {
    let (q, limit) = (query.q, query.limit.unwrap_or(40));
    from_code_index(&state, &id, query.thread_id.as_deref(), move |index, root| Found {
        found: index.workspace_symbols(root, &q, None, None, limit),
        not_read: index.not_read(root),
    })
    .await
}

#[derive(Deserialize)]
struct ProjectReferencesQuery {
    symbol: String,
    limit: Option<usize>,
    thread_id: Option<String>,
}

async fn project_references_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<ProjectReferencesQuery>,
) -> impl IntoResponse {
    let (symbol, limit) = (query.symbol, query.limit.unwrap_or(50));
    from_code_index(&state, &id, query.thread_id.as_deref(), move |index, root| Found {
        found: index.find_references(root, &symbol, None, limit),
        not_read: index.not_read(root),
    })
    .await
}

#[derive(Deserialize)]
struct ProjectCodemapQuery {
    focus: Option<String>,
    depth: Option<usize>,
    thread_id: Option<String>,
}

async fn project_codemap_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<ProjectCodemapQuery>,
) -> impl IntoResponse {
    let (focus, depth, lsp) = (query.focus, query.depth.unwrap_or(1), state.lsp.clone());
    from_code_index(&state, &id, query.thread_id.as_deref(), move |index, root| {
        let mut graph = index.codemap(root, focus.as_deref(), depth, 80);
        graph.add_problems(&lsp.known(root, None).file_counts);
        graph
    })
    .await
}

#[derive(Deserialize)]
struct ProjectDiagnosticsQuery {
    path: Option<String>,
    /// Only what is known already, so that a glance at the app starts no server.
    #[serde(default)]
    known: bool,
    /// For an agent, which would otherwise have to ask again while a server is still looking. The page does that.
    #[serde(default)]
    patient: bool,
    thread_id: Option<String>,
}

async fn project_diagnostics_api(
    State(state): State<Arc<AppState>>,
    asker: Asker,
    Path(id): Path<String>,
    Query(query): Query<ProjectDiagnosticsQuery>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return fail(StatusCode::NOT_FOUND, "project not found");
    };
    let root = resolve_git_target_root(&state, &project, query.thread_id.as_deref());
    let path = query.path.as_deref().filter(|path| !path.trim().is_empty());
    let Ok(thread) = query.thread_id.as_deref().map(|id| state.store.get_thread(id)).transpose() else {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "It can't be read where this chat works.");
    };
    if !query.known && thread.flatten().is_some_and(|thread| Environment::of(&thread).is_container()) {
        return fail(
            StatusCode::CONFLICT,
            "This chat works in a container. Language servers run on this computer and stay away from its files. Use the project's own build instead.",
        );
    }
    let snapshot = if query.known {
        state.lsp.known(&root, path)
    } else {
        let thread = query.thread_id.as_deref().and_then(|id| state.store.get_thread(id).ok().flatten());
        let sandbox = project.effective_sandbox_mode(thread.as_ref()).max(asker.0);
        state.lsp.check(&root, sandbox, path, Duration::from_secs(if query.patient { 60 } else { 8 })).await
    };
    Json(snapshot).into_response()
}
