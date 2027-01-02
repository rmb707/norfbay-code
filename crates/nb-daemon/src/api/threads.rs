#[allow(unused_imports)]
use super::*;

/// It works in the project folder, also where the person has chosen a container for the project's chats.
pub(super) const ONLY_A_PERSON_HAS_A_MASTER: &str = "Only a person can choose a project's Master.";

#[derive(Deserialize)]
pub(super) struct SetMasterReq {
    /// The thread that becomes the Master. Without one, the project's own is opened or made.
    pub(super) thread_id: Option<String>,
}

pub(super) async fn set_master(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    ByAgent(by_agent): ByAgent,
    Json(req): Json<SetMasterReq>,
) -> Response {
    if by_agent {
        return fail(StatusCode::FORBIDDEN, ONLY_A_PERSON_HAS_A_MASTER);
    }
    let thread_id = req.thread_id.as_deref().map(str::trim).filter(|id| !id.is_empty());
    if let Some(thread_id) = thread_id
        && matches!(state.store.get_thread(thread_id), Ok(None))
    {
        return fail(StatusCode::NOT_FOUND, "thread not found");
    }
    match state.store.set_project_master(&id, thread_id) {
        Ok(thread) => {
            state.emit_ws_event(&thread.id, &id, json!({ "type": "thread_updated" }));
            Json(json!({ "thread": thread })).into_response()
        }
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

pub(super) async fn enable_master(State(state): State<Arc<AppState>>, Path(id): Path<String>, ByAgent(by_agent): ByAgent) -> Response {
    if by_agent {
        return fail(StatusCode::FORBIDDEN, ONLY_A_PERSON_HAS_A_MASTER);
    }
    match state.store.enable_project_master(&id) {
        Ok(thread) => Json(json!({ "thread": thread })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn disable_master(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    match state.store.disable_project_master(&id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct ListThreadsQuery {
    pub(super) status: Option<String>,
}

pub(super) async fn list_project_threads(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<ListThreadsQuery>,
) -> impl IntoResponse {
    match state.store.list_threads(&id, q.status.is_some()) {
        Ok(mut threads) => {
            threads.retain(|t| q.status.as_ref().is_none_or(|wanted| t.status == *wanted));
            Json(json!({ "threads": threads })).into_response()
        }
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub(super) struct CreateThreadReq {
    pub(super) kind: Option<ThreadKind>,
    pub(super) title: Option<String>,
    pub(super) provider_id: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) target_host: Option<String>,
    /// `worktree` for a copy of its own, or `boat` or `container` for one that works there.
    pub(super) workspace_mode: Option<String>,
    /// Where it works, with the details of that place.
    pub(super) environment: Option<Environment>,
    pub(super) base_branch: Option<String>,
    pub(super) mode: Option<TurnMode>,
    pub(super) agent_mode: Option<String>,
    pub(super) speed: Option<String>,
    /// The thread whose agent opens this one, and leads it from then on.
    pub(super) led_by: Option<String>,
    pub(super) task_id: Option<String>,
    pub(super) calling_lane: Option<String>,
}

/// Refuses to let an agent that uses NB Code's own window lift a thread's limits or spend more.
pub(super) fn keep_mode_and_speed(
    by_agent: Option<axum::Extension<AgentBrowser>>,
    mode: Option<TurnMode>,
    agent_mode: Option<&str>,
    speed: Option<&str>,
) -> Result<(), Response> {
    if by_agent.is_none() || (mode.is_none() && [agent_mode, speed].iter().all(|choice| choice.is_none_or(str::is_empty))) {
        return Ok(());
    }
    Err(fail(
        StatusCode::FORBIDDEN,
        "Only a person can choose a thread's mode or speed, in their own window. The mode decides what the agent may change, and some speeds cost extra.",
    ))
}

pub(super) async fn create_project_thread(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    opener: Opener,
    Json(req): Json<CreateThreadReq>,
) -> impl IntoResponse {
    if let Err(refused) = keep_mode_and_speed(by_agent, req.mode, req.agent_mode.as_deref(), req.speed.as_deref()) {
        return refused.into_response();
    }
    let kind = req.kind.unwrap_or(ThreadKind::Task);
    let without_project = id == nb_core::organize::NO_PROJECT;
    if without_project && let Err(e) = crate::no_project::ensure(&state).await {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
    }
    let place = match (req.environment, req.workspace_mode.as_deref().filter(|mode| !mode.is_empty())) {
        (Some(place), _) => place,
        (None, Some(mode)) => match serde_json::from_value(json!({ "kind": mode })) {
            Ok(place) => place,
            Err(e) => return fail(StatusCode::BAD_REQUEST, format!("`{mode}` is no place for a chat to work: {e}")),
        },
        (None, None) => match crate::environments::default_of(&state, &id) {
            Ok(place) => place.unwrap_or_default(),
            Err(e) => return fail(StatusCode::CONFLICT, format!("{e:#}")),
        },
    };
    // Those work in the project folder.
    let place = if kind == ThreadKind::Master || without_project { Environment::Local } else { place };
    if let Err(e) = place.check() {
        return fail(StatusCode::BAD_REQUEST, format!("{e:#}"));
    }
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return fail(StatusCode::NOT_FOUND, "project not found");
    };
    if let Err(e) = crate::environments::may_open(&state, &id, &opener, &place) {
        return fail(StatusCode::FORBIDDEN, e);
    }
    let title = req
        .title
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| if kind == ThreadKind::Master { "Master Steward".into() } else { "New thread".into() });
    let resolved_host = req
        .target_host
        .map(|h| h.trim().to_lowercase())
        .filter(|h| !h.is_empty() && !without_project)
        .unwrap_or_else(|| if without_project { "mac".into() } else { load_user_settings().default_thread_host });
    let route = route_of_new_thread(&state, &id, req.led_by.as_deref(), (req.provider_id, req.model, req.effort)).await;
    let (provider_id, model, effort) = match route {
        Ok(route) => route,
        Err(why) => return fail(StatusCode::BAD_REQUEST, why),
    };
    let delegated = req.led_by.is_some() || opener.is_agent;
    if delegated && req.led_by.is_none() && matches!(state.store.mission(&id), Ok(Some(_))) {
        return fail(StatusCode::CONFLICT, "Mission workers need a leader.");
    }
    let new = NewThread {
        leader: req.led_by.clone(),
        calling_lane: req.calling_lane,
        task_id: req.task_id,
        kind,
        title,
        provider_id,
        model,
        effort,
        host: Some(resolved_host),
        place: Some(place),
        start: req.base_branch,
        ..Default::default()
    };
    match crate::new_threads::open(&state, &project, &opener, new).await {
        Ok(mut thread) => {
            if (req.mode.is_some() || req.agent_mode.is_some() || req.speed.is_some())
                && let Ok(Some(updated)) =
                    state.store.set_thread_mode(&thread.id, req.mode, req.agent_mode.as_deref(), req.speed.as_deref())
            {
                thread = updated;
            }
            if let Some(leader) = &req.led_by
                && let Ok(Some(updated)) = state.store.set_leader(&thread.id, Some(leader))
            {
                thread = updated;
            } else if !opener.is_agent
                && thread.kind != ThreadKind::Master
                && !state.store.quotes_strangers(&thread.id)
                && let Ok(Some(manager)) = state.store.project_manager(&id)
                && manager.enabled
                && manager.auto_adopt
                && manager.thread_id != thread.id
                && state.store.get_thread(&manager.thread_id).ok().flatten().is_some_and(|m| m.project_id == id && m.status != "archived")
                && let Ok(Some(updated)) = state.store.set_leader(&thread.id, Some(&manager.thread_id))
            {
                thread = updated;
            }
            state.emit_ws_event(&thread.id, &id, json!({ "type": "thread_updated" }));
            Json(json!({ "thread": thread })).into_response()
        }
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// A provider, a model and an effort. What is left out is as usual.
pub(super) type NewRoute = (Option<String>, Option<String>, Option<String>);

/// What a new thread runs on: what was asked for, and for the rest what its leader runs on, or else the project's thread that
/// was used last. For `auto` it is the subscription with the most left, and also when the leader's is used up and the person
/// wants work to go on with another one. Otherwise the thread waits like its leader. What is about files that a stranger wrote
/// always stays with the leader's.
pub(crate) async fn route_of_new_thread(
    state: &AppState,
    project_id: &str,
    leader: Option<&str>,
    asked: NewRoute,
) -> Result<NewRoute, String> {
    route_by_limits(state, project_id, leader, asked, fetch_live_status_cached(state)).await
}

/// `limits` are asked for only when they matter.
pub(crate) async fn route_by_limits(
    state: &AppState,
    project_id: &str,
    leader: Option<&str>,
    (provider_id, model, effort): NewRoute,
    limits: impl Future<Output = ClusterAndSubStatus>,
) -> Result<NewRoute, String> {
    let given = |choice: Option<String>| choice.map(|it| it.trim().to_string()).filter(|it| !it.is_empty());
    let (provider_id, model, effort) = (given(provider_id), given(model), given(effort));
    let is_auto = provider_id.as_deref() == Some(quota_router::AUTO);
    if let Some(provider_id) = provider_id.filter(|_| !is_auto) {
        let own = || state.find_provider(&provider_id).map(|provider| provider.default_model).filter(|model| !model.is_empty());
        let model = model.or_else(own);
        return Ok((Some(provider_id), model, effort));
    }
    let model = model.filter(|model| model != quota_router::AUTO);
    let leader = leader.and_then(|id| state.store.get_thread(id).ok().flatten());
    // What a stranger wrote goes to nobody that the person didn't choose for it.
    let stays = leader.as_ref().is_some_and(|leader| crate::memory_api::is_from_strangers(state, &leader.id));
    let is_used_up = match &leader {
        Some(leader) if !is_auto && !stays && load_user_settings().harness.failover_on_quota_limit => {
            let provider_id = canonical_provider_id(state, &leader.provider_id);
            has_run_out(&limits.await, &provider_id, &leader.model, Utc::now())
        }
        _ => false,
    };
    let latest = || {
        state.store.list_threads(project_id, false).ok()?.into_iter().find(|t| t.kind != ThreadKind::Master && !t.provider_id.is_empty())
    };
    let like = leader.or_else(latest);
    let effort = effort.or_else(|| like.as_ref().map(|like| like.effort.clone()));
    if is_auto && !stays || is_used_up {
        let report = quota_router::current_headroom(state).await;
        let providers = state.providers.read().expect("providers lock").clone();
        let gov = load_user_settings().model_governance;
        match quota_router::pick_best_route(None, model.as_deref(), &[], &report, &providers, &gov) {
            Ok((provider_id, model)) => return Ok((Some(provider_id), Some(model), effort)),
            Err(why) if is_auto => return Err(why),
            // There is nothing better, and the leader's begins anew at some point.
            Err(_) => {}
        }
    }
    let Some(like) = like else { return Ok((None, model, effort)) };
    let provider_id = canonical_provider_id(state, &like.provider_id);
    let model = model.unwrap_or_else(|| canonical_model_for(&provider_id, &like.model));
    Ok((Some(provider_id), Some(model), effort))
}

/// Whether a provider has nothing left for this model.
pub(super) fn has_run_out(limits: &ClusterAndSubStatus, provider_id: &str, model: &str, now: chrono::DateTime<Utc>) -> bool {
    let pool = limits.pools.iter().find(|pool| pool.pool == provider_id);
    pool.is_some_and(|pool| pool.is_used_up(now) || pool.is_model_used_up(model, now))
}

#[derive(Deserialize)]
pub(super) struct UpdateThreadReq {
    pub(super) title: Option<String>,
    pub(super) status: Option<String>,
    pub(super) provider_id: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) target_host: Option<String>,
    pub(super) mode: Option<TurnMode>,
    /// One of the modes only the thread's agent has, or empty for its usual one.
    pub(super) agent_mode: Option<String>,
    /// One of the model's own speeds, or empty for the usual one.
    pub(super) speed: Option<String>,
    /// Positive number sets explicit context window override; `0` or `-1` resets to model default.
    pub(super) context_window_override: Option<i64>,
    /// Where its agent runs from the next reply on: `boat`, or empty for this computer.
    pub(super) runs_on: Option<String>,
    /// The sandbox of this chat, or empty for the one of its project.
    pub(super) sandbox_mode: Option<String>,
}

pub(super) async fn update_thread_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    by: ByAgent,
    Json(req): Json<UpdateThreadReq>,
) -> impl IntoResponse {
    if by.0
        && req.status.is_some()
        && let Some(refused) = crate::organize::refuse_agent_master_change(&state, &thread_id)
    {
        return refused;
    }
    if by.0 && req.runs_on.is_some() {
        return fail(StatusCode::FORBIDDEN, "Only a person can move a chat, in their own window.");
    }
    if let Err(refused) = keep_mode_and_speed(by_agent, req.mode, req.agent_mode.as_deref(), req.speed.as_deref()) {
        return refused.into_response();
    }
    // Empty goes back to what the project has.
    let sandbox = match req.sandbox_mode.as_deref().map(|mode| (mode, SandboxMode::from_str_strict(mode))) {
        Some((mode, None)) if !mode.is_empty() => return fail(StatusCode::BAD_REQUEST, format!("There is no sandbox called \"{mode}\".")),
        asked => asked.map(|(_, mode)| mode),
    };
    if let Err(refused) = keep_sandbox(by, sandbox.is_none()) {
        return refused.into_response();
    }
    let norm_host = req.target_host.map(|h| h.trim().to_lowercase()).filter(|h| !h.is_empty());
    let mut updated = match state.store.update_thread(
        &thread_id,
        req.title.as_deref(),
        req.status.as_deref(),
        req.provider_id.as_deref(),
        req.model.as_deref(),
        req.effort.as_deref(),
        norm_host.as_deref(),
    ) {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return (StatusCode::NOT_FOUND, Json(json!({ "error": "thread not found" }))).into_response();
        }
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
    };
    if let Some(mode) = sandbox {
        match state.store.set_thread_sandbox_mode(&thread_id, mode) {
            Ok(Some(thread)) => updated = thread,
            Ok(None) => return fail(StatusCode::NOT_FOUND, "thread not found"),
            Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        }
    }
    // After the model, which takes its speed along when it changes.
    if req.mode.is_some() || req.agent_mode.is_some() || req.speed.is_some() {
        match state.store.set_thread_mode(&thread_id, req.mode, req.agent_mode.as_deref(), req.speed.as_deref().map(str::trim)) {
            Ok(Some(thread)) => updated = thread,
            Ok(None) => return fail(StatusCode::NOT_FOUND, "thread not found"),
            Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        }
        crate::goals::mode_chosen(&state, &thread_id, updated.mode);
    }
    if let Some(ctx_val) = req.context_window_override {
        let next_ctx = if ctx_val > 0 { Some(ctx_val as usize) } else { None };
        if let Ok(Some(t2)) = state.store.set_thread_context_window(&thread_id, next_ctx) {
            updated = t2;
        }
    }
    if let Some(place) = req.runs_on.as_deref().map(str::trim).filter(|place| *place != updated.runs_on) {
        let to = match place {
            crate::away::ON_BOAT => Environment::Boat,
            "" if updated.worktree_path.is_some() => Environment::Worktree,
            "" => Environment::Local,
            _ => return fail(StatusCode::BAD_REQUEST, "A chat runs on `boat`, or on this computer when it is empty."),
        };
        if to == Environment::Boat
            && let Err(e) = crate::away::can_go(&updated).await
        {
            return fail(StatusCode::BAD_REQUEST, e);
        }
        updated = match crate::environments::change(&state, &thread_id, to, Default::default()).await {
            Ok(thread) => thread,
            Err(refused) => return refused.into_response(),
        };
    }
    // Nobody looks after a web server or container of a thread that is put away.
    if req.status.is_some_and(|status| status != "active") {
        crate::going_on::stop(&state, &thread_id, PUT_AWAY);
        let (state, thread_id) = (state.clone(), thread_id.clone());
        tokio::spawn(async move {
            crate::project_actions::end_of_thread(&state, &thread_id).await;
            state.away.put_away.notify_one();
        });
    }
    state.emit_ws_event(&thread_id, &updated.project_id, json!({ "type": "thread_updated" }));
    Json(json!({ "thread": updated })).into_response()
}

#[derive(Deserialize, Default)]
pub(super) struct ThreadStateQuery {
    pub(super) limit: Option<usize>,
    /// Return the page of messages just older than this one.
    pub(super) before: Option<String>,
    /// `brief` leaves out what tools answered. `message_tools_api` has it.
    pub(super) tools: Option<String>,
}

/// What tools were given and answered is most of a long thread and rarely opened, so the page asks for it when it is.
/// Until then it gets enough to name each step.
pub(super) fn without_tool_output(metadata_json: &str) -> Option<String> {
    if !metadata_json.contains("\"tools\"") {
        return None;
    }
    let mut metadata: Value = serde_json::from_str(metadata_json).ok()?;
    for tool in metadata.get_mut("tools")?.as_array_mut()? {
        let output = tool.as_object_mut()?.remove("output");
        let answered = output.as_ref().and_then(Value::as_str).is_some_and(|text| !text.is_empty());
        let long = tool["arguments"]
            .as_str()
            .filter(|arguments| arguments.chars().count() > 600)
            .map(|arguments| nb_core::clip_arguments(arguments, 400));
        if answered || long.is_some() {
            tool["has_output"] = json!(true);
        }
        if let Some(short) = long {
            tool["arguments"] = short.into();
        }
    }
    Some(metadata.to_string())
}

pub(super) async fn message_tools_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    match state.store.get_message(&id) {
        Ok(Some(message)) => {
            let metadata: Value = serde_json::from_str(&message.metadata_json).unwrap_or_default();
            Json(json!({ "tools": metadata.get("tools").and_then(Value::as_array).cloned().unwrap_or_default() })).into_response()
        }
        Ok(None) => (StatusCode::NOT_FOUND, Json(json!({ "error": "message not found" }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) fn thread_unreadable(error: &anyhow::Error) -> (StatusCode, String) {
    tracing::warn!("a thread could not be read: {error:#}");
    (StatusCode::INTERNAL_SERVER_ERROR, "This thread could not be read just now".into())
}

pub(super) async fn thread_state_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Query(q): Query<ThreadStateQuery>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    // Asked before the messages are read, so that a reply which is not among them is one that still ends.
    let still_runs = state.turn_runs(&thread_id);
    let state_bg = state.clone();
    let tid_bg = thread_id.clone();
    let lim = q.limit.unwrap_or(60).clamp(10, 500);
    let before = q.before.clone();
    let brief_tools = q.tools.as_deref() == Some("brief");
    let asked = Instant::now();
    let ver = state.read_version();
    let cache_key = (thread_id.clone(), lim, before.clone(), brief_tools);
    if !still_runs
        && let Ok(cache) = state.read_cache.thread_states.lock()
        && let Some(hit) = cache.get(&cache_key)
        && hit.answers(asked, ver)
    {
        return crate::delivery::cached_json_if_changed(&headers, hit.bytes.clone(), &hit.etag);
    }

    let loaded = tokio::task::spawn_blocking(move || {
        // Pin ONE pooled read-only connection across all 16 queries so opening a chat under
        // 2,200-agent load performs 1 pool checkout instead of 16.
        state_bg.store.with_pinned_read(|| {
            // "Not found" makes the app leave the thread, so only one that is really gone may be called that.
            let mut thread = match state_bg.store.get_thread(&tid_bg) {
                Ok(Some(thread)) => thread,
                Ok(None) => return Err((StatusCode::NOT_FOUND, "thread not found".to_string())),
                Err(error) => return Err(thread_unreadable(&error)),
            };
            thread.provider_id = canonical_provider_id(&state_bg, &thread.provider_id);
            thread.model = canonical_model_for(&thread.provider_id, &thread.model);
            let mut project = match state_bg.store.get_project(&thread.project_id) {
                Ok(Some(project)) => project,
                Ok(None) => return Err((StatusCode::NOT_FOUND, "project not found".to_string())),
                Err(error) => return Err(thread_unreadable(&error)),
            };
            project.default_provider = canonical_provider_id(&state_bg, &project.default_provider);
            project.default_model = canonical_model_for(&project.default_provider, &project.default_model);
            let Ok(epoch) = state_bg.store.get_active_epoch(&project.id) else {
                return Err((StatusCode::INTERNAL_SERVER_ERROR, "epoch error".to_string()));
            };
            let epochs = state_bg.store.list_epochs(&project.id).unwrap_or_default();
            let fetch_lim = lim + 1;
            let mut timeline = if let Some(before) = &before {
                state_bg.store.list_thread_timeline_before(&thread.id, before, fetch_lim).unwrap_or_default()
            } else if thread.kind == ThreadKind::Master {
                let by_thread = state_bg.store.list_thread_timeline(&thread.id, fetch_lim).unwrap_or_default();
                if by_thread.is_empty() {
                    state_bg.store.list_unthreaded_timeline(&project.id, fetch_lim).unwrap_or_default()
                } else {
                    by_thread
                }
            } else {
                state_bg.store.list_thread_timeline(&thread.id, fetch_lim).unwrap_or_default()
            };
            let has_more = timeline.len() > lim;
            if has_more {
                let drop_n = timeline.len() - lim;
                timeline.drain(0..drop_n);
            }
            if brief_tools {
                for item in &mut timeline {
                    if let Some(brief) = without_tool_output(&item.metadata_json) {
                        item.metadata_json = brief;
                    }
                }
            }
            if before.is_none() {
                state_bg.add_unsaved(&mut timeline, |message| message.lane_id.is_none() && message.thread_id.as_ref() == Some(&thread.id));
            }
            let (turns, tokens_in, tokens_out, cached_tokens) = state_bg.store.thread_usage(&thread.id).unwrap_or_default();
            let findings = state_bg.store.list_findings(&project.id).unwrap_or_default();
            let mut lanes = state_bg.store.list_lanes_for_thread(&project.id, &thread.id).unwrap_or_default();
            for lane in &mut lanes {
                state_bg.overlay_lane_activity(lane);
            }
            let approvals = state_bg.store.list_pending_approvals().unwrap_or_default();
            let board = state_bg.store.get_master_board(&project.id).ok();
            let queued_thoughts = state_bg.store.list_queued_thoughts_for_thread(&project.id, &thread.id).unwrap_or_default();
            let checkpoints = state_bg.store.list_checkpoints(&thread.id, 40).unwrap_or_default();
            let goal = state_bg.store.goal(&thread.id).ok().flatten();
            let retry = crate::retries::for_page(&state_bg, &thread.id);
            let active_plan = state_bg.store.latest_plan_for_thread(&thread.id).ok().flatten();
            let arena_id = state_bg.store.find_arena_by_candidate_thread(&thread.id).ok().flatten().map(|a| a.id);
            Ok((
                thread,
                project,
                epoch,
                epochs,
                timeline,
                has_more,
                (turns, tokens_in, tokens_out, cached_tokens),
                findings,
                lanes,
                approvals,
                board,
                queued_thoughts,
                checkpoints,
                goal,
                retry,
                active_plan,
                arena_id,
            ))
        })
    })
    .await;

    let (
        thread,
        project,
        epoch,
        epochs,
        timeline,
        has_more,
        (turns, tokens_in, tokens_out, cached_tokens),
        findings,
        lanes,
        approvals,
        board,
        queued_thoughts,
        checkpoints,
        goal,
        retry,
        active_plan,
        arena_id,
    ) = match loaded {
        Ok(Ok(data)) => data,
        Ok(Err((code, msg))) => return (code, Json(json!({ "error": msg }))).into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    };

    let (radar, pack) = match build_master_pack_cached(&state, &project).await {
        Ok(x) => x,
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
    };

    let active_run = state.get_active_run(&thread.id).or_else(|| state.question_without_run(&thread.id));
    let background = nb_providers::left_running(&thread.id);

    let body = json!({
        "thread": thread,
        "project": project,
        "active_epoch": epoch,
        "epochs": epochs,
        "timeline": timeline,
        "has_more": has_more,
        "usage": {
            "turns": turns,
            "tokens_in": tokens_in,
            "tokens_out": tokens_out,
            "cached_tokens": cached_tokens,
        },
        // The agent is done, and its reply is being saved.
        "ending": still_runs && active_run.is_none(),
        "active_run": active_run,
        "background": background,
        "goes_on": crate::going_on::what(&state, &thread.id),
        "compact_pending": state.compaction.is_manual_pending(&thread.id),
        "others_at_work": crate::leading::others_work_for(&state, &thread.id),
        "checkpoints": checkpoints,
        "findings": findings,
        "lanes": lanes,
        "radar": radar,
        "context_pack": pack,
        "approvals": approvals,
        "board": board,
        "queued_thoughts": queued_thoughts,
        "goal": goal,
        "retry": retry,
        "active_plan": active_plan,
        "arena_id": arena_id,
    });
    let text = match serde_json::to_string(&body) {
        Ok(t) => t,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let etag = crate::delivery::etag_of(text.as_bytes());
    let bytes = axum::body::Bytes::from(text);
    if !still_runs && let Ok(mut cache) = state.read_cache.thread_states.lock() {
        if cache.len() >= 256
            && !cache.contains_key(&cache_key)
            && let Some(oldest) = cache.iter().min_by_key(|(_, v)| v.began).map(|(k, _)| k.clone())
        {
            cache.remove(&oldest);
        }
        cache
            .insert(cache_key, crate::orchestrator::CachedPayload { version: ver, began: asked, bytes: bytes.clone(), etag: etag.clone() });
    }
    crate::delivery::cached_json_if_changed(&headers, bytes, &etag)
}

pub struct SpawnedTurnMeta {
    pub(super) thread_id: String,
    pub(super) project_id: String,
    pub(super) provider_id: String,
    pub(super) model: String,
    pub(super) effort: String,
}

#[derive(Deserialize)]
pub(super) struct EventsQuery {
    /// The page wants `PackedEvents`. A page from before an update, or in an older browser, doesn't ask, and gets text.
    /// If the pieces ever change, this needs another name, so that a page and a daemon of different ages use text.
    #[serde(default)]
    pub(super) pieces: bool,
}

/// A window that takes nothing for this long is gone or asleep. Pages give up a connection after 45 seconds
/// without an event, so this one is of no use to anybody, and until it ends it keeps its memory.
pub(super) const STALLED: std::time::Duration = std::time::Duration::from_secs(60);

pub(super) async fn events_ws_api(
    State(state): State<Arc<AppState>>,
    Query(asked): Query<EventsQuery>,
    axum::Extension(caller): axum::Extension<crate::access::Caller>,
    guest: crate::web_pairing::Guest,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    // Pages say little. The usual 128 KB would be most of what a window takes.
    ws.read_buffer_size(4096).protocols([SOCKET_PROTOCOL]).on_upgrade(move |mut socket| async move {
        let mut ended = std::pin::pin!(crate::web_pairing::access_ended(guest));
        let window = state.alerts.new_connection();
        let mut rx = state.events_tx.subscribe();
        let mut ping_interval = tokio::time::interval(std::time::Duration::from_secs(20));
        let mut packed = (asked.pieces && caller.is_remote()).then(crate::delivery::PackedEvents::new);
        let mut events = crate::window_events::WindowEvents::default();
        'open: loop {
            let due = events.due();
            let heard = tokio::select! {
                event = rx.recv() => match event {
                    Ok(event) => Vec::from_iter(events.take(event)),
                    // It asks for everything anew then.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        events.rest();
                        vec![Arc::new(json!({ "thread_id": "", "project_id": "", "event": { "type": "resync" } }))]
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                () = tokio::time::sleep_until(due.unwrap_or_else(tokio::time::Instant::now)), if due.is_some() => events.rest(),
                () = &mut ended => break,
                // A message, because pages never see protocol pings. Their absence tells a page
                // that the connection died, for instance while the computer slept.
                _ = ping_interval.tick() => vec![Arc::new(json!({ "thread_id": "", "project_id": "", "event": { "type": "ping" } }))],
                incoming = socket.recv() => match incoming {
                    Some(Ok(WsMessage::Close(_)) | Err(_)) | None => break,
                    Some(Ok(WsMessage::Text(report))) => {
                        // Nobody sits in front of a browser that an agent opened.
                        if by_agent.is_none() {
                            state.alerts.window_said(window, &report);
                        }
                        let threads = serde_json::from_str::<Value>(&report).ok().and_then(|report| {
                            Some(report["threads"].as_array()?.iter().filter_map(Value::as_str).map(String::from).collect())
                        });
                        threads.map(|threads| events.show(threads)).unwrap_or_default()
                    }
                    _ => continue,
                },
            };
            for event in heard {
                let text = event.to_string();
                let message = match &mut packed {
                    Some(packed) => match packed.add(text) {
                        Ok(piece) => WsMessage::Binary(piece.into()),
                        Err(_) => break 'open,
                    },
                    None => WsMessage::Text(text.into()),
                };
                if !matches!(tokio::time::timeout(STALLED, socket.send(message)).await, Ok(Ok(()))) {
                    break 'open;
                }
            }
        }
        state.alerts.window_closed(window);
    })
}

/// What a tool that can't take messages mid-turn is told after being stopped to hear one.
/// A resumed session remembers the rest, so only a tool without one needs the recap.
pub(super) fn interrupted_steer_prompt(
    task: &str,
    snap: &crate::orchestrator::ActiveRunSnapshot,
    steer_text: &str,
    resumes_session: bool,
) -> String {
    let clip = |text: &str, chars: usize| text.trim().chars().take(chars).collect::<String>();
    let mut prompt = steer_text.trim().to_string();
    prompt.push_str(
        "\n\n---\nThis message arrived while you were working, so your last step was stopped partway. \
         Check anything that step was changing, then carry on with your work and this message.",
    );
    if resumes_session {
        return prompt;
    }
    if !task.trim().is_empty() {
        prompt.push_str(&format!("\n\nWhat you were working on:\n{}", clip(task, 1800)));
    }
    if !snap.plan.is_empty() {
        prompt.push_str("\n\nYour plan so far:");
        for step in snap.plan.iter().take(12) {
            prompt.push_str(&format!("\n- [{}] {}", step.status, step.content));
        }
    }
    if !snap.tools.is_empty() {
        prompt.push_str("\n\nSteps already done (don't repeat finished edits):");
        for tool in &snap.tools[snap.tools.len().saturating_sub(12)..] {
            let state = if tool.is_error { "error" } else { tool.status.as_str() };
            prompt.push_str(&format!("\n- {} ({state}): {}", tool.name, clip(&tool.arguments, 160)));
            if let Some(first) = tool.output.as_deref().and_then(|out| out.lines().next()) {
                prompt.push_str(&format!(" -> {}", clip(first, 160)));
            }
        }
    }
    if !snap.last_words().is_empty() {
        prompt.push_str(&format!("\n\nWhat you had written so far:\n{}", clip(snap.last_words(), 2400)));
    }
    prompt
}

/// Sends a message of another thread's agent. One at work reads it at its next step, or right after its reply.
pub(crate) async fn hand_over(state: &Arc<AppState>, thread_id: &str, req: MasterMessageReq) -> Result<(), (StatusCode, Json<Value>)> {
    send_by_steer(state, thread_id, req, ByAgent(true), Asker::FREE).await.map(drop)
}

/// Sends a message as `/steer` does, and says what became of it.
pub(crate) async fn send_by_steer(
    state: &Arc<AppState>,
    thread_id: &str,
    req: MasterMessageReq,
    by: ByAgent,
    asker: Asker,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    steer_thread_api(State(state.clone()), Path(thread_id.into()), by, asker, Json(req)).await.map(|(_, answer)| answer)
}

pub(crate) async fn steer_thread_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    by: ByAgent,
    asker: Asker,
    Json(req): Json<MasterMessageReq>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    asker.may_direct(&state, &thread_id)?;
    let steer_text = req.content.trim().to_string();
    if steer_text.is_empty() {
        return Err((StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "steer message cannot be empty" }))));
    }

    let thread = state
        .store
        .get_thread(&thread_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?
        .ok_or_else(|| (StatusCode::NOT_FOUND, Json(json!({ "error": "thread not found" }))))?;

    if let Some(done) = crate::goals::answer(&state, &thread_id, &steer_text, by).await {
        return done;
    }
    if let Some(done) = crate::memory_api::listen(&state, &thread_id, &steer_text, by.0 || req.by_agent) {
        return done;
    }
    steer(state, thread, by, req, &[], &[]).await
}

/// Gives a message to the agent at work. `steer_thread_api` has listened to it before: what comes from the queue can be of
/// another thread, and was listened to when it was put there.
pub(super) async fn steer(
    state: Arc<AppState>,
    thread: nb_core::Thread,
    by: ByAgent,
    req: MasterMessageReq,
    queued: &[nb_core::QueuedThought],
    parts: &[(usize, usize, bool)],
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let thread_id = thread.id.clone();
    // Offsets refer to the exact UTF-8 text of the combined queue.
    let steer_text = if queued.is_empty() { req.content.trim().to_string() } else { req.content.clone() };
    let is_by_agent = by.0 || req.by_agent;
    let req = MasterMessageReq { by_agent: is_by_agent, ..req };
    let failed = |e: anyhow::Error| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() })));
    let consumed = || {
        if queued.is_empty() {
            return Ok(());
        }
        state.store.end_taken_thoughts(queued).map_err(failed)
    };
    let details = |mut meta: Value| {
        if !queued.is_empty() {
            meta["owner_ranges"] = json!(owner_ranges(parts));
            meta["queue_parts"] = json!(parts);
        }
        meta
    };
    // If the reply ends or cannot accept a steer, put the originals back. Sending
    // their concatenation as a new message would lose the individual senders.
    let next = async |route: MasterMessageReq| {
        if queued.is_empty() {
            return send_or_queue(&state, &thread_id, route).await;
        }
        for item in queued {
            state.store.put_thoughts_back(Some(&item.id)).map_err(failed)?;
        }
        if state.is_busy(&thread_id) {
            return Ok(None);
        }
        send_queued(&state, &thread_id, route).await
    };
    if let Some(done) = named_agents_answer(&state, &thread_id, &steer_text, is_by_agent).await {
        if done.is_ok() {
            consumed()?;
        }
        return done;
    }
    let _kept_first = if is_by_agent { None } else { person_goes_on(&state, &thread_id) };

    // Nothing to steer: it is a normal message.
    let Some(active_steer) = state.get_run_steering(&thread_id) else {
        let sent = next(req).await?;
        return Ok(sent_reply(&state, &thread_id, sent, "started"));
    };

    // Where the agent can take a message mid-turn, it gets one: nothing is stopped and nothing is lost.
    if active_steer.supports_live_inject && !runs_on_an_old_codex(&state, &thread_id) {
        if is_by_agent && let Some(why) = why_an_agent_waits(&state, &thread, &steer_text) {
            return Ok(next_with_reason(&state, &thread_id, next(req).await?, why));
        }
        // The reply at work stays on its model, and the next one is on the new one.
        reroute(&state, &thread, &req)?;
        let epoch = state
            .store
            .get_active_epoch(&thread.project_id)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
        let message = TimelineItem {
            id: new_id("msg"),
            project_id: thread.project_id.clone(),
            epoch_id: epoch.id,
            thread_id: Some(thread.id.clone()),
            lane_id: None,
            role: "user".into(),
            content: steer_text.clone(),
            metadata_json: details(
                json!({ "kind": "steer", "mode": "live_inject", "by_agent": is_by_agent, "hands_back": active_steer.hands_back }),
            )
            .to_string(),
            tokens_in: 0,
            tokens_out: 0,
            cached_tokens: 0,
            provider_id: Some(active_steer.persisted_provider_id.clone()),
            model: Some(active_steer.persisted_model.clone()),
            node: None,
            latency_ms: None,
            created_at: Utc::now(),
        };
        let from = if is_by_agent { nb_providers::MessageFrom::Agent } else { nb_providers::MessageFrom::Person };
        if !state.push_steer(&thread_id, &message, from) {
            let sent = next(req).await?;
            return Ok(sent_reply(&state, &thread_id, sent, "started"));
        }
        consumed()?;
        state.set_thread_activity(&thread_id, "working", "Reading your message…");
        state.emit_ws_event(
            &thread_id,
            &thread.project_id,
            json!({
                "type": "steer_queued",
                "message": message,
            }),
        );
        return Ok((
            StatusCode::ACCEPTED,
            Json(json!({
                "ok": true,
                "mode": "live_inject",
                "thread_id": thread_id,
                "project_id": thread.project_id,
            })),
        ));
    }

    // Whether an added agent or Muse keeps half a step when it is stopped is anybody's guess, so it is
    // left to finish. Stopping Muse also ends a workflow it left running.
    let running = state.find_provider(&active_steer.persisted_provider_id);
    if let Some(agent) = running.filter(|provider| {
        req.never_stop
            || provider.driver == nb_core::ProviderDriverKind::AcpAgent
            || provider.driver == nb_core::ProviderDriverKind::MuseCli
    }) {
        let why = format!("{} can't read messages while it works, so this one is next.", agent.display_name);
        return Ok(next_with_reason(&state, &thread_id, next(req).await?, &why));
    }

    // Before anything is stopped, because a model that isn't there would leave the thread with neither.
    reroute(&state, &thread, &req)?;
    // The others (Grok, Cursor and an old Codex) have to be stopped and resumed. What they had
    // written and done is saved first.
    let Some((s, Some(active_steer))) = state.stop_run(&thread_id) else {
        let sent = next(req).await?;
        return Ok(sent_reply(&state, &thread_id, sent, "started"));
    };

    let steps = s.steps();
    if s.has_begun() || !s.plan.is_empty() {
        let said = match s.text.trim() {
            "" => format!("_Stopped after {steps} step{} to read your message._", if steps == 1 { "" } else { "s" }),
            text => text.to_string(),
        };
        let details = json!({ "steered_checkpoint": true, "plan": s.plan });
        save_cut_short(&state, &thread, &s, said, details).await;
    }

    // `reroute` has put the model that was asked for on the thread.
    let provider_id = state.store.get_thread(&thread_id).ok().flatten().map_or(active_steer.persisted_provider_id, |now| now.provider_id);
    let resumes = state.find_provider(&provider_id).is_some_and(|p| resumable_session(&thread, &p).is_some());
    let handoff_req = MasterMessageReq {
        content: interrupted_steer_prompt(&active_steer.original_prompt, &s, &steer_text, resumes),
        max_output_tokens: req.max_output_tokens.or(active_steer.max_output_tokens),
        ..Default::default()
    };
    state.emit_ws_event(&thread_id, &thread.project_id, json!({ "type": "steer_applied", "messages": usize::MAX, "restarted": true }));

    let bubble = TurnMessage::Shown {
        text: steer_text.clone(),
        details: details(json!({ "kind": "steer", "mode": "checkpoint_handoff", "by_agent": is_by_agent })),
        task: format!("{}\n\n{steer_text}", active_steer.original_prompt.trim()),
    };
    let sent = match spawn_thread_turn_with(state.clone(), thread_id.clone(), handoff_req, None, bubble).await {
        Err((StatusCode::CONFLICT | StatusCode::LOCKED, _)) => {
            if !queued.is_empty() {
                return Ok(sent_reply(&state, &thread_id, next(req).await?, "started"));
            }
            queue_message_with(
                &state,
                &thread.project_id,
                &thread_id,
                &steer_text,
                MasterMessageReq { by_agent: is_by_agent, ..Default::default() },
            )
            .await?;
            None
        }
        started => {
            let sent = started?;
            consumed()?;
            Some(sent)
        }
    };
    Ok(sent_reply(&state, &thread_id, sent, "checkpoint_handoff"))
}

/// Lets a thread go on with another provider, model or effort from its next reply on. What is left out stays, apart from the
/// model of another provider. False when nothing changes.
pub(crate) fn reroute(state: &AppState, thread: &nb_core::Thread, req: &MasterMessageReq) -> Result<bool, (StatusCode, Json<Value>)> {
    let refuse = |status: StatusCode, why: String| (status, Json(json!({ "error": why })));
    let given = |choice: &Option<String>| choice.as_deref().map(str::trim).filter(|it| !it.is_empty()).map(String::from);
    let provider_id = given(&req.provider_id).map_or(thread.provider_id.clone(), |id| canonical_provider_id(state, &id));
    let is_other = provider_id != thread.provider_id;
    let asked = given(&req.model);
    let gov = load_user_settings().model_governance;
    let effort = given(&req.effort).map_or(thread.effort.clone(), |effort| gov.resolve_effort(&effort));
    if !is_other && asked.as_ref().is_none_or(|model| *model == thread.model) && effort == thread.effort {
        return Ok(false);
    }
    let provider =
        state.find_provider(&provider_id).ok_or_else(|| refuse(StatusCode::BAD_REQUEST, no_such_provider(state, &provider_id)))?;
    if !provider.enabled {
        let why = format!("Provider `{}` is turned off in Settings -> Providers", provider.display_name);
        return Err(refuse(StatusCode::BAD_REQUEST, why));
    }
    let model = asked.unwrap_or_else(|| if is_other { provider.default_model.clone() } else { thread.model.clone() });
    let picks_itself = matches!(provider_id.as_str(), "persistent-orchestrator" | "frontier-orchestrator");
    if !picks_itself && !gov.is_model_enabled(&provider_id, &model) {
        return Err(refuse(StatusCode::BAD_REQUEST, format!("Model `{model}` is turned off in Settings -> Providers")));
    }
    state
        .store
        .update_thread(&thread.id, None, None, Some(&provider_id), Some(&model), Some(&effort), None)
        .map_err(|e| refuse(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "thread_updated" }));
    Ok(true)
}

/// Why a message of an agent has to wait for the end of a reply, although the one at work could read it now.
pub(super) fn why_an_agent_waits(state: &AppState, thread: &nb_core::Thread, message: &str) -> Option<&'static str> {
    if state.get_run_steering(&thread.id).is_some_and(|run| run.inbox.lock().expect("steering inbox lock").is_yes_for_reply()) {
        return Some("The person allowed something for the rest of this reply. That was for their own request, so this message is next.");
    }
    let folder = state.store.get_project(&thread.project_id).ok().flatten().map(|project| project.workspace_root);
    crate::fleet_harness::starts_with_command(message, folder.as_deref())
        .then_some("A command needs a reply of its own, so this one is next.")
}

pub(super) fn next_with_reason(state: &AppState, thread_id: &str, sent: Option<SpawnedTurnMeta>, why: &str) -> (StatusCode, Json<Value>) {
    let (status, Json(mut reply)) = sent_reply(state, thread_id, sent, "started");
    if reply["mode"] == "queued" {
        reply["why"] = why.into();
    }
    (status, Json(reply))
}
