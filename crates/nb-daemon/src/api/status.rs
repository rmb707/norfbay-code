#[allow(unused_imports)]
use super::*;

/// Someone without a key learns only which version answers. An update waits for that, and a page left open from the
/// version before loads itself again when it sees it.
pub(super) const HEALTH_FOR_ALL: [&str; 9] =
    ["ok", "allowed", "name", "version", "build_sha", "role", "web_dist_sha", "frontend_backend_matched", "pid"];

pub(super) async fn health(
    State(state): State<Arc<AppState>>,
    stranger: Option<axum::Extension<Stranger>>,
    device: Option<axum::Extension<crate::devices::AllowedDevice>>,
) -> Json<Value> {
    let active_thread_ids = state.active_run_thread_ids();
    let active_runs = active_thread_ids.len();
    let running_lanes = state.store.count_running_lanes();
    let build_sha = env!("NB_BUILD_SHA");
    let web_dist_sha = read_web_dist_build_sha(&state.web_dist_dir);
    let frontend_backend_matched = web_dist_sha.as_deref().map(|s| s.eq_ignore_ascii_case(build_sha)).unwrap_or(true);
    static ROLE: OnceLock<String> = OnceLock::new();
    let role = ROLE.get_or_init(|| std::env::var("NB_CODE_ROLE").unwrap_or_else(|_| "live".into())).as_str();
    let aqua_session = state.aqua_health.snapshot();
    let governor = crate::governor::snapshot();
    let mut health = json!({
        "ok": true,
        "allowed": stranger.is_none(),
        "trusted_by_owner":device.is_some_and(|d|d.owner_only()),
        "name": "NB Code (NorfBay Code)",
        "version": env!("CARGO_PKG_VERSION"),
        "build_sha": build_sha,
        "build_time": env!("NB_BUILD_TIME"),
        "role": role,
        "web_dist_dir": state.web_dist_dir.display().to_string(),
        "web_dist_sha": web_dist_sha,
        "frontend_backend_matched": frontend_backend_matched,
        "pid": std::process::id(),
        "db_dir": nb_core::nb_home_dir().display().to_string(),
        "obsidian_connected": state.obsidian.is_some(),
        "repowise_available": state.repowise.is_available(),
        "active_runs": active_runs,
        "active_thread_ids": active_thread_ids,
        "running_lanes": running_lanes,
        "safe_to_swap": active_runs == 0 && running_lanes == 0,
        "aqua_session": aqua_session,
        "governor": governor,
    });
    if let Some(facts) = health.as_object_mut().filter(|_| stranger.is_some()) {
        facts.retain(|name, _| HEALTH_FOR_ALL.contains(&name.as_str()));
    }
    Json(health)
}

#[derive(Deserialize, Default)]
pub(super) struct PrepareAquaRespawnReq {
    #[serde(default)]
    pub(super) reason: Option<String>,
}

pub(super) async fn prepare_aqua_respawn_api(State(state): State<Arc<AppState>>, body: Option<Json<PrepareAquaRespawnReq>>) -> Json<Value> {
    let reason = body.and_then(|Json(r)| r.reason);
    tracing::warn!(
        reason = ?reason,
        "Preparing daemon for live macOS Aqua session respawn; checkpointing active chats and lanes"
    );
    let checkpoint = state.snapshot_and_pause_for_restart(env!("CARGO_PKG_VERSION"), Some("aqua_session_heal"), reason.as_deref());
    Json(json!({
        "ok": true,
        "checkpointed_threads": checkpoint.threads.len(),
        "checkpointed_lanes": checkpoint.lanes.len(),
        "reason": reason,
    }))
}

#[derive(Deserialize, Default)]
pub(super) struct PrepareUpdateRestartReq {
    #[serde(default)]
    pub(super) target_version: Option<String>,
}

pub(super) async fn prepare_update_restart_api(
    State(state): State<Arc<AppState>>,
    body: Option<Json<PrepareUpdateRestartReq>>,
) -> Json<Value> {
    let target_version = body
        .and_then(|Json(r)| r.target_version)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    tracing::info!(
        target_version = %target_version,
        "Preparing daemon for checkpoint-and-resume update restart"
    );
    let checkpoint = state.snapshot_and_pause_for_update(&target_version);
    Json(json!({
        "ok": true,
        "target_version": target_version,
        "checkpointed_threads": checkpoint.threads.len(),
        "checkpointed_lanes": checkpoint.lanes.len(),
    }))
}

pub(super) fn normalize_preferred_pool(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
}

pub(super) fn provider_matches_pool(provider_id: &str, pool: &str) -> bool {
    let p = provider_id.to_lowercase();
    let q = pool.to_lowercase();
    p == q || p.starts_with(&q)
}

