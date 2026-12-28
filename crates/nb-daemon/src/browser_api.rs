//! What the browser panel asks for beyond the pages themselves (`api/`): a closer look at something for a note, what
//! went wrong on a page, and a place for the files someone gives it.

use crate::api::fail;
use crate::orchestrator::AppState;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::TryStreamExt;
use nb_providers::browser_notes::Spot;
use nb_providers::browser_places::{Bookmark, Imported, Places};
use nb_providers::nb_browser::FastFetchRequest;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/browser/engine", get(engine_api))
        .route("/api/browser/fast-fetch", post(fast_fetch_api))
        .route("/api/browser/sessions/{id}/closer", post(closer_api))
        .route("/api/browser/sessions/{id}/problems", post(problems_api))
        .route("/api/browser/sessions/{id}/files", post(file_api))
        .route("/api/browser/sessions/{id}/icon", get(icon_api))
        .route("/api/browser/places", get(suggest_api))
        .route("/api/browser/places/icon", get(place_icon_api))
        .route("/api/browser/places/history", get(history_api).delete(forget_api))
        .route("/api/browser/places/bookmarks", get(bookmarks_api).post(keep_api).delete(unkeep_api))
        .route("/api/browser/places/import", post(import_api).layer(DefaultBodyLimit::max(LARGEST_IMPORT)))
}

/// Reports whether the lightweight NB Browser (Blood engine) is available alongside headless Chrome.
async fn engine_api(State(state): State<Arc<AppState>>) -> Response {
    Json(json!({
        "nb_browser": nb_providers::nb_browser::info(),
        "chrome_available": state.browser.executable_path().is_some(),
    }))
    .into_response()
}

