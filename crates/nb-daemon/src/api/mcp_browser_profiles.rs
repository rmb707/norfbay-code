#[allow(unused_imports)]
use super::*;

pub(super) async fn mcp_list_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let servers = state.mcp.list();
    let connectors = state.mcp.list_connectors();
    let enabled = servers.iter().filter(|s| s.enabled).count();
    Json(json!({
        "servers": servers,
        "connectors": connectors,
        "total": servers.len(),
        "enabled": enabled,
    }))
}

pub(super) async fn mcp_save_api(State(state): State<Arc<AppState>>, Json(req): Json<SaveMcpReq>) -> impl IntoResponse {
    match state.mcp.save_custom(req) {
        Ok(server) => Json(json!({
            "server": server,
            "connectors": state.mcp.list_connectors(),
        }))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn mcp_delete_api(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> impl IntoResponse {
    match state.mcp.remove_server(&name) {
        Ok(removed) => Json(json!({
            "ok": removed,
            "connectors": state.mcp.list_connectors(),
        }))
        .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct McpAuthReq {
    pub(super) bearer_token: Option<String>,
    pub(super) clear: Option<bool>,
    pub(super) open_browser: Option<bool>,
    pub(super) dry_run: Option<bool>,
    pub(super) use_official_stdio: Option<bool>,
}

#[derive(Deserialize)]
pub(super) struct McpOAuthCallbackQuery {
    pub(super) code: Option<String>,
    pub(super) state: Option<String>,
    pub(super) error: Option<String>,
    pub(super) error_description: Option<String>,
}

pub(super) async fn mcp_oauth_client_metadata_api() -> impl IntoResponse {
    Json(json!({
        "client_id": std::env::var("NB_MCP_CLIENT_METADATA_URL")
            .unwrap_or_else(|_| nb_providers::mcp::oauth_callback_url().replace("/callback", "/client-metadata.json")),
        "client_name": "NB Code (NorfBay Code)",
        "redirect_uris": [nb_providers::mcp::oauth_callback_url()],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none"
    }))
}

pub(super) fn html_escape(input: &str) -> String {
    input.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

pub(super) async fn mcp_oauth_callback_api(
    State(state): State<Arc<AppState>>,
    Query(q): Query<McpOAuthCallbackQuery>,
) -> impl IntoResponse {
    if let Some(err) = q.error {
        let err_esc = html_escape(&err);
        let desc_esc = html_escape(&q.error_description.unwrap_or_default());
        let html = format!(
            "<!doctype html><html><head><meta charset='utf-8'><title>NB Code OAuth</title>\
            <style>body{{font-family:-apple-system,BlinkMacSystemFont,sans-serif;background:#0b0c10;color:#e8eaf0;display:grid;place-items:center;min-height:100vh;margin:0}}\
            .card{{max-width:440px;padding:28px;border-radius:16px;background:#14161e;border:1px solid #2b2f3d}}\
            h1{{font-size:17px;margin:0 0 8px;color:#f87171}}p{{font-size:13px;color:#a5adbe;line-height:1.5;margin:0}}</style></head>\
            <body><div class='card'><h1>The sign-in was cancelled</h1><p>{err_esc} {desc_esc}</p></div></body></html>"
        );
        return (StatusCode::BAD_REQUEST, Html(html)).into_response();
    }
    let (Some(code), Some(oauth_state)) = (q.code, q.state) else {
        return (
            StatusCode::BAD_REQUEST,
            Html("<!doctype html><html><body>This address only works at the end of a sign-in. Start one in Settings → Integrations.</body></html>".to_string()),
        )
            .into_response();
    };
    let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|_| "/tmp".into());
    match state.mcp.complete_oauth_callback(&oauth_state, &code, &cwd).await {
        Ok((display_name, probe)) => {
            // One sign-in unlocks both agent tools and built-in issue / PR features.
            let lower = probe.name.to_ascii_lowercase();
            if lower == "linear" {
                let _ = crate::code_host::integrations::update(|cfg| cfg.linear.enabled = true);
            } else if lower == "gitlab" {
                let _ = crate::code_host::integrations::update(|cfg| {
                    if cfg.gitlab.host == "gitlab.com" {
                        cfg.gitlab.enabled = true;
                    }
                });
            }
            let name_esc = html_escape(&display_name);
            let detail =
                if probe.ok { probe.message } else { format!("You are signed in, but the connector does not work yet. {}", probe.message) };
            let detail_esc = html_escape(&detail);
            let html = format!(
                "<!doctype html><html><head><meta charset='utf-8'><title>Connected to {name_esc} — NB Code</title>\
                <style>body{{font-family:-apple-system,BlinkMacSystemFont,sans-serif;background:#0b0c10;color:#e8eaf0;display:grid;place-items:center;min-height:100vh;margin:0}}\
                .card{{max-width:440px;padding:28px;border-radius:16px;background:#14161e;border:1px solid #263144;text-align:center}}\
                .pill{{display:inline-block;padding:4px 10px;border-radius:999px;background:rgba(52,211,153,.14);color:#34d399;font-size:12px;font-weight:600;margin-bottom:12px}}\
                h1{{font-size:18px;margin:0 0 8px}}p{{font-size:13px;color:#9aa3b5;line-height:1.5;margin:0}}</style></head>\
                <body><div class='card'><div class='pill'>✓ Connected</div><h1>{name_esc}</h1><p>{detail_esc}<br/><br/>You can close this tab and return to NB Code.</p></div></body></html>"
            );
            (StatusCode::OK, Html(html)).into_response()
        }
        Err(e) => {
            let err_esc = html_escape(&e.to_string());
            let html = format!(
                "<!doctype html><html><head><meta charset='utf-8'><title>NB Code OAuth Error</title>\
                <style>body{{font-family:-apple-system,BlinkMacSystemFont,sans-serif;background:#0b0c10;color:#e8eaf0;display:grid;place-items:center;min-height:100vh;margin:0}}\
                .card{{max-width:460px;padding:28px;border-radius:16px;background:#14161e;border:1px solid #40262a}}\
                h1{{font-size:17px;margin:0 0 8px;color:#f87171}}p{{font-size:13px;color:#a5adbe;line-height:1.5;margin:0}}</style></head>\
                <body><div class='card'><h1>The sign-in did not work</h1><p>{err_esc}</p></div></body></html>"
            );
            (StatusCode::BAD_REQUEST, Html(html)).into_response()
        }
    }
}

pub(super) async fn mcp_auth_api(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Json(req): Json<McpAuthReq>,
) -> impl IntoResponse {
    if req.clear.unwrap_or(false) {
        let _ = state.mcp.clear_keychain_token(&name);
        return Json(json!({ "ok": true, "message": format!("Removed the saved key for {name}") })).into_response();
    }
    if req.use_official_stdio.unwrap_or(false) {
        let lower = name.trim().to_lowercase();
        let save_req = if lower.contains("elevenlabs") {
            SaveMcpReq {
                name: "elevenlabs".into(),
                transport: "stdio".into(),
                command: Some("uvx".into()),
                args: vec!["elevenlabs-mcp".into()],
                url: None,
                enabled: true,
                bearer_token: req.bearer_token.clone(),
                env: Default::default(),
            }
        } else {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("No official local stdio preset registered for {name}") })))
                .into_response();
        };
        return match state.mcp.save_custom(save_req) {
            Ok(_) => Json(json!({
                "ok": true,
                "mode": "stdio_local",
                "connectors": state.mcp.list_connectors(),
                "message": "ElevenLabs now runs on this computer. It needs `uv` installed and your API key.",
            }))
            .into_response(),
            Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
        };
    }
    if req.open_browser.unwrap_or(false) {
        let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|_| "/tmp".into());
        match state.mcp.start_oauth_flow(&name, &cwd).await {
            Ok(res) => {
                // Only open the REAL official OAuth authorization_endpoint URL in the user's browser!
                // NEVER open a raw POST-only /mcp URL (which causes 405 Method Not Allowed).
                let mut opened_external = false;
                if let Some(url) = res.authorization_url.as_deref().and_then(crate::opener::web_address)
                    && !req.dry_run.unwrap_or(false)
                {
                    opened_external = crate::opener::open_web(&url).await.is_ok();
                }
                return Json(json!({
                    "ok": res.ok,
                    "mode": res.mode,
                    "opened_external": opened_external,
                    "authorization_url": res.authorization_url,
                    "key_portal_url": res.key_portal_url,
                    "probe": res.probe,
                    "message": res.message,
                }))
                .into_response();
            }
            Err(e) => {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response();
            }
        }
    }
    let Some(tok) = req.bearer_token.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "bearer_token required" }))).into_response();
    };
    match state.mcp.set_keychain_token(&name, tok) {
        Ok(()) => {
            let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|_| "/tmp".into());
            let probe = state.mcp.probe_server(&name, &cwd).await;
            Json(json!({
                "ok": true,
                "probe": probe,
                "message": format!("Saved the key for {name}"),
            }))
            .into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn activity_live_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let browser_sessions: Vec<_> =
        state.browser.list_sessions().await.into_iter().filter(|page| page.beside.is_none() && !page.asleep).collect();
    let asked = Instant::now();
    let ver = state.read_version();
    let cacheable = browser_sessions.is_empty();
    // Every window asks for this each few seconds. When much goes on, it is good enough when it is a blink old.
    let is_a_blink_old =
        |saved: &crate::orchestrator::CachedPayload| saved.began.elapsed() < Duration::from_millis(150) && state.under_heavy_load();
    let saved = || state.read_cache.activity_live.lock().ok()?.clone().filter(|saved| saved.answers(asked, ver) || is_a_blink_old(saved));
    let mut _turn = None;
    if cacheable {
        if saved().is_none() {
            _turn = Some(state.read_cache.activity_turn.lock().await);
        }
        if let Some(saved) = saved() {
            return ([(axum::http::header::CONTENT_TYPE, "application/json")], saved.bytes).into_response();
        }
    }
    let now = Utc::now();
    let state_bg = state.clone();
    let mut items: Vec<Value> = tokio::task::spawn_blocking(move || {
        let mut items: Vec<Value> = Vec::new();
        let projects = state_bg.store.list_projects().unwrap_or_default();
        let proj_titles: std::collections::HashMap<String, String> =
            projects.iter().map(|p| (p.id.clone(), nb_core::clean_project_title(&p.title))).collect();

        // 1. Live streaming / active threads, and those whose work goes on after their reply (1 bulk SQL query)
        let at_work = crate::check_in::at_work(&state_bg);
        let mut live = state_bg.live_threads.read().expect("live_threads lock").clone();
        for id in &at_work {
            live.entry(id.clone()).or_insert_with(|| (crate::check_in::UPDATE.into(), String::new()));
        }
        let thread_ids: Vec<String> = live.keys().cloned().collect();
        let threads = state_bg.store.get_threads_by_ids(&thread_ids).unwrap_or_default();
        for t in threads {
            let Some((status, detail)) = live.get(&t.id) else { continue };
            let goes_on = status == crate::check_in::UPDATE && at_work.contains(&t.id);
            let waits_for = if goes_on { crate::check_in::waits_for(&state_bg, &t, &at_work) } else { None };
            let detail = waits_for.as_ref().unwrap_or(detail);
            let status = if goes_on { "working" } else { status };
            items.push(json!({
                "kind": "thread",
                "id": t.id,
                "project_id": t.project_id,
                "project_title": proj_titles.get(&t.project_id).cloned().unwrap_or_default(),
                "title": t.title,
                "role": if t.kind == ThreadKind::Master { "master" } else { "thread" },
                "status": status,
                "detail": detail,
                "provider": t.provider_id,
                "model": t.model,
                "elapsed_secs": (now - t.updated_at).num_seconds().max(0),
            }));
        }

        // 2. Running / queued / approval-waiting subagent lanes across all projects (1 bulk indexed query + RAM activity overlay)
        let active_lanes = state_bg.store.list_active_lanes_all().unwrap_or_default();
        let lane_activity = state_bg.live_lane_activity.read().expect("live_lane_activity lock");
        for l in active_lanes {
            let detail = if l.status == "running" { lane_activity.get(&l.id).cloned().or(l.activity_detail) } else { l.activity_detail };
            items.push(json!({
                "kind": "subagent",
                "id": l.id,
                "project_id": l.project_id,
                "project_title": proj_titles.get(&l.project_id).cloned().unwrap_or_default(),
                "title": l.title,
                "role": l.agent_role.as_str(),
                "status": l.status,
                "detail": detail.unwrap_or_else(|| l.status.clone()),
                "provider": l.provider_id,
                "model": l.model,
                "elapsed_secs": (now - l.created_at).num_seconds().max(0),
            }));
        }
        items
    })
    .await
    .unwrap_or_default();

    // 3. Any open headless browser sessions
    for bs in browser_sessions {
        items.push(json!({
            "kind": "browser",
            "id": bs.session_id,
            "project_id": null,
            "project_title": "Browser",
            "title": bs.label,
            "role": "browser",
            "status": if bs.auth_gate.is_some() { "approval" } else { "working" },
            "detail": bs.url,
            "provider": "cdp",
            "model": "chromium",
            "elapsed_secs": (now - bs.created_at).num_seconds().max(0),
        }));
    }

    let payload = json!({
        "active_count": items.len(),
        "items": items,
    })
    .to_string();
    let bytes = axum::body::Bytes::from(payload);
    if cacheable && let Ok(mut cache) = state.read_cache.activity_live.lock() {
        *cache = Some(crate::orchestrator::CachedPayload { version: ver, began: asked, bytes: bytes.clone(), etag: String::new() });
    }
    ([(axum::http::header::CONTENT_TYPE, "application/json")], bytes).into_response()
}