pub(super) async fn resolve_live_frontier_orchestrator(
    state: &AppState,
    gov: &ModelGovernanceConfig,
    requested_effort: &str,
    task_hint: Option<&str>,
    preferred_pool: Option<&str>,
    preferred_model: Option<&str>,
) -> Result<RouteRecommendation, String> {
    let providers = state.providers.read().expect("providers lock").clone();
    let cluster = fetch_live_status_cached(state).await;
    let clean_pool = normalize_preferred_pool(preferred_pool);
    let clean_model = normalize_preferred_pool(preferred_model);

    // Collect ONLY enabled Frontier providers that have at least one enabled model under user toggles
    let mut eligible_ids: Vec<String> = providers
        .iter()
        .filter(|p| p.enabled && p.provider_tier == "frontier")
        .filter(|p| {
            let mut candidates = p.allowed_models.clone();
            if !p.default_model.is_empty() && !candidates.contains(&p.default_model) {
                candidates.insert(0, p.default_model.clone());
            }
            if candidates.is_empty() { true } else { candidates.iter().any(|m| gov.is_model_enabled(&p.id, m)) }
        })
        .map(|p| p.id.clone())
        .collect();

    if let Some(pool) = clean_pool {
        let pool_matches: Vec<String> = eligible_ids.iter().filter(|id| provider_matches_pool(id, pool)).cloned().collect();
        if !pool_matches.is_empty() {
            eligible_ids = pool_matches;
        }
    }

    // 1. Prefer canonical warm :4100 /fleet/orchestrate-plan (~1ms), strictly gated by user toggles!
    if !eligible_ids.is_empty()
        && let Some(plan) = fleet_harness::orchestrate_plan_4100(&eligible_ids, task_hint, clean_pool, clean_model).await
        && let Some(master) = plan.get("resolvedMaster").or_else(|| plan.get("master"))
        && let Some(pid) = master.get("providerId").and_then(|v| v.as_str())
        && eligible_ids.iter().any(|x| x == pid)
        && let Some(p) = providers.iter().find(|x| x.id == pid && x.enabled)
    {
        let raw_model = nb_core::sanitize_model_id(
            clean_model.or_else(|| master.get("model").and_then(|v| v.as_str()).filter(|s| !s.is_empty())).unwrap_or(&p.default_model),
        );
        let chosen_model = if gov.is_model_enabled(pid, &raw_model) {
            Some(raw_model)
        } else {
            provider_models::known(p).into_iter().find(|m| gov.is_model_enabled(pid, m))
        };
        if let Some(model) = chosen_model {
            let pct_txt = master
                .get("remainingPercent")
                .and_then(|v| v.as_f64())
                .map(|v| format!("{}% remaining", v.round() as i64))
                .unwrap_or_else(|| "healthy".into());
            return Ok(RouteRecommendation {
                provider_id: pid.to_string(),
                model: model.clone(),
                effort: gov.resolve_effort(requested_effort),
                tier: "frontier".into(),
                reason: format!("Frontier Orchestrator (:4100) -> {} / {} ({pct_txt})", p.display_name, provider_models::name(&model)),
            });
        }
    }

    // 2. Instant offline Rust fallback with exact same governance & preferred pool enforcement
    if let Some(pool) = clean_pool {
        let filtered: Vec<ProviderInstanceConfig> = providers.iter().filter(|p| provider_matches_pool(&p.id, pool)).cloned().collect();
        if !filtered.is_empty() {
            return resolve_frontier_orchestrator(&cluster, &filtered, gov, requested_effort);
        }
    }
    resolve_frontier_orchestrator(&cluster, &providers, gov, requested_effort)
}

pub(super) async fn orchestrator_resolve_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let cfg = load_user_settings();
    match resolve_live_frontier_orchestrator(&state, &cfg.model_governance, &cfg.harness.default_effort, None, None, None).await {
        Ok(rec) => Json(json!({ "ok": true, "resolved": rec })).into_response(),
        Err(err) => Json(json!({ "ok": false, "resolved": null, "error": err })).into_response(),
    }
}

pub(super) async fn sandbox_status_api() -> Json<Value> {
    Json(json!(nb_providers::sandbox::sandbox_status()))
}

/// Counts all that is kept for training, so it is off the threads that answer everyone else.
pub(crate) async fn training_now(state: &AppState) -> nb_training::DriveSyncStatus {
    let training = state.training.clone();
    tokio::task::spawn_blocking(move || training.status()).await.expect("the training status")
}

#[derive(Deserialize)]
pub(super) struct StatusQuery {
    /// Leaves out what is left of the subscriptions and accounts until that is known. Asking takes seconds after a start.
    #[serde(default)]
    pub(super) at_once: bool,
}

