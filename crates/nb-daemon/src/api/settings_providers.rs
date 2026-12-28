#[allow(unused_imports)]
use super::*;
use nb_core::makers::{Service, service_at};

// ---------------------------------------------------------------------------
// FULL-CONTROL SETTINGS (PROVIDERS · LOCAL LLMS · HARNESS · PRIVACY · TAILSCALE)
// ---------------------------------------------------------------------------

pub(super) async fn settings_get_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let cfg = load_user_settings();
    let providers = state.providers.read().expect("providers lock").clone();
    let tailscale = discover_tailscale_cached(false).await;
    let payload = UserSettingsPayload {
        providers,
        local_nodes: cfg.local_nodes,
        harness: cfg.harness,
        model_governance: cfg.model_governance,
        tailscale,
        team: cfg.team,
        privacy: cfg.privacy,
        updates: cfg.updates,
        onboarding_completed: cfg.onboarding_completed,
        profiles: cfg.profiles,
        active_profile_id: cfg.active_profile_id,
        default_thread_host: cfg.default_thread_host,
        admin_keys: cfg.admin_key_refs.into_keys().collect(),
    };
    Json(payload)
}

#[derive(Deserialize)]
pub(super) struct SaveProfileReq {
    pub(super) id: Option<String>,
    pub(super) name: String,
    pub(super) icon: Option<String>,
    pub(super) color: Option<String>,
    pub(super) description: Option<String>,
    pub(super) default_provider: Option<String>,
    pub(super) default_model: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct SetActiveProfileReq {
    pub(super) profile_id: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct SetProjectProfileReq {
    pub(super) profile_id: Option<String>,
}

pub(super) async fn profiles_list_api() -> impl IntoResponse {
    let cfg = load_user_settings();
    Json(json!({
        "profiles": cfg.profiles,
        "active_profile_id": cfg.active_profile_id,
    }))
}

pub(super) async fn profiles_save_api(Json(req): Json<SaveProfileReq>) -> impl IntoResponse {
    let name = req.name.trim().to_string();
    if name.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Profile name is required" }))).into_response();
    }
    let mut cfg = nb_core::edit_user_settings();
    let id = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| {
        let slug: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        let clean = slug.trim_matches('-').to_string();
        if clean.is_empty() { new_id("prof") } else { clean }
    });
    let next_order = cfg.profiles.iter().find(|p| p.id == id).map(|p| p.sort_order).unwrap_or(cfg.profiles.len() as i32);
    let prof = WorkspaceProfile {
        id: id.clone(),
        name,
        icon: req.icon.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "folder".into()),
        color: req.color.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "#60a5fa".into()),
        description: req.description.unwrap_or_default().trim().to_string(),
        default_provider: req.default_provider.filter(|s| !s.trim().is_empty()),
        default_model: req.default_model.filter(|s| !s.trim().is_empty()),
        sort_order: next_order,
    };
    cfg.profiles.retain(|p| p.id != id);
    cfg.profiles.push(prof.clone());
    cfg.profiles.sort_by_key(|p| p.sort_order);
    if let Err(e) = save_user_settings(&cfg) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }
    Json(json!({
        "ok": true,
        "profile": prof,
        "profiles": cfg.profiles,
        "active_profile_id": cfg.active_profile_id,
    }))
    .into_response()
}

pub(super) async fn profiles_delete_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let mut cfg = nb_core::edit_user_settings();
    let before = cfg.profiles.len();
    cfg.profiles.retain(|p| p.id != id);
    if cfg.profiles.len() == before {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": format!("Profile `{id}` not found") }))).into_response();
    }
    if cfg.active_profile_id.as_deref() == Some(id.as_str()) {
        cfg.active_profile_id = None;
    }
    let unassigned = state.store.clear_profile_from_projects(&id).unwrap_or(0);
    if let Err(e) = save_user_settings(&cfg) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }
    Json(json!({
        "ok": true,
        "unassigned_projects": unassigned,
        "profiles": cfg.profiles,
        "active_profile_id": cfg.active_profile_id,
    }))
    .into_response()
}

pub(super) async fn profiles_set_active_api(Json(req): Json<SetActiveProfileReq>) -> impl IntoResponse {
    let mut cfg = nb_core::edit_user_settings();
    let next = req.profile_id.filter(|s| !s.trim().is_empty() && s != "all");
    if let Some(ref pid) = next
        && !cfg.profiles.iter().any(|p| &p.id == pid)
    {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("Unknown profile `{pid}`") }))).into_response();
    }
    cfg.active_profile_id = next.clone();
    if let Err(e) = save_user_settings(&cfg) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }
    Json(json!({ "ok": true, "active_profile_id": next })).into_response()
}

