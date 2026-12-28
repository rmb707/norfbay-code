#[allow(unused_imports)]
use super::*;

#[derive(Deserialize)]
pub struct ThreadInputReq {
    pub answer: String,
    #[serde(default)]
    pub request_id: Option<String>,
    /// The answer is to what this reply asked at its end. It can arrive late, when the conversation has gone on.
    #[serde(default)]
    pub reply_id: Option<String>,
}

/// The newest message of a chat, when that is a reply of its agent.
pub fn last_reply_of(state: &AppState, thread_id: &str) -> Option<nb_core::TimelineItem> {
    let latest = state.store.list_thread_timeline(thread_id, 6).unwrap_or_default();
    latest.into_iter().rev().find(|item| ["assistant", "user"].contains(&item.role.as_str())).filter(|item| item.role == "assistant")
}

/// Whether an answer to what a reply asked at its end is still for that: nothing was said since, nothing else is asked,
/// and the person didn't stop the chat.
fn still_asks(state: &AppState, thread_id: &str, reply_id: &str) -> bool {
    !state.is_busy(thread_id)
        && !is_stopped(state, thread_id)
        && !state.pending_inputs.read().expect("pending_inputs lock").contains_key(thread_id)
        && last_reply_of(state, thread_id).is_some_and(|reply| reply.id == reply_id)
}

pub async fn submit_thread_input_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Json(req): Json<ThreadInputReq>,
) -> impl IntoResponse {
    let answer = req.answer.trim().to_string();
    if answer.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "answer cannot be empty" }))).into_response();
    }

    if req.reply_id.as_deref().is_some_and(|id| !still_asks(&state, &thread_id, id)) {
        let error = "The conversation went on before your answer arrived. Look at it and answer again.";
        return (StatusCode::CONFLICT, Json(json!({ "ok": false, "error": error }))).into_response();
    }

    // Path A: Active mid-turn `ask_user` waiting on oneshot -> deliver directly in the SAME turn!
    if let Some(resolved) = state.resolve_thread_input(&thread_id, req.request_id.as_deref(), answer.clone()) {
        person_goes_on(&state, &thread_id);
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "mode": "same_turn_input",
                "request_id": resolved.request_id,
            })),
        )
            .into_response();
    }

    // The question was answered in another window or nobody waits for it any more. A new turn would
    // answer something that is no longer asked.
    if req.request_id.is_some() {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": "This question is no longer open. It was already answered, or the agent moved on." })),
        )
            .into_response();
    }

    // Path B: the last reply ended in a question -> the answer is the next message.
    let cont_req = MasterMessageReq { content: answer, ..Default::default() };
    let _kept_first = person_goes_on(&state, &thread_id);
    match send_or_queue(&state, &thread_id, cont_req).await {
        Ok(sent) => sent_reply(&state, &thread_id, sent, "reply_turn").into_response(),
        Err((code, msg)) => (code, msg).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct ThreadAskUserReq {
    pub(super) question: String,
    #[serde(default)]
    pub(super) options: Vec<String>,
    #[serde(default)]
    pub(super) placeholder: Option<String>,
    #[serde(default)]
    pub(super) timeout_secs: Option<u64>,
}

/// Puts a question in a chat and waits for the answer, which is `None` when the question was closed without one.
pub async fn ask_in_chat(
    state: &Arc<AppState>,
    thread_id: &str,
    question: String,
    options: Vec<String>,
    placeholder: Option<String>,
    limit: Duration,
) -> (String, Result<Option<String>, tokio::time::error::Elapsed>) {
    let _turn = state.question_turn(thread_id).await;
    let (prompt, answer) = state.request_thread_input(thread_id, question, options, placeholder);
    let open = crate::orchestrator::OpenQuestion { state: state.clone(), prompt };
    let prompt = &open.prompt;
    state.set_thread_activity(thread_id, "input", "Needs your input");
    let project_id = state.store.get_thread(thread_id).ok().flatten().map(|t| t.project_id).unwrap_or_default();
    state.emit_ws_event(
        thread_id,
        &project_id,
        json!({
            "type": "user_input_required",
            "request_id": prompt.request_id,
            "question": prompt.question,
            "options": prompt.options,
            "placeholder": prompt.placeholder,
        }),
    );
    (prompt.request_id.clone(), tokio::time::timeout(limit, answer).await.map(Result::ok))
}

pub(super) async fn thread_ask_user_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Json(req): Json<ThreadAskUserReq>,
) -> impl IntoResponse {
    let question = req.question.trim().to_string();
    if question.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "question cannot be empty" }))).into_response();
    }
    if !matches!(state.store.get_thread(&thread_id), Ok(Some(_))) {
        return fail(StatusCode::NOT_FOUND, "thread not found");
    }
    let limit = Duration::from_secs(req.timeout_secs.unwrap_or(300).clamp(10, 600));
    let (request_id, answer) = ask_in_chat(&state, &thread_id, question, req.options, req.placeholder, limit).await;
    match answer {
        Ok(Some(answer)) => Json(json!({
            "ok": true,
            "status": "answered",
            "request_id": request_id,
            "answer": answer,
        }))
        .into_response(),
        Ok(None) => Json(json!({
            "ok": false,
            "status": "cancelled",
            "request_id": request_id,
        }))
        .into_response(),
        Err(_) => (
            StatusCode::REQUEST_TIMEOUT,
            Json(json!({
                "ok": false,
                "status": "timeout",
                "request_id": request_id,
                "error": "Timed out waiting for user answer",
            })),
        )
            .into_response(),
    }
}

