//! Notices when NB Code itself fails: a panic, an end nobody asked for, and what its page and its windows report. The
//! record is in `nb_core::crashes`.
use crate::access::ByAgent;
use axum::extract::{DefaultBodyLimit, Path};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use nb_core::crashes::{Crashes, Entry, Failure, Part, Running};
use nb_core::nb_home_dir;
use serde::Deserialize;
use serde_json::{Value, json};
use std::cell::Cell;
use std::panic::PanicHookInfo;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const COMMIT: &str = env!("NB_BUILD_SHA");
/// How exactly the record can say when NB Code was cut off.
const SIGN_OF_LIFE: Duration = Duration::from_secs(60);
const SAVES: Duration = Duration::from_secs(5);
const LARGEST_REPORT: usize = 16 * 1024;
const REPORTS_A_MINUTE: u32 = 60;

static CRASHES: LazyLock<Crashes> = LazyLock::new(|| Crashes::open(&nb_home_dir()));
static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

fn warn(saved: anyhow::Result<()>) {
    if let Err(e) = saved {
        tracing::warn!("the record of crashes: {e:#}");
    }
}

/// Saves what is still waiting when the daemon ends, also when it ends with an error.
pub struct Watch;

impl Drop for Watch {
    fn drop(&mut self) {
        warn(CRASHES.save(true));
    }
}

/// Only for the daemon that has the folder. Another one would take the running one for one that was cut off.
pub fn watch() -> Watch {
    let system_start = nb_core::system_start().unwrap_or_default();
    if let Some(failure) = Running::last(&nb_home_dir()).and_then(|last| last.failure(&system_start)) {
        tracing::warn!("{}, last seen at {}", failure.text, failure.at);
        warn(CRASHES.note(failure));
    }
    let now = Utc::now();
    let running = Running {
        version: VERSION.into(),
        commit: COMMIT.into(),
        started_at: *crate::health::STARTED,
        alive_at: now,
        system_start,
        was_asked_to_end: false,
    };
    warn(running.save(&nb_home_dir()));
    *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) = Some(running);
    warn(CRASHES.read_windows(*crate::health::STARTED));

    record_panics();
    // A thread of its own, because it also has to go on when the rest is stuck.
    std::thread::spawn(|| {
        let mut signed = Instant::now();
        loop {
            std::thread::sleep(SAVES);
            warn(CRASHES.save(false));
            if signed.elapsed() >= SIGN_OF_LIFE {
                signed = Instant::now();
                update_running(|running| running.alive_at = Utc::now());
            }
        }
    });
    Watch
}

fn record_panics() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        note_panic(panic);
        before(panic);
    }));
}

fn update_running(change: impl FnOnce(&mut Running)) {
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(running) = running.as_mut() {
        change(running);
        warn(running.save(&nb_home_dir()));
    }
}

/// From here on an end is no failure, however long the rest takes and whoever loses patience.
pub fn asked_to_end() {
    update_running(|running| running.was_asked_to_end = true);
}

fn note_panic(panic: &PanicHookInfo) {
    thread_local!(static IS_NOTING: Cell<bool> = const { Cell::new(false) });
    // One while a panic is noted would wait for itself.
    if IS_NOTING.replace(true) {
        return;
    }
    let failure = Failure {
        part: Part::Engine,
        kind: "panic".into(),
        text: panic.payload_as_str().unwrap_or("something without a text").into(),
        place: panic.location().map(|at| at.to_string()).unwrap_or_default(),
        at: Utc::now(),
        version: VERSION.into(),
        commit: COMMIT.into(),
    };
    // Not through the log, which could be what panicked. The next save says what is wrong.
    let _ = CRASHES.note_panic(failure);
    IS_NOTING.set(false);
}

pub fn routes<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route("/api/crashes", get(list).post(report).layer(DefaultBodyLimit::max(LARGEST_REPORT)))
        .route("/api/crashes/{fingerprint}/fixed", post(fixed))
}

