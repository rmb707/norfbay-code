#[allow(unused_imports)]
use super::*;

pub fn spawn_thread_turn(
    state: Arc<AppState>,
    thread_id: String,
    req: MasterMessageReq,
    sse_forward: Option<mpsc::Sender<StreamEvent>>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<SpawnedTurnMeta, (StatusCode, Json<Value>)>> + Send>> {
    spawn_thread_turn_with(state, thread_id, req, sse_forward, TurnMessage::Prompt)
}

/// What the conversation shows for the message that starts a turn.
pub(crate) enum TurnMessage {
    /// The prompt itself.
    Prompt,
    /// Something shorter than what the model gets. `task` is what the turn is about in the user's own
    /// words, in case it's interrupted too.
    Shown { text: String, details: Value, task: String },
    /// Queued messages, by id. They leave the queue as this one is saved.
    Queued(Vec<String>, Vec<(usize, usize)>),
}

/// Everything one turn needs once its message is saved.
pub(super) struct ThreadRun {
    pub(super) state: Arc<AppState>,
    pub(super) run_id: u64,
    pub(super) thread: nb_core::Thread,
    pub(super) project: Project,
    pub(super) epoch: nb_core::Epoch,
    pub(super) provider: ProviderInstanceConfig,
    pub(super) model: String,
    pub(super) effort: String,
    pub(super) is_orchestrator: bool,
    pub(super) req: MasterMessageReq,
    pub(super) user_msg_id: String,
    pub(super) task: String,
    pub(super) goal: Option<nb_core::goals::Goal>,
    pub(super) effective_workspace_root: String,
    pub(super) thread_items: Vec<TimelineItem>,
    pub(super) steering_inbox: nb_providers::SteeringInbox,
    /// Otherwise a command-line agent does, with a conversation of its own.
    pub(super) nb_code_runs_the_turn: bool,
    /// A provider had refused the turn before this one.
    pub(super) tries_again: bool,
    /// Nobody said anything: something the agent left running has ended, and it goes on.
    pub(super) goes_on: bool,
}

/// Saves the message and starts the turn. Answers 409 while another turn has the thread, and 423 when the person stopped it:
/// every turn begins here, so nothing sets a chat going again before they do.
pub(crate) fn spawn_thread_turn_with(
    state: Arc<AppState>,
    thread_id: String,
    req: MasterMessageReq,
    sse_forward: Option<mpsc::Sender<StreamEvent>>,
    message: TurnMessage,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<SpawnedTurnMeta, (StatusCode, Json<Value>)>> + Send>> {
    Box::pin(async move {
        let mut thread = state
            .store
            .get_thread(&thread_id)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?
            .ok_or_else(|| (StatusCode::NOT_FOUND, Json(json!({ "error": "thread not found" }))))?;
        let stopped = || (StatusCode::LOCKED, Json(json!({ "error": "The person stopped this chat, and only they can go on with it." })));
        if thread.stopped_by_person {
            return Err(stopped());
        }
        let mut new_goal = crate::goals::from_message(&thread, &req.content)
            .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?;
        // Bind an owner-started tracker goal once. Subsequent turns use the stored revision, not regenerated prose.
        if let Some(goal) = new_goal.as_mut()
            && thread.kind == ThreadKind::Master
            && !req.by_agent
            && !state.store.is_from_outside(&thread.id)
            && let Some(m) = state
                .store
                .mission(&thread.project_id)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":e.to_string()}))))?
            && m["work_goal"] == goal.text
            && m["accepted"].is_null()
        {
            goal.project_revision = m["revision"].as_i64();
        }
        // Replying in a settled ("completed") thread automatically reopens it into active threads!
        if thread.status == "completed" {
            let _ = state.store.update_thread(&thread.id, None, Some("active"), None, None, None, None);
        }
        // Whoever writes in a snoozed thread wants it back. What was queued before the snooze changes nothing, nor does
        // the work for a goal.
        let written = match &message {
            TurnMessage::Prompt => true,
            TurnMessage::Shown { details, .. } => {
                !["goal_check", crate::background::KIND, crate::retries::KIND].contains(&details["kind"].as_str().unwrap_or_default())
            }
            TurnMessage::Queued(..) => false,
        };
        if thread.place.snoozed_until.is_some() && written {
            let _ = state.store.organize_thread(&thread.id, &nb_core::Organize::Wake);
        }
        let project = state
            .store
            .get_project(&thread.project_id)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?
            .ok_or_else(|| (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))))?;
        let epoch = state
            .store
            .get_active_epoch(&project.id)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;

        let user_cfg = load_user_settings();
        let gov = &user_cfg.model_governance;
        let raw_provider_id = req.provider_id.clone().unwrap_or_else(|| thread.provider_id.clone());
        let raw_effort = req.effort.clone().unwrap_or_else(|| thread.effort.clone());
        let is_frontier_orch = raw_provider_id == "frontier-orchestrator";
        let is_persistent_orch = raw_provider_id == "persistent-orchestrator";

        let requested_frontier_pick = req.model.clone().unwrap_or_else(|| thread.model.clone());
        let loop_chat = thread.id.starts_with("thr_loop_");
        let (provider, model, effort) = if loop_chat && is_frontier_orch && matches!(requested_frontier_pick.trim(), "" | "auto") {
            let (p, model) = crate::loops::routing::route(&state, gov, &project.id, nb_core::AgentRole::Steward, false, (None, None), &[])
                .await
                .map_err(|err| (StatusCode::BAD_REQUEST, Json(json!({"error":err.to_string()}))))?;
            (p, model, gov.resolve_effort(&raw_effort))
        } else if loop_chat && is_persistent_orch {
            return Err((StatusCode::BAD_REQUEST, Json(json!({"error":"Loop conversations require a frontier model."}))));
        } else if is_persistent_orch {
            let resolved = resolve_live_persistent_orchestrator(&state, gov, &raw_effort, Some(&req.content))
                .await
                .map_err(|msg| (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))))?;
            let resolved_provider = state.find_provider(&resolved.provider_id).ok_or_else(|| {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("resolved persistent provider `{}` unavailable", resolved.provider_id) })),
                )
            })?;
            (resolved_provider, resolved.model, resolved.effort)
        } else if is_frontier_orch {
            let resolved =
                resolve_live_frontier_orchestrator(&state, gov, &raw_effort, Some(&req.content), Some(&requested_frontier_pick), None)
                    .await
                    .map_err(|msg| (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))))?;
            let resolved_provider = state.find_provider(&resolved.provider_id).ok_or_else(|| {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("resolved frontier provider `{}` unavailable", resolved.provider_id) })),
                )
            })?;
            (resolved_provider, resolved.model, resolved.effort)
        } else {
            let normalized_pid = canonical_provider_id(&state, &raw_provider_id);
            let p = state
                .find_provider(&normalized_pid)
                .ok_or_else(|| (StatusCode::BAD_REQUEST, Json(json!({ "error": no_such_provider(&state, &normalized_pid) }))))?;
            if !p.enabled {
                return Err((
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("Provider `{}` is turned off in Settings -> Providers", p.display_name) })),
                ));
            }
            let m = req
                .model
                .clone()
                .unwrap_or_else(|| if p.id == thread.provider_id { thread.model.clone() } else { p.default_model.clone() });
            if !gov.is_model_enabled(&p.id, &m) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("Model `{m}` is turned off in Settings -> Providers") })),
                ));
            }
            (p, m, gov.resolve_effort(&raw_effort))
        };
        if thread.id.starts_with("thr_loop_") && !crate::orchestrator::loop_provider_allowed(&provider, &model) {
            return Err((StatusCode::BAD_REQUEST, Json(json!({"error":"Loop conversations require a frontier model."}))));
        }
        let persisted_provider_id = if is_persistent_orch {
            "persistent-orchestrator".to_string()
        } else if is_frontier_orch {
            "frontier-orchestrator".to_string()
        } else {
            provider.id.clone()
        };
        let persisted_model = if is_persistent_orch {
            "open-router".to_string()
        } else if is_frontier_orch {
            if requested_frontier_pick.trim().is_empty() { "auto".to_string() } else { requested_frontier_pick.trim().to_string() }
        } else {
            model.clone()
        };

        let Some(run_id) = state.begin_run(&thread.id, &provider.id, &model) else {
            return Err((StatusCode::CONFLICT, Json(json!({ "error": "This thread is still working on another message." }))));
        };
        // It can have been moved somewhere else until the run began. Nothing moves it from here on.
        thread = match state.store.get_thread(&thread.id) {
            Ok(Some(thread)) => thread,
            other => {
                state.end_run(&thread.id, run_id);
                let why = other.err().map_or("thread not found".into(), |e| e.to_string());
                return Err((StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": why }))));
            }
        };
        // A stop from before this point found nothing to end.
        if thread.stopped_by_person {
            state.end_run(&thread.id, run_id);
            return Err(stopped());
        }
        let tries_again = matches!(&message, TurnMessage::Shown { details, .. } if details["kind"] == crate::retries::KIND);
        if tries_again && !state.store.begin_retry(&thread.id).unwrap_or(false) {
            state.end_run(&thread.id, run_id);
            return Err((StatusCode::CONFLICT, Json(json!({ "error": "Nothing waits here any more." }))));
        }

        if crate::titles::is_unnamed(&thread) {
            let words = new_goal.as_ref().map_or(&req.content, |goal| &goal.text);
            crate::titles::name_from_message(&state, &thread, words);
        }
        if thread.provider_id != persisted_provider_id || thread.model != persisted_model || thread.effort != effort {
            let _ = state.store.update_thread(
                &thread.id,
                None,
                None,
                Some(&persisted_provider_id),
                Some(&persisted_model),
                Some(&effort),
                None,
            );
        }

        let queued_ids = match &message {
            TurnMessage::Queued(ids, _) => ids.clone(),
            _ => Vec::new(),
        };
        let (shown_text, shown_details, task) = match message {
            TurnMessage::Shown { text, details, task } => (text, details, task),
            TurnMessage::Queued(_, ranges) => {
                (req.content.clone(), json!({"owner_ranges":ranges,"by_agent":req.by_agent}), req.content.clone())
            }
            _ if req.by_agent => (req.content.clone(), json!({"by_agent":true}), req.content.clone()),
            _ => (req.content.clone(), json!({}), req.content.clone()),
        };

        let shown_kind = shown_details["kind"].as_str().unwrap_or_default().to_string();
        let effective_workspace_root = match folder_to_work_in(&state, &project, &mut thread).await {
            Ok(folder) => folder,
            Err(e) => {
                state.end_run(&thread.id, run_id);
                return Err((StatusCode::BAD_REQUEST, Json(json!({ "error": format!("{e:#}") }))));
            }
        };

        let user_msg_id = new_id("msg");
        let user_item = TimelineItem {
            id: user_msg_id.clone(),
            project_id: project.id.clone(),
            epoch_id: epoch.id.clone(),
            thread_id: Some(thread.id.clone()),
            lane_id: None,
            role: "user".into(),
            content: shown_text,
            metadata_json: shown_details.to_string(),
            tokens_in: 0,
            tokens_out: 0,
            cached_tokens: 0,
            provider_id: Some(provider.id.clone()),
            model: Some(model.clone()),
            node: None,
            latency_ms: None,
            created_at: Utc::now(),
        };
        state.save_what_waits();
        // Atomically persist the initial running_turns snapshot, absorb queued thoughts, save the user
        // message, and clear any superseded retry in ONE group-committed SQLite WAL transaction.
        let running_turn = state.running_turn_snapshot(&thread.id, run_id).map(|snap| (thread.id.clone(), snap));
        let clear_retry_id = (!tries_again).then(|| thread.id.clone());
        let mission_started = match state.store.mission_started(&thread.id) {
            Ok(started) => started,
            Err(error) => {
                state.end_run(&thread.id, run_id);
                return Err((StatusCode::CONFLICT, Json(json!({"error":error.to_string()}))));
            }
        };
        if mission_started {
            state.board_changed(&thread.project_id);
        }
        let saved = state.store.send_queued_thoughts_async(queued_ids, user_item.clone(), running_turn, clear_retry_id).await;
        if !matches!(saved, Ok(true)) {
            if mission_started {
                let _ = state.store.mission_return(&thread.id, true, "The message could not be saved.");
                state.board_changed(&thread.project_id);
            }
            state.end_run(&thread.id, run_id);
            let error = match saved {
                Err(e) => format!("Your message could not be saved: {e}"),
                Ok(_) => "The queue changed in another window.".into(),
            };
            return Err((StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": error }))));
        }
        if tries_again && let Some(goal) = state.store.retry(&thread.id).ok().flatten().and_then(|retry| retry.why.goal) {
            crate::goals::go_on_after_wait(&state, &thread.id, &goal);
        }
        if let Err(e) = crate::goals::message_sent(&state, &thread.id, new_goal.as_ref()) {
            tracing::warn!("the goal of {} was not saved: {e:#}", thread.id);
        }
        // Read before anyone can steer: a steer saved from here on reaches the model through its inbox.
        let mut thread_items = state.store.list_thread_context(&thread.id, crate::compaction::HISTORY_ROWS).unwrap_or_default();
        // A helper's report can land right behind the message, which still has to come last.
        thread_items.retain(|item| item.id != user_msg_id);
        thread_items.push(user_item);

        let goes_on = shown_kind == crate::background::KIND;
        let steering_inbox = nb_providers::new_steering_inbox();
        let nb_code_runs_the_turn = provider.driver.runs_in_nb_code();
        let steering = crate::orchestrator::ActiveRunSteering {
            inbox: steering_inbox.clone(),
            supports_live_inject: match provider.driver {
                nb_core::ProviderDriverKind::ClaudeCli => true,
                nb_core::ProviderDriverKind::CodexCli => nb_providers::codex_takes_messages_while_it_works(&provider),
                _ => nb_code_runs_the_turn || nb_providers::acp_agents::hears_messages(&provider),
            },
            hands_back: nb_code_runs_the_turn || provider.driver == nb_core::ProviderDriverKind::ClaudeCli,
            original_prompt: task.clone(),
            persisted_provider_id,
            persisted_model,
            effort: effort.clone(),
            max_output_tokens: req.max_output_tokens,
        };
        state.set_thread_activity(&thread.id, "working", "Thinking…");
        state.emit_ws_event(
            &thread.id,
            &project.id,
            json!({
                "type": "meta",
                "started": true,
                "provider_id": provider.id,
                "model": model,
                "node": Value::Null,
            }),
        );

        let meta = SpawnedTurnMeta {
            thread_id: thread.id.clone(),
            project_id: project.id.clone(),
            provider_id: provider.id.clone(),
            model: model.clone(),
            effort: effort.clone(),
        };
        let run = ThreadRun {
            state: state.clone(),
            run_id,
            goal: crate::goals::active(&state, &thread.id),
            thread,
            project,
            epoch,
            provider,
            model,
            effort,
            is_orchestrator: is_frontier_orch || is_persistent_orch,
            req,
            user_msg_id,
            task,
            effective_workspace_root,
            thread_items,
            steering_inbox,
            nb_code_runs_the_turn,
            tries_again,
            goes_on,
        };
        // Everything slow happens in the task: the message is on the page at once. It starts when Stop can
        // reach it, or not at all when Stop came first.
        let (start, started) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(Box::pin(async move {
            if started.await.is_ok() {
                run_thread_turn(run, sse_forward).await;
            }
        }));
        if state.open_run(&meta.thread_id, run_id, steering, task.abort_handle()) {
            let _ = start.send(());
        } else if !state.is_busy(&meta.thread_id) {
            state.clear_thread_activity(&meta.thread_id);
            state.emit_ws_event(&meta.thread_id, &meta.project_id, json!({ "type": "stopped" }));
        }
        Ok(meta)
    })
}

pub(super) async fn run_thread_turn(run: ThreadRun, sse_forward: Option<mpsc::Sender<StreamEvent>>) {
    let (tx, rx) = mpsc::channel::<StreamEvent>(256);
    let pump = tokio::spawn(pump_turn_events(
        run.state.clone(),
        run.thread.id.clone(),
        run.project.id.clone(),
        provider_driver_tag(&run.provider),
        run.run_id,
        PathBuf::from(&run.effective_workspace_root),
        rx,
        sse_forward,
    ));
    let (mut system_prompt, mut mode) = (String::new(), TurnMode::Build);
    let mut tool_chars = 0;
    let mut guidance = Value::Null;
    let turn = async {
        let ThreadRun { state, thread, project, provider, .. } = &run;
        let work = crate::environments::begin(state, thread, project, provider, &run.req.content).await?;
        let (model_req, tool_ctx, told) = prepare_thread_turn(&run, work.as_ref().map(|work| work.away()), &tx).await?;
        guidance = told;
        system_prompt = model_req.system_prompt.clone();
        mode = model_req.mode;
        tool_chars = nb_providers::tools_json_len(&model_req.tools);
        let whose = Whose { project_id: &run.project.id, thread_id: Some(&run.thread.id), lane_id: None };
        let mut outcome = run_metered(&run.state, whose, &run.provider, model_req, Some(tool_ctx), tx).await;
        if let Some(work) = work {
            if let Err(e) = outcome {
                outcome = Err(work.explain(e, &run.provider).await);
            }
            work.end().await;
        }
        outcome
    };
    // A bug in one turn must not leave its thread working forever.
    let result = std::panic::AssertUnwindSafe(turn)
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("NB Code hit an internal error. Try again.")));
    // The last words are still on their way through the pump.
    let _ = tokio::time::timeout(Duration::from_secs(2), pump).await;
    finish_thread_turn(run, result, system_prompt, tool_chars, mode, guidance).await;
}