/// The text of a page, read without anybody's account.
async fn fast_fetch_api(Json(asked): Json<FastFetchRequest>) -> Response {
    match nb_providers::nb_browser::fast_fetch(&asked).await {
        Ok(page) => Json(page).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// Where a chat of a project works: in its own copy of the files, or in the project's folder.
pub(crate) fn folder(state: &AppState, project_id: &str, chat: Option<&nb_core::Thread>) -> Option<String> {
    let copy = chat.and_then(|chat| chat.worktree_path.clone()).filter(|path| !path.trim().is_empty());
    copy.or_else(|| Some(state.store.get_project(project_id).ok()??.workspace_root))
}

/// The project and chat whose panel shows the page.
#[derive(Deserialize)]
struct Beside {
    project_id: String,
    thread_id: Option<String>,
}

impl Beside {
    fn folder(&self, state: &AppState) -> Option<String> {
        let chat = self.thread_id.as_deref().and_then(|id| state.store.get_thread(id).ok().flatten());
        folder(state, &self.project_id, chat.as_ref())
    }
}

#[derive(Deserialize)]
struct IconReq {
    /// The address that the list of the pages names for it, or that of a page someone was on or keeps.
    of: String,
}

fn icon((kind, picture): (String, Vec<u8>)) -> Response {
    // A website drew it, so nothing in it may run or load anything.
    let headers = [
        (header::CONTENT_TYPE, kind.as_str()),
        (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'; sandbox"),
        (header::CACHE_CONTROL, "private, max-age=86400"),
    ];
    (headers, picture).into_response()
}

/// The picture for a page's tab.
async fn icon_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Query(req): Query<IconReq>) -> Response {
    match state.browser.icon(&id, &req.of).await {
        Ok(picture) => icon(picture),
        Err(e) => fail(StatusCode::NOT_FOUND, format!("{e:#}")),
    }
}

/// Does something with the history or the bookmarks, away from what must not wait for a disk.
async fn places(state: Arc<AppState>, does: impl FnOnce(&Places) -> anyhow::Result<serde_json::Value> + Send + 'static) -> Response {
    match tokio::task::spawn_blocking(move || does(&state.browser.places)).await {
        Ok(Ok(answer)) => Json(answer).into_response(),
        Ok(Err(e)) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct FindReq {
    account: String,
    #[serde(default)]
    find: String,
    before: Option<i64>,
}

async fn suggest_api(State(state): State<Arc<AppState>>, Query(req): Query<FindReq>) -> Response {
    places(state, move |places| Ok(json!({ "places": places.suggest(&req.account, &req.find, 8)? }))).await
}

async fn history_api(State(state): State<Arc<AppState>>, Query(req): Query<FindReq>) -> Response {
    places(state, move |places| Ok(json!({ "places": places.history(&req.account, &req.find, req.before)? }))).await
}

#[derive(Deserialize)]
struct ForgetReq {
    account: String,
    url: Option<String>,
}

async fn forget_api(State(state): State<Arc<AppState>>, Query(req): Query<ForgetReq>) -> Response {
    places(state, move |places| places.forget(&req.account, req.url.as_deref()).map(|()| json!({ "ok": true }))).await
}

async fn bookmarks_api(State(state): State<Arc<AppState>>) -> Response {
    places(state, |places| Ok(json!({ "bookmarks": places.bookmarks()? }))).await
}

async fn keep_api(State(state): State<Arc<AppState>>, Json(bookmark): Json<Bookmark>) -> Response {
    places(state, move |places| Ok(json!({ "new": places.keep(&[bookmark])? }))).await
}

async fn unkeep_api(State(state): State<Arc<AppState>>, Query(req): Query<IconReq>) -> Response {
    places(state, move |places| places.unkeep(&req.of).map(|()| json!({ "ok": true }))).await
}

async fn place_icon_api(State(state): State<Arc<AppState>>, Query(req): Query<IconReq>) -> Response {
    match state.browser.places.icon_of(&req.of) {
        Ok(Some(picture)) => icon(picture),
        Ok(None) => fail(StatusCode::NOT_FOUND, "This site has no icon here"),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// Thousands of bookmarks with their icons.
const LARGEST_IMPORT: usize = 64 << 20;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ImportReq {
    /// A profile of the Chrome on this computer, by its folder.
    Chrome { folder: String, account: String },
    /// What was in a file that any browser saves its bookmarks to.
    Bookmarks(Vec<Bookmark>),
}

async fn import_api(State(state): State<Arc<AppState>>, Json(req): Json<ImportReq>) -> Response {
    places(state, move |places| {
        let came = match req {
            ImportReq::Chrome { folder, account } => {
                let known = nb_core::discover_system_chrome_profiles().into_iter().any(|profile| profile.directory == folder);
                anyhow::ensure!(known, "Chrome has no such profile");
                places.import(&nb_core::system_chrome_folder().join(folder), &account)?
            }
            ImportReq::Bookmarks(bookmarks) => Imported { bookmarks: places.keep(&bookmarks)?, pages: 0 },
        };
        Ok(json!(came))
    })
    .await
}

#[derive(Deserialize)]
struct CloserReq {
    #[serde(flatten)]
    beside: Beside,
    spot: Spot,
}

/// A picture of what someone pointed at, and the file and line it comes from.
async fn closer_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<CloserReq>) -> Response {
    let folder = req.beside.folder(&state);
    match state.browser.look_closer(&id, &req.spot, folder.as_deref().map(std::path::Path::new)).await {
        Ok(closer) => Json(closer).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// The errors of a page, with the lines of the project they come from.
async fn problems_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(beside): Json<Beside>) -> Response {
    let folder = beside.folder(&state);
    match state.browser.problems(&id, folder.as_deref().map(std::path::Path::new)).await {
        Ok(problems) => Json(json!({ "problems": problems })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct FileName {
    name: String,
}

/// Takes a file from the device of someone whose page asked for one, however large it is.
async fn file_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(FileName { name }): Query<FileName>,
    file: Body,
) -> Response {
    let keep = async {
        let path = state.browser.place_for(&id, &name)?;
        let mut kept = tokio::fs::File::create(&path).await?;
        let mut parts = file.into_data_stream();
        while let Some(part) = parts.try_next().await? {
            kept.write_all(&part).await?;
        }
        kept.flush().await?;
        anyhow::Ok(path)
    };
    match keep.await {
        Ok(path) => Json(json!({ "path": path })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}
