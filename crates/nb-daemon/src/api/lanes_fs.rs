#[allow(unused_imports)]
use super::*;

/// The folder a thread works in. Its own copy of the project comes back when it was put away meanwhile.
pub(crate) async fn folder_to_work_in(state: &Arc<AppState>, project: &Project, thread: &mut nb_core::Thread) -> anyhow::Result<String> {
    if project.id == nb_core::organize::NO_PROJECT {
        return crate::no_project::folder_of(state, thread);
    }
    let is_elsewhere = Environment::of(thread).is_elsewhere();
    if is_elsewhere && thread.worktree_path.is_none() {
        let made = crate::environments::new_copy(state, project, thread).await;
        made.context("This chat needs a new copy of the project to go on where it works, and that could not be made")?;
    }
    let Some(path) = thread.worktree_path.clone().filter(|path| !path.trim().is_empty()) else {
        if state.store.is_from_outside(&thread.id) {
            anyhow::bail!(
                "Somebody else asked for this work, so it stays out of your own folder, and its separate copy is gone. Choose “Separate copy” under + to give it a new one."
            );
        }
        return Ok(project.workspace_root.clone());
    };
    let (root, folder) = (std::path::Path::new(&project.workspace_root), std::path::Path::new(&path));
    let gone = !nb_core::inside::exists(folder);
    // Never fall back to the project folder: the thread was kept out of it on purpose.
    crate::thread_worktrees::restore_worktree(root, folder, thread.branch.as_deref().unwrap_or("")).await.map_err(|e| {
        let next = if is_elsewhere { "go on in a new one" } else { "work in the project folder" };
        anyhow::anyhow!("The worktree folder of this thread is gone and could not be brought back. Discard the worktree to {next}. ({e:#})")
    })?;
    if gone {
        crate::copy_setup::prepare(state, thread).await;
    }
    Ok(path)
}

/// The conversation this provider already has for the thread, if it has one. Another provider's is no use to it.
pub(crate) fn resumable_session(thread: &nb_core::Thread, provider: &nb_core::ProviderInstanceConfig) -> Option<String> {
    let owner = thread.provider_session_driver.as_deref();
    thread
        .provider_session_id
        .clone()
        .filter(|id| !id.trim().is_empty())
        .filter(|_| owner.is_none_or(|driver| driver.eq_ignore_ascii_case(&provider_driver_tag(provider))))
}

pub(crate) fn provider_driver_tag(provider: &ProviderInstanceConfig) -> String {
    let tag = match provider.driver {
        // Every added agent has conversations of its own.
        nb_core::ProviderDriverKind::AcpAgent => &provider.id,
        nb_core::ProviderDriverKind::AntigravityAcp => "antigravity",
        nb_core::ProviderDriverKind::ClaudeCli => "claudeAgent",
        nb_core::ProviderDriverKind::CodexCli => "codex",
        nb_core::ProviderDriverKind::CursorCli => "cursor",
        nb_core::ProviderDriverKind::MuseCli => "muse",
        nb_core::ProviderDriverKind::GrokAcp => "grok",
        nb_core::ProviderDriverKind::OpenAiCompat => "fleet",
        nb_core::ProviderDriverKind::AnthropicApi => "anthropic",
    };
    tag.to_string()
}

/// How many tokens a model reads at once: the least of what its reply, its server and the menus say.
pub(crate) async fn said_context_window(provider: &ProviderInstanceConfig, model: &str, measured: Option<i64>) -> i64 {
    let asked = match provider.driver {
        nb_core::ProviderDriverKind::OpenAiCompat => nb_providers::context_window(provider, model).await,
        _ => None,
    };
    let listed = crate::provider_models::window(provider, model).await;
    let said = asked.into_iter().chain(listed).map(|window| window as i64).chain(measured).min();
    said.unwrap_or_else(|| estimate_context_window(model))
}

pub(super) fn estimate_context_window(model: &str) -> i64 {
    if let Some(spec) = nb_core::model_spec(model) {
        return spec.context_window as i64;
    }
    let m = model.to_lowercase();
    if m.contains("gemma4") || m.contains("triage") || m.contains("audio") {
        16_384
    } else if m.starts_with("local-") || nb_core::own_models().include(&m) {
        crate::local_models::USUAL_WINDOW as i64
    } else if m.contains("bld") {
        81_920
    } else if m.contains("claude") || m.contains("fable") || m.contains("opus") || m.contains("sonnet") {
        200_000
    } else if m.contains("gemini") {
        1_000_000
    } else {
        262_144
    }
}