/// Everything there is, with what the app wrote since the last look.
pub fn entries() -> Vec<Entry> {
    warn(CRASHES.read_windows(*crate::health::STARTED));
    CRASHES.entries()
}

async fn list() -> Response {
    let Ok(entries) = tokio::task::spawn_blocking(entries).await else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
    let entries: Vec<Value> = entries
        .iter()
        .map(|entry| {
            let mut shown = json!(entry);
            shown["report"] = entry.report().into();
            shown
        })
        .collect();
    Json(json!({ "entries": entries, "version": VERSION })).into_response()
}

/// What the page says about an error of its own. The app writes about its windows in a file.
#[derive(Deserialize)]
struct PageError {
    kind: String,
    text: String,
    #[serde(default)]
    place: String,
    /// Of the page, which stays the old one in a window that was open during an update.
    version: String,
}

struct Limit {
    since: Instant,
    count: u32,
}

impl Limit {
    fn allows(&mut self, now: Instant) -> bool {
        if now.duration_since(self.since) >= Duration::from_secs(60) {
            *self = Self { since: now, count: 0 };
        }
        self.count += 1;
        self.count <= REPORTS_A_MINUTE
    }
}

async fn report(Json(error): Json<PageError>) -> StatusCode {
    static LIMIT: LazyLock<Mutex<Limit>> = LazyLock::new(|| Mutex::new(Limit { since: Instant::now(), count: 0 }));
    if !LIMIT.lock().unwrap_or_else(|e| e.into_inner()).allows(Instant::now()) {
        return StatusCode::TOO_MANY_REQUESTS;
    }
    let commit = if error.version == VERSION { COMMIT } else { "" };
    let failure = Failure {
        part: Part::Page,
        kind: error.kind,
        text: error.text,
        place: error.place,
        at: Utc::now(),
        version: error.version,
        commit: commit.into(),
    };
    match tokio::task::spawn_blocking(|| CRASHES.note(failure)).await {
        Ok(Ok(())) => StatusCode::NO_CONTENT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

async fn fixed(ByAgent(by_agent): ByAgent, Path(fingerprint): Path<String>) -> Response {
    let fail = |status: StatusCode, why: String| (status, Json(json!({ "error": why }))).into_response();
    if by_agent {
        return fail(StatusCode::FORBIDDEN, "Only a person can say that something is fixed, in their own window.".into());
    }
    match tokio::task::spawn_blocking(move || CRASHES.mark_fixed(&fingerprint, VERSION)).await {
        Ok(Ok(true)) => StatusCode::NO_CONTENT.into_response(),
        Ok(Ok(false)) => fail(StatusCode::NOT_FOUND, "This is no longer in the list".into()),
        Ok(Err(e)) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn a_panic_is_recorded_with_its_place_and_goes_on_as_before() {
        static WENT_ON: AtomicBool = AtomicBool::new(false);
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic| {
            WENT_ON.store(true, Ordering::Relaxed);
            before(panic);
        }));
        record_panics();
        std::thread::spawn(|| panic!("the 3rd test panic with ghp_abcdefghijklmnopqrstuvwxyz0123456789")).join().unwrap_err();
        let found = CRASHES.entries().into_iter().find(|entry| entry.text.contains("test panic")).unwrap();
        assert_eq!((found.part, found.kind.as_str(), found.version.as_str()), (Part::Engine, "panic", VERSION));
        assert!(found.place.contains("crashes.rs:") && !found.text.contains("ghp_"), "{found:?}");
        assert!(WENT_ON.load(Ordering::Relaxed));
    }

    #[test]
    fn a_page_that_fails_all_the_time_is_not_heard_all_the_time() {
        let start = Instant::now();
        let mut limit = Limit { since: start, count: 0 };
        let heard = (0..1_000).filter(|_| limit.allows(start)).count();
        assert_eq!(heard, REPORTS_A_MINUTE as usize);
        assert!(limit.allows(start + Duration::from_secs(61)));
    }
}
