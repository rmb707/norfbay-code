//! Takes a message, a yes, a no or an answer once, however often it arrives. On a bad connection the reply can get lost on
//! its way back, and then the app sends the same again.

use crate::api::fail;
use crate::orchestrator::AppState;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use nb_core::sent_once::Sent;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// Names what is sent, for as long as the app tries to send it. It stands in the address, which computers with an older
/// NB Code take from the website too. They would refuse a header they don't know.
const NAME: &str = "once=";
const TAKEN_FROM: [&str; 7] = ["/send", "/steer", "/thoughts", "/decide", "/input", "/answer", "/approve"];
/// How long a second one waits for the answer to the first.
const WAITS: Duration = Duration::from_secs(8);
pub const MOST_BYTES: usize = 64 << 20;

/// Goes inside `finish_what_was_started`, so that an answer is kept when nobody waits for it any more.
pub fn layer(app: Router<Arc<AppState>>, state: &Arc<AppState>) -> Router<Arc<AppState>> {
    // One that began before now was cut off when NB Code ended.
    let starts_ms = chrono::Utc::now().timestamp_millis();
    app.layer(axum::middleware::from_fn_with_state((state.clone(), starts_ms), once))
}

fn name_of(req: &Request) -> Option<String> {
    let path = req.uri().path();
    let name = req.uri().query()?.split('&').find_map(|part| part.strip_prefix(NAME))?;
    let is_name = (8..=64).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
    let is_meant = req.method() == Method::POST && TAKEN_FROM.iter().any(|end| path.ends_with(end));
    (is_name && is_meant).then(|| format!("{path} {name}"))
}

/// Whoever takes a message says how it went. Without that it broke off.
struct Taking {
    state: Arc<AppState>,
    name: String,
    said: bool,
}

impl Taking {
    fn done(mut self, status: StatusCode) {
        self.said = true;
        let kept = if status.is_success() {
            self.state.store.sent_once_answer(&self.name, status.as_u16())
        } else {
            self.state.store.forget_sent_once(&self.name)
        };
        if let Err(e) = kept {
            tracing::warn!("could not keep the answer to a message: {e:#}");
        }
    }
}

impl Drop for Taking {
    fn drop(&mut self) {
        if !self.said {
            let _ = self.state.store.sent_once_broke_off(&self.name);
        }
    }
}

async fn once(State((state, starts_ms)): State<(Arc<AppState>, i64)>, req: Request, next: Next) -> Response {
    let is_shown = req.method() == Method::POST && req.uri().path() == crate::show::SEND;
    let mut name = name_of(&req);
    if name.is_none() && !is_shown {
        return next.run(req).await;
    }
    // First all of it has to be here. One that breaks off on its way was never taken.
    let (parts, body) = req.into_parts();
    let Ok(body) = to_bytes(body, MOST_BYTES).await else {
        return fail(StatusCode::BAD_REQUEST, "The message did not arrive completely");
    };
    if is_shown {
        name = crate::show::name_of(&body).map(|name| format!("{} {name}", crate::show::SEND));
    }
    let Some(name) = name else {
        return next.run(Request::from_parts(parts, Body::from(body))).await;
    };
    let waits_until = tokio::time::Instant::now() + WAITS;
    loop {
        match state.store.send_once(&name) {
            Ok(Sent::New) => break,
            Ok(Sent::Answered(status)) => {
                let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
                return (status, Json(json!({ "ok": true, "again": true }))).into_response();
            }
            Ok(Sent::Begun(at)) if at < starts_ms => {
                return fail(StatusCode::CONFLICT, "NB Code stopped while it took this. Look in the thread whether it arrived");
            }
            Ok(Sent::Begun(_)) if tokio::time::Instant::now() > waits_until => {
                return fail(StatusCode::SERVICE_UNAVAILABLE, "NB Code is still taking this");
            }
            Ok(Sent::Begun(_)) => tokio::time::sleep(Duration::from_millis(100)).await,
            Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
        }
    }
    let taking = Taking { state, name, said: false };
    let answer = next.run(Request::from_parts(parts, Body::from(body))).await;
    taking.done(answer.status());
    answer
}
