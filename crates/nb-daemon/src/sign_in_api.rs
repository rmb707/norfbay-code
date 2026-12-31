//! What NB Code's windows need for sign-ins: the saved ones, the pages that wait for their owner, and the owner's
//! answers. No answer of these routes contains a password or a key.

use crate::access::ByAgent;
use crate::api::{PageRequest, fail};
use crate::orchestrator::{AppState, send_lane_message};
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use nb_core::fingerprint;
use nb_core::sign_ins::{self, Secret};
use nb_providers::{BrowserObservation, BrowserSignInReq};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/sign-ins", get(list_api).post(save_api))
        .route("/api/sign-ins/autofill", post(connect_autofill_api))
        .route("/api/sign-ins/keychain/accounts", post(keychain_accounts_api))
        .route("/api/sign-ins/keychain/connect", post(connect_keychain_api))
        .route("/api/sign-ins/import", post(import_api).layer(DefaultBodyLimit::max(20 * 1024 * 1024)))
        .route("/api/sign-ins/hands-free", post(grant_api))
        .route("/api/sign-ins/older", get(older_api).post(move_older_api).delete(delete_older_api))
        .route("/api/sign-ins/{id}", delete(remove_api).patch(update_api))
        .route("/api/browser/asks/{id}", post(answer_api))
        .route("/api/browser/sessions/{id}/window-done", post(window_done_api))
        .route("/api/browser/profiles/{id}/window", post(window_api))
        .route_layer(middleware::from_fn(people_only))
        .route("/api/browser/sessions/{id}/sign-in", post(sign_in_api))
}

/// An agent can ask to be signed in. It can't agree for its owner, or change what is saved.
pub(crate) async fn people_only(ByAgent(by_agent): ByAgent, request: Request, next: Next) -> Response {
    if by_agent {
        return fail(StatusCode::FORBIDDEN, "only a person can do this, in their own window");
    }
    next.run(request).await
}

/// Tells NB Code's windows when a page starts or stops needing its owner, and whoever is away what an agent waits for.
pub fn spawn(state: Arc<AppState>) {
    let mut changes = state.browser.sign_ins();
    tokio::spawn(async move {
        // The questions that a chat was told about.
        let mut told: Vec<(String, String)> = Vec::new();
        while changes.changed().await.is_ok() {
            state.emit_ws_event("", "", json!({ "type": "sign_ins_changed" }));
            let asks = state.browser.asks();
            told.retain(|(id, chat)| {
                let open = asks.iter().any(|ask| ask.id == *id);
                if !open {
                    state.emit_ws_event(chat, "", json!({ "type": "sign_in_answered", "id": id }));
                }
                open
            });
            for ask in asks {
                if told.iter().any(|(id, _)| *id == ask.id) {
                    continue;
                }
                if let Some(agent) = state.browser.agent_at(&ask.session_id) {
                    state.emit_ws_event(&agent.chat, "", json!({ "type": "sign_in_asked", "ask": ask }));
                    told.push((ask.id, agent.chat));
                }
            }
        }
    });
}

/// What came of it, or why not.
fn reply(done: anyhow::Result<Value>) -> Response {
    match done {
        Ok(value) => Json(value).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// Saving can start a program that keeps the secret, so it doesn't run where requests are answered.
async fn blocking(work: impl FnOnce() -> anyhow::Result<Value> + Send + 'static) -> Response {
    reply(tokio::task::spawn_blocking(work).await.unwrap_or_else(|e| Err(e.into())))
}

async fn list_api() -> Response {
    blocking(|| {
        let (by_fingerprint, can_save) = (fingerprint::is_available(), sign_ins::can_keep());
        let (available, reconnect) = sign_ins::inventory()?;
        Ok(json!({ "sign_ins": available, "reconnect": reconnect, "by_fingerprint": by_fingerprint, "can_save": can_save, "keeper": fingerprint::keeper(), "site_keychain": cfg!(target_os = "macos") && can_save }))
    })
    .await
}

/// A single website login selected by the owner.
#[derive(Deserialize)]
struct SiteAccount {
    site: String,
    account: String,
}

#[derive(Deserialize)]
struct KeychainSite {
    site: String,
}

async fn keychain_accounts_api(Json(req): Json<KeychainSite>) -> Response {
    blocking(move || {
        let site = sign_ins::keychain_site(&req.site)?;
        let accounts = sign_ins::keychain_accounts(&site)?;
        Ok(json!({ "site": site, "accounts": accounts }))
    })
    .await
}

#[derive(Deserialize)]
struct AutoFillReq {
    site: String,
    account: String,
    password: String,
}

async fn connect_autofill_api(Json(req): Json<AutoFillReq>) -> Response {
    reply(sign_ins::connect_autofill(req.site, req.account, req.password).await.map(|sign_in| json!({ "sign_in": sign_in })))
}

async fn connect_keychain_api(Json(req): Json<SiteAccount>) -> Response {
    reply(sign_ins::connect_keychain(req.site, req.account).await.map(|sign_in| json!({ "sign_in": sign_in })))
}

async fn older_api() -> Response {
    blocking(|| Ok(json!({ "older": sign_ins::older()? }))).await
}

async fn move_older_api(Json(req): Json<SiteAccount>) -> Response {
    blocking(move || Ok(json!({ "sign_in": sign_ins::move_older(&req.site, &req.account)? }))).await
}

async fn delete_older_api(Json(req): Json<SiteAccount>) -> Response {
    blocking(move || Ok(json!({ "ok": sign_ins::delete_older(&req.site, &req.account)? }))).await
}

#[derive(Deserialize)]
struct SaveReq {
    /// As people write it, with or without `https://`.
    site: String,
    account: String,
    password: String,
    /// What the authenticator app of this account is set up with.
    code_key: Option<String>,
    /// Let agents sign in on this exact site without asking each time.
    #[serde(default)]
    hands_free: bool,
}

async fn save_api(Json(req): Json<SaveReq>) -> Response {
    let address = if req.site.contains("://") { req.site.trim().into() } else { format!("https://{}", req.site.trim()) };
    let Some(site) = sign_ins::site_of(&address) else {
        return fail(StatusCode::BAD_REQUEST, "This is not the address of a site that encrypts passwords.");
    };
    let account = req.account.trim().to_string();
    let code_key = req.code_key.map(|key| key.trim().to_string()).filter(|key| !key.is_empty());
    if code_key.as_deref().is_some_and(|key| sign_ins::code_now(key).is_none()) {
        return fail(
            StatusCode::BAD_REQUEST,
            "This is not a key for an authenticator app. It is the text a site shows beside the QR code.",
        );
    }
    if account.is_empty() || req.password.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "A sign-in needs a user name and a password.");
    }
    if req.hands_free && fingerprint::is_available() {
        let reason = sign_ins::hands_free_purpose(&site, &account);
        if let Err(why) = fingerprint::confirm(reason).await {
            return fail(StatusCode::BAD_REQUEST, format!("Could not turn on hands-free sign-in: {why}"));
        }
    }
    let hands_free = req.hands_free;
    blocking(move || {
        Ok(json!({
            "sign_in": sign_ins::save_with_hands_free(&site, &account, &Secret::Password { password: req.password, code_key }, None, hands_free)?
        }))
    })
    .await
}

