#[allow(unused_imports)]
use super::*;

// ============================================================================
// Team: what others in the tailnet are working on. Nobody can start anything here from another computer.
// ============================================================================

pub(super) async fn team_config_get_api() -> impl IntoResponse {
    Json(load_user_settings().team)
}

#[derive(Deserialize)]
pub(super) struct TeamConfigUpdateReq {
    pub(super) enabled: Option<bool>,
    pub(super) member_name: Option<String>,
    pub(super) member_color: Option<String>,
    pub(super) collision_policy: Option<String>,
    pub(super) share_active_claims: Option<bool>,
    pub(super) share_turn_receipts: Option<bool>,
    pub(super) auto_sync_interval_secs: Option<u64>,
    pub(super) lease_ttl_secs: Option<u64>,
}

pub(super) async fn team_config_put_api(Json(req): Json<TeamConfigUpdateReq>) -> impl IntoResponse {
    let mut cfg = nb_core::edit_user_settings();
    if let Some(v) = req.enabled {
        cfg.team.enabled = v;
    }
    if let Some(name) = req.member_name {
        let trimmed = name.trim().to_string();
        if !trimmed.is_empty() {
            cfg.team.member_name = trimmed.chars().take(40).collect();
        }
    }
    if let Some(color) = req.member_color {
        let trimmed = color.trim().to_string();
        if trimmed.starts_with('#') && (trimmed.len() == 7 || trimmed.len() == 4) {
            cfg.team.member_color = trimmed;
        }
    }
    if let Some(pol) = req.collision_policy {
        cfg.team.collision_policy = nb_core::TeamCollisionPolicy::from_str_lossy(&pol);
    }
    if let Some(v) = req.share_active_claims {
        cfg.team.share_active_claims = v;
    }
    if let Some(v) = req.share_turn_receipts {
        cfg.team.share_turn_receipts = v;
    }
    if let Some(secs) = req.auto_sync_interval_secs {
        cfg.team.auto_sync_interval_secs = secs.clamp(5, 300);
    }
    if let Some(ttl) = req.lease_ttl_secs {
        cfg.team.lease_ttl_secs = ttl.clamp(120, 7200);
    }
    cfg.team.execution_sovereignty = "strict_byo_seat".into();
    if let Err(e) = save_user_settings(&cfg) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }
    Json(cfg.finish().team).into_response()
}

pub(super) async fn team_snapshot_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(crate::team::build_local_snapshot(&state))
}

pub(super) async fn team_gossip_api(State(state): State<Arc<AppState>>, Json(snapshot): Json<nb_core::TeamPeerSnapshot>) -> Response {
    if !load_user_settings().team.enabled {
        return fail(StatusCode::FORBIDDEN, "team presence is off on this computer");
    }
    Json(crate::team::ingest_peer_snapshot(&state, &snapshot)).into_response()
}

#[derive(Deserialize, Default)]
pub(super) struct TeamSyncReq {
    #[serde(default)]
    pub(super) peer_url: Option<String>,
}

pub(super) async fn team_sync_api(State(state): State<Arc<AppState>>, body: Option<Json<TeamSyncReq>>) -> impl IntoResponse {
    let peer_url = body.and_then(|b| b.0.peer_url);
    Json(crate::team::sync_team_with_peers(state, peer_url).await)
}

