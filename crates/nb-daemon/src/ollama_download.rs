//! Downloads a model for the Ollama on this computer, when the person has seen its size and pressed the button.

use crate::api::fail;
use crate::local_servers::{Memory, client, root_here};
use crate::orchestrator::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router, middleware};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::task::AbortHandle;

const LIBRARY: &str = "https://registry.ollama.ai";
const PATIENCE: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Now {
    Downloading,
    Done,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
struct Download {
    model: String,
    now: Now,
    done: u64,
    size: u64,
    error: Option<String>,
    #[serde(skip)]
    root: String,
    #[serde(skip)]
    number: u64,
}

#[derive(Default)]
struct Kept {
    /// The sizes that were shown. Only one of these models can be downloaded.
    sizes: HashMap<String, u64>,
    last: Option<Download>,
    task: Option<AbortHandle>,
}

static KEPT: LazyLock<Mutex<Kept>> = LazyLock::new(Mutex::default);

fn kept() -> MutexGuard<'static, Kept> {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/providers/{id}/ollama", get(look_api).post(start_api).delete(stop_api))
        .route("/api/providers/{id}/ollama/size", get(size_api))
        .route_layer(middleware::from_fn(crate::sign_in_api::people_only))
}

#[derive(Deserialize)]
struct Wanted {
    model: String,
}

/// The address of the Ollama that this provider is, if it runs on this computer.
async fn ollama(state: &AppState, provider_id: &str) -> Option<String> {
    let root = root_here(state.find_provider(provider_id)?.base_url.as_deref()?)?;
    is_ollama(&root).await.then_some(root)
}

async fn is_ollama(root: &str) -> bool {
    let Ok(client) = client().timeout(Duration::from_secs(2)).build() else { return false };
    let Ok(reply) = client.get(format!("{root}/api/tags")).send().await else { return false };
    reply.status().is_success() && reply.json::<Value>().await.is_ok_and(|said| said["models"].is_array())
}

fn not_here() -> Response {
    fail(StatusCode::BAD_REQUEST, "This works only for an Ollama that is running on this computer.")
}

async fn look_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let root = ollama(&state, &id).await;
    let last = kept().last.clone().filter(|last| root.as_ref() == Some(&last.root));
    Json(json!({ "is_ollama": root.is_some(), "download": last })).into_response()
}

async fn size_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Query(wanted): Query<Wanted>) -> Response {
    if ollama(&state, &id).await.is_none() {
        return not_here();
    }
    let library = std::env::var("NB_OLLAMA_LIBRARY").unwrap_or_else(|_| LIBRARY.into());
    match size_in(&library, &wanted.model).await {
        Ok((model, size)) => {
            kept().sizes.insert(model.clone(), size);
            Json(json!({ "model": model, "memory": Memory::of(Some(size), false) })).into_response()
        }
        Err(problem) => fail(StatusCode::BAD_REQUEST, problem),
    }
}

async fn start_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(wanted): Json<Wanted>) -> Response {
    match ollama(&state, &id).await {
        Some(root) => match start(root, &wanted.model) {
            Ok(download) => Json(json!({ "is_ollama": true, "download": download })).into_response(),
            Err(problem) => fail(StatusCode::CONFLICT, problem),
        },
        None => not_here(),
    }
}

async fn stop_api() -> Response {
    stop();
    Json(json!({ "ok": true })).into_response()
}

/// Writes how a download goes, unless it was stopped or another one began: its task can still be running then.
fn note(number: u64, write: impl FnOnce(&mut Download)) {
    if let Some(last) = kept().last.as_mut().filter(|last| last.number == number && last.now == Now::Downloading) {
        write(last);
    }
}

