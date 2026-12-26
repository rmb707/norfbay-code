//! Lets other services start an automation by calling its secret address.
//!
//! This is the one place that answers without knowing who asks, so it does as little as it can: it finds the
//! automation of the address, checks the signature, and writes down what was sent. The agent gets that as a quote.

use crate::api::fail;
use crate::automations;
use crate::code_host::quoted;
use crate::orchestrator::AppState;
use crate::pull_requests::clipped;
use anyhow::{Context, Result};
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use nb_core::automation_events::MOST_WAITING;
use nb_core::{Automation, AutomationEvent, Condition, News, Schedule};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

const LARGEST: usize = 1024 * 1024;
/// How long sending it may take. Whoever sends doesn't get to keep connections open.
const SLOWEST: Duration = Duration::from_secs(20);
const MOST_A_MINUTE: usize = 30;
/// Of what was sent, for the agent.
const SHOWN_CHARS: usize = 20_000;
const PLACE: &str = "/api/webhooks/";
/// Headers in which services put the signature of the body: HMAC-SHA256 with the secret, in hexadecimal. Only of services
/// that take a secret from their user. Others, such as Linear, sign with one of their own, which can't be checked here.
const SIGNATURES: [&str; 2] = ["x-hub-signature-256", "x-gitea-signature"];
/// GitLab sends the secret itself.
const SECRET_ITSELF: &str = "x-gitlab-token";
/// Headers that name a delivery. The same one comes again when the sender doesn't know whether it arrived.
const DELIVERIES: [&str; 6] =
    ["x-github-delivery", "x-gitea-delivery", "x-gitlab-event-uuid", "linear-delivery", "webhook-id", "idempotency-key"];
const KINDS: [&str; 5] = ["x-github-event", "x-gitea-event", "x-gitlab-event", "linear-event", "sentry-hook-resource"];

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/webhooks/{token}", post(receive)).route("/api/automations/{id}/address", get(address).post(renew))
}

/// Whether a request is for an automation's address. Those don't have to come from the owner.
pub fn is_for_automation(path: &str) -> bool {
    path.strip_prefix(PLACE).is_some_and(|token| !token.is_empty() && !token.contains('/'))
}