pub(super) async fn profiles_auto_assign_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let cfg = load_user_settings();
    let valid: Vec<String> = cfg.profiles.iter().map(|p| p.id.clone()).collect();
    match state.store.auto_assign_unassigned_profiles(&valid) {
        Ok(assigned) => Json(json!({
            "ok": true,
            "assigned": assigned,
            "profiles": cfg.profiles,
        }))
        .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn project_set_profile_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<SetProjectProfileReq>,
) -> impl IntoResponse {
    let next = req.profile_id.filter(|s| !s.trim().is_empty());
    match state.store.set_project_profile(&id, next.as_deref()) {
        Ok(()) => Json(json!({ "ok": true, "project_id": id, "profile_id": next })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn settings_save_governance_api(
    State(state): State<Arc<AppState>>,
    Json(mut gov): Json<ModelGovernanceConfig>,
) -> impl IntoResponse {
    // Clean whitespace & deduplicate lists
    gov.disabled_models = gov.disabled_models.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    gov.disabled_efforts = gov.disabled_efforts.into_iter().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
    gov.max_output_tokens_by_model = gov
        .max_output_tokens_by_model
        .into_iter()
        .filter_map(|(k, v)| {
            let clean_k = k.trim().to_string();
            let clean_v = nb_core::sanitize_max_tokens(Some(v))?;
            if clean_k.is_empty() { None } else { Some((clean_k, clean_v)) }
        })
        .collect();
    let cfg = {
        let mut cfg = nb_core::edit_user_settings();
        cfg.model_governance = gov.clone();
        if let Err(e) = save_user_settings(&cfg) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
        cfg.finish()
    };
    let preview = resolve_live_frontier_orchestrator(&state, &gov, &cfg.harness.default_effort, None, None, None).await.ok();
    Json(json!({
        "ok": true,
        "model_governance": gov,
        "orchestrator_preview": preview,
    }))
    .into_response()
}

/// A new provider never replaces one that already has the same name.
pub(crate) fn new_provider_id(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let slug: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let base = match slug.trim_matches('-') {
        "" => "custom-provider".to_string(),
        slug => format!("custom-{slug}"),
    };
    if !taken(&base) {
        return base;
    }
    (2..).map(|n| format!("{base}-{n}")).find(|id| !taken(id)).expect("some number is free")
}

#[derive(Deserialize)]
pub(super) struct ProviderEnabledReq {
    pub(super) enabled: bool,
}

/// Turns a provider on or off without copying the rest of it into the saved settings, so one that is
/// found automatically keeps following what is installed.
pub(super) async fn settings_provider_enabled_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<ProviderEnabledReq>,
) -> Response {
    if state.find_provider(&id).is_none() {
        return fail(StatusCode::NOT_FOUND, "provider not found");
    }
    let mut cfg = nb_core::edit_user_settings();
    cfg.disabled_provider_ids.retain(|x| x != &id);
    if !req.enabled {
        cfg.disabled_provider_ids.push(id.clone());
    }
    if let Some(saved) = cfg.custom_providers.iter_mut().find(|p| p.id == id) {
        saved.enabled = req.enabled;
    }
    if let Err(e) = save_user_settings(&cfg) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *state.providers.write().expect("providers lock") = crate::orchestrator::discover_all_providers();
    state.bump_ui_version();
    invalidate_balance_cache();
    Json(json!({ "ok": true })).into_response()
}

async fn forget_admin_key(id: &str) -> anyhow::Result<bool> {
    crate::keychain_vault::delete_keychain_secret(&format!("dev.nbcode.provider.{id}.admin"), &format!("{id}.admin")).await
}

pub(super) async fn settings_save_provider_api(State(state): State<Arc<AppState>>, Json(req): Json<SaveProviderReq>) -> impl IntoResponse {
    let saved = load_user_settings().custom_providers;
    let driver = parse_driver_kind(&req.driver);
    let base_url = req.base_url.as_deref().map(str::trim).filter(|url| !url.is_empty());
    let web_address = |url: &str| reqwest::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host());
    let problem = if req.display_name.trim().is_empty() {
        Some("Enter a name for the provider.")
    } else if base_url.is_some_and(|url| !web_address(url)) {
        Some("Enter the base URL in full, for example https://api.example.com/v1 or http://localhost:11434/v1.")
    } else if req.id.is_none() && base_url.is_none() && driver == nb_core::ProviderDriverKind::OpenAiCompat {
        Some("Enter the base URL of the server, for example https://api.example.com/v1.")
    } else if driver != nb_core::ProviderDriverKind::ClaudeCli
        && base_url.and_then(service_at).is_some_and(|(service, _)| service == Service::GlmPlan)
    {
        // Its maker can stop a plan that is used in other programs.
        Some(
            "The GLM Coding Plan only works through Claude Code here. Choose Claude Code under Connects through, or use a key for the GLM API.",
        )
    } else if driver == nb_core::ProviderDriverKind::AcpAgent {
        // Older versions can't read settings with such a provider in them.
        Some("Add or change this one under Settings, Providers, Browse.")
    } else {
        None
    };
    if let Some(problem) = problem {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": problem }))).into_response();
    }
    let id =
        req.id.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
            new_provider_id(&req.display_name, |id| state.find_provider(id).is_some() || saved.iter().any(|p| p.id == id))
        });

    let mut api_key_ref = saved
        .iter()
        .find(|p| p.id == id)
        .and_then(|p| p.api_key_ref.clone())
        .or_else(|| state.find_provider(&id).and_then(|p| p.api_key_ref));

    if let Some(raw_key) = req.api_key.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if let Err(e) = save_provider_keychain_secret(&id, raw_key) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("The API key could not be saved: {e}") })))
                .into_response();
        }
        api_key_ref = Some(format!("keychain:dev.nbcode.provider.{id}"));
    }

    let admin_id = format!("{id}.admin");
    let admin_key = req.admin_key.as_deref().map(str::trim);
    if let Some(key) = admin_key.filter(|key| !key.is_empty())
        && let Err(e) = save_provider_keychain_secret(&admin_id, key)
    {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("The admin key could not be saved: {e}") })))
            .into_response();
    }

    let tier = req
        .provider_tier
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| matches!(s.as_str(), "local" | "open_router" | "frontier"))
        .unwrap_or_default();
    let is_open_weight = req.is_open_weight || matches!(tier.as_str(), "local" | "open_router");
    let existing_live = state.find_provider(&id);
    let mut provider = ProviderInstanceConfig {
        id: id.clone(),
        display_name: req.display_name.trim().to_string(),
        driver,
        enabled: req.enabled,
        is_open_weight,
        provider_tier: tier,
        base_url: base_url.map(String::from),
        binary_path: existing_live.as_ref().and_then(|p| p.binary_path.clone()),
        home_path: existing_live.as_ref().and_then(|p| p.home_path.clone()),
        default_model: req.default_model.trim().to_string(),
        allowed_models: if req.allowed_models.is_empty() { vec![req.default_model.trim().to_string()] } else { req.allowed_models },
        extra_body: existing_live.and_then(|p| p.extra_body),
        api_key_ref,
    };
    provider.provider_tier = nb_core::infer_provider_tier(&provider);
    // Another account at the maker: its login has to be apart from the one that is there. One that had an address until now
    // has no folder yet.
    if provider.home_path.is_none()
        && !matches!(id.as_str(), "claude-code" | "codex")
        && !id.contains("-hub")
        && provider.base_url.is_none()
        && matches!(provider.driver, nb_core::ProviderDriverKind::ClaudeCli | nb_core::ProviderDriverKind::CodexCli)
    {
        let home = nb_core::nb_home_dir().join("accounts").join(&id);
        if let Err(e) = nb_core::files::private_folder(&home) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("The account has no folder: {e}") })))
                .into_response();
        }
        provider.home_path = Some(home.display().to_string());
    }
    // Nobody can guess what a local server calls its models.
    if req.id.is_none()
        && provider.provider_tier == "local"
        && let Ok(models) = nb_providers::discover_openai_models(&provider).await
        && !models.iter().any(|model| model.id == provider.default_model)
        && let Some(first) = models.first()
    {
        provider.default_model = first.id.clone();
        provider.allowed_models = vec![first.id.clone()];
    }

    {
        let mut cfg = nb_core::edit_user_settings();
        cfg.disabled_provider_ids.retain(|x| x != &id);
        if !req.enabled {
            cfg.disabled_provider_ids.push(id.clone());
        }
        cfg.custom_providers.retain(|p| p.id != id);
        cfg.custom_providers.push(provider.clone());
        match admin_key {
            Some("") => drop(cfg.admin_key_refs.remove(&id)),
            Some(_) => drop(cfg.admin_key_refs.insert(id.clone(), format!("keychain:dev.nbcode.provider.{admin_id}"))),
            None => {}
        }
        if let Err(e) = save_user_settings(&cfg) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
    }
    if admin_key == Some("")
        && let Err(e) = forget_admin_key(&id).await
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("The admin key is not used any more, but still saved: {e}") })),
        )
            .into_response();
    }

    let refreshed = crate::orchestrator::discover_all_providers();
    *state.providers.write().expect("providers lock") = refreshed;
    state.bump_ui_version();
    invalidate_balance_cache();
    Json(json!({ "provider": provider })).into_response()
}