#[derive(Deserialize, Default)]
pub(super) struct SecretsListQuery {
    pub(super) prefix: Option<String>,
}

pub(super) async fn secrets_list_api(Query(q): Query<SecretsListQuery>) -> impl IntoResponse {
    match crate::keychain_vault::list_keychain_entries(q.prefix.as_deref()).await {
        Ok(entries) => Json(json!({ "entries": entries, "store": nb_core::keychain::store_name() })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub(super) struct SecretStoreReq {
    pub(super) service: String,
    #[serde(default)]
    pub(super) account: Option<String>,
    pub(super) secret: String,
    #[serde(default)]
    pub(super) label: Option<String>,
    #[serde(default)]
    pub(super) env_var: Option<String>,
    #[serde(default)]
    pub(super) reason: Option<String>,
    #[serde(default)]
    pub(super) portal_url: Option<String>,
}

pub(super) async fn secret_store_api(State(state): State<Arc<AppState>>, Json(req): Json<SecretStoreReq>) -> impl IntoResponse {
    let account = req.account.as_deref().unwrap_or("default");
    match crate::keychain_vault::store_keychain_secret(
        &req.service,
        account,
        &req.secret,
        req.label.as_deref(),
        req.env_var.as_deref(),
        req.reason.as_deref(),
        req.portal_url.as_deref(),
    )
    .await
    {
        Ok(res) => Json(res).into_response(),
        Err(e) => {
            let msg = e.to_string();
            state.aqua_health.record_if_sec_trust_fault("keychain_store", &msg);
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": msg }))).into_response()
        }
    }
}

#[derive(Deserialize)]
pub(super) struct SecretDeleteQuery {
    pub(super) service: String,
    #[serde(default)]
    pub(super) account: Option<String>,
}

pub(super) async fn secret_delete_api(State(state): State<Arc<AppState>>, Query(q): Query<SecretDeleteQuery>) -> impl IntoResponse {
    let account = q.account.as_deref().unwrap_or("default");
    match crate::keychain_vault::delete_keychain_secret(&q.service, account).await {
        Ok(ok) => Json(json!({ "ok": ok })).into_response(),
        Err(e) => {
            let msg = e.to_string();
            state.aqua_health.record_if_sec_trust_fault("keychain_delete", &msg);
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": msg }))).into_response()
        }
    }
}

#[derive(Deserialize)]
pub(super) struct SecretVerifyReq {
    pub(super) service: String,
    #[serde(default)]
    pub(super) account: Option<String>,
}

pub(super) async fn secret_verify_api(State(state): State<Arc<AppState>>, Json(req): Json<SecretVerifyReq>) -> impl IntoResponse {
    let account = req.account.as_deref().unwrap_or("default");
    let res = crate::keychain_vault::verify_keychain_secret(&req.service, account).await;
    if !res.ok {
        state.aqua_health.record_if_sec_trust_fault("keychain_verify", &res.message);
    }
    Json(res)
}

pub(super) async fn secret_run_api(
    State(state): State<Arc<AppState>>,
    asker: Asker,
    Json(mut req): Json<crate::keychain_vault::SecretRunReq>,
) -> impl IntoResponse {
    let (folder, ports) = match crate::project_keys::prepare(&state, &mut req) {
        Ok(place) => place,
        Err(e) => return fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    };
    // A model that NB Code runs itself names its chat only here.
    let mode = asker.0.max(Asker::who_works_for(&state, req.thread_id.as_deref(), req.lane_id.as_deref()).0);
    if mode.is_active()
        && let Err(e) = crate::project_keys::ask_for_others(&state, &req).await
    {
        return fail(StatusCode::FORBIDDEN, format!("{e:#}"));
    }
    match crate::keychain_vault::run_command_with_keychain_secrets(req, SandboxPolicy::new(mode, folder).with_ports(ports)).await {
        Ok(out) => Json(out).into_response(),
        Err(e) => {
            let msg = e.to_string();
            state.aqua_health.record_if_sec_trust_fault("keychain_run", &msg);
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": msg }))).into_response()
        }
    }
}

pub(super) async fn secret_prompts_list_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(json!({ "prompts": state.keychain_hub.list_pending() }))
}

pub(super) const KEY_NEEDED: &str = "A key is needed";

/// The person entered a key that an agent asked for. The project it works in has it from now on.
pub(super) fn keep_for_project(prompt: &crate::keychain_vault::SecretPromptRequest) {
    let Some(project) = &prompt.for_project else { return };
    let fields = prompt.fields.iter().filter_map(|field| field.env_var.as_ref());
    for env_var in fields.chain(prompt.env_var.as_ref().filter(|_| prompt.fields.is_empty())) {
        if let Err(e) = crate::project_keys::link(project, env_var) {
            tracing::warn!("a new key was not given to its project: {e:#}");
        }
    }
}

/// Takes a request for a key off every screen once nobody waits for it: answered, timed out or cut off.
pub(super) struct OpenKeyRequest {
    pub(super) state: Arc<AppState>,
    pub(super) thread_id: String,
    pub(super) project_id: String,
    pub(super) prompt_id: String,
}

impl Drop for OpenKeyRequest {
    fn drop(&mut self) {
        let event = json!({ "type": "secret_prompt_resolved", "prompt_id": self.prompt_id, "status": "closed" });
        self.state.emit_ws_event(&self.thread_id, &self.project_id, event);
    }
}

pub(super) async fn secret_prompt_create_api(
    State(state): State<Arc<AppState>>,
    Json(mut req): Json<crate::keychain_vault::CreateSecretPromptReq>,
) -> impl IntoResponse {
    match crate::project_keys::project_asking(&state, req.thread_id.as_deref(), req.lane_id.as_deref()) {
        Ok(project) => req.for_project = project,
        Err(e) => return fail(StatusCode::FORBIDDEN, format!("{e:#}")),
    }
    req.project_title = req.for_project.as_deref().and_then(|id| state.store.get_project(id).ok().flatten()).map(|project| project.title);
    let tid = req.thread_id.clone().unwrap_or_default();
    let pid = req.project_id.clone().unwrap_or_default();
    let st_emit = state.clone();
    let tid_emit = tid.clone();
    let pid_emit = pid.clone();
    let mut open = None;
    let before = state.live_threads.read().expect("live_threads lock").get(&tid).cloned();
    let res = state
        .keychain_hub
        .request_secret(req, |prompt| {
            open = Some(OpenKeyRequest {
                state: state.clone(),
                thread_id: tid.clone(),
                project_id: pid.clone(),
                prompt_id: prompt.id.clone(),
            });
            if !tid_emit.is_empty() {
                st_emit.set_thread_activity(&tid_emit, "input", KEY_NEEDED);
            }
            st_emit.emit_ws_event(
                &tid_emit,
                &pid_emit,
                json!({
                    "type": "secret_prompt_requested",
                    "prompt": prompt,
                }),
            );
        })
        .await;
    drop(open);
    if state.live_threads.read().expect("live_threads lock").get(&tid).is_some_and(|(_, detail)| detail == KEY_NEEDED) {
        match before {
            Some((status, detail)) => state.set_thread_activity(&tid, &status, detail),
            None => state.clear_thread_activity(&tid),
        }
    }
    match res {
        Ok(outcome) => Json(outcome).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct SecretPromptSubmitReq {
    pub(super) values: std::collections::HashMap<String, String>,
}

pub(super) async fn secret_prompt_submit_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<SecretPromptSubmitReq>,
) -> impl IntoResponse {
    let meta = state.keychain_hub.get_pending(&id);
    match state.keychain_hub.submit_prompt(&id, req.values).await {
        Ok(outcome) => {
            let tid = meta.as_ref().and_then(|m| m.thread_id.as_deref()).unwrap_or("");
            let pid = meta.as_ref().and_then(|m| m.project_id.as_deref()).unwrap_or("");
            if let Some(prompt) = &meta {
                keep_for_project(prompt);
            }
            state.emit_ws_event(
                tid,
                pid,
                json!({
                    "type": "secret_prompt_resolved",
                    "prompt_id": id,
                    "status": outcome.status,
                }),
            );
            Json(outcome).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize, Default)]
pub(super) struct SecretPromptCancelReq {
    pub(super) reason: Option<String>,
}

pub(super) async fn secret_prompt_cancel_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Option<Json<SecretPromptCancelReq>>,
) -> impl IntoResponse {
    let reason = body.and_then(|b| b.0.reason);
    if let Some(cancelled) = state.keychain_hub.cancel_prompt(&id, reason.as_deref()) {
        state.emit_ws_event(
            cancelled.thread_id.as_deref().unwrap_or(""),
            cancelled.project_id.as_deref().unwrap_or(""),
            json!({
                "type": "secret_prompt_resolved",
                "prompt_id": id,
                "status": "cancelled",
            }),
        );
        Json(json!({ "ok": true })).into_response()
    } else {
        (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": "Secret prompt not found" }))).into_response()
    }
}

#[derive(Deserialize, Default)]
pub(super) struct AckThreadQuery {
    #[serde(default)]
    pub(super) clear_input: bool,
}

pub(super) async fn ack_thread_attention_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Query(q): Query<AckThreadQuery>,
) -> impl IntoResponse {
    state.alerts.looked_at(&thread_id);
    let status = state.live_threads.read().expect("live_threads lock").get(&thread_id).map(|(status, _)| status.clone());
    let cleared = status.is_some_and(|status| crate::organize::is_read_by_looking(&status) || (q.clear_input && status == "input"));
    if cleared {
        state.clear_thread_activity(&thread_id);
    }
    let _ = state.store.forget_wake(&thread_id);
    Json(json!({ "ok": true, "thread_id": thread_id, "cleared": cleared }))
}

pub(super) async fn project_icon_candidates_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let root = PathBuf::from(&project.workspace_root);
    let rel_probes = [
        "app-icon.png",
        "icon.png",
        "icon.svg",
        "logo.png",
        "logo.svg",
        "favicon.png",
        "favicon.svg",
        "apps/web/src-tauri/app-icon.png",
        "apps/web/src-tauri/icons/128x128.png",
        "apps/web/src-tauri/icons/128x128@2x.png",
        "apps/web/public/icon.png",
        "apps/web/public/logo.png",
        "apps/web/public/favicon.png",
        "apps/web/public/favicon.svg",
        "src-tauri/app-icon.png",
        "src-tauri/icons/128x128.png",
        "assets/icon.png",
        "assets/logo.png",
        "assets/images/icon.png",
        "assets/images/adaptive-icon.png",
        "public/icon.png",
        "public/logo.png",
        "public/favicon.png",
        "public/favicon.svg",
        "resources/icon.png",
        "build/icon.png",
        "static/favicon.png",
        "static/logo.png",
    ];
    let mut found: Vec<Value> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    if root.is_dir() {
        for rel in rel_probes {
            let p = root.join(rel);
            if p.is_file() {
                let s = p.display().to_string();
                if seen.insert(s.clone()) {
                    found.push(json!({ "label": rel, "path": s }));
                }
            }
        }
        // Also scan top-level dir for any *icon* or *logo* image files
        if let Ok(rd) = std::fs::read_dir(&root) {
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_file() {
                    continue;
                }
                let name = p.file_name().and_then(|v| v.to_str()).unwrap_or("").to_ascii_lowercase();
                let is_img = name.ends_with(".png")
                    || name.ends_with(".jpg")
                    || name.ends_with(".jpeg")
                    || name.ends_with(".webp")
                    || name.ends_with(".svg");
                if is_img && (name.contains("icon") || name.contains("logo") || name.contains("brand")) {
                    let s = p.display().to_string();
                    if seen.insert(s.clone()) {
                        found.push(json!({ "label": p.file_name().and_then(|v| v.to_str()).unwrap_or("icon"), "path": s }));
                    }
                }
                if found.len() >= 12 {
                    break;
                }
            }
        }
    }
    Json(json!({ "project_id": id, "candidates": found })).into_response()
}

pub(super) async fn set_project_icon_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<SetProjectIconReq>,
) -> impl IntoResponse {
    use base64::Engine as _;
    let Ok(Some(_project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let icons_dir = nb_core::nb_home_dir().join("project-icons");
    let _ = std::fs::create_dir_all(&icons_dir);

    let cleanup_old = |dir: &PathBuf, pid: &str, keep: Option<&PathBuf>| {
        if let Ok(rd) = std::fs::read_dir(dir) {
            let prefix = format!("{pid}-");
            for ent in rd.flatten() {
                let p = ent.path();
                if keep.is_some_and(|k| k == &p) {
                    continue;
                }
                if p.file_name().and_then(|v| v.to_str()).is_some_and(|n| n.starts_with(&prefix) || n.starts_with(&format!("{pid}."))) {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    };

    if req.clear {
        cleanup_old(&icons_dir, &id, None);
        return match state.store.set_project_icon(&id, None) {
            Ok(()) => Json(json!({ "ok": true, "project_id": id, "icon_path": Value::Null })).into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
        };
    }

    let ts = Utc::now().timestamp_millis();

    if let Some(data_url) = req.data_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let Some((header, b64)) = data_url.split_once(',') else {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid image data_url" }))).into_response();
        };
        let hdr_lc = header.to_ascii_lowercase();
        let ext: String = if hdr_lc.contains("image/png") {
            "png".into()
        } else if hdr_lc.contains("image/jpeg") || hdr_lc.contains("image/jpg") {
            "jpg".into()
        } else if hdr_lc.contains("image/webp") {
            "webp".into()
        } else if hdr_lc.contains("image/gif") {
            "gif".into()
        } else if hdr_lc.contains("image/svg+xml") {
            "svg".into()
        } else if hdr_lc.contains("image/x-icon") || hdr_lc.contains("image/vnd.microsoft.icon") {
            "ico".into()
        } else {
            req.filename
                .as_deref()
                .and_then(|f| std::path::Path::new(f).extension().and_then(|e| e.to_str()))
                .map(|e| e.to_ascii_lowercase())
                .filter(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "ico"))
                .unwrap_or_else(|| "png".into())
        };
        let bytes = match base64::engine::general_purpose::STANDARD.decode(b64.trim()) {
            Ok(b) => b,
            Err(e) => {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("base64 decode failed: {e}") }))).into_response();
            }
        };
        if bytes.is_empty() || bytes.len() > 8 * 1024 * 1024 {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "image must be between 1 byte and 8 MB" }))).into_response();
        }
        let dest = icons_dir.join(format!("{id}-{ts}.{ext}"));
        if let Err(e) = std::fs::write(&dest, &bytes) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
        cleanup_old(&icons_dir, &id, Some(&dest));
        let dest_str = dest.display().to_string();
        return match state.store.set_project_icon(&id, Some(&dest_str)) {
            Ok(()) => Json(json!({ "ok": true, "project_id": id, "icon_path": dest_str })).into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
        };
    }

    if let Some(raw_path) = req.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let expanded = if let Some(rest) = raw_path.strip_prefix("~/") {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
            PathBuf::from(home).join(rest)
        } else {
            PathBuf::from(raw_path.strip_prefix("file://").unwrap_or(raw_path))
        };
        if !expanded.is_file() {
            return (StatusCode::NOT_FOUND, Json(json!({ "error": format!("icon file not found: {}", expanded.display()) })))
                .into_response();
        }
        let ext = expanded.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "ico" | "avif" | "icns") {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "file must be a supported image (png, jpg, webp, svg, gif, ico)" })))
                .into_response();
        }
        let dest = icons_dir.join(format!("{id}-{ts}.{ext}"));
        if let Err(e) = std::fs::copy(&expanded, &dest) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
        cleanup_old(&icons_dir, &id, Some(&dest));
        let dest_str = dest.display().to_string();
        return match state.store.set_project_icon(&id, Some(&dest_str)) {
            Ok(()) => Json(json!({ "ok": true, "project_id": id, "icon_path": dest_str })).into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
        };
    }

    (StatusCode::BAD_REQUEST, Json(json!({ "error": "provide data_url, path, or clear:true" }))).into_response()
}

