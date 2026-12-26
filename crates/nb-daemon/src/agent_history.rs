//! What an added agent already has for a project: the custom agents it found there, and the conversations
//! someone had with it outside NB Code, in a terminal or an editor. One of those can go on here as a thread.

use crate::api::fail;
use crate::environments::Environment;
use crate::new_threads::{self, NewThread, Opener};
use crate::orchestrator::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{TimeDelta, Utc};
use nb_core::agents::{AddedAgent, added_agent};
use nb_core::{Thread, TimelineItem};
use nb_providers::acp_agents::{self, PastMessage, PastSession};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/coding-agents/{id}/custom-agents", get(custom_agents))
        .route("/api/coding-agents/{id}/conversations", get(conversations))
        .route("/api/coding-agents/{id}/conversations/open", post(open))
}

#[derive(Deserialize)]
struct Place {
    project_id: String,
    /// A thread can work in a copy of the project, with a branch and custom agents of its own.
    thread_id: Option<String>,
}

type Refused = (StatusCode, String);

fn refuse((status, message): Refused) -> Response {
    fail(status, message)
}

fn failed(error: anyhow::Error) -> Refused {
    (StatusCode::BAD_REQUEST, format!("{error:#}"))
}

fn agent_in(state: &AppState, id: &str, place: &Place) -> Result<(AddedAgent, PathBuf), Refused> {
    let agent = added_agent(id).ok_or((StatusCode::NOT_FOUND, "This agent isn't there any more.".to_string()))?;
    let project = state.store.get_project(&place.project_id).map_err(failed)?;
    let project = project.ok_or((StatusCode::NOT_FOUND, "This project isn't there any more.".to_string()))?;
    let thread = place.thread_id.as_deref().map(|id| state.store.get_thread(id)).transpose().map_err(failed)?;
    let folder = match thread.flatten().filter(|thread| thread.project_id == project.id) {
        Some(thread) => crate::pull_requests::folder_of(&project, &thread),
        None => PathBuf::from(&project.workspace_root),
    };
    Ok((agent, folder))
}

async fn custom_agents(State(state): State<Arc<AppState>>, Path(id): Path<String>, Query(place): Query<Place>) -> Response {
    let (agent, folder) = match agent_in(&state, &id, &place) {
        Ok(found) => found,
        Err(refused) => return refuse(refused),
    };
    match acp_agents::custom_agents(&agent, &folder).await {
        Ok(agents) => Json(json!({ "agents": agents })).into_response(),
        Err(error) => refuse(failed(error)),
    }
}

/// `conversations` is null when the agent doesn't tell which ones it has.
async fn conversations(State(state): State<Arc<AppState>>, Path(id): Path<String>, Query(place): Query<Place>) -> Response {
    let (agent, folder) = match agent_in(&state, &id, &place) {
        Ok(found) => found,
        Err(refused) => return refuse(refused),
    };
    let found = match acp_agents::past_sessions(&agent, &folder).await {
        Ok(found) => found,
        Err(error) => return refuse(failed(error)),
    };
    let threads = match state.store.list_threads(&place.project_id, true) {
        Ok(threads) => threads,
        Err(error) => return refuse(failed(error)),
    };
    let listed = found.map(|found| {
        let with_thread = |one: PastSession| {
            let thread = threads.iter().find(|thread| holds(thread, &one.id)).map(|thread| &thread.id);
            json!({ "id": one.id, "title": one.title, "updated_at": one.updated_at, "thread_id": thread })
        };
        found.into_iter().map(with_thread).collect::<Vec<_>>()
    });
    Json(json!({ "conversations": listed })).into_response()
}

fn holds(thread: &Thread, session: &str) -> bool {
    thread.provider_session_id.as_deref() == Some(session)
}

#[derive(Deserialize)]
struct ToOpen {
    project_id: String,
    conversation: String,
    title: String,
}

/// Goes on with a conversation as a thread. One that is a thread already is opened, not copied.
async fn open(State(state): State<Arc<AppState>>, Path(id): Path<String>, opener: Opener, Json(wanted): Json<ToOpen>) -> Response {
    match open_as_thread(&state, &opener, &id, wanted).await {
        Ok(thread) => Json(json!({ "thread": thread })).into_response(),
        Err(refused) => refuse(refused),
    }
}

async fn open_as_thread(state: &Arc<AppState>, opener: &Opener, id: &str, wanted: ToOpen) -> Result<Thread, Refused> {
    // Two clicks at the same time would otherwise make two threads.
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _turn = ONE_AT_A_TIME.lock().await;
    let there = state.store.list_threads(&wanted.project_id, true).map_err(failed)?;
    if let Some(thread) = there.into_iter().find(|thread| holds(thread, &wanted.conversation)) {
        return Ok(thread);
    }
    let project = state.store.get_project(&wanted.project_id).map_err(failed)?;
    let project = project.ok_or((StatusCode::NOT_FOUND, "This project isn't there any more.".to_string()))?;
    let (agent, folder) = agent_in(state, id, &Place { project_id: wanted.project_id.clone(), thread_id: None })?;
    let messages = acp_agents::read_session(&agent, &folder, &wanted.conversation).await.map_err(failed)?;
    let title: String = wanted.title.trim().chars().take(120).collect();
    let store = &state.store;
    let new = NewThread {
        title,
        provider_id: Some(agent.id.clone()),
        model: Some(agent.said.model.clone()),
        // The agent has the conversation on this computer, about the project's own folder.
        place: Some(Environment::Local),
        ..Default::default()
    };
    let thread = new_threads::open(state, &project, opener, new).await.map_err(failed)?;
    let filled = fill(state, &thread, &agent, &messages, &wanted.conversation);
    match filled.and_then(|()| store.get_thread(&thread.id)) {
        Ok(Some(thread)) => {
            state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "resync" }));
            Ok(thread)
        }
        other => {
            // Half a conversation would look like the whole one.
            let _ = store.delete_thread(&thread.id);
            Err(failed(other.err().unwrap_or_else(|| anyhow::anyhow!("The thread could not be saved."))))
        }
    }
}

fn fill(state: &AppState, thread: &Thread, agent: &AddedAgent, messages: &[PastMessage], session: &str) -> anyhow::Result<()> {
    let epoch = state.store.get_active_epoch(&thread.project_id)?.id;
    let began = Utc::now() - TimeDelta::milliseconds(messages.len() as i64);
    let item = |(at, message): (usize, &PastMessage)| TimelineItem {
        id: nb_core::new_id("msg"),
        project_id: thread.project_id.clone(),
        epoch_id: epoch.clone(),
        thread_id: Some(thread.id.clone()),
        lane_id: None,
        role: if message.by_user { "user" } else { "assistant" }.into(),
        content: nb_core::redact_private_keys(&message.text),
        metadata_json: json!({ "imported_from": agent.id, "session": { "driver": agent.id } }).to_string(),
        tokens_in: 0,
        tokens_out: 0,
        cached_tokens: 0,
        provider_id: Some(agent.id.clone()),
        model: None,
        node: None,
        latency_ms: None,
        // The agent doesn't say when each was written, only in which order.
        created_at: began + TimeDelta::milliseconds(at as i64),
    };
    state.store.append_together(&messages.iter().enumerate().map(item).collect::<Vec<_>>())?;
    state.store.set_thread_provider_session(&thread.id, session, Some(&agent.id))
}