pub(super) async fn settings_delete_provider_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    if nb_core::agents::added_agent(&id).is_some() {
        return crate::coding_agents::remove(State(state), Path(id)).await;
    }
    let (saved, had_admin_key) = {
        let mut cfg = nb_core::edit_user_settings();
        let had_admin_key = cfg.admin_key_refs.remove(&id).is_some();
        let at = cfg.custom_providers.iter().position(|p| p.id == id);
        let saved = at.map(|at| cfg.custom_providers.remove(at));
        if saved.is_none() && !cfg.disabled_provider_ids.contains(&id) {
            cfg.disabled_provider_ids.push(id.clone());
        }
        if let Err(e) = save_user_settings(&cfg) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
        (saved, had_admin_key)
    };
    *state.providers.write().expect("providers lock") = crate::orchestrator::discover_all_providers();
    state.bump_ui_version();
    invalidate_balance_cache();

    let service = format!("dev.nbcode.provider.{id}");
    let had_key = saved.is_some_and(|p| p.api_key_ref == Some(format!("keychain:{service}")));
    let key_error =
        if had_key { crate::keychain_vault::delete_keychain_secret(&service, &id).await.err().map(|e| e.to_string()) } else { None };
    let key_error = match key_error {
        None if had_admin_key => forget_admin_key(&id).await.err().map(|e| e.to_string()),
        other => other,
    };
    // One that is found automatically can only be turned off: it would come back at the next start.
    let removed = state.find_provider(&id).is_none();
    Json(json!({ "ok": true, "removed": removed, "key_error": key_error })).into_response()
}

