//! Two pages side by side for a chat, to try a server on this computer as two visitors or in two sizes at once. Each
//! has a temporary browser profile of its own, so neither knows the cookies of the other or of anyone's own profile.
//! Only a person starts and stops them.

use crate::access::ByAgent;
use crate::api::fail;
use crate::orchestrator::AppState;
use anyhow::{Context, Result, bail};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use futures::future::join_all;
use nb_core::{create_browser_profile, delete_browser_profile, new_id};
use nb_providers::BrowserOpenOptions;
use nb_providers::browser::Actor;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

/// The open pair of each chat. Whoever asks while one starts or stops gets what becomes of it.
type Pairs = Arc<Mutex<HashMap<String, Pair>>>;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/browser/pairs/{thread_id}", get(shown_api).post(start_api).delete(stop_api))
        .layer(Extension(Pairs::default()))
}

#[derive(Clone, Serialize)]
struct Pair {
    url: String,
    sides: [Side; 2],
}

#[derive(Clone, Serialize)]
struct Side {
    session_id: String,
    #[serde(skip)]
    profile_id: String,
    width: u32,
    height: u32,
    mobile: bool,
}

#[derive(Deserialize)]
struct StartReq {
    url: String,
    sides: [Size; 2],
}

#[derive(Clone, Copy, Deserialize)]
struct Size {
    width: u32,
    height: u32,
    #[serde(default)]
    mobile: bool,
}

const FOR_A_PERSON: &str = "Only a person can start or stop pages side by side";

async fn shown_api(
    State(state): State<Arc<AppState>>,
    Extension(pairs): Extension<Pairs>,
    ByAgent(agent): ByAgent,
    Path(chat): Path<String>,
) -> Response {
    if agent {
        return fail(StatusCode::FORBIDDEN, FOR_A_PERSON);
    }
    let mut pairs = pairs.lock().await;
    clear_left(&state, &mut pairs).await;
    Json(json!({ "pair": pairs.get(&chat) })).into_response()
}

async fn start_api(
    State(state): State<Arc<AppState>>,
    Extension(pairs): Extension<Pairs>,
    ByAgent(by_agent): ByAgent,
    Path(chat): Path<String>,
    Json(req): Json<StartReq>,
) -> Response {
    if by_agent {
        return fail(StatusCode::FORBIDDEN, FOR_A_PERSON);
    }
    let Some(url) = local_address(&req.url) else {
        return fail(StatusCode::BAD_REQUEST, "Enter the address of a server on this computer, such as localhost:3000");
    };
    if !matches!(state.store.get_thread(&chat), Ok(Some(_))) {
        return fail(StatusCode::NOT_FOUND, "This chat no longer exists");
    }
    // It goes on when the window that asked goes away. Dropped halfway, it would leave browsers that nobody can stop.
    let started = tokio::spawn(async move {
        let mut pairs = pairs.lock().await;
        clear_left(&state, &mut pairs).await;
        if pairs.contains_key(&chat) {
            return fail(StatusCode::CONFLICT, "This chat already has two pages side by side");
        }
        match open(&state, url, req.sides).await {
            Ok(pair) => {
                pairs.insert(chat, pair.clone());
                Json(json!({ "pair": pair })).into_response()
            }
            Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
        }
    });
    started.await.unwrap_or_else(|_| fail(StatusCode::INTERNAL_SERVER_ERROR, "NB Code hit an internal error. Try again."))
}