#[derive(Deserialize)]
pub(super) struct OnboardingReq {
    pub(super) completed: bool,
}

pub(super) async fn settings_onboarding_api(Json(req): Json<OnboardingReq>) -> impl IntoResponse {
    let mut cfg = nb_core::edit_user_settings();
    cfg.onboarding_completed = req.completed;
    match save_user_settings(&cfg) {
        Ok(()) => Json(json!({ "ok": true, "onboarding_completed": cfg.onboarding_completed })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn mcp_sync_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.mcp.sync_from_ecosystem() {
        Ok(servers) => {
            let connectors = state.mcp.list_connectors();
            let enabled = servers.iter().filter(|s| s.enabled).count();
            Json(json!({
                "servers": servers,
                "connectors": connectors,
                "total": servers.len(),
                "enabled": enabled,
            }))
            .into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct McpToggleReq {
    pub(super) enabled: bool,
}

pub(super) async fn mcp_toggle_api(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Json(req): Json<McpToggleReq>,
) -> impl IntoResponse {
    match state.mcp.set_enabled(&name, req.enabled) {
        Ok(server) => Json(json!({ "server": server })).into_response(),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn mcp_probe_api(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> impl IntoResponse {
    let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|_| "/tmp".into());
    let res = state.mcp.probe_server(&name, &cwd).await;
    Json(res)
}

#[derive(Deserialize)]
pub(super) struct McpEndpointQuery {
    /// Which tools to list. See `nb_mcp_toolsets`.
    pub(super) toolsets: Option<String>,
    /// The name of an agent that asks before each change, when its tools pass a call on.
    pub(super) asks_as: Option<String>,
}

pub(super) async fn mcp_endpoint_api(
    axum::Extension(caller): axum::Extension<crate::access::Caller>,
    held: Option<axum::Extension<crate::access::Held>>,
    agent: Option<axum::Extension<crate::outside_agents::Agent>>,
    website: Option<axum::Extension<crate::web_pairing::PairedWebsite>>,
    Query(McpEndpointQuery { toolsets, asks_as }): Query<McpEndpointQuery>,
    shows: crate::shared_mcp_api::Shows,
    Json(req): Json<Value>,
) -> Response {
    use crate::nb_mcp_toolsets::Choice;
    let base_url = crate::app_view::internal_url();
    let held = held.map(|axum::Extension(held)| held.0);
    if let Some(held) = &held
        && let Err(why) = shows.is_its_own(held, &req).await
    {
        return crate::access::refuse(why);
    }
    let choice = held.as_ref().map_or(Choice { toolsets, has_own_files: false }, Choice::in_sandbox);
    let message = req.clone();
    // On the heap: it holds the work of any tool, and a thread's stack has no room for that several times over.
    let reply = Box::pin(async move {
        match (agent, held) {
            (Some(axum::Extension(agent)), held) => {
                crate::outside_agents::answer(agent, held.unwrap_or_default(), &choice, asks_as, req).await
            }
            (None, Some(mut held)) => {
                held.extend(asks_as.map(|agent| ("NB_CODE_ASK_AS".into(), agent)));
                crate::nb_mcp::handle_from_sandbox(&base_url, held, req).await
            }
            (None, None) if caller.is_remote() => {
                let computer = caller.computer(website.as_ref().map(|website| website.token_id.as_str())).unwrap_or_default();
                crate::nb_mcp::handle_from_computer(&base_url, computer, &choice, req).await
            }
            (None, None) => crate::nb_mcp::handle_mcp_message(&base_url, false, &choice, req).await,
        }
    });
    shows.answers(&message, reply).await
}

pub(super) async fn browser_profiles_api() -> impl IntoResponse {
    let (profiles, active_id) = discover_browser_profiles();
    let chrome_profiles = nb_core::discover_system_chrome_profiles();
    Json(json!({
        "profiles": profiles,
        "active_profile_id": active_id,
        "chrome_profiles": chrome_profiles,
    }))
}

#[derive(Deserialize)]
pub(super) struct BrowserProfileCreateReq {
    pub(super) name: String,
    pub(super) color: Option<String>,
}

pub(super) async fn browser_create_profile_api(Json(req): Json<BrowserProfileCreateReq>) -> impl IntoResponse {
    match create_browser_profile(&req.name, req.color.as_deref()) {
        Ok(profile) => Json(json!({ "profile": profile })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct BrowserProfileUpdateReq {
    pub(super) name: Option<String>,
    pub(super) color: Option<String>,
}

pub(super) async fn browser_update_profile_api(Path(id): Path<String>, Json(req): Json<BrowserProfileUpdateReq>) -> impl IntoResponse {
    match update_browser_profile(&id, req.name.as_deref(), req.color.as_deref()) {
        Ok(profile) => Json(json!({ "profile": profile })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn browser_delete_profile_api(
    State(state): State<Arc<AppState>>,
    ByAgent(by_agent): ByAgent,
    Path(id): Path<String>,
) -> Response {
    if by_agent {
        return fail(StatusCode::FORBIDDEN, "Only a person can do this. It closes every page of that account.");
    }
    // Only these can be deleted.
    if id.starts_with("prof_") {
        state.browser.close_profile(&id).await;
    }
    match delete_browser_profile(&id).and_then(|ok| state.browser.places.forget(&id, None).map(|()| ok)) {
        Ok(ok) => Json(json!({ "ok": ok })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn browser_profile_cookies_api(Path(id): Path<String>) -> impl IntoResponse {
    match profile_cookie_summary(&id) {
        Ok(domains) => Json(json!({ "profile_id": id, "domains": domains })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn browser_clear_profile_cookies_api(
    State(state): State<Arc<AppState>>,
    ByAgent(by_agent): ByAgent,
    Path(id): Path<String>,
) -> Response {
    if by_agent {
        return fail(StatusCode::FORBIDDEN, "Only a person can do this. It closes every page of that account.");
    }
    state.browser.close_profile(&id).await;
    match clear_profile_cookies(&id) {
        Ok(cleared) => Json(json!({ "ok": true, "cleared": cleared })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct BrowserProfileSetReq {
    pub(super) profile_id: String,
}

pub(super) async fn browser_profile_set_api(Json(req): Json<BrowserProfileSetReq>) -> impl IntoResponse {
    match set_active_browser_profile(&req.profile_id) {
        Ok(active_id) => Json(json!({ "ok": true, "active_profile_id": active_id })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn project_state(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let Ok(Some(mut project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    project.default_provider = canonical_provider_id(&state, &project.default_provider);
    project.default_model = nb_core::sanitize_model_id(&project.default_model);
    let Ok(epoch) = state.store.get_active_epoch(&id) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "epoch load failed" }))).into_response();
    };
    let epochs = state.store.list_epochs(&id).unwrap_or_default();
    let timeline = state.store.list_timeline(&id, None, None, 120).unwrap_or_default();
    let findings = state.store.list_findings(&id).unwrap_or_default();
    let lanes = state.store.list_lanes(&id).unwrap_or_default();
    let approvals = state.store.list_pending_approvals().unwrap_or_default();

    let (radar, pack) = match build_master_pack_cached(&state, &project).await {
        Ok(x) => x,
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
    };

    Json(json!({
        "project": project,
        "active_epoch": epoch,
        "epochs": epochs,
        "timeline": timeline,
        "findings": findings,
        "lanes": lanes,
        "radar": radar,
        "context_pack": pack,
        "approvals": approvals,
    }))
    .into_response()
}

pub(super) async fn trigger_sweep(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    match run_project_sweep(state.clone(), &id).await {
        Ok(radar) => {
            let findings = state.store.list_findings(&id).unwrap_or_default();
            let lanes = state.store.list_lanes(&id).unwrap_or_default();
            Json(json!({ "radar": radar, "findings": findings, "lanes": lanes })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Clone, Default, Deserialize)]
pub struct MasterMessageReq {
    #[serde(default)]
    pub content: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    /// For steering: an agent that would have to be stopped to hear this gets it after its reply.
    #[serde(default)]
    pub never_stop: bool,
    /// Sent with NB Code's tools, also by an agent that NB Code didn't start.
    #[serde(default)]
    pub by_agent: bool,
}

#[derive(Deserialize)]
pub(super) struct RolloverReq {
    pub(super) summary_card: Option<String>,
}

pub(super) async fn rollover_epoch(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<RolloverReq>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let Ok(active) = state.store.get_active_epoch(&id) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "epoch error" }))).into_response();
    };
    let epoch_items = state.store.list_timeline(&id, Some(&active.id), None, 80).unwrap_or_default();
    let radar = nb_context::scan_project_radar(&project, state.obsidian.as_ref(), &state.repowise, &|cmd| {
        of_project(&state.store, &project).apply(cmd)
    })
    .await;
    let card_md = build_rollover_card(&project, &radar, &epoch_items, req.summary_card);
    let obs_card = sync_card_to_obsidian(&state, &project, &card_md);
    if let Some(obs) = &state.obsidian {
        let _ =
            obs.append_daily_log(&project.title, &format!("Rolled Master Epoch {} -> {}", active.epoch_number, active.epoch_number + 1));
    }
    let new_epoch = match state.store.rollover_epoch(&id, &card_md) {
        Ok(epoch) => epoch,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    // The Master starts the new epoch from the card, not from the old messages.
    let threads = state.store.list_threads(&id, false).unwrap_or_default();
    if let Some(master) = threads.iter().find(|t| t.kind == ThreadKind::Master)
        && let Err(e) = crate::compaction::record_summary(&state, master, &card_md, json!({ "epoch": new_epoch.epoch_number }))
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({ "epoch": new_epoch, "obsidian_card": obs_card })).into_response()
}

#[derive(Deserialize)]
pub(super) struct SaveCardReq {
    pub(super) markdown: String,
}

pub(super) async fn save_obsidian_card(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<SaveCardReq>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let Some(obs) = &state.obsidian else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Obsidian vault not found on host" }))).into_response();
    };
    let key = nb_context::obsidian::thread_key_for_project(&project.id, &project.workspace_root);
    match obs.write_card(&key, &project.title, &req.markdown) {
        Ok(card) => Json(json!({ "card": card })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn get_board_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let board = state.store.get_master_board(&id).ok();
    let queued_thoughts = state.store.list_queued_thoughts(&id).unwrap_or_default();
    Json(json!({ "board": board, "queued_thoughts": queued_thoughts })).into_response()
}

#[derive(Deserialize)]
pub(super) struct PutBoardReq {
    pub(super) focus: String,
    pub(super) thoughts: Vec<String>,
    pub(super) next_up: Vec<String>,
    pub(super) learned: Vec<String>,
}

pub(super) async fn put_board_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<PutBoardReq>,
) -> impl IntoResponse {
    let board = nb_core::MasterBoard {
        project_id: id.clone(),
        focus: req.focus.trim().to_string(),
        thoughts: req.thoughts,
        next_up: req.next_up,
        learned: req.learned,
        updated_at: Utc::now(),
    };
    match state.store.upsert_master_board(&board) {
        Ok(()) => Json(json!({ "board": board })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct EnqueueThoughtReq {
    pub(super) thread_id: String,
    pub(super) content: String,
    /// What the thread goes on with once this is sent.
    pub(super) provider_id: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    #[serde(default)]
    pub(super) by_agent: bool,
}

pub(super) async fn enqueue_thought_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    by: ByAgent,
    asker: Asker,
    Json(req): Json<EnqueueThoughtReq>,
) -> impl IntoResponse {
    if let Err(refused) = asker.may_use(&state, &id, Some(&req.thread_id)) {
        return refused.into_response();
    }
    if req.content.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "empty thought" }))).into_response();
    }
    // Written without a connection, it can arrive after the thread was deleted. Nobody would ever see it then.
    let thread = state.store.get_thread(&req.thread_id);
    if matches!(thread, Ok(None)) {
        return fail(StatusCode::NOT_FOUND, "This thread was deleted");
    }
    if let Some(done) = crate::goals::answer(&state, &req.thread_id, &req.content, by).await {
        return done.into_response();
    }
    let is_by_agent = by.0 || req.by_agent;
    if let Some(done) = crate::memory_api::listen(&state, &req.thread_id, &req.content, is_by_agent) {
        return done.into_response();
    }
    if !is_by_agent {
        person_goes_on(&state, &req.thread_id);
    }
    let route = MasterMessageReq { provider_id: req.provider_id, model: req.model, effort: req.effort, ..Default::default() };
    if let Ok(Some(thread)) = thread
        && let Err(refused) = reroute(&state, &thread, &route)
    {
        return refused.into_response();
    }
    match queue_message_with(&state, &id, &req.thread_id, &req.content, MasterMessageReq { by_agent: is_by_agent, ..Default::default() })
        .await
        .map(|(queued, _)| queued)
    {
        Ok(t) if is_stopped(&state, &req.thread_id) => Json(json!({ "thought": t, "mode": "kept", "note": KEPT })).into_response(),
        Ok(t) => Json(json!({ "thought": t })).into_response(),
        Err((code, msg)) => (code, msg).into_response(),
    }
}

pub(super) async fn delete_thought_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    match state.store.delete_queued_thought(&id) {
        Ok(removed) => Json(json!({ "ok": true, "removed": removed })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct RecallReq {
    pub(super) query: String,
    pub(super) limit: Option<usize>,
}

pub(super) async fn recall_memory(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<RecallReq>,
) -> impl IntoResponse {
    let resp = hybrid_recall(&state.store, &id, state.obsidian.as_ref(), &req.query, req.limit.unwrap_or(8).clamp(1, 20)).await;
    Json(resp).into_response()
}

#[derive(Deserialize)]
pub(super) struct RepowiseReq {
    pub(super) query: String,
}

pub(super) async fn query_repowise(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<RepowiseReq>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let out = state
        .repowise
        .query_context(project.workspace_root.as_ref(), &req.query, &|cmd| of_project(&state.store, &project).apply(cmd))
        .await;
    Json(json!({ "query": req.query, "output": out })).into_response()
}

#[derive(Deserialize)]
pub(super) struct CreateLaneReq {
    /// Not needed for a named `agent`, which has abilities of its own.
    pub(super) role: Option<AgentRole>,
    /// The name of an agent the person made, who takes the task into the parent thread.
    pub(super) agent: Option<String>,
    pub(super) title: String,
    pub(super) prompt: String,
    pub(super) parent_thread_id: Option<String>,
    pub(super) parent_lane_id: Option<String>,
    pub(super) provider_id: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) finding_id: Option<String>,
    pub(super) gates: Option<Vec<AcceptanceGate>>,
}

pub(super) async fn create_lane(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    by: ByAgent,
    asker: Asker,
    Json(req): Json<CreateLaneReq>,
) -> impl IntoResponse {
    // A named agent works in the project of its chat.
    let chat = req.parent_thread_id.as_deref();
    let home = chat.filter(|_| req.agent.is_some()).and_then(|chat| state.store.get_thread(chat).ok().flatten());
    if let Err(refused) = asker.may_use(&state, home.as_ref().map_or(&id, |chat| &chat.project_id), chat) {
        return refused.into_response();
    }
    let mut checks = req.gates.unwrap_or_default();
    // A command that came with the task never counts as one the person named, whatever it says of itself.
    for check in checks.iter_mut().filter(|check| check.command.is_some()) {
        check.kind = crate::helper_work::COMMAND.into();
    }
    if let Some(name) = req.agent {
        let (thread, helper) = (req.parent_thread_id, req.parent_lane_id);
        let route = crate::crew::Route { provider_id: req.provider_id, model: req.model, effort: req.effort };
        return match crate::crew::hand_over(&state, thread.as_deref(), helper, &name, req.title, req.prompt, checks, route, by).await {
            Ok(lane) => Json(json!({ "lane": lane })).into_response(),
            Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
        };
    }
    let Some(role) = req.role else {
        return fail(StatusCode::BAD_REQUEST, "Say which `role` or which `agent` does it.");
    };
    match crate::orchestrator::spawn_lane(
        state.clone(),
        &id,
        req.parent_thread_id,
        req.parent_lane_id,
        role,
        req.title,
        req.prompt,
        req.provider_id,
        req.model,
        req.effort,
        checks,
        None,
        by.0,
        None,
    )
    .await
    {
        Ok(lane) => {
            if let Some(fid) = req.finding_id {
                let _ = state.store.update_finding_status(&fid, "dispatched", Some(&lane.id));
            }
            Json(json!({ "lane": lane })).into_response()
        }
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// Resolves the governor owner key of the *asking* chat or helper from explicit request fields or
/// MCP caller headers (`x-nb-helper` / `x-nb-asker`), ignoring sentinel placeholders.
pub(super) fn asker_owner_key(
    headers: &axum::http::HeaderMap,
    caller_lane_id: Option<&str>,
    caller_thread_id: Option<&str>,
) -> Option<String> {
    let header_str = |name: &str| {
        headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim).filter(|s| {
            !s.is_empty() && *s != crate::nb_mcp::ANOTHER_COMPUTER && *s != crate::nb_mcp::IN_SANDBOX && *s != crate::nb_mcp::UNNAMED
        })
    };
    let lane = caller_lane_id.map(str::trim).filter(|s| !s.is_empty()).or_else(|| header_str(crate::nb_mcp::HELPER_HEADER));
    let thread = caller_thread_id.map(str::trim).filter(|s| !s.is_empty()).or_else(|| header_str(crate::nb_mcp::ASKER_HEADER));
    crate::governor::owner_key(lane, thread)
}

#[derive(Deserialize, Default)]
pub(super) struct WaitThreadReq {
    #[serde(default)]
    pub(super) timeout_secs: Option<u64>,
    #[serde(default)]
    pub(super) caller_thread_id: Option<String>,
    #[serde(default)]
    pub(super) caller_lane_id: Option<String>,
}

/// Event-driven wait for another thread (`nb_thread_wait`), yielding ONLY the *asking* chat's or
/// helper's governor permit while waiting (never the waited-for thread's permit) so waiting leads
/// never deadlock against worker threads under Elevated/Critical pressure.
pub(super) async fn thread_wait_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    headers: axum::http::HeaderMap,
    body: Option<Json<WaitThreadReq>>,
) -> impl IntoResponse {
    let req = body.map(|b| b.0).unwrap_or_default();
    let timeout_secs = req.timeout_secs.unwrap_or(120).min(840);
    let started = Instant::now();
    let deadline = started + Duration::from_secs(timeout_secs);
    let asker_key = asker_owner_key(&headers, req.caller_lane_id.as_deref(), req.caller_thread_id.as_deref());
    let mut _wait_yield: Option<crate::governor::HelperWaitYield> = None;
    let mut events_rx = state.events_tx.subscribe();

    loop {
        let still_runs = state.turn_runs(&thread_id);
        let state_bg = state.clone();
        let tid_bg = thread_id.clone();
        let loaded = tokio::task::spawn_blocking(move || {
            state_bg.store.with_pinned_read(|| {
                let thread = match state_bg.store.get_thread(&tid_bg) {
                    Ok(Some(thread)) => thread,
                    Ok(None) => return Err((StatusCode::NOT_FOUND, "thread not found".to_string())),
                    Err(error) => return Err(thread_unreadable(&error)),
                };
                let mut timeline = if thread.kind == ThreadKind::Master {
                    let by_thread = state_bg.store.list_thread_timeline(&thread.id, 20).unwrap_or_default();
                    if by_thread.is_empty() {
                        state_bg.store.list_unthreaded_timeline(&thread.project_id, 20).unwrap_or_default()
                    } else {
                        by_thread
                    }
                } else {
                    state_bg.store.list_thread_timeline(&thread.id, 20).unwrap_or_default()
                };
                state_bg.add_unsaved(&mut timeline, |message| message.lane_id.is_none() && message.thread_id.as_ref() == Some(&thread.id));
                let queued_thoughts = state_bg.store.list_queued_thoughts_for_thread(&thread.project_id, &thread.id).unwrap_or_default();
                let retry = crate::retries::for_page(&state_bg, &thread.id);
                Ok((thread, timeline, queued_thoughts, retry))
            })
        })
        .await;

        let (thread, timeline, queued_thoughts, retry) = match loaded {
            Ok(Ok(data)) => data,
            Ok(Err((code, msg))) => return (code, Json(json!({ "error": msg }))).into_response(),
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
        };

        let active_run = state.get_active_run(&thread.id).or_else(|| state.question_without_run(&thread.id));
        let background = nb_providers::left_running(&thread.id);
        let others_at_work = crate::leading::others_work_for(&state, &thread.id);
        let snapshot = json!({
            "thread": thread,
            "timeline": timeline,
            "ending": still_runs && active_run.is_none(),
            "active_run": active_run,
            "background": background,
            "others_at_work": others_at_work,
            "queued_thoughts": queued_thoughts,
            "retry": retry,
        });
        let (status, question) = crate::nb_mcp_app::thread_progress(&snapshot);
        let now = Instant::now();
        if status != "working" || now >= deadline {
            return Json(json!({
                "thread_id": thread_id,
                "status": status,
                "waited_secs": started.elapsed().as_secs(),
                "reply": crate::nb_mcp_app::latest_reply(&snapshot),
                "question": question,
                "still_running": crate::nb_mcp_app::still_running(&snapshot),
            }))
            .into_response();
        }
        // Yield ONLY the asker's permit while waiting (never the waited-for thread's permit).
        if _wait_yield.is_none()
            && let Some(key) = asker_key.as_deref()
        {
            _wait_yield = crate::governor::yield_while_waiting_for_helpers(key);
        }
        let wait_for = (deadline - now).min(Duration::from_millis(500));
        let lane_notified = state.lane_settled.notified();
        tokio::select! {
            _ = tokio::time::sleep(wait_for) => {}
            _ = lane_notified, if others_at_work => {}
            _ = async {
                while let Ok(ev) = events_rx.recv().await {
                    let is_for_thread = ev.get("thread_id").and_then(Value::as_str) == Some(thread_id.as_str())
                        || ev.get("of").and_then(Value::as_str) == Some(thread_id.as_str());
                    let kind = ev.get("type").and_then(Value::as_str).unwrap_or("");
                    if is_for_thread && !matches!(kind, "text_delta" | "reasoning_delta" | "tool_progress") {
                        break;
                    }
                }
            } => {}
        }
    }
}

#[derive(Deserialize)]
pub(super) struct WaitLanesReq {
    pub(super) lane_ids: Vec<String>,
    #[serde(default)]
    pub(super) timeout_secs: Option<u64>,
    #[serde(default)]
    pub(super) caller_thread_id: Option<String>,
    #[serde(default)]
    pub(super) caller_lane_id: Option<String>,
}

/// Event-driven wait for a batch of subagent lanes: returns immediately when every requested lane
/// leaves `running`/`queued` state, waking via `state.lane_settled` instead of 1.5s * N polling.
pub(super) async fn lanes_wait_api(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Json(req): Json<WaitLanesReq>,
) -> impl IntoResponse {
    let timeout_secs = req.timeout_secs.unwrap_or(180).clamp(1, 600);
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let ids = req.lane_ids;
    if ids.is_empty() {
        return Json(json!({ "all_settled": true, "lanes": [] })).into_response();
    }
    let explicit_asker = asker_owner_key(&headers, req.caller_lane_id.as_deref(), req.caller_thread_id.as_deref());
    let mut _wait_yields: Vec<crate::governor::HelperWaitYield> = Vec::new();
    let mut yielded_owners = std::collections::HashSet::<String>::new();
    loop {
        // Register notification BEFORE checking SQLite so a settlement racing with our read never misses a wakeup.
        let notified = state.lane_settled.notified();
        let store = state.store.clone();
        let ids_q = ids.clone();
        let fetched = tokio::task::spawn_blocking(move || store.get_lanes_by_ids(&ids_q)).await;
        let mut lanes = match fetched {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e),
            Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e),
        };
        let by_id: std::collections::HashMap<String, nb_core::SubagentLane> = lanes
            .drain(..)
            .map(|mut l| {
                state.overlay_lane_activity(&mut l);
                (l.id.clone(), l)
            })
            .collect();
        let mut ordered = Vec::with_capacity(ids.len());
        let mut settled = true;
        for id in &ids {
            match by_id.get(id) {
                Some(lane) => {
                    if matches!(lane.status.as_str(), "running" | "queued") {
                        settled = false;
                        // Prefer the asker's own key where known (someone else may wait on these lanes);
                        // fall back to the lane's parent only when no asker is identified.
                        let yield_key = explicit_asker
                            .clone()
                            .or_else(|| crate::governor::owner_key(lane.parent_lane_id.as_deref(), lane.parent_thread_id.as_deref()));
                        // Asked again each time: another wait of the same agent may have given up its place and taken it back.
                        if let Some(key) = yield_key
                            && !yielded_owners.contains(&key)
                            && let Some(guard) = crate::governor::yield_while_waiting_for_helpers(&key)
                        {
                            yielded_owners.insert(key);
                            _wait_yields.push(guard);
                        }
                    }
                    ordered.push(lane.clone());
                }
                None => {
                    return (StatusCode::NOT_FOUND, Json(json!({ "error": format!("There is no subagent `{id}`.") }))).into_response();
                }
            }
        }
        let now = Instant::now();
        if settled || now >= deadline {
            return Json(json!({ "all_settled": settled, "lanes": ordered })).into_response();
        }
        let wait_for = (deadline - now).min(Duration::from_secs(2));
        let _ = tokio::time::timeout(wait_for, notified).await;
    }
}

pub(super) async fn lane_timeline(
    State(state): State<Arc<AppState>>,
    Path((project_id, lane_id)): Path<(String, String)>,
) -> impl IntoResponse {
    let mut lane = state.store.get_lane(&lane_id).ok().flatten();
    if let Some(l) = lane.as_mut() {
        state.overlay_lane_activity(l);
    }
    // A chat can open a helper that works in another project.
    let project_id = lane.as_ref().map_or(project_id, |l| l.project_id.clone());
    let project = state.store.get_project(&project_id).ok().flatten();
    let mut items = state.store.list_timeline(&project_id, None, Some(&lane_id), 200).unwrap_or_default();
    state.add_unsaved(&mut items, |message| message.lane_id.as_ref() == Some(&lane_id));
    let tokens_in: i64 = items.iter().map(|i| i.tokens_in).max().unwrap_or(0);
    let tokens_out: i64 = items.iter().map(|i| i.tokens_out).sum();
    let cached_tokens: i64 = items.iter().map(|i| i.cached_tokens).max().unwrap_or(0);
    let last_node = items.iter().rev().find_map(|i| i.node.clone());
    // Zero when the model's server never said.
    let context = items.iter().rev().find_map(|item| {
        let saved: Value = serde_json::from_str(&item.metadata_json).ok()?;
        serde_json::from_value::<nb_providers::ContextSize>(saved["context"].clone()).ok()
    });
    let context = context.unwrap_or_default();
    let working_dir = lane.as_ref().and_then(|l| l.worktree_path.clone()).or_else(|| project.map(|p| p.workspace_root)).unwrap_or_default();
    let parent_lane = lane.as_ref().and_then(|l| l.parent_lane_id.as_deref()).and_then(|plid| state.store.get_lane(plid).ok().flatten());
    let child_lanes = state.store.list_child_lanes(&lane_id).unwrap_or_default();
    let is_active = state.running_lanes.read().expect("running_lanes lock").contains_key(&lane_id);
    Json(json!({
        "lane": lane,
        "parent_lane": parent_lane,
        "child_lanes": child_lanes,
        "timeline": items,
        "stats": {
            "working_dir": working_dir,
            "host": last_node.unwrap_or_else(|| "This computer".into()),
            "tokens_in": tokens_in,
            "tokens_out": tokens_out,
            "cached_tokens": cached_tokens,
            "context_tokens": context.tokens,
            "context_window": context.window,
            "is_active": is_active,
        }
    }))
    .into_response()
}