pub(super) async fn settings_test_provider_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let Some(provider) = state.find_provider(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "provider not found" }))).into_response();
    };
    let start = std::time::Instant::now();
    let (ok, message, models) = match provider_models::check(&provider).await {
        Ok((message, models)) => (true, message, models),
        Err(e) => (false, format!("{e:#}"), 0),
    };
    Json(json!({
        "ok": ok,
        "latency_ms": start.elapsed().as_millis() as u64,
        "models_found": models,
        "message": message,
    }))
    .into_response()
}

pub(super) async fn settings_save_local_node_api(
    State(state): State<Arc<AppState>>,
    Json(mut node): Json<LocalNodeConfig>,
) -> impl IntoResponse {
    if node.id.trim().is_empty() {
        node.id = new_id("lnode");
    }
    let mut cfg = nb_core::edit_user_settings();
    cfg.local_nodes.retain(|n| n.id != node.id);
    cfg.local_nodes.push(node);
    cfg.local_nodes.sort_by_key(|node| std::cmp::Reverse(node.priority));
    if let Err(e) = save_user_settings(&cfg) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }
    let refreshed = crate::orchestrator::discover_all_providers();
    *state.providers.write().expect("providers lock") = refreshed;
    state.bump_ui_version();
    Json(json!({ "nodes": cfg.local_nodes })).into_response()
}

pub(super) async fn settings_delete_local_node_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let mut cfg = nb_core::edit_user_settings();
    cfg.local_nodes.retain(|n| n.id != id);
    if let Err(e) = save_user_settings(&cfg) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }
    let refreshed = crate::orchestrator::discover_all_providers();
    *state.providers.write().expect("providers lock") = refreshed;
    state.bump_ui_version();
    Json(json!({ "nodes": cfg.local_nodes })).into_response()
}