async fn stop_api(
    State(state): State<Arc<AppState>>,
    Extension(pairs): Extension<Pairs>,
    ByAgent(by_agent): ByAgent,
    Path(chat): Path<String>,
) -> Response {
    if by_agent {
        return fail(StatusCode::FORBIDDEN, FOR_A_PERSON);
    }
    let mut pairs = pairs.lock().await;
    let Some(pair) = pairs.remove(&chat) else { return Json(json!({ "ok": true })).into_response() };
    let stopped = join_all(pair.sides.iter().map(|side| discard(&state, &side.profile_id))).await;
    match stopped.into_iter().collect::<Result<Vec<()>>>() {
        Ok(_) => Json(json!({ "ok": true })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

/// The address, if it is one of a server on this computer.
fn local_address(typed: &str) -> Option<String> {
    let url = reqwest::Url::parse(typed.trim()).ok()?;
    let host = url.host_str()?.trim_matches(['[', ']']);
    let is_here = host == "localhost" || host.ends_with(".localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    (matches!(url.scheme(), "http" | "https") && is_here && url.username().is_empty() && url.password().is_none()).then(|| url.to_string())
}

/// Opens both pages, or none.
async fn open(state: &AppState, url: String, sizes: [Size; 2]) -> Result<Pair> {
    let name = &new_id("")[1..=NAME_LEN];
    let mut profiles = Vec::new();
    let opened = async {
        for letter in LETTERS {
            profiles.push(create_browser_profile(&format!("Comparison {name} {letter}"), None)?.id);
        }
        // Both have to be done before one that opened can be closed because the other didn't.
        let (first, second) = tokio::join!(open_side(state, &url, &profiles[0], sizes[0]), open_side(state, &url, &profiles[1], sizes[1]));
        anyhow::Ok([first.context("The first page didn't open")?, second.context("The second page didn't open")?])
    }
    .await;
    match opened {
        Ok(sides) => Ok(Pair { url, sides }),
        Err(e) => {
            for left in join_all(profiles.iter().map(|id| discard(state, id))).await {
                if let Err(e) = left {
                    tracing::warn!("{e:#}");
                }
            }
            Err(e)
        }
    }
}

async fn open_side(state: &AppState, url: &str, profile_id: &str, Size { width, height, mobile }: Size) -> Result<Side> {
    let options = BrowserOpenOptions {
        label: Some("Side by side".into()),
        url: Some(url.into()),
        profile_id: Some(profile_id.into()),
        width: Some(width),
        height: Some(height),
        mobile,
        ..Default::default()
    };
    let page = state.browser.open_session(options, &Actor::default()).await?;
    if let Some(problem) = page.load_error {
        bail!(problem);
    }
    if local_address(&page.url).is_none() {
        bail!("{url} leads to {}, which is not on this computer", page.url);
    }
    Ok(Side { session_id: page.session_id, profile_id: profile_id.into(), width: page.viewport_w, height: page.viewport_h, mobile })
}

const LETTERS: [&str; 2] = ["a", "b"];
const NAME_LEN: usize = 12;

/// Whether a profile was made here. Nobody gives one of their own such a name.
fn is_temporary(profile_id: &str) -> bool {
    let name = profile_id.strip_prefix("prof_comparison-").and_then(|rest| rest.rsplit_once('-'));
    name.is_some_and(|(name, letter)| {
        name.len() == NAME_LEN && name.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) && LETTERS.contains(&letter)
    })
}

fn profiles_folder() -> PathBuf {
    nb_core::nb_home_dir().join("browser-profiles")
}

/// Ends the browser of a temporary profile and deletes everything it kept.
async fn discard(state: &AppState, profile_id: &str) -> Result<()> {
    state.browser.close_profile(profile_id).await;
    let folder = profiles_folder().join(profile_id);
    let mut problem = None;
    // Chrome's helpers write for a moment longer than Chrome runs, which puts files back.
    for _ in 0..20 {
        match delete_browser_profile(profile_id) {
            Ok(true) => {}
            // Its entry was gone already.
            Ok(false) => _ = std::fs::remove_dir_all(&folder),
            Err(e) => problem = Some(e),
        }
        if !folder.exists() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(problem.unwrap_or_else(|| anyhow::anyhow!("its folder is in use")).context(format!("{} was not deleted", folder.display())))
}

/// Closes the pairs of chats that were deleted, and deletes what a daemon that ended with a pair open left behind.
async fn clear_left(state: &AppState, pairs: &mut HashMap<String, Pair>) {
    pairs.retain(|chat, _| !matches!(state.store.get_thread(chat), Ok(None)));
    let in_use = |id: &String| pairs.values().flat_map(|pair| &pair.sides).any(|side| side.profile_id == *id);
    let kept = std::fs::read_dir(profiles_folder()).into_iter().flatten().flatten();
    let left: Vec<String> =
        kept.filter_map(|folder| folder.file_name().into_string().ok()).filter(|id| is_temporary(id) && !in_use(id)).collect();
    for problem in join_all(left.iter().map(|id| discard(state, id))).await.into_iter().filter_map(Result::err) {
        tracing::warn!("{problem:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[test]
    fn only_servers_on_this_computer_are_opened() {
        for here in
            ["http://localhost:3000/a?b=c", "https://app.localhost", "http://127.0.0.1:8080", "http://127.1", " http://[::1]:5173/ "]
        {
            assert!(local_address(here).is_some(), "{here}");
        }
        for elsewhere in [
            "https://example.com",
            "http://localhost@example.com",
            "http://localhost.example.com",
            "http://127.0.0.1.example.com",
            "http://10.0.0.4:3000",
            "http://169.254.169.254/",
            "file:///etc/passwd",
            "about:blank",
            "data:text/html,hi",
            "localhost:3000",
            "",
        ] {
            assert_eq!(local_address(elsewhere), None, "{elsewhere}");
        }
    }

    #[test]
    fn nobodys_own_profile_counts_as_temporary() {
        assert!(is_temporary("prof_comparison-0123456789ab-a"));
        for own in [
            "nb-default",
            "prof_work",
            "prof_comparison",
            "prof_comparison-a",
            "prof_comparison-of-shoes-a",
            "prof_comparison-0123456789ab",
            "prof_comparison-0123456789ab-2",
        ] {
            assert!(!is_temporary(own), "{own}");
        }
    }

    /// With Chrome the page doesn't load, and without it no browser starts. Both leave nothing behind, and neither does
    /// a daemon that ended with a pair open.
    #[tokio::test]
    async fn what_does_not_open_leaves_nothing_behind() {
        let (state, _, chat) = crate::orchestrator::tests::make_test_state();
        let ask = async |method: &str, chat: &str, by_agent: bool, url: &str| {
            let size = json!({ "width": 390, "height": 844, "mobile": true });
            let mut req =
                Request::builder().method(method).uri(format!("/api/browser/pairs/{chat}")).header("content-type", "application/json");
            if by_agent {
                req = req.header(crate::nb_mcp::ASKER_HEADER, chat);
            }
            let req = req.body(Body::from(json!({ "url": url, "sides": [size, size] }).to_string())).unwrap();
            routes().with_state(state.clone()).oneshot(req).await.unwrap().status()
        };
        let temporary = || -> Vec<String> {
            let made = std::fs::read_dir(profiles_folder())
                .into_iter()
                .flatten()
                .flatten()
                .map(|folder| folder.file_name().into_string().unwrap());
            let listed = nb_core::discover_browser_profiles().0.into_iter().map(|profile| profile.id);
            made.chain(listed).filter(|id| is_temporary(id)).collect()
        };
        // A port that was just free, so nothing answers there.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let nothing_there = &format!("http://127.0.0.1:{port}/");

        assert_eq!(ask("POST", &chat.id, true, nothing_there).await, StatusCode::FORBIDDEN);
        assert_eq!(ask("DELETE", &chat.id, true, "").await, StatusCode::FORBIDDEN);
        assert_eq!(ask("POST", &chat.id, false, "https://example.com").await, StatusCode::BAD_REQUEST);
        assert_eq!(ask("POST", "thr_gone", false, nothing_there).await, StatusCode::NOT_FOUND);
        assert_eq!(temporary(), Vec::<String>::new());

        let own = create_browser_profile("Comparison of shoes a", None).unwrap().id;
        create_browser_profile("Comparison 0123456789ab a", None).unwrap();
        assert_eq!(temporary().len(), 2, "its folder and its entry");
        assert_eq!(ask("GET", &chat.id, false, "").await, StatusCode::OK);
        assert_eq!(temporary(), Vec::<String>::new(), "left by an earlier daemon");

        assert_eq!(ask("POST", &chat.id, false, nothing_there).await, StatusCode::BAD_REQUEST);
        assert_eq!(temporary(), Vec::<String>::new());
        assert_eq!(state.browser.list_sessions().await.len(), 0);
        assert!(delete_browser_profile(&own).unwrap(), "someone's own profile stays");
    }
}