pub(super) async fn system_status(State(state): State<Arc<AppState>>, Query(q): Query<StatusQuery>) -> Json<Value> {
    let limits = if q.at_once && !LIMITS_KNOWN.load(Ordering::SeqCst) {
        None
    } else {
        let cluster = fetch_live_status_cached(&state).await;
        let providers = state.providers.read().expect("providers lock").clone();
        let balances = fetch_provider_balances_cached(providers).await;
        let cfg = load_user_settings();
        let preview = resolve_live_frontier_orchestrator(&state, &cfg.model_governance, &cfg.harness.default_effort, None, None, None);
        Some((cluster, balances, preview.await.ok()))
    };
    let training = training_now(&state).await;
    let providers = state.providers.read().expect("providers lock").clone();
    let cfg = load_user_settings();
    let pending_approvals = state.store.list_pending_approvals().unwrap_or_default().len();
    let browser_sessions = state.browser.list_sessions().await;
    let browser_checkpoints = state.browser.list_checkpoints().await;
    let pending_secret_prompts = state.keychain_hub.list_pending();
    let computer_targets = state.computer.list_targets();
    let mcps = state.mcp.list();
    let mcp_enabled = mcps.iter().filter(|m| m.enabled).count();
    let mut status = json!({
        "training": training,
        "sandbox": nb_providers::sandbox::sandbox_status(),
        "boat_configured": crate::away::machines::is_set_up(),
        "router_configured": crate::fleet_harness::fleet_proxy_origin().is_some(),
        "providers": with_capabilities(providers),
        "model_names": crate::coding_agents::model_names(),
        "model_governance": cfg.model_governance,
        "auto_compact": cfg.harness.auto_compact,
        "auto_compact_percent": cfg.harness.auto_compact_percent,
        "favorite_models": cfg.favorite_models,
        "own_models": cfg.own_models,
        "takes_messages_once": true,
        "roster": state.roster,
        "pending_approvals": pending_approvals,
        "obsidian_vault": state.obsidian.as_ref().map(|o| o.vault_root.display().to_string()),
        "repowise_available": state.repowise.is_available(),
        "browser_available": state.browser.executable_path().is_some(),
        "browser_binary": state.browser.executable_path().map(|p| p.display().to_string()),
        "active_thread_ids": state.active_run_thread_ids(),
        "tells_changes": true,
        "active_browser_sessions": browser_sessions.iter().filter(|tab| tab.beside.is_none() && !tab.asleep).count(),
        "browser_checkpoints": browser_checkpoints,
        "pending_secret_prompts": pending_secret_prompts,
        "active_browser_profile_id": active_browser_profile_id(),
        "computer_available": state.computer.is_available(),
        "computer_targets": computer_targets,
        "mcp_total": mcps.len(),
        "mcp_enabled": mcp_enabled,
    });
    if let Some((cluster, balances, preview)) = limits {
        status["cluster"] = json!(cluster);
        status["provider_balances"] = json!(balances);
        status["orchestrator_preview"] = json!(preview);
    }
    Json(status)
}

pub(super) async fn list_agents(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({ "agents": state.roster }))
}

#[derive(Deserialize)]
pub(super) struct SwitchyardReq {
    pub(super) role: AgentRole,
    pub(super) prompt: String,
    pub(super) failed_attempts: Option<u32>,
}

pub(super) async fn switchyard_route_api(State(state): State<Arc<AppState>>, Json(req): Json<SwitchyardReq>) -> Json<Value> {
    let status = fetch_live_status_cached(&state).await;
    let providers = state.providers.read().expect("providers lock").clone();
    let gov = load_user_settings().model_governance;
    let rec = recommend_route(req.role, &req.prompt, req.failed_attempts.unwrap_or(0), &status, &providers, &gov);
    Json(json!({ "recommendation": rec }))
}

pub(super) async fn resolve_live_persistent_orchestrator(
    state: &AppState,
    gov: &ModelGovernanceConfig,
    requested_effort: &str,
    task_hint: Option<&str>,
) -> Result<RouteRecommendation, String> {
    let eff = gov.resolve_effort(if requested_effort.trim().is_empty() { "high" } else { requested_effort });
    if let Some(plan) = fleet_harness::orchestrate_persistent_plan_4100(task_hint).await
        && let Some(master) = plan.get("master")
    {
        let raw_pid = master.get("providerId").and_then(|v| v.as_str()).unwrap_or("fleet-trustedrouter");
        let mapped_pid = match raw_pid {
            "fleet-harness" | "open-router" | "trustedrouter" => "fleet-trustedrouter",
            other => other,
        };
        if let Some(p) = state.find_provider(mapped_pid).filter(|p| p.enabled) {
            let model = master
                .get("model")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty() && *s != "open-router")
                .map(String::from)
                .unwrap_or_else(|| p.default_model.clone());
            let reason = master
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("Persistent Orchestrator (∞): Local Cluster × TrustedRouter")
                .to_string();
            return Ok(RouteRecommendation { provider_id: p.id, model, effort: eff, tier: "open_router".into(), reason });
        }
    }
    for pid in ["fleet-trustedrouter", "fleet-local"] {
        if let Some(p) = state.find_provider(pid).filter(|p| p.enabled) {
            return Ok(RouteRecommendation {
                provider_id: p.id.clone(),
                model: p.default_model.clone(),
                effort: eff,
                tier: p.provider_tier.clone(),
                reason: "Persistent Orchestrator (∞): Local Cluster × TrustedRouter fallback".into(),
            });
        }
    }
    Err("Persistent Orchestrator requires either TrustedRouter or Local Cluster enabled in Settings → Providers.".into())
}

/// What the interface says about a provider's permissions and tools.
pub(super) fn harness_capabilities_for(p: &ProviderInstanceConfig) -> Value {
    let (permissions, tools, subagents) = match p.driver.cli() {
        None if p.driver == nb_core::ProviderDriverKind::AcpAgent => {
            let name = &p.display_name;
            let permissions = format!("Supervised tells {name} to ask you before it runs or changes something; how well it keeps to that is up to {name}. Unsupervised never asks.");
            (permissions, format!("{name}'s own tools, your connectors and NB Code's"), "native_plus_nb_mcp")
        }
        None => (
            "Supervised edits files and runs ordinary commands without asking. It asks before a risky one, such as one that uploads commits, deletes a folder or opens saved keys. Unsupervised never asks.".to_string(),
            "NB Code's tools and your connectors".to_string(),
            "nb_lanes",
        ),
        Some(cli) => {
            let name = cli.name;
            let codex = p.driver == nb_core::ProviderDriverKind::CodexCli;
            let permissions = if codex && !nb_providers::codex_takes_messages_while_it_works(p) {
                "This version of Codex can't ask during a reply. Supervised keeps it inside the project folder and off the network. Unsupervised has no limits. Update Codex to be asked instead.".into()
            } else {
                format!("Supervised shows you what {name} wants to run or change before it does. Unsupervised never asks.")
            };
            (permissions, format!("{name}'s own tools and NB Code's"), "native_plus_nb_mcp")
        }
    };
    json!({
        "enforces_autonomy_policy": true,
        "permission_mode_label": null,
        "permission_detail": permissions,
        "tools_summary": tools,
        "subagent_runtime": subagents,
    })
}