pub(super) async fn settings_test_local_node_api(Path(id): Path<String>) -> impl IntoResponse {
    let cfg = load_user_settings();
    let Some(node) = cfg.local_nodes.into_iter().find(|n| n.id == id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "local node not found" }))).into_response();
    };
    let start = std::time::Instant::now();
    let base = node.base_url.trim().trim_end_matches('/');
    let url = if base.ends_with("/v1") { format!("{base}/models") } else { format!("{base}/v1/models") };
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(5)).build().unwrap_or_default();
    match client.get(&url).send().await {
        Ok(resp) if resp.status().is_success() => {
            let val: Value = resp.json().await.unwrap_or_default();
            let count = val.get("data").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(1);
            Json(json!({
                "ok": true,
                "latency_ms": start.elapsed().as_millis() as u64,
                "models_found": count,
                "message": format!("Online · {count} models · {}ms", start.elapsed().as_millis()),
            }))
            .into_response()
        }
        Ok(resp) => Json(json!({
            "ok": false,
            "latency_ms": start.elapsed().as_millis() as u64,
            "models_found": 0,
            "message": format!("HTTP {} from {url}", resp.status()),
        }))
        .into_response(),
        Err(e) => Json(json!({
            "ok": false,
            "latency_ms": start.elapsed().as_millis() as u64,
            "models_found": 0,
            "message": format!("Unreachable: {e}"),
        }))
        .into_response(),
    }
}