/// The work of a helper that a person goes on with is theirs from then on, and no longer the agent's to add.
pub(super) fn goes_on_with(state: &AppState, lane_id: &str, ByAgent(by_agent): ByAgent) -> anyhow::Result<()> {
    if by_agent { Ok(()) } else { state.store.person_called_lane(lane_id) }
}

#[derive(Deserialize)]
pub(super) struct LaneMessageReq {
    pub(super) content: String,
    pub(super) provider_id: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
}

pub(super) async fn lane_message_api(
    State(state): State<Arc<AppState>>,
    Path((project_id, lane_id)): Path<(String, String)>,
    by: ByAgent,
    asker: Asker,
    Json(req): Json<LaneMessageReq>,
) -> impl IntoResponse {
    if let Ok(Some(lane)) = state.store.get_lane(&lane_id)
        && let Err(refused) = asker.may_use(&state, &lane.project_id, lane.parent_thread_id.as_deref())
    {
        return refused.into_response();
    }
    if req.content.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "message content required" }))).into_response();
    }
    if let Err(e) = goes_on_with(&state, &lane_id, by) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    match send_lane_message(state, &project_id, &lane_id, req.content, req.provider_id, req.model, req.effort).await {
        Ok(lane) => Json(json!({ "lane": lane })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn lane_cancel_api(
    State(state): State<Arc<AppState>>,
    Path((_project_id, lane_id)): Path<(String, String)>,
) -> impl IntoResponse {
    match cancel_subagent_lane(&state, &lane_id) {
        Ok(lane) => Json(json!({ "ok": true, "lane": lane })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct LaneRetryReq {
    pub(super) escalate: Option<bool>,
}

pub(super) async fn lane_retry_api(
    State(state): State<Arc<AppState>>,
    Path((project_id, lane_id)): Path<(String, String)>,
    by: ByAgent,
    Json(req): Json<LaneRetryReq>,
) -> impl IntoResponse {
    if let Err(e) = goes_on_with(&state, &lane_id, by) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    match retry_subagent_lane(state, &project_id, &lane_id, req.escalate.unwrap_or(false)).await {
        Ok(lane) => Json(json!({ "lane": lane })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn lane_merge_api(
    State(state): State<Arc<AppState>>,
    Path((project_id, lane_id)): Path<(String, String)>,
) -> impl IntoResponse {
    match crate::orchestrator::merge_subagent_lane_worktree(&state, &project_id, &lane_id).await {
        Ok(res) => Json(res).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

/// For the agent of a chat: adds what a helper it called has changed, once the person agrees where they are asked.
pub(super) async fn merge_for_chat_api(State(state): State<Arc<AppState>>, Path((thread_id, lane_id)): Path<(String, String)>) -> Response {
    match crate::orchestrator::ask_and_merge(&state, &thread_id, &lane_id).await {
        Ok(message) => Json(json!({ "ok": true, "message": message })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("Nothing was added: {e:#}")),
    }
}

pub(super) async fn lane_discard_api(
    State(state): State<Arc<AppState>>,
    Path((project_id, lane_id)): Path<(String, String)>,
) -> impl IntoResponse {
    match crate::orchestrator::discard_subagent_lane_worktree(&state, &project_id, &lane_id).await {
        Ok(res) => Json(res).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn reindex_repowise_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let mut repowise = tokio::process::Command::new("repowise");
    repowise.arg("index").current_dir(&project.workspace_root);
    if let Err(e) = nb_core::git::guard(&mut repowise, std::path::Path::new(&project.workspace_root)).await {
        return fail(StatusCode::BAD_REQUEST, e);
    }
    if let Err(e) = of_project(&state.store, &project).apply(&mut repowise) {
        return fail(StatusCode::BAD_REQUEST, e);
    }
    let res = tokio::time::timeout(Duration::from_secs(60), repowise.kill_on_drop(true).output()).await;
    match res {
        Ok(Ok(out)) if out.status.success() => Json(json!({
            "ok": true,
            "output": String::from_utf8_lossy(&out.stdout).trim().to_string(),
        }))
        .into_response(),
        Ok(Ok(out)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": String::from_utf8_lossy(&out.stderr).trim().to_string(),
            })),
        )
            .into_response(),
        Ok(Err(e)) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": format!("repowise unavailable: {e}") }))).into_response()
        }
        Err(_) => {
            (StatusCode::GATEWAY_TIMEOUT, Json(json!({ "ok": false, "error": "repowise index timed out after 60s" }))).into_response()
        }
    }
}

pub(super) fn deserialize_bool_flag<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Visitor;
    impl serde::de::Visitor<'_> for Visitor {
        type Value = bool;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a boolean or 1/0 flag")
        }
        fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
            Ok(v)
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            match v.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => Ok(true),
                "" | "0" | "false" | "no" | "off" => Ok(false),
                other => Err(E::custom(format!("invalid boolean flag: {other}"))),
            }
        }
    }
    deserializer.deserialize_any(Visitor)
}

pub(super) fn safe_download_filename(path: &std::path::Path) -> String {
    let raw = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, '"' | '\\' | '/' | '\r' | '\n' | '\0') && !c.is_control())
        .map(|c| if c.is_ascii() { c } else { '_' })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() { "file".to_string() } else { trimmed.to_string() }
}