#[derive(Deserialize)]
struct UpdateReq {
    hands_free: bool,
}

async fn update_api(Path(id): Path<String>, Json(req): Json<UpdateReq>) -> Response {
    match sign_ins::set_hands_free(&id, req.hands_free, true).await {
        Ok(sign_in) => Json(json!({ "sign_in": sign_in })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e}")),
    }
}

#[derive(Deserialize)]
struct GrantReq {
    ids: Vec<String>,
}

/// One yes for a whole list, which the owner saw before.
async fn grant_api(Json(req): Json<GrantReq>) -> Response {
    match sign_ins::grant_hands_free(req.ids, true).await {
        Ok(granted) => Json(json!({ "sign_ins": granted })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e}")),
    }
}

/// The list of passwords that a browser or a password app exports, as it is in the file.
async fn import_api(table: String) -> Response {
    blocking(move || Ok(serde_json::to_value(sign_ins::import(&table)?)?)).await
}

async fn remove_api(Path(id): Path<String>) -> Response {
    blocking(move || Ok(json!({ "ok": sign_ins::remove(&id)? }))).await
}

#[derive(Deserialize)]
struct AnswerReq {
    yes: bool,
    #[serde(default)]
    always: bool,
}

async fn answer_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<AnswerReq>) -> Response {
    reply(state.browser.answer_with(&id, req.yes, req.always).await.map(|()| json!({ "ok": true })))
}

async fn sign_in_api(
    State(state): State<Arc<AppState>>,
    Extension(caller): Extension<crate::access::Caller>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<BrowserSignInReq>,
) -> Response {
    let page = PageRequest::new(state.clone(), id.clone(), &caller, &headers);
    let signed_in = state.browser.sign_in(&id, req, &page.actor).await;
    if page.actor.agent.is_none()
        && let Ok(observation) = &signed_in
    {
        tell_helper(&state, observation, state.browser.lane_of(&id).await).await;
    }
    reply(signed_in.map(|observation| json!({ "observation": observation })))
}

/// The helper that opened a page may have stopped for the sign-in.
async fn tell_helper(state: &Arc<AppState>, page: &BrowserObservation, lane_id: Option<String>) {
    let Some(lane_id) = lane_id.filter(|_| page.auth_gate.is_none()) else { return };
    let Ok(Some(lane)) = state.store.get_lane(&lane_id) else { return };
    let message = format!(
        "You are signed in now: the person did it. Browser session `{}` shows {}. Go on with your task.",
        page.session_id, page.url
    );
    if let Err(e) = send_lane_message(state.clone(), &lane.project_id, &lane_id, message, None, None, None).await {
        tracing::warn!("a helper was not told that its page is signed in: {e:#}");
    }
}

#[derive(Deserialize)]
struct WindowReq {
    url: Option<String>,
}

async fn window_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<WindowReq>) -> Response {
    reply(state.browser.open_window(Some(id), req.url).await.map(|page| json!({ "session_id": page.session_id, "mode": page.mode })))
}

async fn window_done_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let waited = state.browser.finish_window(&id).await;
    for (page, lane) in waited.as_deref().unwrap_or_default() {
        tell_helper(&state, page, lane.clone()).await;
    }
    reply(waited.map(|_| json!({ "ok": true })))
}