pub(super) async fn settings_save_harness_api(
    State(state): State<Arc<AppState>>,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    by: ByAgent,
    Json(mut harness): Json<HarnessConfig>,
) -> impl IntoResponse {
    harness.auto_compact_percent = nb_core::sanitize_auto_compact_percent(harness.auto_compact_percent);
    let mut cfg = nb_core::edit_user_settings();
    let decides = |harness: &HarnessConfig| (harness.default_full_bypass, harness.fleet_harness_dir.clone(), harness.remember_corrections);
    let unchanged = decides(&cfg.harness) == decides(&harness);
    if let Err(refused) = keep_autonomy(by_agent, unchanged) {
        return refused.into_response();
    }
    if let Err(refused) = keep_sandbox(by, cfg.harness.default_sandbox_mode == harness.default_sandbox_mode) {
        return refused.into_response();
    }
    cfg.harness = harness.clone();
    match save_user_settings(&cfg) {
        Ok(()) => {
            state.emit_ws_event("", "", json!({ "type": "settings_updated" }));
            Json(json!({ "harness": harness })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct SavePrivacyReq {
    pub(super) local_training_capture: bool,
    pub(super) google_drive_sync_enabled: bool,
    pub(super) rclone_remote: String,
    #[serde(default)]
    pub(super) training_destination: Option<String>,
    #[serde(default)]
    pub(super) local_export_folder: Option<String>,
}

pub(super) async fn settings_save_privacy_api(State(state): State<Arc<AppState>>, Json(req): Json<SavePrivacyReq>) -> impl IntoResponse {
    let mut cfg = nb_core::edit_user_settings();
    let before = cfg.privacy.clone();
    cfg.privacy.external_telemetry = false;
    cfg.privacy.local_training_capture = req.local_training_capture;
    cfg.privacy.rclone_remote = req.rclone_remote.trim().to_string();
    if let Some(folder) = req.local_export_folder {
        cfg.privacy.local_export_folder = folder.trim().to_string();
    }
    let dest = match req.training_destination.as_deref().map(str::trim) {
        Some("folder") => "folder",
        Some("rclone") => "rclone",
        Some("local") => "local",
        _ if req.google_drive_sync_enabled => "rclone",
        _ => "local",
    };
    cfg.privacy.training_destination = dest.to_string();
    cfg.privacy.google_drive_sync_enabled = dest == "rclone";
    match save_user_settings(&cfg).and_then(|()| state.training.place_changed(&before, &cfg.privacy)) {
        Ok(()) => Json(json!({ "privacy": cfg.privacy })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn tailscale_status_api(Query(q): Query<RefreshQuery>) -> impl IntoResponse {
    Json(discover_tailscale_cached(q.refresh.unwrap_or(false)).await)
}

#[derive(Deserialize)]
pub(super) struct TailscaleConfigReq {
    pub(super) tailscale_bind_enabled: Option<bool>,
    pub(super) default_thread_host: Option<String>,
    pub(super) manual_peers: Option<Vec<String>>,
}

pub(super) async fn tailscale_config_api(Json(req): Json<TailscaleConfigReq>) -> impl IntoResponse {
    let peers_changed = req.manual_peers.is_some();
    let cfg = {
        let mut cfg = nb_core::edit_user_settings();
        if let Some(b) = req.tailscale_bind_enabled {
            cfg.tailscale_bind_enabled = b;
        }
        if let Some(host) = req.default_thread_host {
            let norm = host.trim().to_lowercase();
            cfg.default_thread_host = if norm.is_empty() { "mac".into() } else { norm };
        }
        if let Some(peers) = req.manual_peers {
            cfg.manual_peers = peers.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        }
        if let Err(e) = save_user_settings(&cfg) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
        cfg.finish()
    };
    // Fast-path: updating default_thread_host or bind toggle updates cached status in <1ms without blocking on peer probes
    if !peers_changed
        && let Some(lock) = TAILSCALE_CACHE.get()
        && let Ok(mut guard) = lock.write()
        && let Some((ts, ref mut val)) = *guard
    {
        val.tailscale_bind_enabled = cfg.tailscale_bind_enabled;
        val.default_thread_host = cfg.default_thread_host.clone();
        let snapshot = val.clone();
        let _ = ts;
        return Json(snapshot).into_response();
    }
    Json(discover_tailscale_cached(peers_changed).await).into_response()
}

/// Exports a non-secret canonical sync bundle over Tailscale (projects + remotes + checkouts + MCP configs + local nodes + harness).
pub(super) async fn tailscale_bundle_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let cfg = load_user_settings();
    let ts = discover_tailscale_status(&cfg, 7337).await;
    let host_name = ts.self_hostname.unwrap_or_else(|| "mac".into());
    let projects = state.store.list_projects().unwrap_or_default();
    let checkouts = state.store.list_all_project_checkouts().unwrap_or_default();
    let mcps = state.mcp.list();
    let proj_entries: Vec<Value> = fingerprints(projects)
        .await
        .iter()
        .map(|(p, fp)| {
            json!({
                "title": fp.clean_title,
                "canonical_key": fp.canonical_key,
                "canonical_slug": fp.canonical_slug,
                "git_remote": fp.git_remote,
                "host": host_name,
                "workspace_root": p.workspace_root,
                "branch": fp.branch,
                "dirty_files": fp.dirty_files,
                "pinned": p.pinned,
                "master_enabled": p.master_enabled,
            })
        })
        .collect();
    Json(json!({
        "host": host_name,
        "generated_at": Utc::now().to_rfc3339(),
        "projects": proj_entries,
        "checkouts": checkouts,
        "mcps": mcps,
        "local_nodes": cfg.local_nodes,
        "harness": cfg.harness,
    }))
}

#[derive(Deserialize)]
pub(super) struct TailscaleSyncReq {
    pub(super) peer_url: String,
}

pub(super) async fn tailscale_apply_api(State(state): State<Arc<AppState>>, Json(bundle): Json<Value>) -> impl IntoResponse {
    let applied = apply_peer_bundle(&state, &bundle).await;
    Json(applied)
}

pub(super) async fn tailscale_sync_api(State(state): State<Arc<AppState>>, Json(req): Json<TailscaleSyncReq>) -> impl IntoResponse {
    let peer = req.peer_url.trim().trim_end_matches('/').to_string();
    if peer.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "peer_url required" }))).into_response();
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        // Following a peer's redirect would let it send requests as this Mac.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default();

    // 1. Pull peer's canonical bundle and merge into our local canonical registry
    let pull_url = format!("{peer}/api/tailscale/bundle");
    let pulled = match client.get(&pull_url).send().await {
        Ok(r) if r.status().is_success() => match r.json::<Value>().await {
            Ok(v) => v,
            Err(e) => {
                return (StatusCode::BAD_GATEWAY, Json(json!({ "error": format!("Invalid bundle from {peer}: {e}") }))).into_response();
            }
        },
        Ok(r) => {
            return (StatusCode::BAD_GATEWAY, Json(json!({ "error": format!("Peer {peer} returned HTTP {}", r.status()) })))
                .into_response();
        }
        Err(e) => {
            return (StatusCode::BAD_GATEWAY, Json(json!({ "error": format!("Cannot reach NB Code on {peer}: {e}") }))).into_response();
        }
    };

    let stats = apply_peer_bundle(&state, &pulled).await;

    // 2. Push our own bundle back so sync is 1-click bidirectional!
    let my_cfg = load_user_settings();
    let ts = discover_tailscale_status(&my_cfg, 7337).await;
    let my_host = ts.self_hostname.unwrap_or_else(|| "mac".into());
    let my_projects = state.store.list_projects().unwrap_or_default();
    let my_entries: Vec<Value> = fingerprints(my_projects)
        .await
        .iter()
        .map(|(p, fp)| {
            json!({
                "title": fp.clean_title,
                "canonical_key": fp.canonical_key,
                "canonical_slug": fp.canonical_slug,
                "git_remote": fp.git_remote,
                "host": my_host,
                "workspace_root": p.workspace_root,
                "branch": fp.branch,
                "dirty_files": fp.dirty_files,
                "pinned": p.pinned,
                "master_enabled": p.master_enabled,
            })
        })
        .collect();
    let push_payload = json!({
        "host": my_host,
        "generated_at": Utc::now().to_rfc3339(),
        "projects": my_entries,
        "checkouts": state.store.list_all_project_checkouts().unwrap_or_default(),
        "mcps": state.mcp.list(),
        "local_nodes": my_cfg.local_nodes,
        "harness": my_cfg.harness,
    });
    let _ = client.post(format!("{peer}/api/tailscale/apply")).json(&push_payload).send().await;

    record_peer_sync_time(&peer);
    Json(json!({
        "ok": true,
        "peer_url": peer,
        "projects_synced": stats["projects_synced"],
        "checkouts_synced": stats["checkouts_synced"],
        "mcps_synced": stats["mcps_synced"],
        "message": format!(
            "Synced with {} ({} checkouts linked, {} MCP servers added, turned off until you review them)",
            peer, stats["checkouts_synced"], stats["mcps_synced"]
        ),
    }))
    .into_response()
}

/// Waits for Git where that holds nothing up.
pub(super) async fn fingerprints(projects: Vec<Project>) -> Vec<(Project, nb_core::WorkspaceFingerprint)> {
    let look = move || {
        let look = |project: Project| {
            let print = nb_core::fingerprint_project(&project, 0);
            (project, print)
        };
        projects.into_iter().map(look).collect()
    };
    // None at all would look as if there were no projects.
    tokio::task::spawn_blocking(look).await.unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()))
}

