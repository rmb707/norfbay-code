//! What an agent left running after its reply, such as a build, and the reply in which it goes on when that ends.
//! Also the way back for a message the agent has not read yet.

use crate::api::{MasterMessageReq, TurnMessage, fail, queue_message, spawn_thread_turn_with};
use crate::orchestrator::AppState;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use nb_core::Thread;
use nb_providers::BackgroundNews;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

/// The `kind` of the line that stands above such a reply.
pub const KIND: &str = "background_task";

/// What the agent gets when its process is gone, so that it can't go on by itself.
const GO_ON: &str = "[System: What you left running in the background has ended. Look at how it went, and go on where you left off.]";

/// Follows what agents leave running, for as long as the app runs.
pub fn watch(state: Arc<AppState>) {
    let mut news = nb_providers::background_news();
    tokio::spawn(async move {
        loop {
            let (thread_id, what) = match news.recv().await {
                Ok(news) => news,
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return,
            };
            let Ok(Some(thread)) = state.store.get_thread(&thread_id) else { continue };
            tell(&state, &thread);
            match what {
                BackgroundNews::GoesOn { ended } => {
                    tokio::spawn(go_on(state.clone(), thread, ended));
                }
                BackgroundNews::Changed => {
                    if !nb_providers::has_acp_background_work(&thread_id) {
                        crate::compaction::after_acp_background_ended(state.clone(), thread);
                    }
                }
            }
        }
    });
}

/// Open pages show what still runs.
pub(crate) fn tell(state: &AppState, thread: &Thread) {
    let event = json!({ "type": "background_changed", "tasks": nb_providers::left_running(&thread.id) });
    state.emit_ws_event(&thread.id, &thread.project_id, event);
    crate::leading::changed(state, &thread.id);
}

/// Opens the reply in which the agent goes on.
pub(crate) async fn go_on(state: Arc<AppState>, thread: Thread, ended: Vec<String>) {
    let text = match ended.as_slice() {
        [] => "The agent goes on.".to_string(),
        [one] => format!("Finished in the background: {one}"),
        more => format!("{} background tasks finished.", more.len()),
    };
    loop {
        let message = TurnMessage::Shown { task: text.clone(), text: text.clone(), details: json!({ "kind": KIND }) };
        let req = MasterMessageReq { content: GO_ON.into(), ..Default::default() };
        match spawn_thread_turn_with(state.clone(), thread.id.clone(), req, None, message).await {
            Ok(_) => return,
            // The person stopped the chat at this moment. It says so once they go on.
            Err((StatusCode::LOCKED, _)) => {
                nb_providers::end_background_work(&thread.id).await;
                let note = format!("{}{text}", crate::fleet_harness::from_agent("NB Code"));
                if !ended.is_empty() && queue_message(&state, &thread.project_id, &thread.id, &note).await.is_err() {
                    tracing::warn!("what ended in the background of {} could not be kept", thread.id);
                }
                return;
            }
            Err((StatusCode::CONFLICT, _)) => tokio::time::sleep(Duration::from_millis(300)).await,
            Err((_, Json(why))) => {
                tracing::warn!("the agent of {} could not go on: {why}", thread.id);
                return;
            }
        }
        // Another reply runs by now. It has the agent's process, so it hears what the agent says.
        if !nb_providers::has_background_work(&thread.id) {
            return;
        }
    }
}

/// Takes back a message the agent at work has not read yet, for the person to change or to drop.
pub async fn take_back_api(State(state): State<Arc<AppState>>, Path((thread_id, message_id)): Path<(String, String)>) -> Response {
    match state.take_back(&thread_id, &message_id).await {
        Ok(Some(message)) => Json(json!({ "ok": true, "content": message.content })).into_response(),
        Ok(None) => fail(StatusCode::CONFLICT, "The agent has read this message already."),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}