/// A name of Ollama's own library, in full, and its bytes.
async fn size_in(library: &str, typed: &str) -> Result<(String, u64), String> {
    let typed = typed.trim();
    let (name, tag) = typed.split_once(':').unwrap_or((typed, "latest"));
    let is_word = |word: &str| {
        word.starts_with(|c: char| c.is_ascii_alphanumeric())
            && word.len() <= 128
            && word.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    };
    if !is_word(name) || !is_word(tag) {
        return Err("Type a name as it is written on ollama.com/library, with its tag after a colon.".into());
    }
    if tag == "cloud" || tag.ends_with("-cloud") {
        return Err(format!("{typed} runs at Ollama, not on this computer, so there is nothing to download."));
    }
    // This one is on the internet, so a proxy may be needed.
    let client = reqwest::Client::builder().timeout(PATIENCE).build().map_err(|e| e.to_string())?;
    let asked = client
        .get(format!("{library}/v2/library/{name}/manifests/{tag}"))
        .header("accept", "application/vnd.docker.distribution.manifest.v2+json")
        .send()
        .await;
    let reply = asked.map_err(|_| "Ollama's library didn't answer. Check the internet connection and try again.".to_string())?;
    if reply.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(format!("Ollama's library has no {name}:{tag}."));
    }
    let unknown = || format!("Ollama's library didn't say how large {name}:{tag} is, so it can't be downloaded from here.");
    if !reply.status().is_success() {
        return Err(unknown());
    }
    let said: Value = reply.json().await.map_err(|_| unknown())?;
    Ok((format!("{name}:{tag}"), size_of_manifest(&said).ok_or_else(unknown)?))
}

fn size_of_manifest(said: &Value) -> Option<u64> {
    let layers = said["layers"].as_array().filter(|layers| !layers.is_empty())?;
    // One part without a size, and the sum would be too small.
    let sizes = layers.iter().chain([&said["config"]]).map(|part| part["size"].as_u64());
    sizes.sum::<Option<u64>>().filter(|size| *size > 0)
}

fn start(root: String, model: &str) -> Result<Download, String> {
    let mut kept = kept();
    if let Some(last) = kept.last.as_ref().filter(|last| last.now == Now::Downloading) {
        return Err(format!("{} is still downloading. Wait for it, or stop it first.", last.model));
    }
    let size = *kept.sizes.get(model).ok_or("Look up its size first.")?;
    let number = kept.last.as_ref().map_or(0, |last| last.number + 1);
    let download = Download { model: model.into(), now: Now::Downloading, done: 0, size, error: None, root: root.clone(), number };
    kept.last = Some(download.clone());
    let model = model.to_string();
    // It can't write its end before this function lets go of the lock.
    let task = tokio::spawn(async move {
        let ended = pull(&root, &model, |done| note(number, |last| last.done = done.min(last.size))).await;
        if ended.is_ok() {
            crate::provider_models::forget();
        }
        note(number, |last| {
            last.now = if ended.is_ok() { Now::Done } else { Now::Failed };
            last.error = ended.err();
        });
    });
    kept.task = Some(task.abort_handle());
    Ok(download)
}

/// Ollama stops a download when nobody listens to it any more, and keeps what it has for the next time.
fn stop() {
    let mut kept = kept();
    if let Some(task) = kept.task.take() {
        task.abort();
    }
    if let Some(last) = kept.last.as_mut().filter(|last| last.now == Now::Downloading) {
        last.now = Now::Stopped;
    }
}

async fn pull(root: &str, model: &str, mut tell: impl FnMut(u64)) -> Result<(), String> {
    let gone = |_| "Ollama stopped answering. Downloading again goes on from where it was.".to_string();
    let client = client().connect_timeout(PATIENCE).build().map_err(|e| e.to_string())?;
    let reply = client.post(format!("{root}/api/pull")).json(&json!({ "model": model })).send().await.map_err(gone)?;
    let is_refused = !reply.status().is_success();
    let (mut stream, mut rest) = (reply.bytes_stream(), Vec::new());
    let mut parts: HashMap<String, u64> = HashMap::new();
    while let Some(piece) = stream.next().await {
        rest.extend_from_slice(&piece.map_err(gone)?);
        while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = rest.drain(..=end).collect();
            let said: Value = serde_json::from_slice(&line).unwrap_or_default();
            if let Some(ended) = ended(&said) {
                return ended;
            }
            if let (Some(part), Some(done)) = (said["digest"].as_str(), said["completed"].as_u64()) {
                parts.insert(part.into(), done);
                tell(parts.values().sum());
            }
        }
    }
    // The last line may have no end.
    match ended(&serde_json::from_slice(&rest).unwrap_or_default()) {
        Some(ended) => ended,
        None if is_refused => Err("Ollama refused the download.".into()),
        None => Err("The download ended before it was complete. Downloading again goes on from where it was.".into()),
    }
}