pub(super) async fn apply_peer_bundle(state: &AppState, bundle: &Value) -> Value {
    let prints = fingerprints(state.store.list_projects().unwrap_or_default()).await;
    let mut by_key: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut by_slug: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for (p, fp) in &prints {
        by_key.insert(fp.canonical_key.clone(), p.id.clone());
        by_slug.insert(fp.canonical_slug.clone(), p.id.clone());
    }

    let now = Utc::now().to_rfc3339();
    let mut projects_synced = 0usize;
    let mut checkouts_synced = 0usize;
    let peer_host = bundle["host"].as_str().unwrap_or("peer").to_string();

    if let Some(arr) = bundle["projects"].as_array() {
        for item in arr {
            let key = item["canonical_key"].as_str().unwrap_or("");
            let slug = item["canonical_slug"].as_str().unwrap_or("");
            let root = item["workspace_root"].as_str().unwrap_or("");
            if root.is_empty() {
                continue;
            }
            if let Some(pid) = by_key.get(key).or_else(|| by_slug.get(slug)) {
                projects_synced += 1;
                let chk = ProjectCheckout {
                    id: new_id("chk"),
                    project_id: pid.clone(),
                    host: item["host"].as_str().unwrap_or(&peer_host).to_string(),
                    workspace_root: root.to_string(),
                    role: "mirror".into(),
                    git_remote: item["git_remote"].as_str().map(String::from),
                    branch: item["branch"].as_str().map(String::from),
                    dirty_files: item["dirty_files"].as_u64().unwrap_or(0) as usize,
                    last_commit_ago: None,
                    last_seen_at: now.clone(),
                };
                if state.store.upsert_project_checkout(&chk).is_ok() {
                    checkouts_synced += 1;
                }
            }
        }
    }

    // MCP servers this Mac doesn't have yet. They can run commands and give agents instructions, so
    // they stay off until someone here has looked at them.
    let mut mcps_synced = 0usize;
    for m in bundle["mcps"].as_array().into_iter().flatten() {
        let Ok(server) = serde_json::from_value::<nb_core::McpServerConfig>(m.clone()) else { continue };
        let key = |name: &str| name.to_lowercase().replace('_', "-");
        if state.mcp.list().iter().any(|known| key(&known.name) == key(&server.name)) {
            continue;
        }
        let saved = state.mcp.save_custom(SaveMcpReq {
            name: server.name,
            enabled: false,
            transport: server.transport,
            command: server.command,
            args: server.args,
            url: server.url,
            bearer_token: None,
            env: Default::default(),
        });
        mcps_synced += usize::from(saved.is_ok());
    }

    json!({
        "ok": true,
        "projects_synced": projects_synced,
        "checkouts_synced": checkouts_synced,
        "mcps_synced": mcps_synced,
    })
}