/// What became of the last call of each automation, so that it's clear why a service starts nothing.
static LAST: LazyLock<Mutex<HashMap<String, (DateTime<Utc>, &'static str)>>> = LazyLock::new(Default::default);

fn answer(state: &AppState, automation: &Automation, status: StatusCode, said: &'static str) -> Response {
    LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(automation.id.clone(), (Utc::now(), said));
    state.emit_ws_event("", &automation.project_id, json!({ "type": "automation_updated", "automation": automation }));
    if status.is_success() { (status, Json(json!({ "ok": true, "why": said }))).into_response() } else { fail(status, said) }
}

fn random() -> Result<String> {
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes).map_err(|_| anyhow::anyhow!("this computer has no random numbers right now"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Gives an automation its address if it doesn't have one.
fn address_of(state: &AppState, automation_id: &str) -> Result<(String, String)> {
    if let Some(known) = state.store.automation_address(automation_id)? {
        return Ok(known);
    }
    state.store.set_automation_address(automation_id, &random()?, &random()?)?;
    state.store.automation_address(automation_id)?.context("The address could not be saved.")
}

fn shown_address(state: &AppState, automation_id: &str) -> Response {
    match address_of(state, automation_id) {
        Ok((token, secret)) => {
            let here = nb_providers::shell_policy::own_port();
            let last = LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(automation_id).copied();
            let last = last.map(|(at, said)| json!({ "at": at, "said": said }));
            Json(json!({ "path": format!("{PLACE}{token}"), "port": here, "secret": secret, "last": last })).into_response()
        }
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

async fn address(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    shown_address(&state, &id)
}

/// A new address and secret. The old ones stop working at once.
async fn renew(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let made = random().and_then(|token| Ok((token, random()?)));
    match made.and_then(|(token, secret)| state.store.set_automation_address(&id, &token, &secret)) {
        Ok(()) => shown_address(&state, &id),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

/// How many seconds a sender has to wait, when it calls too often. Calls with a wrong signature are counted apart, so
/// they can't keep the right ones out.
pub(crate) fn too_often(sender: &str, refused: bool) -> Option<u64> {
    static CALLS: LazyLock<Mutex<HashMap<(String, bool), VecDeque<Instant>>>> = LazyLock::new(Default::default);
    const MINUTE: Duration = Duration::from_secs(60);
    let mut calls = CALLS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let calls = calls.entry((sender.into(), refused)).or_default();
    calls.retain(|at| at.elapsed() < MINUTE);
    if calls.len() >= MOST_A_MINUTE {
        return Some((MINUTE - calls[0].elapsed()).as_secs() + 1);
    }
    calls.push_back(Instant::now());
    None
}

fn text<'a>(headers: &'a HeaderMap, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| headers.get(*name)?.to_str().ok()).map(str::trim).filter(|value| !value.is_empty())
}

#[derive(Debug, PartialEq)]
enum Signed {
    Right,
    Wrong,
    Not,
}

fn signed(headers: &HeaderMap, body: &[u8], secret: &str) -> Signed {
    if let Some(sent) = text(headers, &[SECRET_ITSELF]) {
        return if bool::from(sent.as_bytes().ct_eq(secret.as_bytes())) { Signed::Right } else { Signed::Wrong };
    }
    let Some(sent) = text(headers, &SIGNATURES) else { return Signed::Not };
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let right = hex::decode(sent.trim_start_matches("sha256=")).is_ok_and(|sent| hmac::verify(&key, body, &sent).is_ok());
    if right { Signed::Right } else { Signed::Wrong }
}

async fn whole(body: Body, within: Duration) -> Result<Bytes, Response> {
    match tokio::time::timeout(within, to_bytes(body, LARGEST)).await {
        Ok(Ok(body)) => Ok(body),
        Ok(Err(_)) => Err(fail(StatusCode::PAYLOAD_TOO_LARGE, "This is too large, or it broke off.")),
        Err(_) => Err(fail(StatusCode::REQUEST_TIMEOUT, "This took too long to arrive.")),
    }
}

pub(crate) async fn receive(State(state): State<Arc<AppState>>, Path(token): Path<String>, headers: HeaderMap, body: Body) -> Response {
    let found = state.store.automation_at(&token).ok().flatten();
    let automation = found.as_ref().and_then(|(id, _)| state.store.get_automation(id).ok().flatten());
    let (Some((id, secret)), Some(automation)) = (found, automation) else {
        return fail(StatusCode::NOT_FOUND, "Nothing is at this address.");
    };
    let Schedule::Webhook { signed: must_be_signed, only_when } = &automation.schedule else {
        return fail(StatusCode::NOT_FOUND, "Nothing is at this address.");
    };
    let body = match whole(body, SLOWEST).await {
        Ok(body) => body,
        Err(refused) => return refused,
    };
    let signature = signed(&headers, &body, &secret);
    let wrong = signature == Signed::Wrong || (*must_be_signed && signature == Signed::Not);
    if let Some(seconds) = too_often(&id, wrong) {
        let mut refused = fail(StatusCode::TOO_MANY_REQUESTS, "Too many requests. Try again later.");
        refused.headers_mut().insert(header::RETRY_AFTER, seconds.into());
        return refused;
    }
    if wrong {
        let said = if signature == Signed::Wrong { "Its signature is wrong." } else { "It isn't signed." };
        return answer(&state, &automation, StatusCode::UNAUTHORIZED, said);
    }
    if crate::company::closed().is_some() {
        // No agent works then. The sender keeps this one and tries it again.
        let mut refused = answer(&state, &automation, StatusCode::SERVICE_UNAVAILABLE, "NB Code waits for someone to sign in.");
        refused.headers_mut().insert(header::RETRY_AFTER, 600.into());
        return refused;
    }
    let ignored = |why| answer(&state, &automation, StatusCode::OK, why);
    if !automation.enabled {
        return ignored("This automation is turned off.");
    }
    let kind = text(&headers, &KINDS);
    if kind == Some("ping") {
        return ignored("Connected.");
    }
    let sent = Request { kind, body: &body };
    if sent.unmet(only_when).is_some() {
        return ignored("A condition isn't met.");
    }
    // Without a name of its own, one that is signed is known by what it says, for as long as a sender may try again.
    // Another call can't be told apart.
    let keys = match (text(&headers, &DELIVERIES), signature) {
        (Some(delivery), _) => vec![clipped(delivery, 200)],
        (None, Signed::Right) => keys_of(&body, Utc::now()).to_vec(),
        _ => vec![nb_core::new_id("call")],
    };
    let keys: Vec<String> = keys.iter().map(|key| format!("webhook:{key}")).collect();
    if state.store.known_events(&id).is_ok_and(|known| keys.iter().any(|key| known.contains(key))) {
        return ignored("This one came before.");
    }
    let event = sent.event(keys[0].clone());
    // Said before anything is written down, so the sender can try the same one again.
    if state.store.waiting_events(&id).unwrap_or(0) >= MOST_WAITING {
        let mut refused = answer(&state, &automation, StatusCode::TOO_MANY_REQUESTS, "Too many are waiting already.");
        refused.headers_mut().insert(header::RETRY_AFTER, 600.into());
        return refused;
    }
    match state.store.hear(&id, &News { events: vec![event], known: vec![] }, None::<&()>) {
        Ok(_) => {
            automations::wake();
            answer(&state, &automation, StatusCode::ACCEPTED, "It was taken.")
        }
        Err(e) => {
            tracing::warn!("a webhook could not be saved: {e:#}");
            fail(StatusCode::INTERNAL_SERVER_ERROR, "This could not be saved. Send it again.")
        }
    }
}

/// What a signed call without a name is known by now, and what it was in the ten minutes before.
pub fn keys_of(body: &[u8], at: DateTime<Utc>) -> [String; 2] {
    let digest = hex::encode(Sha256::digest(body));
    let now = at.timestamp() / 600;
    [now, now - 1].map(|time| format!("{digest}:{time}"))
}

/// What a service sent.
pub struct Request<'a> {
    /// The kind of event it names in a header, such as `push`.
    pub kind: Option<&'a str>,
    pub body: &'a [u8],
}

impl Request<'_> {
    fn field(&self, body: &Value, path: &str) -> Option<String> {
        let path = path.trim();
        if path == "event" && self.kind.is_some() {
            return self.kind.map(String::from);
        }
        let found = path.split('.').try_fold(body, |value, part| match value {
            Value::Array(all) => all.get(part.parse::<usize>().ok()?),
            value => value.get(part),
        })?;
        Some(found.as_str().map_or_else(|| found.to_string(), String::from))
    }

    /// The first condition that isn't met, and what was there instead.
    pub fn unmet<'c>(&self, conditions: &'c [Condition]) -> Option<(&'c Condition, Option<String>)> {
        let body: Value = serde_json::from_slice(self.body).unwrap_or_default();
        conditions.iter().find_map(|condition| {
            let found = self.field(&body, &condition.field);
            let met = found.as_ref().is_some_and(|found| found.trim().eq_ignore_ascii_case(condition.is.trim()));
            (!met).then_some((condition, found))
        })
    }

    pub fn event(&self, key: String) -> AutomationEvent {
        let kind = self.kind.map(|kind| clipped(&kind.replace(char::is_control, " "), 60));
        let sent = match serde_json::from_slice::<Value>(self.body) {
            Ok(json) => serde_json::to_string_pretty(&json).unwrap_or_default(),
            Err(_) => String::from_utf8_lossy(self.body).into_owned(),
        };
        AutomationEvent {
            key,
            at: Utc::now(),
            why: kind.map_or_else(|| "A request came in".into(), |kind| format!("A request came in: {kind}")),
            text: if sent.trim().is_empty() {
                "The request was empty.".into()
            } else {
                quoted("a request from outside", &clipped(&sent, SHOWN_CHARS))
            },
            pull_request: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_sender_that_never_finishes_is_cut_off() {
        let (state, _, _) = crate::orchestrator::tests::make_test_state();
        let never = || Body::from_stream(futures::stream::pending::<Result<Bytes, std::io::Error>>());
        let guess = receive(State(state), Path("guess".into()), HeaderMap::new(), never());
        let answer = tokio::time::timeout(Duration::from_secs(30), guess).await.expect("nobody listens to a guess");
        assert_eq!(answer.status(), StatusCode::NOT_FOUND);
        assert_eq!(whole(never(), Duration::from_millis(10)).await.unwrap_err().status(), StatusCode::REQUEST_TIMEOUT);
    }
}
