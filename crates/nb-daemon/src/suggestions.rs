//! A likely next message, shown in the empty message box. Off until someone turns it on, and then one small
//! request for each reply that somebody looks at.

use crate::api::fail;
use crate::compaction::ask_once;
use crate::orchestrator::AppState;
use anyhow::{Context, Result};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use nb_core::goals::GoalStatus;
use nb_core::{TimelineItem, clip, load_user_settings};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::OnceCell;

/// Opening an old conversation is no reason to spend anything.
const FRESH_FOR: chrono::TimeDelta = chrono::TimeDelta::hours(1);
const TIMEOUT: Duration = Duration::from_secs(30);
const RECENT_MESSAGES: usize = 6;
const MESSAGE_CHARS: usize = 900;
const MAX_CHARS: usize = 160;

const INSTRUCTIONS: &str = "You are shown the end of a conversation between a person and a coding agent. \
Write the message the person will most likely send next: one line, at most 12 words, in the person's own \
language and tone, about a concrete next step. Answer with that message only. When nothing in particular \
comes next, answer NONE.";

/// What was suggested after the newest reply of each thread. A cell that is still being filled is waited for.
type Suggested = HashMap<String, (String, Arc<OnceCell<Option<String>>>)>;
static SUGGESTED: LazyLock<Mutex<Suggested>> = LazyLock::new(Default::default);

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/threads/{thread_id}/predict-reply", post(suggest_api))
}

async fn suggest_api(State(state): State<Arc<AppState>>, Path(thread_id): Path<String>) -> Response {
    if load_user_settings().harness.suggest_replies != Some(true) {
        return Json(json!({ "text": null })).into_response();
    }
    match suggest(&state, &thread_id).await {
        Ok(text) => Json(json!({ "text": text })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("The conversation could not be read: {e:#}")),
    }
}

/// A next message for this thread, or `None` when it works, waits for something, or has nothing to go on.
pub async fn suggest(state: &Arc<AppState>, thread_id: &str) -> Result<Option<String>> {
    let busy = state.is_busy(thread_id)
        || state
            .live_threads
            .read()
            .expect("live_threads lock")
            .get(thread_id)
            .is_some_and(|live| matches!(live.0.as_str(), "input" | "approval" | "error"))
        || state.store.goal(thread_id)?.is_some_and(|goal| goal.status == GoalStatus::Active);
    let Some(thread) = state.store.get_thread(thread_id)?.filter(|_| !busy) else { return Ok(None) };
    if !state.store.list_queued_thoughts_for_thread(&thread.project_id, thread_id)?.is_empty() {
        return Ok(None);
    }
    let mut items = state.store.list_thread_timeline(thread_id, 20)?;
    items.retain(|item| matches!(item.role.as_str(), "user" | "assistant") && !item.content.trim().is_empty());
    let Some(reply) = items.last().filter(|item| item.role == "assistant" && chrono::Utc::now() - item.created_at < FRESH_FOR) else {
        return Ok(None);
    };

    let cell = {
        let mut suggested = SUGGESTED.lock().expect("suggested lock");
        let entry = suggested.entry(thread_id.to_string()).or_default();
        if entry.0 != reply.id {
            *entry = (reply.id.clone(), Default::default());
        }
        entry.1.clone()
    };
    let state = state.clone();
    // On its own, so that a closed window doesn't leave a paid answer behind to ask for again.
    let asked = tokio::spawn(async move {
        let ask = async {
            match nb_core::fleet_proxy_origin() {
                Some(_) => crate::fleet_harness::ask_local_fast(INSTRUCTIONS, &question(&items)).await,
                None => ask_small_model(&state, &thread, &items).await,
            }
        };
        cell.get_or_init(|| async { ask.await.ok().and_then(|answer| read(&answer)) }).await.clone()
    });
    Ok(asked.await?)
}

fn question(items: &[TimelineItem]) -> String {
    let from = items.len().saturating_sub(RECENT_MESSAGES);
    let said = items[from..].iter().map(|item| {
        let who = if item.role == "user" { "Person" } else { "Agent" };
        format!("{who}: {}", clip(&nb_core::redact_text(&item.content), MESSAGE_CHARS))
    });
    said.collect::<Vec<_>>().join("\n\n")
}

async fn ask_small_model(state: &Arc<AppState>, thread: &nb_core::Thread, items: &[TimelineItem]) -> Result<String> {
    let (provider, model, _) = crate::titles::cheapest_model(state, thread).await.context("no model may be asked")?;
    Ok(ask_once(state, &provider, thread, &model, INSTRUCTIONS, question(items), TIMEOUT).await?.assistant_text)
}

/// The message in a model's answer.
fn read(answer: &str) -> Option<String> {
    let line = answer.rsplit("</think>").next()?.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line.trim_matches(['"', '“', '”', '`']).trim();
    let nothing = line.trim_end_matches('.').eq_ignore_ascii_case("none");
    (!line.is_empty() && !nothing && line.chars().count() <= MAX_CHARS).then(|| line.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_message_itself_is_taken() {
        assert_eq!(read("<think>They want tests.</think>\n\n\"Run the tests\"\n").as_deref(), Some("Run the tests"));
        assert_eq!(read("None."), None);
        assert_eq!(read(""), None);
        assert_eq!(read(&"word ".repeat(80)), None, "an essay is not a next message");
    }
}