// ---------------------------------------------------------------------------
// LIVE FRONTIER CLI MONITOR, FRONTIER MODEL OFFERS & CUSTOM APP UPDATER API
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(super) struct UpdatesQuery {
    pub(super) force: Option<bool>,
}

pub(super) async fn updates_status_api(State(state): State<Arc<AppState>>, Query(q): Query<UpdatesQuery>) -> impl IntoResponse {
    let summary = updater::get_updates_status(state, q.force.unwrap_or(false)).await;
    Json(summary)
}

pub(super) async fn updates_preferences_api(State(state): State<Arc<AppState>>, Json(prefs): Json<UpdatePreferences>) -> impl IntoResponse {
    match updater::save_update_preferences(prefs) {
        Ok(saved) => {
            let summary = updater::get_updates_status(state, false).await;
            Json(json!({ "ok": true, "preferences": saved, "summary": summary })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct WhatsNewAckReq {
    pub(super) version: Option<String>,
}

pub(super) async fn updates_whats_new_ack_api(State(state): State<Arc<AppState>>, Json(req): Json<WhatsNewAckReq>) -> impl IntoResponse {
    match updater::acknowledge_whats_new(req.version) {
        Ok(prefs) => {
            let summary = updater::get_updates_status(state, false).await;
            Json(json!({ "ok": true, "preferences": prefs, "summary": summary })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct DismissNoticeReq {
    pub(super) version: String,
}

pub(super) async fn updates_notice_dismiss_api(State(state): State<Arc<AppState>>, Json(req): Json<DismissNoticeReq>) -> impl IntoResponse {
    match updater::dismiss_update_notice(req.version) {
        Ok(prefs) => {
            let summary = updater::get_updates_status(state, false).await;
            Json(json!({ "ok": true, "preferences": prefs, "summary": summary })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn updates_cli_run_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    match updater::run_cli_update(state.clone(), &id).await {
        Ok(exec) => {
            let summary = updater::get_updates_status(state, false).await;
            Json(json!({ "ok": exec.ok, "execution": exec, "summary": summary })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn updates_cli_run_all_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let executions = updater::run_all_cli_updates(state.clone()).await;
    let all_ok = executions.iter().all(|e| e.ok);
    let summary = updater::get_updates_status(state, false).await;
    Json(json!({ "ok": all_ok, "executions": executions, "summary": summary }))
}

#[derive(Deserialize)]
pub(super) struct ApplyModelOfferItem {
    pub(super) provider_id: String,
    pub(super) model_id: String,
}

#[derive(Deserialize)]
pub(super) struct ApplyModelsReq {
    pub(super) models: Vec<ApplyModelOfferItem>,
}

pub(super) async fn updates_models_apply_api(State(state): State<Arc<AppState>>, Json(req): Json<ApplyModelsReq>) -> impl IntoResponse {
    let targets: Vec<(String, String)> = req.models.into_iter().map(|m| (m.provider_id, m.model_id)).collect();
    match updater::apply_frontier_model_offers(state, targets).await {
        Ok((added, summary)) => Json(json!({ "ok": true, "added": added, "summary": summary })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn updates_swap_status_api() -> impl IntoResponse {
    Json(updater::get_swap_status())
}

pub(super) async fn voice_status_api() -> impl IntoResponse {
    Json(crate::voice::voice_status_async().await)
}

pub(super) async fn voice_riku_api() -> impl IntoResponse {
    Json(crate::voice::riku_offer().await)
}

pub(super) async fn voice_riku_download_api() -> impl IntoResponse {
    match crate::voice::riku_download().await {
        Ok(reply) => Json(reply).into_response(),
        Err(error) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Riku couldn't be downloaded. {error:#}") }))).into_response()
        }
    }
}

pub(super) async fn voice_transcribe_api(Json(req): Json<crate::voice::TranscribeReq>) -> impl IntoResponse {
    match crate::voice::transcribe_audio(req).await {
        Ok(val) => Json(val).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn voice_speak_api(Json(req): Json<crate::voice::SpeakReq>) -> impl IntoResponse {
    match crate::voice::speak_text(req).await {
        Ok(val) => Json(val).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn updates_app_install_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match updater::install_app_update(state).await {
        Ok(res) => Json(res).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}