pub(super) async fn project_team_state_api(State(state): State<Arc<AppState>>, Path(project_id): Path<String>) -> impl IntoResponse {
    let project = match state.store.get_project(&project_id) {
        Ok(Some(p)) => p,
        _ => {
            return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
        }
    };
    let dirty_files: Vec<String> = {
        let root = std::path::Path::new(&project.workspace_root);
        if root.join(".git").exists() {
            let status = async {
                let mut git = nb_core::git::command(root, &["status", "--porcelain"]).await?;
                nb_core::running::output(&mut git, Duration::from_secs(20)).await
            };
            status
                .await
                .ok()
                .filter(|o| o.status.success())
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .filter_map(|l| l.get(3..))
                        .map(|s| s.split(" -> ").last().unwrap_or(s).trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        } else {
            vec![]
        }
    };
    Json(crate::team::build_project_team_state(&state, &project, &dirty_files)).into_response()
}

#[derive(Deserialize)]
pub(super) struct CreateTeamLeaseReq {
    pub(super) file_paths: Vec<String>,
    #[serde(default)]
    pub(super) symbols: Vec<String>,
    pub(super) intent: String,
    #[serde(default)]
    pub(super) ttl_secs: Option<u64>,
}

pub(super) async fn project_team_lease_api(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<String>,
    Json(req): Json<CreateTeamLeaseReq>,
) -> impl IntoResponse {
    let project = match state.store.get_project(&project_id) {
        Ok(Some(p)) => p,
        _ => {
            return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
        }
    };
    let paths: Vec<String> = req.file_paths.into_iter().map(|p| nb_core::normalize_team_rel_path(&p)).filter(|p| !p.is_empty()).collect();
    if paths.is_empty() && req.symbols.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "provide at least one file path or symbol to claim" }))).into_response();
    }
    let cfg = load_user_settings().team;
    let ttl = req.ttl_secs.unwrap_or(cfg.lease_ttl_secs).clamp(120, 7200) as i64;
    let slug = crate::team::repo_slug_for_project(&project);
    let peer_id = crate::team::resolve_self_peer_id();
    let branch = fingerprints(vec![project.clone()]).await.pop().and_then(|(_, fp)| fp.branch);
    let now = Utc::now();
    let lease = nb_core::TeamIntentLease {
        id: new_id("lease"),
        peer_id,
        member_name: cfg.member_name,
        member_color: cfg.member_color,
        repo_slug: slug,
        branch: branch.unwrap_or_else(|| "main".into()),
        file_paths: paths,
        symbols: req.symbols,
        intent: nb_core::redact_text(req.intent.trim()),
        lane_id: None,
        is_local: true,
        created_at: now,
        expires_at: now + chrono::Duration::seconds(ttl),
    };
    if let Err(e) = state.store.upsert_team_lease(&lease) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }
    crate::team::refresh_local_presence(
        &state,
        &project,
        "editing",
        &lease.intent,
        &crate::team::engine_label_for_provider(&project.default_provider),
    )
    .await;
    Json(lease).into_response()
}

pub(super) async fn team_release_lease_api(State(state): State<Arc<AppState>>, Path(lease_id): Path<String>) -> impl IntoResponse {
    let released = state.store.release_team_lease(&lease_id).unwrap_or(false);
    Json(json!({ "ok": released, "lease_id": lease_id }))
}

#[derive(Deserialize)]
pub(super) struct CreateTeamHandoffReq {
    #[serde(default)]
    pub(super) kind: Option<String>, // "handoff" | "note" | "turn_receipt"
    pub(super) summary: String,
    #[serde(default)]
    pub(super) target_member: Option<String>,
    #[serde(default)]
    pub(super) files_changed: Vec<String>,
    #[serde(default)]
    pub(super) commit_sha: Option<String>,
    #[serde(default)]
    pub(super) lines_added: usize,
    #[serde(default)]
    pub(super) lines_deleted: usize,
    #[serde(default)]
    pub(super) verify_passed: Option<bool>,
}

pub(super) async fn project_team_handoff_api(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<String>,
    Json(req): Json<CreateTeamHandoffReq>,
) -> impl IntoResponse {
    let project = match state.store.get_project(&project_id) {
        Ok(Some(p)) => p,
        _ => {
            return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
        }
    };
    if req.summary.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "summary cannot be empty" }))).into_response();
    }
    let cfg = load_user_settings().team;
    let slug = crate::team::repo_slug_for_project(&project);
    let peer_id = crate::team::resolve_self_peer_id();
    let branch = fingerprints(vec![project.clone()]).await.pop().and_then(|(_, fp)| fp.branch);
    let kind = match req.kind.as_deref().unwrap_or("handoff") {
        "note" => "note",
        "turn_receipt" => "turn_receipt",
        _ => "handoff",
    }
    .to_string();
    let ev = nb_core::TeamEvent {
        id: new_id("tev"),
        kind,
        peer_id,
        member_name: cfg.member_name,
        member_color: cfg.member_color,
        repo_slug: slug,
        branch: branch.unwrap_or_else(|| "main".into()),
        commit_sha: req.commit_sha,
        engine_label: crate::team::engine_label_for_provider(&project.default_provider),
        summary: nb_core::redact_text(req.summary.trim()),
        files_changed: req.files_changed.into_iter().map(|f| nb_core::normalize_team_rel_path(&f)).filter(|f| !f.is_empty()).collect(),
        lines_added: req.lines_added,
        lines_deleted: req.lines_deleted,
        verify_passed: req.verify_passed,
        target_member: req.target_member.map(|t| t.trim().trim_start_matches('@').to_string()).filter(|t| !t.is_empty()),
        acknowledged: true,
        is_local: true,
        created_at: Utc::now(),
    };
    if let Err(e) = state.store.upsert_team_event(&ev) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }
    Json(ev).into_response()
}