#[derive(Deserialize)]
pub(super) struct FsPathQuery {
    pub(super) path: String,
    #[serde(default, deserialize_with = "deserialize_bool_flag")]
    download: bool,
}

pub(crate) fn normalize_local_fs_path(raw: &str) -> PathBuf {
    normalize_path(raw, nb_core::inside::exists)
}

/// The same for a path that isn't whole. `exists` knows where it begins.
pub(crate) fn normalize_path(raw: &str, exists: impl Fn(&std::path::Path) -> bool) -> PathBuf {
    let is_far = |path: &str| nb_core::inside::is_far(std::path::Path::new(path));
    let mut s = typed_path(raw, &exists).to_string();
    if let Some(rest) = s.strip_prefix("file://") {
        s = rest.to_string();
    }
    // A file may really have `#`, `%` or `:12` in its name.
    if std::path::Path::new(&s).is_absolute() && exists(std::path::Path::new(&s)) {
        return PathBuf::from(s);
    }
    // Strip URL fragment (#L10-L20) and :line(:col) suffix
    if let Some(hash) = s.find('#') {
        s.truncate(hash);
    }
    // Decode percent-encoded spaces/chars
    let decoded = percent_decode_path(&s);
    // Whoever wrote it hides a path to another computer in there, and Windows signs in on that one just to look. As it is
    // written it names no file.
    if is_far(&decoded) && !is_far(&s) {
        return PathBuf::from(s);
    }
    s = decoded;
    while !exists(std::path::Path::new(&s))
        && let Some((file, line)) = s.rsplit_once(':')
        && !line.is_empty()
        && line.chars().all(|c| c.is_ascii_digit())
    {
        s = file.to_string();
    }
    if let Some(rest) = s.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
        && let Ok(path) = nb_core::inside::join(std::path::Path::new(&home), rest)
    {
        return path;
    }
    PathBuf::from(s)
}