pub(super) fn with_capabilities(providers: Vec<ProviderInstanceConfig>) -> Vec<Value> {
    providers
        .into_iter()
        .map(|p| {
            let caps = harness_capabilities_for(&p);
            let mut val = serde_json::to_value(p).unwrap_or_else(|_| json!({}));
            if let Some(obj) = val.as_object_mut() {
                obj.insert("harness_capabilities".into(), caps);
            }
            val
        })
        .collect()
}

pub(super) async fn list_providers(State(state): State<Arc<AppState>>) -> Json<Value> {
    let mut providers = state.providers.read().expect("providers lock").clone();
    // The settings only have the models someone chose by hand.
    for provider in &mut providers {
        provider.allowed_models = provider_models::known(provider);
    }
    Json(json!({ "providers": with_capabilities(providers) }))
}

/// The provider an older conversation goes on with. Those from T3 Code can name an account that isn't here.
pub(crate) fn canonical_provider_id(state: &AppState, raw: &str) -> String {
    let id = raw.trim();
    let maker = match id {
        "grok" => return "cursor".into(),
        _ if nb_core::fleet().is_local_alias(id) => return "fleet-local".into(),
        _ if id.starts_with("claudeAgent") => nb_core::ProviderDriverKind::ClaudeCli,
        _ if id.starts_with("codex-") => nb_core::ProviderDriverKind::CodexCli,
        _ => return id.into(),
    };
    let providers = state.providers.read().expect("providers lock");
    // One that was turned off stays: another account must not take over without a word.
    if providers.iter().any(|p| p.id == id) {
        return id.into();
    }
    let here = providers.iter().filter(|p| p.driver == maker).max_by_key(|p| p.enabled);
    here.map_or_else(|| id.into(), |p| p.id.clone())
}

pub(super) fn canonical_model_for(provider_id: &str, raw_model: &str) -> String {
    let clean = nb_core::sanitize_model_id(raw_model);
    if provider_id == "cursor" && clean.eq_ignore_ascii_case("default") {
        return "auto".into();
    }
    clean
}

#[derive(Deserialize)]
pub(super) struct AskedModels {
    /// The model to find out more about, when its agent has not described it yet.
    pub(super) describe: Option<String>,
}

pub(super) async fn list_provider_models(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(asked): Query<AskedModels>,
) -> impl IntoResponse {
    let resolved_id = canonical_provider_id(&state, &id);
    let Some(p) = state.find_provider(&resolved_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "provider not found" }))).into_response();
    };

    if p.id == "frontier-orchestrator" {
        let providers = state.providers.read().expect("providers lock").clone();
        let (catalog, status) = tokio::join!(fleet_harness::fleet_catalog_4100(), fetch_live_status_cached(&state));
        let models = provider_models::frontier(catalog.as_ref(), &status, &providers);
        return Json(json!({ "provider_id": id, "live": true, "models": models })).into_response();
    }
    let listed = provider_models::list(&p, asked.describe.as_deref()).await;
    Json(json!({ "provider_id": id, "live": listed.live, "models": listed.models, "error": listed.error })).into_response()
}

#[derive(Deserialize)]
pub(super) struct ListProjectsQuery {
    #[serde(default)]
    pub(super) hidden: bool,
    #[serde(default)]
    pub(super) with_checkouts: bool,
}