pub(super) async fn team_ack_event_api(State(state): State<Arc<AppState>>, Path(event_id): Path<String>) -> impl IntoResponse {
    let ok = state.store.acknowledge_team_event(&event_id).unwrap_or(false);
    Json(json!({ "ok": ok, "event_id": event_id }))
}

#[derive(Deserialize)]
pub(super) struct CheckCollisionReq {
    pub(super) file_path: String,
    #[serde(default)]
    pub(super) symbols: Vec<String>,
    #[serde(default)]
    pub(super) blast_paths: Vec<String>,
}

pub(super) async fn project_team_check_collision_api(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<String>,
    Json(req): Json<CheckCollisionReq>,
) -> impl IntoResponse {
    let project = match state.store.get_project(&project_id) {
        Ok(Some(p)) => p,
        _ => {
            return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
        }
    };
    let slug = crate::team::repo_slug_for_project(&project);
    let cfg = load_user_settings().team;
    let rel = nb_core::normalize_team_rel_path(&req.file_path);
    let conflicts = state.store.find_remote_lease_conflicts(&slug, &rel, &req.symbols, &req.blast_paths).unwrap_or_default();
    Json(nb_core::TeamCollisionCheck { has_conflict: !conflicts.is_empty(), policy: cfg.collision_policy, file_path: rel, conflicts })
        .into_response()
}

// ============================================================================
// Phase 1 SOTA APIs: /btw Parallel Side-Subagent, Checkpoints & Rewind,
// Isolated Worktree Threads, and Global Cross-Project FTS5 Search
// ============================================================================

#[derive(Deserialize)]
pub(super) struct ThreadBtwReq {
    pub(super) question: String,
    pub(super) provider_id: Option<String>,
    pub(super) model: Option<String>,
}

pub(super) async fn mission_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    ByAgent(agent): ByAgent,
    Json(args): Json<Value>,
) -> Response {
    if agent {
        return fail(StatusCode::FORBIDDEN, "Only the owner can set or accept a milestone.");
    }
    swarm_response(&state, &id, true, state.store.set_mission(&id, &args))
}