fn ended(said: &Value) -> Option<Result<(), String>> {
    if let Some(problem) = said["error"].as_str() {
        return Some(Err(format!("Ollama says: {}", problem.chars().take(300).collect::<String>())));
    }
    (said["status"] == "success").then_some(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_servers::stand_in;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn the_size_comes_from_the_library_or_not_at_all() {
        let library = stand_in(
            "x",
            vec![
                ("GET /v2/library/small/manifests/1b", r#"{"config":{"size":10},"layers":[{"size":900},{"size":90}]}"#.into()),
                ("GET /v2/library/small/manifests/latest", r#"{"config":{"size":10},"layers":[{"size":5}]}"#.into()),
                ("GET /v2/library/odd/manifests/latest", r#"{"config":{"size":10},"layers":[{"size":900},{}]}"#.into()),
                ("GET /v2/library/new/manifests/latest", r#"{"manifests":[]}"#.into()),
            ],
        )
        .await;
        assert_eq!(size_in(&library, " small:1b ").await, Ok(("small:1b".into(), 1000)));
        assert_eq!(size_in(&library, "small").await, Ok(("small:latest".into(), 15)));
        assert_eq!(size_in(&library, "none:1b").await.unwrap_err(), "Ollama's library has no none:1b.");
        for unclear in ["odd", "new"] {
            assert!(size_in(&library, unclear).await.unwrap_err().contains("didn't say how large"), "{unclear}");
        }
        for name in ["", "../../x", "hf.co/someone/model", "a b", "a:b:c", "a?x=1", ":1b"] {
            assert!(size_in(&library, name).await.unwrap_err().starts_with("Type a name"), "{name}");
        }
        assert!(size_in(&library, "big:120b-cloud").await.unwrap_err().contains("runs at Ollama"));
    }

    #[tokio::test]
    async fn a_download_is_done_only_when_ollama_says_so() {
        let answer = |body: &str| vec![("POST /api/pull", body.to_string())];
        let lines = r#"{"status":"pulling manifest"}
{"status":"pulling a","digest":"a","total":10,"completed":4}
{"status":"pulling b","digest":"b","total":5,"completed":5}
{"status":"pulling a","digest":"a","total":10,"completed":10}
"#;
        let mut told = Vec::new();
        let root = stand_in("x", answer(&format!("{lines}{}", r#"{"status":"success"}"#))).await;
        assert_eq!(pull(&root, "m:1b", |done| told.push(done)).await, Ok(()));
        assert_eq!(told, [4, 9, 15]);
        let root = stand_in("x", answer(lines)).await;
        assert!(pull(&root, "m:1b", |_| ()).await.unwrap_err().contains("before it was complete"));
        let root = stand_in("x", answer(&format!("{lines}{}", r#"{"error":"no space left on device"}"#))).await;
        assert_eq!(pull(&root, "m:1b", |_| ()).await.unwrap_err(), "Ollama says: no space left on device");
        let root = stand_in("x", vec![]).await;
        assert_eq!(pull(&root, "m:1b", |_| ()).await.unwrap_err(), "Ollama refused the download.");
    }

    #[tokio::test]
    async fn it_starts_only_with_a_known_size_and_stopping_hangs_up() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        assert_eq!(start(root.clone(), "m:1b").unwrap_err(), "Look up its size first.");
        kept().sizes.insert("m:1b".into(), 100);
        assert_eq!(start(root.clone(), "m:1b").unwrap().now, Now::Downloading);
        let (mut ollama, _) = listener.accept().await.unwrap();
        let line = "{\"digest\":\"a\",\"total\":100,\"completed\":40}\n";
        ollama.write_all(format!("HTTP/1.1 200 OK\r\n\r\n{line}").as_bytes()).await.unwrap();
        while kept().last.as_ref().unwrap().done != 40 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(start(root.clone(), "m:1b").unwrap_err().starts_with("m:1b is still downloading"));
        let first = kept().last.as_ref().unwrap().number;
        stop();
        assert_eq!(kept().last.as_ref().unwrap().now, Now::Stopped);
        // It ended just as it was stopped, and its task still writes that.
        note(first, |last| last.now = Now::Done);
        assert_eq!(kept().last.as_ref().unwrap().now, Now::Stopped);
        // The connection ends, which is what stops Ollama.
        let mut rest = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), ollama.read_to_end(&mut rest)).await.expect("still connected");
        assert_eq!(kept().last.as_ref().unwrap().now, Now::Stopped);
        // Nor does it end the next one.
        let second = start(root, "m:1b").unwrap();
        note(first, |last| last.now = Now::Failed);
        assert_eq!((second.now, kept().last.as_ref().unwrap().now), (Now::Downloading, Now::Downloading));
        stop();
    }
}
