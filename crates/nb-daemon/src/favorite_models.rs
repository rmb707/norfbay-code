//! `/api/favorite-models`: the models a person wants at hand, the same in every window and on every device.
use crate::api::fail;
use crate::orchestrator::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use nb_core::{FavoriteModel, edit_user_settings, load_user_settings, sanitize_model_id, save_user_settings};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/favorite-models", get(all).put(change))
}

fn answer(favorites: &[FavoriteModel]) -> Json<Value> {
    Json(json!({ "favorite_models": favorites }))
}

async fn all() -> Json<Value> {
    answer(&load_user_settings().favorite_models)
}

#[derive(Deserialize)]
struct Change {
    provider_id: String,
    model: String,
    favorite: bool,
}

/// Adds or removes one, so that two windows never undo each other's.
async fn change(State(state): State<Arc<AppState>>, Json(change): Json<Change>) -> Response {
    let one = FavoriteModel { provider_id: change.provider_id.trim().into(), model: sanitize_model_id(&change.model) };
    if change.favorite && (one.model.is_empty() || one.model.len() > 300) {
        return fail(StatusCode::BAD_REQUEST, "Say which model.");
    }
    // One whose provider is gone can still be removed.
    if change.favorite && state.find_provider(&one.provider_id).is_none() {
        return fail(StatusCode::NOT_FOUND, "There is no such provider.");
    }
    let mut settings = edit_user_settings();
    let at = settings
        .favorite_models
        .iter()
        .position(|saved| saved.provider_id == one.provider_id && saved.model.eq_ignore_ascii_case(&one.model));
    match (at, change.favorite) {
        (None, true) => settings.favorite_models.push(one),
        (Some(at), false) => drop(settings.favorite_models.remove(at)),
        _ => return answer(&settings.finish().favorite_models).into_response(),
    }
    if let Err(e) = save_user_settings(&settings) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    let favorites = settings.finish().favorite_models;
    state.emit_ws_event("", "", json!({ "type": "favorite_models_changed", "favorite_models": favorites }));
    answer(&favorites).into_response()
}