#[derive(Deserialize)]
pub(super) struct UpdateProjectReq {
    pub(super) default_provider: String,
    pub(super) default_model: String,
    pub(super) default_effort: String,
    pub(super) autonomy_policy: AutonomyPolicy,
    #[serde(default)]
    pub(super) sandbox_mode: Option<SandboxMode>,
}

/// Refuses to let an agent that uses NB Code's own window change how much agents may do.
pub(super) fn keep_autonomy(by_agent: Option<axum::Extension<AgentBrowser>>, unchanged: bool) -> Result<(), Response> {
    if by_agent.is_none() || unchanged {
        return Ok(());
    }
    Err(fail(StatusCode::FORBIDDEN, "Only a person can change what agents may do without asking, in their own window."))
}

/// The same for the sandbox, also for an agent that asks through its tools.
pub(super) fn keep_sandbox(ByAgent(by_agent): ByAgent, unchanged: bool) -> Result<(), Response> {
    if !by_agent || unchanged {
        return Ok(());
    }
    Err(fail(StatusCode::FORBIDDEN, "Only a person can change the sandbox, in their own window."))
}

pub(super) async fn update_project(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    by: ByAgent,
    Json(req): Json<UpdateProjectReq>,
) -> impl IntoResponse {
    let now = state.store.get_project(&id).ok().flatten();
    if let Err(refused) = keep_autonomy(by_agent, now.as_ref().map(|p| p.autonomy_policy) == Some(req.autonomy_policy)) {
        return refused.into_response();
    }
    if let Err(refused) = keep_sandbox(by, req.sandbox_mode.is_none_or(|mode| now.as_ref().map(|p| p.sandbox_mode) == Some(mode))) {
        return refused.into_response();
    }
    match state.store.update_project_routing(&id, &req.default_provider, &req.default_model, &req.default_effort, req.autonomy_policy) {
        Ok(()) => {
            if let Some(mode) = req.sandbox_mode
                && let Err(e) = state.store.set_project_sandbox_mode(&id, mode)
            {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
            }
            let _ = state.events_tx.send(Arc::new(json!({
                "project_id": id,
                "event": {
                    "type": "resync",
                    "reason": "update_project",
                    "autonomy_policy": req.autonomy_policy.as_str(),
                }
            })));
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

/// The ports of this computer that agents in the sandbox of a project may use, such as that of a database.
pub(super) async fn save_sandbox_ports_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    by: ByAgent,
    Json(ports): Json<BTreeSet<u16>>,
) -> Response {
    if let Err(refused) = keep_sandbox(by, false) {
        return refused;
    }
    let ports: Vec<u16> = ports.into_iter().collect();
    match state.store.set_project_sandbox_ports(&id, &ports) {
        Ok(()) => {
            let _ = state.events_tx.send(Arc::new(json!({ "project_id": id, "event": { "type": "resync", "reason": "sandbox_ports" } })));
            Json(json!({ "ports": ports })).into_response()
        }
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// What agents may do for a project outside its folder.
pub(super) async fn project_capabilities_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    if !matches!(state.store.get_project(&id), Ok(Some(_))) {
        return fail(StatusCode::NOT_FOUND, "project not found");
    }
    Json(Capability::ALL.map(|capability| (capability, capability.is_on(&id))).into_iter().collect::<BTreeMap<_, _>>()).into_response()
}

/// Changes those that are named.
pub(super) async fn save_project_capabilities_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    headers: axum::http::HeaderMap,
    Json(chosen): Json<BTreeMap<Capability, bool>>,
) -> Response {
    if by_agent.is_some() || headers.contains_key(crate::nb_mcp::ASKER_HEADER) {
        return fail(StatusCode::FORBIDDEN, "Only a person can change what agents may do.");
    }
    if !matches!(state.store.get_project(&id), Ok(Some(_))) {
        return fail(StatusCode::NOT_FOUND, "project not found");
    }
    match Capability::choose(&id, chosen) {
        Ok(()) => project_capabilities_api(State(state), Path(id)).await,
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub(super) struct ApplyAutonomyAllReq {
    pub(super) policy: AutonomyPolicy,
}

pub(super) async fn apply_autonomy_all_api(State(state): State<Arc<AppState>>, Json(req): Json<ApplyAutonomyAllReq>) -> impl IntoResponse {
    match state.store.set_all_projects_autonomy_policy(req.policy) {
        Ok(updated) => {
            let _ = state.events_tx.send(Arc::new(json!({
                "event": {
                    "type": "resync",
                    "reason": "apply_autonomy_all",
                    "policy": req.policy.as_str(),
                }
            })));
            Json(json!({
                "ok": true,
                "policy": req.policy.as_str(),
                "updated": updated,
            }))
            .into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct ApplySandboxAllReq {
    pub(super) mode: SandboxMode,
}

pub(super) async fn apply_sandbox_all_api(
    State(state): State<Arc<AppState>>,
    by: ByAgent,
    Json(req): Json<ApplySandboxAllReq>,
) -> impl IntoResponse {
    if let Err(refused) = keep_sandbox(by, false) {
        return refused.into_response();
    }
    match state.store.set_all_projects_sandbox_mode(req.mode) {
        Ok(updated) => {
            let _ = state.events_tx.send(Arc::new(json!({
                "event": {
                    "type": "resync",
                    "reason": "apply_sandbox_all",
                    "mode": req.mode.as_str(),
                }
            })));
            Json(json!({
                "ok": true,
                "mode": req.mode.as_str(),
                "updated": updated,
            }))
            .into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn bring_t3_providers() -> Result<(), Response> {
    let brought = tokio::task::spawn_blocking(|| crate::orchestrator::bring_t3_providers(true)).await;
    let failed = match brought {
        Ok(Ok(())) => {
            nb_providers::acp_install::adopt_antigravity();
            return Ok(());
        }
        Ok(Err(e)) => format!("{e:#}"),
        Err(e) => e.to_string(),
    };
    Err(fail(StatusCode::INTERNAL_SERVER_ERROR, format!("the accounts of T3 Code could not be taken over: {failed}")))
}

pub(super) async fn import_from_t3(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match import_t3_projects(&state.store, None) {
        Ok(report) => {
            if let Err(refused) = bring_t3_providers().await {
                return refused.into_response();
            }
            let discovered = crate::orchestrator::discover_all_providers();
            *state.providers.write().expect("providers lock") = discovered;
            state.bump_ui_version();
            Json(json!({ "report": report })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn import_preview_api() -> impl IntoResponse {
    let preview = tokio::task::spawn_blocking(|| preview_ecosystem_import(None)).await.unwrap_or_else(|_| preview_ecosystem_import(None));
    Json(preview)
}

pub(super) async fn import_run_api(State(state): State<Arc<AppState>>, Json(req): Json<FullImportRequest>) -> impl IntoResponse {
    let projects_report = if req.projects {
        let store = state.store.clone();
        let dedup = req.deduplicate_projects;
        match tokio::task::spawn_blocking(move || nb_core::import_t3_projects_with_opts(&store, None, dedup)).await {
            Ok(Ok(r)) => Some(r),
            Ok(Err(e)) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Project import failed: {e}") })))
                    .into_response();
            }
            Err(e) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Project import task error: {e}") })))
                    .into_response();
            }
        }
    } else {
        None
    };

    let chats_report = if req.chats {
        let store = state.store.clone();
        let cap = req.max_chats_per_project;
        match tokio::task::spawn_blocking(move || import_t3_chats(&store, cap, None)).await {
            Ok(Ok(r)) => Some(r),
            Ok(Err(e)) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Chat import failed: {e}") }))).into_response();
            }
            Err(e) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Chat import task error: {e}") })))
                    .into_response();
            }
        }
    } else {
        None
    };

    let (mcps_imported, mcps_enabled) = if req.mcps {
        match state.mcp.sync_from_ecosystem() {
            Ok(list) => {
                let en = list.iter().filter(|m| m.enabled).count();
                (list.len(), en)
            }
            Err(e) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("MCP import failed: {e}") }))).into_response();
            }
        }
    } else {
        let cur = state.mcp.list();
        (cur.len(), cur.iter().filter(|m| m.enabled).count())
    };

    let subscriptions_synced = if req.subscriptions {
        if let Err(refused) = bring_t3_providers().await {
            return refused.into_response();
        }
        let discovered = crate::orchestrator::discover_all_providers();
        let count = discovered.len();
        *state.providers.write().expect("providers lock") = discovered;
        state.bump_ui_version();
        count
    } else {
        state.providers.read().expect("providers lock").len()
    };

    let active_browser_profile_id = if let Some(pid) = req.browser_profile_id.as_deref()
        && !pid.trim().is_empty()
    {
        match set_active_browser_profile(pid) {
            Ok(id) => id,
            Err(e) => {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("Browser profile switch failed: {e}") }))).into_response();
            }
        }
    } else {
        active_browser_profile_id()
    };

    let report = FullImportReport {
        projects: projects_report,
        chats: chats_report,
        mcps_imported,
        mcps_enabled,
        subscriptions_synced,
        active_browser_profile_id,
    };
    Json(json!({ "report": report })).into_response()
}