pub(super) fn percent_decode_path(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h1 = (bytes[i + 1] as char).to_digit(16);
            let h2 = (bytes[i + 2] as char).to_digit(16);
            if let (Some(a), Some(b)) = (h1, h2) {
                out.push((a * 16 + b) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) fn mime_for_path(p: &std::path::Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).map(|s| s.to_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("avif") => "image/avif",
        Some("bmp") => "image/bmp",
        Some("heic") => "image/heic",
        Some("mp4") | Some("m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") | Some("opus") => "audio/ogg",
        Some("m4a") => "audio/mp4",
        Some("aac") => "audio/aac",
        Some("flac") => "audio/flac",
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some(ext) => nb_providers::tools::model_mime(ext).unwrap_or("text/plain; charset=utf-8"),
        None => "text/plain; charset=utf-8",
    }
}

pub(super) fn parse_byte_range(range_header: &str, file_len: u64) -> Option<(u64, u64)> {
    if file_len == 0 {
        return None;
    }
    let spec = range_header.trim().strip_prefix("bytes=")?;
    // Support single range (multi-range not needed for HTML5 media playback)
    let first = spec.split(',').next()?.trim();
    let (start_s, end_s) = first.split_once('-')?;
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = file_len.saturating_sub(suffix);
        return Some((start, file_len - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= file_len {
        return None;
    }
    let end = if end_s.is_empty() {
        // Cap open-ended video chunks to 4 MiB so WKWebView/Safari streams smoothly without buffering whole clips in RAM
        start.saturating_add(4 * 1024 * 1024 - 1).min(file_len - 1)
    } else {
        let parsed: u64 = end_s.parse().ok()?;
        if parsed < start {
            return None;
        }
        parsed.min(file_len - 1)
    };
    Some((start, end))
}

pub(crate) const KEPT_FROM_AGENTS: &str = "This is where keys and passwords are kept. Agents can't open it.";

/// Agents' own tools don't open the places where keys are kept, so their browser doesn't show them either.
pub(crate) fn keep_keys(by_agent: Option<axum::Extension<AgentBrowser>>, path: &std::path::Path) -> Result<(), Response> {
    let real = nb_core::inside::real(path).unwrap_or_else(|_| path.to_path_buf());
    if by_agent.is_none() || !nb_providers::shell_policy::is_secret_store(&real.to_string_lossy()) {
        return Ok(());
    }
    Err(fail(StatusCode::FORBIDDEN, KEPT_FROM_AGENTS))
}

pub(super) async fn fs_raw_api(
    headers: axum::http::HeaderMap,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    Query(q): Query<FsPathQuery>,
) -> impl IntoResponse {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let p = normalize_local_fs_path(&q.path);
    let real = nb_core::inside::real(&p).unwrap_or_else(|_| p.clone());
    if let Err(refused) = keep_keys(by_agent, &real) {
        return refused.into_response();
    }
    // Just the file that was looked at, also when something else is in its place by now.
    let opened = nb_core::inside::open_real(&real).and_then(|file| Ok((file.metadata()?, file)));
    let Some((meta, file)) = opened.ok().filter(|(meta, _)| meta.is_file()) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": format!("File not found: {}", p.display()) }))).into_response();
    };
    let mut file = tokio::fs::File::from_std(file);
    let file_len = meta.len();
    let mime = mime_for_path(&p);
    // The browser's PDF viewer doesn't work in a sandbox, and keeps a PDF's scripts away from the app itself.
    let policy = if mime == "application/pdf" { "frame-ancestors 'self'" } else { crate::delivery::UNTRUSTED_PAGE_POLICY };

    if let Some(range_val) = headers.get(axum::http::header::RANGE).and_then(|v| v.to_str().ok()) {
        let Some((start, end)) = parse_byte_range(range_val, file_len) else {
            return (
                StatusCode::RANGE_NOT_SATISFIABLE,
                [
                    (axum::http::header::ACCEPT_RANGES, "bytes".to_string()),
                    (axum::http::header::CONTENT_RANGE, format!("bytes */{file_len}")),
                ],
                Vec::<u8>::new(),
            )
                .into_response();
        };
        let chunk_len = (end - start) + 1;
        let capped_len = chunk_len.min(16 * 1024 * 1024) as usize;
        let actual_end = start + (capped_len as u64) - 1;
        if let Err(e) = file.seek(std::io::SeekFrom::Start(start)).await {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
        let mut buf = vec![0u8; capped_len];
        let mut read_total = 0usize;
        while read_total < capped_len {
            match file.read(&mut buf[read_total..]).await {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(e) => {
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
                }
            }
        }
        buf.truncate(read_total);
        let mut resp = (
            StatusCode::PARTIAL_CONTENT,
            [
                (axum::http::header::CONTENT_TYPE, mime.to_string()),
                (axum::http::header::CONTENT_SECURITY_POLICY, policy.to_string()),
                (axum::http::header::ACCEPT_RANGES, "bytes".to_string()),
                (axum::http::header::CONTENT_RANGE, format!("bytes {start}-{actual_end}/{file_len}")),
                (axum::http::header::CONTENT_LENGTH, buf.len().to_string()),
                (axum::http::header::CACHE_CONTROL, "private, max-age=60".to_string()),
            ],
            buf,
        )
            .into_response();
        if q.download {
            let safe = safe_download_filename(&p);
            if let Ok(val) = axum::http::HeaderValue::from_str(&format!("attachment; filename=\"{safe}\"")) {
                resp.headers_mut().insert(axum::http::header::CONTENT_DISPOSITION, val);
            }
        }
        return resp;
    }

    let stream = futures::stream::try_unfold((file, vec![0u8; 64 * 1024]), |(mut file, mut buf)| async move {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            Ok::<_, std::io::Error>(None)
        } else {
            let chunk = axum::body::Bytes::copy_from_slice(&buf[..n]);
            Ok(Some((chunk, (file, buf))))
        }
    });
    let mut resp = (
        StatusCode::OK,
        [
            (axum::http::header::CONTENT_TYPE, mime.to_string()),
            (axum::http::header::CONTENT_SECURITY_POLICY, policy.to_string()),
            (axum::http::header::ACCEPT_RANGES, "bytes".to_string()),
            (axum::http::header::CONTENT_LENGTH, file_len.to_string()),
            (axum::http::header::CACHE_CONTROL, "private, max-age=60".to_string()),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response();
    if q.download {
        let safe = safe_download_filename(&p);
        if let Ok(val) = axum::http::HeaderValue::from_str(&format!("attachment; filename=\"{safe}\"")) {
            resp.headers_mut().insert(axum::http::header::CONTENT_DISPOSITION, val);
        }
    }
    resp
}

#[derive(Deserialize)]
pub(super) struct FsOpenReq {
    pub(super) path: String,
    pub(super) reveal: Option<bool>,
    #[serde(default)]
    pub(super) app: Option<String>,
}

pub(super) async fn fs_open_api(Json(req): Json<FsOpenReq>) -> Response {
    if let Some(url) = crate::opener::web_address(&req.path) {
        return match crate::opener::open_web(&url).await {
            Ok(()) => Json(json!({ "ok": true, "path": url.as_str(), "revealed": false })).into_response(),
            Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
        };
    }
    let p = normalize_local_fs_path(&req.path);
    if !p.exists() {
        return fail(StatusCode::NOT_FOUND, format!("Path does not exist: {}", p.display()));
    }
    const APPS: &[&str] =
        &["Finder", "Antigravity", "Antigravity IDE", "Cursor", "Visual Studio Code", "Xcode", "Terminal", "Ghostty", "Warp", "iTerm"];
    let app = req.app.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let Some(app) = app.filter(|app| !APPS.iter().any(|known| known.eq_ignore_ascii_case(app))) {
        return fail(StatusCode::BAD_REQUEST, format!("Unsupported app target: {app}"));
    }
    match crate::opener::open_path(&p, app, req.reveal.unwrap_or(false)).await {
        Ok(revealed) => Json(json!({ "ok": true, "path": p.display().to_string(), "revealed": revealed })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
pub(super) struct FsCopyReq {
    pub(super) path: String,
}

pub(super) async fn fs_copy_api(Json(req): Json<FsCopyReq>) -> Response {
    let path = normalize_local_fs_path(&req.path);
    if !path.exists() {
        return fail(StatusCode::NOT_FOUND, "The file is gone.");
    }
    match crate::opener::copy_file(&path).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
pub(super) struct FsListQuery {
    pub(super) path: String,
    /// List the files as well, and every folder.
    #[serde(default)]
    pub(super) files: bool,
}

pub(super) async fn fs_list_api(Query(q): Query<FsListQuery>) -> impl IntoResponse {
    use nb_core::inside;
    let p = PathBuf::from(expand_local_path(&q.path));
    if !inside::is_dir(&p) {
        return fail(StatusCode::BAD_REQUEST, format!("There is no folder at {}.", p.display()));
    }
    let entries = match inside::entries(&p) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return fail(StatusCode::FORBIDDEN, format!("NB Code has no permission to read {}.", p.display()));
        }
        Err(e) => return fail(StatusCode::BAD_REQUEST, format!("Could not read {}: {e}", p.display())),
    };
    let (folders, files): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .filter(|entry| entry.name != ".DS_Store" && !(q.files && entry.name == ".git"))
        .partition(|entry| entry.is_dir || !entry.is_file && inside::is_dir(&p.join(&entry.name)));
    let most = if q.files { 1000 } else { 500 };
    let listed = |entries: &[inside::Entry]| -> Vec<Value> {
        let mut names: Vec<String> = entries.iter().map(|entry| entry.name.to_string_lossy().into_owned()).collect();
        // Hidden folders last when choosing a folder: they are rarely the one, and there can be many.
        names.sort_by_cached_key(|name| (!q.files && name.starts_with('.'), name.to_lowercase()));
        names.truncate(most);
        names.iter().map(|name| json!({ "name": name, "path": p.join(name).display().to_string() })).collect()
    };
    Json(json!({
        "path": p.display().to_string(),
        "parent": p.parent().map(|up| up.display().to_string()),
        "dirs": listed(&folders),
        "more": folders.len().saturating_sub(most),
        "file_count": files.len(),
        "files": if q.files { listed(&files) } else { Vec::new() },
        "is_git": inside::exists(&p.join(".git")),
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(super) struct FsAttachmentReq {
    pub(super) filename: Option<String>,
    pub(super) mime_type: Option<String>,
    pub(super) data_base64: String,
}

/// The same photo in a format that browsers and models read, next to the attachments.
pub(super) async fn heic_as_jpeg(photo: &std::path::Path) -> Option<std::path::PathBuf> {
    let folder = nb_core::nb_home_dir().join("attachments");
    std::fs::create_dir_all(&folder).ok()?;
    let name = photo.file_stem()?.to_string_lossy();
    let (from, to) = (photo.to_path_buf(), folder.join(format!("{}-{name}.jpg", new_id("photo"))));
    let saved = tokio::task::spawn_blocking(move || nb_providers::multimodal::save_as_jpeg(&from, &to, 2576).then_some(to));
    saved.await.ok().flatten()
}

/// Where an attachment of this name goes. Nothing is there yet.
pub(crate) fn new_attachment(name: &str) -> std::io::Result<std::path::PathBuf> {
    static ATT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let dir = nb_core::nb_home_dir().join("attachments");
    std::fs::create_dir_all(&dir)?;
    let seq = ATT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(dir.join(format!("{}-{:04x}-{name}", Utc::now().timestamp_millis(), seq & 0xffff)))
}

pub(super) async fn fs_attachments_api(Json(req): Json<FsAttachmentReq>) -> impl IntoResponse {
    use base64::Engine as _;

    let raw_b64 = req.data_base64.trim();
    let (detected_mime, b64_payload) = if let Some((hdr, body)) = raw_b64.split_once(',') {
        let mime = hdr.strip_prefix("data:").and_then(|s| s.split(';').next()).map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        (mime, body.trim())
    } else {
        (None, raw_b64)
    };

    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64_payload) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Invalid base64 payload" }))).into_response();
    };
    if bytes.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Empty attachment" }))).into_response();
    }
    if bytes.len() > 25 * 1024 * 1024 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "Attachment exceeds 25 MB limit (drag directly from Finder in NB Code.app for zero-copy unlimited file size)" })),
        )
            .into_response();
    }

    let raw_name_probe = req.filename.as_deref().unwrap_or("");
    let ext_mime = std::path::Path::new(raw_name_probe)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .and_then(|e| match e.as_str() {
            "png" => Some("image/png"),
            "jpg" | "jpeg" => Some("image/jpeg"),
            "webp" => Some("image/webp"),
            "gif" => Some("image/gif"),
            "svg" => Some("image/svg+xml"),
            "heic" => Some("image/heic"),
            "pdf" => Some("application/pdf"),
            "mp4" => Some("video/mp4"),
            "mov" => Some("video/quicktime"),
            "webm" => Some("video/webm"),
            "mp3" => Some("audio/mpeg"),
            "wav" => Some("audio/wav"),
            "m4a" => Some("audio/mp4"),
            "md" => Some("text/markdown"),
            "txt" | "log" => Some("text/plain"),
            "json" => Some("application/json"),
            "csv" => Some("text/csv"),
            _ => nb_providers::tools::model_mime(&e),
        })
        .map(String::from);

    let mime = req
        .mime_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("application/octet-stream"))
        .map(String::from)
        .or(detected_mime.filter(|s| !s.eq_ignore_ascii_case("application/octet-stream")))
        .or(ext_mime)
        .unwrap_or_else(|| "application/octet-stream".to_string());
    let mime_lc = mime.to_ascii_lowercase();

    let default_ext = if mime_lc.contains("png") {
        "png"
    } else if mime_lc.contains("jpeg") || mime_lc.contains("jpg") {
        "jpg"
    } else if mime_lc.contains("webp") {
        "webp"
    } else if mime_lc.contains("gif") {
        "gif"
    } else if mime_lc.contains("svg") {
        "svg"
    } else if mime_lc.contains("pdf") {
        "pdf"
    } else if mime_lc.contains("text/plain") {
        "txt"
    } else {
        "bin"
    };

    let raw_name = req.filename.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("attachment");
    let safe_base: String = raw_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
        .collect::<String>()
        .trim_matches('.')
        .to_string();
    let clean_name = if safe_base.is_empty() {
        format!("attachment.{default_ext}")
    } else if safe_base.contains('.') {
        safe_base
    } else {
        format!("{safe_base}.{default_ext}")
    };

    let dest = match new_attachment(&clean_name) {
        Ok(dest) => dest,
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Could not create attachments dir: {e}") })))
                .into_response();
        }
    };
    if let Err(e) = tokio::fs::write(&dest, &bytes).await {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Failed to write attachment: {e}") }))).into_response();
    }

    let (mut dest, mut clean_name, mut mime) = (dest, clean_name, mime);
    if nb_providers::multimodal::is_heic(&bytes) {
        let Some(photo) = heic_as_jpeg(&dest).await else {
            let _ = std::fs::remove_file(&dest);
            return fail(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "NB Code can't open HEIC photos on this computer. Save it as a JPEG and attach that one.",
            );
        };
        let _ = std::fs::remove_file(&dest);
        dest = photo;
        clean_name = std::path::Path::new(&clean_name).with_extension("jpg").display().to_string();
        mime = "image/jpeg".into();
    }

    let abs = dest.display().to_string();
    let mut enc_abs = String::with_capacity(abs.len() + 16);
    for b in abs.as_bytes() {
        let ch = *b as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            enc_abs.push(ch);
        } else {
            use std::fmt::Write as _;
            let _ = write!(enc_abs, "%{b:02X}");
        }
    }
    let preview_url = format!("/api/fs/raw?path={enc_abs}");
    Json(json!({
        "ok": true,
        "path": abs,
        "filename": clean_name,
        "mime_type": mime,
        "size_bytes": bytes.len(),
        "is_image": mime.to_ascii_lowercase().starts_with("image/"),
        "preview_url": preview_url,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(super) struct FsAttachPathsReq {
    pub(super) paths: Vec<String>,
}

pub(super) fn percent_encode_query_path(abs: &str) -> String {
    let mut enc = String::with_capacity(abs.len() + 16);
    for b in abs.as_bytes() {
        let ch = *b as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            enc.push(ch);
        } else {
            use std::fmt::Write as _;
            let _ = write!(enc, "%{b:02X}");
        }
    }
    enc
}

/// Zero-copy attachment resolver for native macOS Finder drag-and-drop (Tauri `WindowEvent::DragDrop`):
/// accepts arbitrary-size local images, PDFs, videos, docs, or folders without base64 upload limits!
pub(super) async fn fs_attach_paths_api(Json(req): Json<FsAttachPathsReq>) -> impl IntoResponse {
    let mut out = Vec::new();
    for raw in req.paths.into_iter().take(16) {
        let mut p = normalize_local_fs_path(&raw);
        if p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("heic") || ext.eq_ignore_ascii_case("heif"))
            && let Some(photo) = heic_as_jpeg(&p).await
        {
            p = photo;
        }
        let Ok(meta) = nb_core::inside::metadata(&p) else {
            continue;
        };
        let abs = p.display().to_string();
        let filename = p.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_string();
        let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
        let mime = if meta.is_dir() {
            "inode/directory"
        } else {
            match ext.as_str() {
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "webp" => "image/webp",
                "gif" => "image/gif",
                "svg" => "image/svg+xml",
                "heic" => "image/heic",
                "bmp" => "image/bmp",
                "ico" => "image/x-icon",
                "pdf" => "application/pdf",
                "mp4" => "video/mp4",
                "mov" => "video/quicktime",
                "webm" => "video/webm",
                "mp3" => "audio/mpeg",
                "wav" => "audio/wav",
                "m4a" => "audio/mp4",
                "md" => "text/markdown",
                "txt" | "log" => "text/plain",
                "json" => "application/json",
                "csv" => "text/csv",
                _ => nb_providers::tools::model_mime(&ext).unwrap_or("application/octet-stream"),
            }
        };
        let is_image = mime.starts_with("image/");
        let is_pdf = mime == "application/pdf";
        let preview_url = format!("/api/fs/raw?path={}", percent_encode_query_path(&abs));
        out.push(json!({
            "path": abs,
            "filename": filename,
            "mime_type": mime,
            "size_bytes": meta.len(),
            "is_image": is_image,
            "is_pdf": is_pdf,
            "is_dir": meta.is_dir(),
            "preview_url": preview_url,
        }));
    }
    Json(json!({ "ok": true, "attachments": out })).into_response()
}

#[derive(Deserialize)]
pub(super) struct SkillsCatalogQuery {
    pub(super) cwd: Option<String>,
    pub(super) q: Option<String>,
}

pub(super) async fn skills_catalog_api(Query(query): Query<SkillsCatalogQuery>) -> impl IntoResponse {
    Json(fleet_skills_catalog_cached(query.cwd.as_deref(), query.q.as_deref()).await)
}

#[derive(Deserialize)]
pub(super) struct SkillsExpandReq {
    pub(super) prompt: String,
    pub(super) cwd: Option<String>,
}

pub(super) async fn skills_expand_api(Json(req): Json<SkillsExpandReq>) -> impl IntoResponse {
    match crate::fleet_harness::fleet_skills_expand(&req.prompt, req.cwd.as_deref()).await {
        Some(v) => Json(v).into_response(),
        None => Json(json!({ "ok": true, "matched": false })).into_response(),
    }
}

pub(super) async fn fleet_harness_status_api() -> impl IntoResponse {
    Json(fleet_harness::fleet_harness_status().await)
}

pub(super) async fn fleet_harness_control_plane_api() -> impl IntoResponse {
    Json(fleet_harness::fleet_control_plane().await)
}

/// Live quota controls for one frontier pool target (enable, priority, concurrency,
/// effort cap, minimum-remaining floor). fleet-harness applies and persists them.
pub(super) async fn fleet_harness_control_target_api(Json(body): Json<Value>) -> impl IntoResponse {
    let result = fleet_harness::fleet_control_target(&body).await;
    let ok = result.get("ok").and_then(Value::as_bool) == Some(true);
    (if ok { StatusCode::OK } else { StatusCode::BAD_GATEWAY }, Json(result))
}

/// Proxies the live `fleet-harness` SSE stream (`GET :4100/fleet/events`) onto the NB Code origin
/// so the UI receives `hello`, `route`, `cooldown`, `usage`, and `persistent` events with zero CORS issues.
pub(super) async fn fleet_harness_events_sse_api() -> Response {
    let Some(origin) = fleet_harness::fleet_proxy_origin() else {
        // Tells the browser not to connect again.
        return StatusCode::NO_CONTENT.into_response();
    };
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);

    tokio::spawn(async move {
        let client = reqwest::Client::builder().connect_timeout(Duration::from_secs(2)).build().unwrap_or_default();
        let Ok(resp) = client.get(format!("{origin}/fleet/events")).send().await else {
            let _ = tx.send(Ok(Event::default().event("offline").data(r#"{"type":"offline","reason":"fleet-harness unreachable"}"#))).await;
            return;
        };
        if !resp.status().is_success() {
            let _ = tx
                .send(Ok(Event::default().event("offline").data(format!(r#"{{"type":"offline","status":{}}}"#, resp.status().as_u16()))))
                .await;
            return;
        }
        use futures::StreamExt;
        let mut bytes_stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut current_event = String::new();
        while let Some(chunk_res) = bytes_stream.next().await {
            if tx.is_closed() {
                break;
            }
            let Ok(chunk) = chunk_res else {
                break;
            };
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buf.find("\n\n") {
                let frame = buf[..pos].to_string();
                buf = buf[pos + 2..].to_string();
                let mut data_lines: Vec<String> = Vec::new();
                for line in frame.lines() {
                    let line = line.trim_end_matches('\r');
                    if let Some(ev) = line.strip_prefix("event:") {
                        current_event = ev.trim().to_string();
                    } else if let Some(d) = line.strip_prefix("data:") {
                        data_lines.push(d.trim().to_string());
                    }
                }
                if !data_lines.is_empty() {
                    let mut ev = Event::default().data(data_lines.join("\n"));
                    if !current_event.is_empty() {
                        ev = ev.event(current_event.clone());
                    }
                    if tx.send(Ok(ev)).await.is_err() {
                        return;
                    }
                }
                current_event.clear();
            }
        }
    });

    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    Sse::new(stream).keep_alive(KeepAlive::default()).into_response()
}

/// Links in messages are untrusted. Resolve the original chat before showing a page and
/// return just the label, origin and dimensions; the rest belongs inside the live viewer.
pub(super) fn in_chat(state: &AppState, thread: &str, page: &str) -> bool {
    state.browser.owner_of(page).as_deref() == Some(thread) && state.store.get_thread(thread).ok().flatten().is_some()
}