pub(super) async fn list_projects(
    State(state): State<Arc<AppState>>,
    asker: Asker,
    Query(q): Query<ListProjectsQuery>,
) -> impl IntoResponse {
    let unrestricted = asker.0 == nb_core::SandboxMode::Off;
    let asked = Instant::now();
    let ver = state.read_version();
    if unrestricted
        && let Ok(cache) = state.read_cache.projects.lock()
        && let Some(hit) = cache.get(&(q.hidden, q.with_checkouts))
        && hit.version.0 == ver.0
    {
        return ([(axum::http::header::CONTENT_TYPE, "application/json")], hit.bytes.clone()).into_response();
    }
    if q.with_checkouts && !q.hidden {
        match state.store.list_projects_with_checkouts() {
            Ok(items) => {
                let projects: Vec<Value> = items
                    .into_iter()
                    .filter(|(project, _)| asker.stays_in(&project.id).is_ok())
                    .map(|(project, checkout_roots)| {
                        let mut v = serde_json::to_value(&project).unwrap_or_default();
                        if let Some(obj) = v.as_object_mut() {
                            obj.insert("checkout_roots".into(), json!(checkout_roots));
                        }
                        v
                    })
                    .collect();
                let payload = json!({ "projects": projects, "has_checkout_roots": true }).to_string();
                let bytes = axum::body::Bytes::from(payload);
                if unrestricted && let Ok(mut cache) = state.read_cache.projects.lock() {
                    cache.insert(
                        (q.hidden, q.with_checkouts),
                        crate::orchestrator::CachedPayload { version: ver, began: asked, bytes: bytes.clone(), etag: String::new() },
                    );
                }
                return ([(axum::http::header::CONTENT_TYPE, "application/json")], bytes).into_response();
            }
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
        }
    }
    match if q.hidden { state.store.list_hidden_projects() } else { state.store.list_projects() } {
        Ok(mut projects) => {
            projects.retain(|project| asker.stays_in(&project.id).is_ok());
            let payload = json!({ "projects": projects }).to_string();
            let bytes = axum::body::Bytes::from(payload);
            if unrestricted && let Ok(mut cache) = state.read_cache.projects.lock() {
                cache.insert(
                    (q.hidden, q.with_checkouts),
                    crate::orchestrator::CachedPayload { version: ver, began: asked, bytes: bytes.clone(), etag: String::new() },
                );
            }
            ([(axum::http::header::CONTENT_TYPE, "application/json")], bytes).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

/// A repository NB Code made came without settings from anyone else.
pub(super) async fn allow_git_programs(root: &std::path::Path) {
    let folder = root.to_path_buf();
    if let Err(e) = tokio::task::spawn_blocking(move || nb_core::git::allow([&*folder])).await.map_err(Into::into).flatten() {
        tracing::warn!("Git hooks and filters stay off in {}: {e:#}", root.display());
    }
}

#[derive(Deserialize)]
pub(super) struct CreateProjectReq {
    pub(super) title: String,
    pub(super) workspace_root: String,
    pub(super) default_provider: Option<String>,
    pub(super) default_model: Option<String>,
    pub(super) default_effort: Option<String>,
    pub(super) autonomy_policy: Option<AutonomyPolicy>,
    #[serde(default)]
    pub(super) sandbox_mode: Option<SandboxMode>,
    pub(super) master_enabled: Option<bool>,
    pub(super) pinned: Option<bool>,
    pub(super) profile_id: Option<String>,
    #[serde(default)]
    pub(super) create_dir: bool,
    #[serde(default)]
    pub(super) init_git: bool,
    /// Clone this repository into `workspace_root`.
    pub(super) clone_url: Option<String>,
    #[serde(default)]
    pub(super) target_host: Option<String>,
}

/// Written out directly: with thousands of threads, building it as a `Value` first takes most of the time.
#[derive(serde::Serialize)]
pub(super) struct WorkspaceTree<'a> {
    pub(super) nodes: &'a [nb_core::ProjectTreeNode],
    pub(super) profiles: &'a [nb_core::WorkspaceProfile],
    pub(super) active_profile_id: Option<&'a str>,
    pub(super) default_thread_host: &'a str,
    pub(super) project_sort: Option<&'a str>,
    pub(super) project_order: &'a [String],
    /// The rows name their models, and must not wait for the status to do it.
    pub(super) model_names: BTreeMap<String, String>,
    pub(super) own_models: Option<&'a nb_core::OwnModels>,
}

pub(super) async fn workspace_tree(State(state): State<Arc<AppState>>, asker: Asker, headers: axum::http::HeaderMap) -> impl IntoResponse {
    let unrestricted = asker.0 == nb_core::SandboxMode::Off;
    let asked = Instant::now();
    let ver = state.read_version();
    let saved = || state.read_cache.tree.lock().ok()?.clone().filter(|entry| entry.payload.answers(asked, ver));
    let mut _turn = None;
    let mut cached_returned: Option<Option<std::time::Instant>> = None;
    if unrestricted {
        if saved().is_none() {
            _turn = Some(state.read_cache.tree_turn.lock().await);
        }
        if let Some(cached) = saved() {
            // Even on a cached response, trigger non-blocking diff-stat freshness checks for active,
            // on-screen, or just-returned folders so edited lines never go stale while an agent works.
            let (on_screen, at_work) = (state.alerts.on_screen(), state.active_run_thread_ids());
            let returned = state.alerts.came_into_view();
            cached_returned = Some(returned);
            let working_threads: std::collections::HashSet<String> = state
                .live_threads
                .read()
                .expect("live_threads lock")
                .iter()
                .filter(|(_, (st, _))| st == "working")
                .map(|(tid, _)| tid.clone())
                .collect();
            for target in &cached.targets {
                let works = target.has_live_inline_lane
                    || target
                        .thread_ids
                        .iter()
                        .any(|tid| at_work.contains(tid) || working_threads.contains(tid) || !nb_providers::left_running(tid).is_empty());
                let used = if target.thread_ids.iter().any(|tid| on_screen.contains(tid)) {
                    Use::Open
                } else if works {
                    Use::Working
                } else {
                    Use::Nobody
                };
                let _ = cached_diff_stats(std::path::Path::new(&target.root), used, returned).await;
            }
            if cached.payload.answers(asked, state.read_version()) {
                return crate::delivery::cached_json_if_changed(&headers, cached.payload.bytes, &cached.payload.etag);
            }
        }
    }
    // Others may have changed something while this one waited for its turn.
    let (began, ver) = (Instant::now(), state.read_version());
    let store = state.store.clone();
    let tree_res = tokio::task::spawn_blocking(move || store.list_workspace_tree()).await.map_err(|e| anyhow::anyhow!(e)).and_then(|r| r);
    match tree_res {
        Ok(mut nodes) => {
            nodes.retain(|node| asker.stays_in(&node.project.id).is_ok());
            {
                let at_work = crate::check_in::at_work(&state);
                let live = state.live_threads.read().expect("live_threads lock");
                let lane_activity = state.live_lane_activity.read().expect("live_lane_activity lock");
                for node in &mut nodes {
                    node.project.default_provider = canonical_provider_id(&state, &node.project.default_provider);
                    node.project.default_model = canonical_model_for(&node.project.default_provider, &node.project.default_model);
                    let mut active_count = 0usize;
                    for tn in &mut node.threads {
                        tn.left_running = nb_providers::left_running(&tn.thread.id).into_iter().map(|task| task.what).collect();
                        tn.thread.provider_id = canonical_provider_id(&state, &tn.thread.provider_id);
                        tn.thread.model = canonical_model_for(&tn.thread.provider_id, &tn.thread.model);
                        for lane in &mut tn.lanes {
                            if lane.status == "running"
                                && let Some(detail) = lane_activity.get(&lane.id)
                            {
                                lane.activity_detail = Some(detail.clone());
                            }
                        }
                        if let Some((st, detail)) = live.get(&tn.thread.id) {
                            tn.live_status = st.clone();
                            tn.live_detail = Some(detail.clone());
                            tn.live_from_helpers = false;
                        }
                        tn.goes_on = at_work.contains(&tn.thread.id) && tn.live_status != "working";
                        tn.asks = crate::leading::asks(&state, tn);
                        if tn.live_status == "working" || tn.live_status == "approval" {
                            active_count += 1;
                        }
                    }
                    node.active_threads = active_count;
                }
            }

            // The counts of changed lines are for the folders used last, always the same ones, so that an unchanged list stays unchanged.
            let mut roots_to_scan: Vec<(chrono::DateTime<Utc>, &String)> = Vec::new();
            let (on_screen, at_work) = (state.alerts.on_screen(), state.active_run_thread_ids());
            let mut in_use = std::collections::HashMap::new();
            let mut root_targets_map: std::collections::HashMap<String, (Vec<String>, bool)> = std::collections::HashMap::new();
            let returned = cached_returned.unwrap_or_else(|| state.alerts.came_into_view());
            for node in nodes.iter().filter(|node| node.project.id != nb_core::organize::NO_PROJECT) {
                if !node.threads.is_empty() {
                    roots_to_scan.push((node.last_touched_at, &node.project.workspace_root));
                }
                let open = node.threads.iter().filter(|tn| tn.thread.status == "active");
                roots_to_scan.extend(open.filter_map(|tn| Some((tn.thread.updated_at, tn.thread.worktree_path.as_ref()?))));
                for tn in &node.threads {
                    // A helper with a copy of its own changes nothing here.
                    let helped = tn.lanes.iter().any(|lane| is_live(lane) && lane.worktree_path.is_none());
                    let own = tn.thread.worktree_path.as_ref().filter(|path| !path.is_empty());
                    let root_for_thread = own.unwrap_or(&node.project.workspace_root);
                    if !root_for_thread.is_empty() {
                        let entry = root_targets_map.entry(root_for_thread.clone()).or_default();
                        entry.0.push(tn.thread.id.clone());
                        if helped {
                            entry.1 = true;
                        }
                    }
                    let works = helped || tn.live_status == "working" || !tn.left_running.is_empty() || at_work.contains(&tn.thread.id);
                    // Open in one of its threads counts for the folder, whatever the others do.
                    if on_screen.contains(&tn.thread.id) {
                        in_use.insert(root_for_thread.clone(), Use::Open);
                    } else if works {
                        in_use.entry(root_for_thread.clone()).or_insert(Use::Working);
                    }
                }
            }
            roots_to_scan.retain(|(_, root)| !root.is_empty());
            roots_to_scan.sort_unstable_by(|a, b| b.cmp(a));
            let mut seen = std::collections::HashSet::new();
            let roots_to_scan: Vec<String> =
                roots_to_scan.into_iter().filter(|(_, root)| seen.insert(*root)).take(48).map(|(_, root)| root.clone()).collect();
            let cached_targets: Vec<crate::orchestrator::TreeRootTarget> = roots_to_scan
                .iter()
                .map(|root| {
                    let (thread_ids, has_live_inline_lane) = root_targets_map.remove(root).unwrap_or_default();
                    crate::orchestrator::TreeRootTarget { root: root.clone(), thread_ids, has_live_inline_lane }
                })
                .collect();

            // `cached_diff_stats` is already non-blocking (spawns background refresh itself) with a fast memory path,
            // so calling it directly avoids allocating & polling 48 Tokio JoinSet tasks per request.
            let mut stats_by_root = std::collections::HashMap::<String, DiffStatSummary>::with_capacity(roots_to_scan.len());
            for root in roots_to_scan {
                let used = in_use.get(&root).copied().unwrap_or(Use::Nobody);
                let summary = cached_diff_stats(std::path::Path::new(&root), used, returned).await;
                stats_by_root.insert(root, summary);
            }

            for node in &mut nodes {
                let proj_stats = stats_by_root.get(&node.project.workspace_root).copied().unwrap_or_default();
                // Nobody knows which of several threads in the same folder made its changes.
                let shares_folder = |tn: &nb_core::ThreadTreeNode| tn.thread.worktree_path.as_deref().is_none_or(str::is_empty);
                let only_one = node.threads.iter().filter(|tn| shares_folder(tn)).count() == 1;
                let whose = node.threads.iter().position(|tn| shares_folder(tn) && (only_one || tn.thread.kind == ThreadKind::Master));
                for (idx, tn) in node.threads.iter_mut().enumerate() {
                    if let Some(wt) = tn.thread.worktree_path.as_deref().filter(|w| !w.is_empty())
                        && let Some(ws) = stats_by_root.get(wt)
                    {
                        tn.lines_added = ws.additions;
                        tn.lines_deleted = ws.deletions;
                        tn.changed_files = ws.files;
                        continue;
                    }
                    if Some(idx) == whose {
                        tn.lines_added = proj_stats.additions;
                        tn.lines_deleted = proj_stats.deletions;
                        tn.changed_files = proj_stats.files;
                    }
                }
            }

            let cfg = load_user_settings();
            let payload = WorkspaceTree {
                nodes: &nodes,
                profiles: &cfg.profiles,
                active_profile_id: cfg.active_profile_id.as_deref(),
                default_thread_host: &cfg.default_thread_host,
                project_sort: cfg.sidebar.project_sort.as_deref(),
                project_order: &cfg.sidebar.project_order,
                model_names: crate::coding_agents::model_names(),
                own_models: cfg.own_models.as_ref(),
            };
            let text = match serde_json::to_string(&payload) {
                Ok(t) => t,
                Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e),
            };
            let etag = crate::delivery::etag_of(text.as_bytes());
            let bytes = axum::body::Bytes::from(text);
            if unrestricted && let Ok(mut cache) = state.read_cache.tree.lock() {
                *cache = Some(crate::orchestrator::CachedTreePayload {
                    payload: crate::orchestrator::CachedPayload { version: ver, began, bytes: bytes.clone(), etag: etag.clone() },
                    targets: cached_targets,
                });
            }
            crate::delivery::cached_json_if_changed(&headers, bytes, &etag)
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

/// Without the space around what someone typed, unless there is a file or folder that is really called that.
pub(super) fn typed_path(raw: &str, exists: impl Fn(&std::path::Path) -> bool) -> &str {
    if std::path::Path::new(raw).is_absolute() && exists(std::path::Path::new(raw)) { raw } else { raw.trim() }
}

pub(super) fn expand_local_path(raw: &str) -> String {
    let trimmed = typed_path(raw, nb_core::inside::exists);
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return format!("{}/{}", home.trim_end_matches('/'), rest);
        }
    } else if trimmed == "~"
        && let Ok(home) = std::env::var("HOME")
    {
        return home;
    }
    trimmed.to_string()
}

pub(super) async fn create_project(
    State(state): State<Arc<AppState>>,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    by: ByAgent,
    Json(req): Json<CreateProjectReq>,
) -> impl IntoResponse {
    let harness = load_user_settings().harness;
    let usual = harness.default_autonomy_policy();
    let usual_sandbox = nb_providers::sandbox::sandbox_status().usual(harness.default_sandbox_mode);
    if let Err(refused) = keep_autonomy(by_agent, req.autonomy_policy.is_none_or(|policy| policy == usual)) {
        return refused.into_response();
    }
    if let Err(refused) = keep_sandbox(by, req.sandbox_mode.is_none_or(|mode| mode == usual_sandbox)) {
        return refused.into_response();
    }
    let title = req.title.trim().to_string();
    if title.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Project name is required" }))).into_response();
    }

    let raw_host = req.target_host.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("mac");
    let is_local_host = crate::project_folder::is_this_computer(raw_host);

    let resolved_root = if is_local_host {
        match project_setup::project_root(&expand_local_path(&req.workspace_root)) {
            Ok(root) => root.display().to_string(),
            Err(e) => return fail(StatusCode::BAD_REQUEST, e),
        }
    } else {
        req.workspace_root.trim().to_string()
    };
    if resolved_root.is_empty() || resolved_root == "/" {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Please provide a valid project folder path" }))).into_response();
    }
    let known = match state.store.find_project_by_root(&resolved_root) {
        Ok(known) => known,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    if let Some(project) = known.as_ref().filter(|_| !is_local_host) {
        let copies = state.store.list_project_checkouts(&project.id).unwrap_or_default();
        if !copies.iter().any(|copy| copy.host.eq_ignore_ascii_case(raw_host)) {
            return fail(
                StatusCode::CONFLICT,
                format!("“{}” already uses this path on another computer. Choose another folder name.", project.title),
            );
        }
    }

    let mut created_folder = false;
    let mut git_initialized = false;
    let mut git_error = None;

    if is_local_host {
        let p = std::path::Path::new(&resolved_root);
        if known.is_none() || !p.is_dir() {
            if let Some(url) = req.clone_url.as_deref() {
                if let Err(e) = project_setup::clone_repository(url, p).await {
                    return fail(StatusCode::BAD_REQUEST, e);
                }
                allow_git_programs(p).await;
            } else if req.create_dir {
                if let Err(e) = project_setup::create_folder(p, &title) {
                    return fail(StatusCode::BAD_REQUEST, e);
                }
                created_folder = true;
            }
        }
        if !p.is_dir() {
            return fail(StatusCode::BAD_REQUEST, format!("There is no folder at {resolved_root}."));
        }
        if req.init_git && (created_folder || !req.create_dir) && !p.join(".git").exists() {
            match project_setup::init_git(p).await {
                Ok(()) => {
                    git_initialized = true;
                    allow_git_programs(p).await;
                }
                Err(e) => git_error = Some(e),
            }
        }
    } else if req.create_dir {
        // Remote cluster host creation via configured SSH alias (Windows PowerShell or POSIX)
        let host_clean: String = raw_host.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')).collect();
        if host_clean.is_empty() {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Invalid target device host name" }))).into_response();
        }
        let is_win = resolved_root.contains('\\') || resolved_root.chars().nth(1) == Some(':');
        let escaped = resolved_root.replace('\'', "''");
        let remote_cmd = if is_win {
            if req.init_git {
                format!(
                    "New-Item -ItemType Directory -Force -Path '{escaped}' | Out-Null; Set-Location '{escaped}'; if (-not (Test-Path .git)) {{ git init -b main | Out-Null }}"
                )
            } else {
                format!("New-Item -ItemType Directory -Force -Path '{escaped}' | Out-Null")
            }
        } else {
            let posix_escaped = resolved_root.replace('\'', "'\\''");
            if req.init_git {
                format!("mkdir -p '{posix_escaped}' && cd '{posix_escaped}' && ([ -d .git ] || git init -b main)")
            } else {
                format!("mkdir -p '{posix_escaped}'")
            }
        };
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(8),
            tokio::process::Command::new("ssh").args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=5", &host_clean, &remote_cmd]).output(),
        )
        .await;
        match out {
            Ok(Ok(res)) if res.status.success() => {
                created_folder = true;
                git_initialized = req.init_git;
            }
            Ok(Ok(res)) => {
                let stderr = String::from_utf8_lossy(&res.stderr).trim().to_string();
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("SSH to {host_clean} failed: {}", if stderr.is_empty() { "could not create folder".into() } else { stderr }) })),
                )
                    .into_response();
            }
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("Device `{host_clean}` unreachable over SSH — verify Tailscale/SSH or link an existing local folder") })),
                )
                    .into_response();
            }
        }
    }

    // Opening a folder that is already a project keeps its name, model, autonomy and notes, and shows it again if hidden.
    if let Some(project) = known {
        return match state.store.set_project_archived(&project.id, false) {
            Ok(()) => Json(json!({ "project": project, "existing": true, "created_folder": created_folder, "git_initialized": git_initialized, "git_error": git_error })).into_response(),
            Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
        };
    }

    let now = Utc::now();
    let group_name = derive_project_group(&resolved_root);
    let profile_id = req.profile_id.filter(|s| !s.trim().is_empty()).or_else(|| infer_profile_id(&title, &resolved_root));
    let (default_provider, default_model) = match (req.default_provider, req.default_model) {
        (Some(provider), Some(model)) => (provider, model),
        (Some(provider), None) => {
            let model = state.find_provider(&provider).map(|p| p.default_model).filter(|model| !model.is_empty());
            (provider, model.unwrap_or_else(|| "auto".into()))
        }
        _ => {
            let profiles = load_user_settings().profiles;
            let profile = profiles.iter().find(|p| Some(&p.id) == profile_id.as_ref());
            let local_answers = local_router_answers(&state).await;
            let latest = state.store.latest_thread_route().unwrap_or_default();
            project_setup::starting_model(&state.providers.read().expect("providers lock"), profile, local_answers, latest)
        }
    };
    let mut p = Project {
        id: new_id("proj"),
        title,
        workspace_root: resolved_root.clone(),
        default_provider,
        default_model,
        default_effort: req.default_effort.unwrap_or_else(|| load_user_settings().harness.default_effort),
        autonomy_policy: req.autonomy_policy.unwrap_or_else(|| load_user_settings().harness.default_autonomy_policy()),
        sandbox_mode: req.sandbox_mode.unwrap_or(usual_sandbox),
        sandbox_ports: Vec::new(),
        master_enabled: req.master_enabled.unwrap_or(false),
        pinned: req.pinned.unwrap_or(true),
        group_name,
        profile_id,
        icon_path: None,
        obsidian_note: None,
        sweep_interval_secs: 1800,
        imported_from_t3: false,
        active_epoch_id: None,
        created_at: now,
        updated_at: now,
    };
    if is_local_host {
        crate::project_file::introduce(&mut p);
    }
    match state.store.upsert_project(&p) {
        Ok(saved) => {
            let chk = nb_core::ProjectCheckout {
                id: new_id("chk"),
                project_id: saved.id.clone(),
                host: if is_local_host { "mac".into() } else { raw_host.to_lowercase() },
                workspace_root: resolved_root,
                role: "primary".into(),
                git_remote: None,
                branch: if git_initialized { Some("main".into()) } else { None },
                dirty_files: 0,
                last_commit_ago: None,
                last_seen_at: now.to_rfc3339(),
            };
            let _ = state.store.upsert_project_checkout(&chk);
            Json(json!({
                "project": saved,
                "existing": false,
                "created_folder": created_folder,
                "git_initialized": git_initialized,
                "git_error": git_error,
            }))
            .into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct PinProjectReq {
    pub(super) pinned: bool,
}

pub(super) async fn pin_project(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<PinProjectReq>,
) -> impl IntoResponse {
    match state.store.set_project_pinned(&id, req.pinned) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct RenameProjectReq {
    pub(super) title: String,
}

pub(super) async fn rename_project(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<RenameProjectReq>,
) -> Response {
    let title = req.title.trim();
    if title.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "A project needs a name.");
    }
    match state.store.set_project_title(&id, title) {
        Ok(()) => Json(json!({ "ok": true, "title": title })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}