/// Turns a saved message into what the model gets: the checkpoint, history, instructions and tools.
pub(super) async fn prepare_thread_turn(
    run: &ThreadRun,
    away: Option<&nb_providers::away::Away>,
    tx: &mpsc::Sender<StreamEvent>,
) -> anyhow::Result<(ModelRequest, ToolContext, Value)> {
    let ThreadRun { state, thread, project, epoch, provider, model, effort, req, .. } = run;
    let effective_workspace_root = &run.effective_workspace_root;
    let user_cfg = load_user_settings();
    let gov = &user_cfg.model_governance;
    // What it sets up here would not be there.
    let setup_note = if away.is_some() { None } else { crate::copy_setup::ready(state, thread).await? };
    if setup_note.is_some() || away.is_some() {
        state.set_thread_activity(&thread.id, "working", format!("Thinking ({model})…"));
    }

    // Zero-pollution automatic per-turn Git tree checkpoint BEFORE the agent modifies any files!
    if let Ok(Some(snap)) = crate::checkpoints::quick_snapshot(std::path::Path::new(&effective_workspace_root)).await {
        let label_preview: String = run.task.lines().next().unwrap_or("Before turn").trim().chars().take(56).collect();
        let cp = nb_core::TurnCheckpoint {
            id: new_id("ckpt"),
            thread_id: thread.id.clone(),
            project_id: project.id.clone(),
            timeline_item_id: Some(run.user_msg_id.clone()),
            workspace_path: effective_workspace_root.clone(),
            tree_sha: snap.tree_sha,
            head_sha: snap.head_sha,
            branch: snap.branch,
            dirty_files: snap.dirty_files,
            label: if label_preview.is_empty() { "Before turn".into() } else { label_preview },
            created_at: Utc::now(),
        };
        let _ = state.store.create_checkpoint(&cp);
    }

    let mut messages: Vec<ChatMessage> = Vec::new();
    let retired = state.store.retired_sources(&project.id, &thread.id)?;
    let mut earlier_summary = None;
    for item in run.thread_items.iter().cloned() {
        match item.role.as_str() {
            "summary" => earlier_summary = Some(crate::compaction::current_summary(item, &retired)),
            "user" if retired.contains(&item.id) => continue,
            "user" | "assistant" => messages.push(ChatMessage {
                content: item.told().into_owned(),
                role: item.role,
                reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }),
            "receipt" if serde_json::from_str::<Value>(&item.metadata_json).is_ok_and(|m| m["mission_receipt"] == true) => continue,
            "receipt" => messages.push(ChatMessage {
                role: "user".into(),
                content: format!("[{}]\n{}", crate::crew::said_by(&item).unwrap_or_else(|| "Subagent Receipt".into()), item.content),
                reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }),
            _ => {}
        }
    }
    // If a steering continuity handoff provided an enriched prompt, feed the full structured handoff
    // to the model while keeping the concise user steer bubble in the persisted timeline!
    // In a chat from outside, words don't bring other chats, pull requests or commands along.
    let from_outside = state.store.is_from_outside(&thread.id);
    let prompt = crate::goals::words_for_agent(&req.content);
    let prompt = if from_outside { prompt } else { crate::references::explained(&prompt) };
    if let Some(last_msg) = messages.last_mut() {
        last_msg.content = prompt.clone();
    }

    if !from_outside {
        let folder = std::path::Path::new(effective_workspace_root);
        let (numbers, issues) = tokio::join!(crate::pull_requests::references(folder, &run.task), crate::issues::mentioned(&run.task));
        for note in [numbers, issues].into_iter().flatten() {
            if let Some(last_msg) = messages.last_mut()
                && last_msg.role == "user"
            {
                last_msg.content = format!("{}\n\n{note}", last_msg.content);
            }
        }
    }

    // Native slash-command & tailored-skill expansion ANYWHERE in the prompt (leading or inline),
    // with warm :4100/fleet/skills/expand + native Rust SKILL.md fallback.
    // As it is now: the model of this message may have changed the speed.
    let (mut mode, speed, agent_mode) = state.store.get_thread(&thread.id)?.map(|t| (t.mode, t.speed, t.agent_mode)).unwrap_or_default();
    let mut slash_goal_mode = false;
    if !from_outside
        && prompt.contains('/')
        && let Some(exp) = crate::fleet_harness::fleet_skills_expand(&prompt, Some(effective_workspace_root)).await
        && exp.get("matched").and_then(|v| v.as_bool()).unwrap_or(false)
    {
        // For this message only.
        if mode == TurnMode::Build && !crate::goals::is_work(&req.content) && exp["readOnly"] == true {
            mode = if exp["command"] == "plan" { TurnMode::Plan } else { TurnMode::Ask };
        }
        if exp.get("command").and_then(|v| v.as_str()) == Some("goal") {
            slash_goal_mode = true;
        }
        if let Some(expanded) = exp.get("expandedPrompt").and_then(|v| v.as_str())
            && !expanded.trim().is_empty()
            && let Some(last_msg) = messages.last_mut()
            && last_msg.role == "user"
        {
            last_msg.content = expanded.to_string();
        }
    }

    let goal = run.goal.as_ref().filter(|_| !mode.only_reads());
    if mode.only_reads() {
        crate::goals::pause(state, &thread.id, "Your last message asked to change nothing.");
    }

    let is_master = thread.kind == ThreadKind::Master;
    let role_profile = state.profile_for(if is_master { AgentRole::Steward } else { AgentRole::Builder });
    let mut caps = role_profile.capabilities.clone();
    caps.can_dispatch_subagents = !mode.only_reads();
    if mode.only_reads() {
        caps.can_write_files = false;
        caps.can_run_mutating_shell = false;
        caps.can_desktop_input = false;
    } else {
        // The person's own chat, also when it leads others: what it may do is the project's setting. Without this right each
        // agent locks itself up in its own way, and then can't even call the tools for leading.
        caps.can_write_files = true;
        caps.can_run_mutating_shell |= project.autonomy_policy.allows_mutating_shell();
    }
    if let Some(away) = away {
        // Helpers and the desktop are on this computer, not where the agent works. In a container only `ask_user` is left
        // of what comes with helpers.
        caps.can_dispatch_subagents &= away.is_container();
        caps.can_desktop_input = false;
    }
    let tools = if from_outside || (away.is_some() && !provider.driver.runs_in_nb_code()) {
        Default::default()
    } else {
        crate::thread_prompt::Tools::of(state, provider, &caps, away)
    };
    let mut system_prompt = if is_master {
        let (_radar, pack) = build_master_pack(state, project).await?;
        // Keep message 0 (system prompt) 100% static so local & frontier KV-cache prefixes stay hot across turns;
        // attach mutable radar/board/git state (`dynamic_tail`) onto the latest user turn!
        if !pack.dynamic_tail.trim().is_empty()
            && let Some(last_msg) = messages.last_mut()
            && last_msg.role == "user"
        {
            last_msg.content = format!("{}\n\n[Live Workspace Snapshot]\n{}", last_msg.content, pack.dynamic_tail.trim());
        }
        format!("{}{}", tools.translate(&pack.static_prefix), crate::thread_prompt::about_agents(state, &project.id, &tools))
    } else {
        crate::thread_prompt::about_task(state, project, thread, effective_workspace_root, &tools).await
    };
    if !from_outside {
        let mut brief = state.store.mission_brief(&project.id, &thread.id)?;
        if crate::memory_api::whose_work(state, Some(&thread.id), effective_workspace_root) == crate::memory_api::Work::Own
            && !state.store.quotes_strangers(&thread.id)
        {
            brief.push_str(&state.store.direction_brief_for(&project.id, &run.task, &["vision", "design", "rules"])?);
            if state.store.project_manager_by_thread(&thread.id)?.is_some_and(|m| m.project_id == project.id && m.enabled) {
                brief.push_str(&crate::project_manager::pulse_brief(state, &project.id, &thread.id));
            }
        }
        if let Some(last) = messages.last_mut().filter(|m| m.role == "user") {
            last.content.push_str(&brief);
        } else {
            system_prompt.push_str(&brief);
        }
    }
    // Read again: the turn before this one may only just have named its session.
    let resume_session_id = state.store.get_thread(&thread.id)?.and_then(|t| resumable_session(&t, provider));
    let last_reply = run.thread_items.iter().rev().find(|item| item.role == "assistant");
    // Elsewhere there is only the chat's copy, with the same rules in it.
    let own_folder = std::path::Path::new(if away.is_some() { "" } else { &project.workspace_root });
    let guidance = crate::memory_api::guidance(
        state,
        project,
        std::path::Path::new(effective_workspace_root),
        &provider.driver,
        &run.task,
        &run.thread_items,
        crate::memory_api::whose_work(state, Some(&thread.id), effective_workspace_root),
        own_folder,
    )
    .await;
    if let Some(context) = crate::loops::thread_context(state, thread) {
        system_prompt.push_str(&context);
    }
    if !guidance.always.is_empty() {
        system_prompt.push_str(&format!("\n\n{}", guidance.always));
    }
    let told_before = last_reply
        .and_then(|item| serde_json::from_str::<Value>(&item.metadata_json).ok()?.get("guidance").cloned())
        .filter(|told| !told.is_null());
    let with_message = guidance.with_message(resume_session_id.is_some(), told_before.as_ref());
    // An agent that goes on by itself gets no message. What it was told before is still what it knows.
    let told = if run.goes_on && resume_session_id.is_some() { told_before.unwrap_or_default() } else { guidance.record() };
    if !with_message.is_empty()
        && !run.goes_on
        && let Some(last) = messages.last_mut()
    {
        last.content.push_str(&format!("\n\n{with_message}"));
    }
    if let Some(note) = setup_note
        && let Some(last) = messages.last_mut()
    {
        last.content.push_str(&format!("\n\n{note}"));
    }
    // With the message and not in the system prompt, which an agent that goes on with its own conversation doesn't read again.
    if let Some(rules) = mode.instructions()
        && let Some(last) = messages.last_mut()
    {
        last.content.push_str(&format!("\n\n{rules}"));
    }
    if (slash_goal_mode || run.is_orchestrator || effort.eq_ignore_ascii_case("persistent")) && !mode.only_reads() {
        system_prompt.push_str(&crate::thread_prompt::about_goals(&tools));
    }

    if !thread.target_host.is_empty() && thread.target_host != "mac" {
        system_prompt.push_str(&crate::thread_prompt::about_host(&thread.target_host, &tools));
    }
    if let Some(away) = away {
        system_prompt.push_str(&crate::thread_prompt::about_environment(away, state, project, effective_workspace_root));
    }
    if let Some(summary) = earlier_summary {
        system_prompt.push_str(&format!("\n\n## Summary of the conversation so far\n{summary}"));
    }

    system_prompt.push_str(&crate::thread_prompt::about_app(&tools));
    let last_reply = last_reply.map(|item| item.content.as_str());
    let (visuals, again) =
        state.visuals.told(load_user_settings().harness.visual_replies, &thread.id, resume_session_id.is_some(), last_reply);
    system_prompt.push_str(visuals);
    if let Some(again) = again
        && let Some(last) = messages.last_mut()
    {
        last.content.push_str(&format!("\n\n{again}"));
    }
    for note in state.what_to_tell(&thread.id) {
        match messages.last_mut() {
            // An agent that goes on by itself gets no message.
            Some(last) if !run.goes_on => last.content.push_str(&format!("\n\n{note}")),
            _ => state.tell_run(&thread.id, note),
        }
    }

    let spawn_state = state.clone();
    let spawn_pid = project.id.clone();
    let spawn_tid = thread.id.clone();
    let spawner: nb_providers::tools::SpawnLaneFn = Arc::new(move |role, title, prompt, verify_cmd, route, agent| {
        let st = spawn_state.clone();
        let pid = spawn_pid.clone();
        let ptid = spawn_tid.clone();
        Box::pin(async move {
            let (provider, model) = route.unzip();
            let gates = verify_cmd
                .map(|cmd| vec![crate::helper_work::check("The check it was given", crate::helper_work::COMMAND, Some(cmd))])
                .unwrap_or_default();
            let lane = match agent {
                Some(name) => {
                    let route = provider.zip(model);
                    crate::crew::hand_over(&st, Some(&ptid), None, &name, title, prompt, gates, route, ByAgent(true)).await?
                }
                None => spawn_subagent_lane(st, &pid, Some(ptid), None, role, title, prompt, provider, model, None, gates).await?,
            };
            Ok(lane.id)
        })
    });
    let cancel_state = state.clone();
    let canceller: nb_providers::CancelLaneFn = Arc::new(move |cid| {
        let (_, count) = cancel_subagent_lane_cascade(&cancel_state, &cid)?;
        Ok(count)
    });
    let (merge_state, merge_tid) = (state.clone(), thread.id.clone());
    let merger: nb_providers::MergeLaneFn = Arc::new(move |lane_id, as_of| {
        let (state, thread_id) = (merge_state.clone(), merge_tid.clone());
        Box::pin(async move {
            match as_of {
                Some(as_of) => crate::orchestrator::merge_for_chat(&state, &thread_id, &lane_id, as_of).await,
                None => crate::orchestrator::what_would_be_added(&state, &thread_id, &lane_id).await,
            }
        })
    });

    let ask_state = state.clone();
    let ask_tid = thread.id.clone();
    let ask_tx = tx.clone();
    let asker: nb_providers::AskUserFn = Arc::new(move |question, mut options, placeholder| {
        let st = ask_state.clone();
        let tid = ask_tid.clone();
        let ev_tx = ask_tx.clone();
        Box::pin(async move {
            let _turn = st.question_turn(&tid).await;
            if st.get_run_steering(&tid).is_some_and(|run| !run.inbox.lock().expect("steering inbox lock").can_take_yes_for_reply()) {
                options.retain(|option| !nb_providers::permission::is_for_the_reply(option));
            }
            let (prompt, rx_ans) = st.request_thread_input(&tid, question.clone(), options.clone(), placeholder.clone());
            let req_id = prompt.request_id.clone();
            let _open = crate::orchestrator::OpenQuestion { state: st, prompt };
            let _ = ev_tx.send(StreamEvent::UserInputRequired { request_id: req_id.clone(), question, options, placeholder }).await;
            let answer = tokio::time::timeout(Duration::from_secs(1800), rx_ans)
                .await
                .map_err(|_| anyhow::anyhow!("Timed out waiting for user input"))?
                .map_err(|_| anyhow::anyhow!("User input request cancelled"))?;
            let _ = ev_tx.send(StreamEvent::UserInputResolved { request_id: req_id, answer: answer.clone() }).await;
            Ok(answer)
        })
    });

    let thread_repo_slug = crate::team::repo_slug_for_project(project);
    let thread_team_policy = user_cfg.team.collision_policy;
    crate::team::refresh_local_presence(state, project, "editing", &thread.title, &crate::team::engine_label_for_provider(&provider.id))
        .await;
    let tool_ctx = ToolContext {
        project_id: project.id.clone(),
        epoch_id: epoch.id.clone(),
        thread_id: Some(thread.id.clone()),
        lane_id: None,
        workspace_root: PathBuf::from(&effective_workspace_root),
        capabilities: caps.clone(),
        store: state.store.clone(),
        obsidian: state.obsidian.clone(),
        repowise: state.repowise.clone(),
        spawn_lane: Some(spawner),
        cancel_lane: Some(canceller),
        merge_lane: Some(merger),
        ask_user: Some(asker),
        browser: Some(state.browser.clone()),
        computer: Some(state.computer.clone()),
        mcp: Some(state.mcp.clone()),
        repo_slug: Some(thread_repo_slug),
        team_policy: thread_team_policy,
        autonomy_policy: project.autonomy_policy,
        sandbox_mode: project.effective_sandbox_mode(Some(thread)),
        turn_mode: mode,
        seal: None,
        away: away.cloned(),
        diagnostics: (!Environment::of(thread).is_container()).then(|| state.diagnostics_callback()),
    };

    let max_output_tokens = nb_core::sanitize_max_tokens(req.max_output_tokens).or_else(|| gov.max_output_tokens_for(&provider.id, model));

    if resume_session_id.is_some()
        && let Some(last) = messages.last_mut()
        && let Some(missed) = crate::agent_sessions::missed(&run.thread_items, &provider_driver_tag(provider), |id| {
            state.find_provider(id).map(|by| provider_driver_tag(&by))
        })
    {
        last.content =
            format!("[What was said here since your last reply. You may have read the start of it.]\n\n{missed}\n\n---\n{}", last.content);
    }

    let model_req = ModelRequest {
        project_id: project.id.clone(),
        epoch_id: epoch.id.clone(),
        lane_id: None,
        cwd: effective_workspace_root.clone(),
        model: model.clone(),
        effort: effort.clone(),
        system_prompt: system_prompt.clone(),
        messages,
        tools: tool_ctx.tools(),
        extra_body: provider.extra_body.clone(),
        max_output_tokens,
        context_window_override: thread.context_window_override,
        resume_session_id,
        mode,
        speed,
        agent_mode,
        steering_inbox: Some(run.steering_inbox.clone()),
        // Its log of the goal is on the other computer, so NB Code checks this one itself.
        goal: goal.filter(|_| away.is_none()).map(|goal| crate::goals::run_for_agent(state, goal, &req.content)),
        goes_on: run.goes_on,
    };
    Ok((model_req, tool_ctx, told))
}