pub(super) async fn swarm_snapshot_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match state.store.swarm_board(&id, "", 60) {
        Ok(board) => Json(board).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub(super) fn swarm_response(state: &AppState, project_id: &str, changes: bool, reply: anyhow::Result<nb_core::SwarmReply>) -> Response {
    match reply {
        Ok(Ok(reply)) => {
            if changes {
                state.board_changed(project_id);
            }
            Json(reply).into_response()
        }
        Ok(Err(refusal)) => fail(StatusCode::CONFLICT, refusal),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub(super) struct SwarmToolReq {
    pub(super) thread_id: Option<String>,
    pub(super) lane_id: Option<String>,
    #[serde(default)]
    pub(super) args: Value,
}

pub(super) async fn swarm_tool_api(
    State(state): State<Arc<AppState>>,
    Path((id, tool)): Path<(String, String)>,
    by: ByAgent,
    headers: axum::http::HeaderMap,
    Json(req): Json<SwarmToolReq>,
) -> Response {
    if tool == "nb_swarm_read" && nb_core::directions::asks_for_direction(&req.args) && by.0 {
        let Ok(Some(thread)) = crate::memory_api::chat_of_agent(&state, &headers, None) else {
            return fail(StatusCode::FORBIDDEN, "Project directions require a project chat.");
        };
        if thread.project_id != id || req.thread_id.as_deref() != Some(&thread.id) || state.store.quotes_strangers(&thread.id) {
            return fail(StatusCode::FORBIDDEN, "This chat cannot read those directions.");
        }
    }
    let caller = nb_core::SwarmCaller { thread_id: req.thread_id, lane_id: req.lane_id };
    let changes = nb_core::changes_board(&tool);
    let store = state.store.clone();
    let project = id.clone();
    let reply =
        tokio::task::spawn_blocking(move || store.swarm_tool(&project, &caller, &tool, &req.args)).await.unwrap_or_else(|e| Err(e.into()));
    swarm_response(&state, &id, changes, reply)
}

pub(super) async fn swarm_free_api(State(state): State<Arc<AppState>>, Path((id, claim_id)): Path<(String, String)>) -> Response {
    let freed = state.store.swarm_free(&id, &claim_id);
    swarm_response(&state, &id, true, freed.map(|freed| Ok(json!({ "ok": true, "released": freed }))))
}

#[derive(Deserialize)]
pub(super) struct SwarmSetSubtaskReq {
    pub(super) status: String,
}

pub(super) async fn swarm_set_subtask_api(
    State(state): State<Arc<AppState>>,
    Path((id, task_id)): Path<(String, String)>,
    ByAgent(agent): ByAgent,
    Json(req): Json<SwarmSetSubtaskReq>,
) -> Response {
    if agent {
        return fail(StatusCode::FORBIDDEN, "Use nb_swarm_claim to update a task.");
    }
    swarm_response(&state, &id, true, state.store.swarm_set_subtask(&id, &task_id, &req.status, None))
}

/// Whether anything answers at a provider's address. Asking a model there would retry for a minute before failing.
pub(crate) async fn is_listening(provider: &ProviderInstanceConfig, patience: Duration) -> bool {
    let Some(url) = provider.base_url.as_deref().and_then(|base| reqwest::Url::parse(base).ok()) else {
        return false;
    };
    let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else {
        return false;
    };
    tokio::time::timeout(patience, tokio::net::TcpStream::connect((host, port))).await.is_ok_and(|connected| connected.is_ok())
}

pub(super) async fn thread_btw_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Json(req): Json<ThreadBtwReq>,
) -> impl IntoResponse {
    let question = req.question.trim().to_string();
    if question.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Please enter a question after /btw" }))).into_response();
    }
    let Ok(Some(mut thread)) = state.store.get_thread(&thread_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "thread not found" }))).into_response();
    };
    let Ok(Some(project)) = state.store.get_project(&thread.project_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let Ok(epoch) = state.store.get_active_epoch(&project.id) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "epoch error" }))).into_response();
    };

    // The local model keeps side questions quick and free, but only where one is running.
    let local_answers = match state.find_provider("fleet-local") {
        Some(local) if local.enabled && req.provider_id.is_none() => is_listening(&local, Duration::from_millis(700)).await,
        _ => false,
    };
    let preferred_pid = req
        .provider_id
        .as_deref()
        .map(|id| canonical_provider_id(&state, id))
        .unwrap_or_else(|| if local_answers { "fleet-local".into() } else { canonical_provider_id(&state, &thread.provider_id) });
    let provider = state
        .find_provider(&preferred_pid)
        .or_else(|| state.find_provider(&canonical_provider_id(&state, &thread.provider_id)))
        .or_else(|| state.providers.read().ok().and_then(|g| g.iter().find(|p| p.enabled).cloned()));
    let Some(provider) = provider else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "No enabled provider available for /btw subagent" }))).into_response();
    };
    let model = req.model.filter(|m| !m.trim().is_empty()).unwrap_or_else(|| {
        if provider.id == "fleet-local" {
            "local-fast".into()
        } else if provider.id == thread.provider_id && !thread.model.trim().is_empty() {
            thread.model.clone()
        } else {
            provider.default_model.clone()
        }
    });

    let effective_cwd = match folder_to_work_in(&state, &project, &mut thread).await {
        Ok(folder) => folder,
        Err(e) => return fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    };

    // Who answers can be led by what the container says, so it works in there too.
    let away = match container::of_running(&thread).await {
        Ok(away) => away,
        Err(e) => return fail(StatusCode::CONFLICT, format!("{e:#}")),
    };

    let recent_items = state.store.list_thread_timeline(&thread.id, 12).unwrap_or_default();
    let mut context_lines = Vec::new();
    for it in recent_items {
        if matches!(it.role.as_str(), "user" | "assistant") {
            let preview: String = it.content.chars().take(600).collect();
            context_lines.push(format!("[{}]: {}", it.role, preview));
        }
    }

    let btw_id = new_id("btw");
    let bg_state = state.clone();
    let bg_tid = thread.id.clone();
    let bg_pid = project.id.clone();
    let bg_ep_id = epoch.id.clone();
    let bg_btw_id = btw_id.clone();
    let bg_q = question.clone();
    let bg_model = model.clone();
    let bg_provider = provider.clone();
    let bg_sandbox_mode = project.effective_sandbox_mode(Some(&thread));

    state.emit_ws_event(
        &thread.id,
        &project.id,
        json!({
            "type": "btw_started",
            "btw_id": btw_id,
            "question": question,
            "model": model,
            "provider_id": provider.id,
        }),
    );

    tokio::spawn(async move {
        let mut caps = bg_state.profile_for(AgentRole::Scout).capabilities;
        caps.can_write_files = false;
        caps.can_run_mutating_shell = false;
        caps.can_dispatch_subagents = false;
        caps.can_desktop_input = false;

        let tool_ctx = ToolContext {
            project_id: bg_pid.clone(),
            epoch_id: bg_ep_id.clone(),
            thread_id: Some(bg_tid.clone()),
            lane_id: None,
            workspace_root: PathBuf::from(&effective_cwd),
            capabilities: caps.clone(),
            store: bg_state.store.clone(),
            obsidian: bg_state.obsidian.clone(),
            repowise: bg_state.repowise.clone(),
            spawn_lane: None,
            cancel_lane: None,
            merge_lane: None,
            ask_user: None,
            browser: None,
            computer: None,
            mcp: None,
            repo_slug: None,
            team_policy: nb_core::TeamCollisionPolicy::default(),
            autonomy_policy: AutonomyPolicy::Propose,
            sandbox_mode: bg_sandbox_mode,
            turn_mode: TurnMode::Ask,
            seal: None,
            away: away.clone(),
            diagnostics: (!Environment::of(&thread).is_container()).then(|| bg_state.diagnostics_callback()),
        };

        let sys_prompt = crate::thread_prompt::of_side_question(&bg_state, &effective_cwd);
        let user_prompt = if context_lines.is_empty() {
            bg_q.clone()
        } else {
            format!("[The chat, up to now]\n{}\n\n[The question]\n{bg_q}", context_lines.join("\n"))
        };

        let model_req = ModelRequest {
            project_id: bg_pid.clone(),
            epoch_id: bg_ep_id.clone(),
            lane_id: None,
            cwd: effective_cwd,
            model: bg_model.clone(),
            effort: "low".into(),
            system_prompt: sys_prompt,
            messages: vec![ChatMessage {
                role: "user".into(),
                content: user_prompt,
                reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            tools: tool_ctx.tools(),
            extra_body: bg_provider.extra_body.clone(),
            max_output_tokens: Some(2048),
            context_window_override: None,
            resume_session_id: None,
            mode: TurnMode::Build,
            speed: String::new(),
            agent_mode: String::new(),
            steering_inbox: None,
            goal: None,
            goes_on: false,
        };

        let (tx, mut rx) = mpsc::channel::<StreamEvent>(128);
        let pump_st = bg_state.clone();
        let pump_tid = bg_tid.clone();
        let pump_pid = bg_pid.clone();
        let pump_bid = bg_btw_id.clone();
        let pump_handle = tokio::spawn(async move {
            let mut buf = String::new();
            let mut tick = tokio::time::interval(Duration::from_millis(45));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = tick.tick(), if !buf.is_empty() => {
                        let chunk = std::mem::take(&mut buf);
                        pump_st.emit_ws_event(&pump_tid, &pump_pid, json!({
                            "type": "btw_delta",
                            "btw_id": pump_bid,
                            "text": chunk,
                        }));
                    }
                    ev = rx.recv() => {
                        match ev {
                            Some(StreamEvent::TextDelta { text }) => {
                                buf.push_str(&text);
                                if buf.len() >= 512 {
                                    let chunk = std::mem::take(&mut buf);
                                    pump_st.emit_ws_event(&pump_tid, &pump_pid, json!({
                                        "type": "btw_delta",
                                        "btw_id": pump_bid,
                                        "text": chunk,
                                    }));
                                }
                            }
                            Some(_) => {}
                            None => {
                                if !buf.is_empty() {
                                    let chunk = std::mem::take(&mut buf);
                                    pump_st.emit_ws_event(&pump_tid, &pump_pid, json!({
                                        "type": "btw_delta",
                                        "btw_id": pump_bid,
                                        "text": chunk,
                                    }));
                                }
                                break;
                            }
                        }
                    }
                }
            }
        });

        let whose = Whose { project_id: &bg_pid, thread_id: Some(&bg_tid), lane_id: None };
        let res = run_metered(&bg_state, whose, &bg_provider, model_req, Some(tool_ctx), tx).await;
        let _ = pump_handle.await;
        match res {
            Ok(outcome) => {
                bg_state.emit_ws_event(
                    &bg_tid,
                    &bg_pid,
                    json!({
                        "type": "btw_done",
                        "btw_id": bg_btw_id,
                        "answer": outcome.assistant_text,
                        "model": bg_model,
                    }),
                );
            }
            Err(err) => {
                bg_state.emit_ws_event(
                    &bg_tid,
                    &bg_pid,
                    json!({
                        "type": "btw_error",
                        "btw_id": bg_btw_id,
                        "error": err.to_string(),
                    }),
                );
            }
        }
    });

    Json(json!({
        "ok": true,
        "btw_id": btw_id,
        "question": question,
        "model": model,
        "provider_id": provider.id,
    }))
    .into_response()
}
