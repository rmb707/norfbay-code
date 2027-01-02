#[allow(unused_imports)]
use super::*;

/// Passes a turn's events to the page and keeps the live copy of its reply up to date.
pub(super) async fn pump_turn_events(
    pump_state: Arc<AppState>,
    pump_tid: String,
    pump_pid: String,
    agent: String,
    run_id: u64,
    folder: PathBuf,
    mut rx: mpsc::Receiver<StreamEvent>,
    sse_forward: Option<mpsc::Sender<StreamEvent>>,
) {
    // 40ms WS delta coalescing + activity-transition dedup so 200 tok/s Local Cluster bursts
    // never flood WebKit or thrash the active_runs RwLock!
    let mut pending_reasoning = String::new();
    let mut pending_text = String::new();
    let mut last_activity: Option<(&'static str, String)> = None;
    let mut flush_tick = tokio::time::interval(Duration::from_millis(40));
    flush_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // What a crash can cost: the last few seconds of the reply.
    let mut save_tick = tokio::time::interval(Duration::from_secs(3));
    save_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut unsaved = false;

    let set_activity_if_changed =
        |last: &mut Option<(&'static str, String)>, st: &AppState, tid: &str, status: &'static str, detail: String| {
            let changed = match last {
                Some((s, d)) => *s != status || *d != detail,
                None => true,
            };
            if changed {
                st.set_thread_activity(tid, status, detail.clone());
                *last = Some((status, detail));
            }
        };

    let flush_buffers = |pending_r: &mut String, pending_t: &mut String, st: &AppState, tid: &str, pid: &str, run_id: u64| {
        let has_subscribers = st.events_tx.receiver_count() > 0;
        if !pending_r.is_empty() {
            let chunk = std::mem::take(pending_r);
            let ev = StreamEvent::ReasoningDelta { text: chunk };
            st.record_active_event_for_run(tid, run_id, &ev);
            if has_subscribers && let Ok(val) = serde_json::to_value(&ev) {
                st.emit_ws_event(tid, pid, val);
            }
        }
        if !pending_t.is_empty() {
            let chunk = std::mem::take(pending_t);
            let ev = StreamEvent::TextDelta { text: chunk };
            st.record_active_event_for_run(tid, run_id, &ev);
            if has_subscribers && let Ok(val) = serde_json::to_value(&ev) {
                st.emit_ws_event(tid, pid, val);
            }
        }
    };

    loop {
        tokio::select! {
            _ = flush_tick.tick(), if !pending_reasoning.is_empty() || !pending_text.is_empty() => {
                if pump_state.is_current_run(&pump_tid, run_id) {
                    flush_buffers(
                        &mut pending_reasoning,
                        &mut pending_text,
                        &pump_state,
                        &pump_tid,
                        &pump_pid,
                        run_id,
                    );
                } else {
                    pending_reasoning.clear();
                    pending_text.clear();
                }
            }
            _ = save_tick.tick(), if unsaved => {
                pump_state.save_running_turn(&pump_tid, run_id);
                unsaved = false;
            }
            maybe_ev = rx.recv() => {
                unsaved = true;
                let Some(ev) = maybe_ev else {
                    if pump_state.is_current_run(&pump_tid, run_id) {
                        flush_buffers(
                            &mut pending_reasoning,
                            &mut pending_text,
                            &pump_state,
                            &pump_tid,
                            &pump_pid,
                            run_id,
                        );
                    }
                    break;
                };
                if !pump_state.is_current_run(&pump_tid, run_id) {
                    continue;
                }
                match ev {
                    StreamEvent::ReasoningDelta { text } => {
                        set_activity_if_changed(&mut last_activity, &pump_state, &pump_tid, "working", "Thinking…".into());
                        pending_reasoning.push_str(&text);
                        if let Some(ref fwd) = sse_forward {
                            let _ = fwd.send(StreamEvent::ReasoningDelta { text }).await;
                        }
                        if pending_reasoning.len() >= 1024 {
                            flush_buffers(&mut pending_reasoning, &mut pending_text, &pump_state, &pump_tid, &pump_pid, run_id);
                        }
                    }
                    StreamEvent::TextDelta { text } => {
                        set_activity_if_changed(&mut last_activity, &pump_state, &pump_tid, "working", "Writing…".into());
                        pending_text.push_str(&text);
                        if let Some(ref fwd) = sse_forward {
                            let _ = fwd.send(StreamEvent::TextDelta { text }).await;
                        }
                        if pending_text.len() >= 1024 {
                            flush_buffers(&mut pending_reasoning, &mut pending_text, &pump_state, &pump_tid, &pump_pid, run_id);
                        }
                    }
                    StreamEvent::Session { id, turn } => {
                        let _ = pump_state.store.set_thread_provider_session(&pump_tid, &id, Some(&agent));
                        if let Some(turn) = turn {
                            pump_state.reached(&pump_tid, run_id, SessionPoint { driver: agent.clone(), at: format!("{id}#{turn}") });
                        }
                    }
                    other => {
                        flush_buffers(&mut pending_reasoning, &mut pending_text, &pump_state, &pump_tid, &pump_pid, run_id);
                        pump_state.record_active_event_for_run(&pump_tid, run_id, &other);
                        // A step may have changed files. Only refresh live diff stats for threads currently visible on screen
                        // so 199 background concurrent chats do not spawn git diff storms on every tool call.
                        if matches!(other, StreamEvent::ToolResult { .. }) && pump_state.alerts.on_screen().contains(&pump_tid) {
                            let _ = cached_diff_stats(&folder, Use::Open, None).await;
                        }
                        match &other {
                            StreamEvent::ToolResult { name, .. } if nb_core::changes_board(name) => pump_state.board_changed(&pump_pid),
                            StreamEvent::ToolResult { name, is_error: false, .. } if StepKind::of(name, "") == StepKind::Edit => {
                                crate::plan_mode::follow_progress(&pump_state, &pump_tid);
                            }
                            StreamEvent::ToolCall { name, arguments, .. } => {
                                set_activity_if_changed(&mut last_activity, &pump_state, &pump_tid, "working", crate::step_words::doing(name, arguments));
                            }
                            StreamEvent::ToolDraft { name } if name == nb_providers::SUMS_UP => {
                                let words = crate::step_words::preparing(name).into();
                                set_activity_if_changed(&mut last_activity, &pump_state, &pump_tid, "working", words);
                            }
                            StreamEvent::PlanUpdate { entries } => {
                                crate::plan_mode::follow_progress(&pump_state, &pump_tid);
                                let done = entries.iter().filter(|e| e.status == "completed" || e.status == "done").count();
                                let active = entries
                                    .iter()
                                    .find(|e| e.status == "in_progress")
                                    .map(|e| e.content.as_str())
                                    .unwrap_or("Working");
                                set_activity_if_changed(
                                    &mut last_activity,
                                    &pump_state,
                                    &pump_tid,
                                    "working",
                                    format!("Tasks {done}/{} · {active}", entries.len()),
                                );
                            }
                            StreamEvent::SteerApplied { .. } => {
                                set_activity_if_changed(&mut last_activity, &pump_state, &pump_tid, "working", "Steered — continuing…".into());
                            }
                            StreamEvent::ApprovalRequired { .. } => {
                                set_activity_if_changed(&mut last_activity, &pump_state, &pump_tid, "approval", "Needs approval".into());
                            }
                            StreamEvent::UserInputRequired { .. } => {
                                set_activity_if_changed(&mut last_activity, &pump_state, &pump_tid, "input", "Needs your input".into());
                            }
                            StreamEvent::UserInputResolved { .. } => {
                                set_activity_if_changed(&mut last_activity, &pump_state, &pump_tid, "working", "Continuing with your input…".into());
                            }
                            _ => {}
                        }
                        if let Ok(mut val) = serde_json::to_value(&other) {
                            match other {
                                StreamEvent::SteerApplied { messages } => {
                                    val["parts"] = json!(pump_state.messages_read(&pump_tid, &pump_pid, messages));
                                }
                                // A window that joined midway doesn't know what the reply said before.
                                StreamEvent::Note { thought, .. } => {
                                    if let Some(run) = pump_state.get_active_run(&pump_tid) {
                                        val["note"] = json!(run.notes.last());
                                        if !thought {
                                            val["reply"] = run.text.into();
                                        }
                                    }
                                }
                                _ => {}
                            }
                            pump_state.emit_ws_event(&pump_tid, &pump_pid, val);
                        }
                        if let Some(ref fwd) = sse_forward {
                            let _ = fwd.send(other).await;
                        }
                    }
                }
            }
        }
    }
}

/// Saves the reply, or the reason there is none, then frees the thread and sends what was queued.
pub(super) async fn finish_thread_turn(
    run: ThreadRun,
    result: anyhow::Result<TurnOutcome>,
    system_prompt: String,
    tool_chars: usize,
    mode: TurnMode,
    guidance: Value,
) {
    let instruction_tokens = (system_prompt.len() + tool_chars) / 4;
    let ThreadRun { state, run_id, thread, project, epoch, provider, model, effort, .. } = run;
    let Some(snap) = state.claim_finish(&thread.id, run_id) else {
        // Stopped or steered into a new turn, which already saved what there was.
        return;
    };
    let is_master = thread.kind == ThreadKind::Master;
    let answered_by = result.as_ref().ok().and_then(|outcome| outcome.model.clone());
    let base = TimelineItem {
        id: new_id("msg"),
        project_id: project.id.clone(),
        epoch_id: epoch.id.clone(),
        thread_id: Some(thread.id.clone()),
        lane_id: None,
        role: "assistant".into(),
        content: String::new(),
        metadata_json: "{}".into(),
        tokens_in: 0,
        tokens_out: 0,
        cached_tokens: 0,
        provider_id: Some(provider.id.clone()),
        model: answered_by.or(Some(model.clone())),
        node: snap.node.clone(),
        latency_ms: None,
        created_at: Utc::now(),
    };
    let mut succeeded = result.is_ok();
    let is_lost = result.as_ref().is_err_and(|error| error.is::<nb_providers::away::Lost>());
    let mut needs_room = false;
    let mut awaiting_approval = false;
    let mut needs_user_input = false;
    let mut attention_detail = "Reply ready".to_string();
    let mut retry = None;
    let mut said = String::new();
    let checked = result.as_ref().ok().and_then(|outcome| outcome.goal.clone());
    let measured_context = result.as_ref().ok().and_then(|outcome| outcome.context);
    let already_compacted = result.as_ref().ok().is_some_and(|outcome| outcome.summed_up);
    let measured_window = measured_context.map(|context| context.window).filter(|window| *window > 0);
    let messages = match result {
        Ok(mut outcome) => {
            let notes = outcome.notes.clone();
            let earlier = take_saved_part(&mut outcome, &snap);
            awaiting_approval = matches!(outcome.finish_reason.as_str(), "awaiting_approval" | "approval_required");
            if awaiting_approval {
                attention_detail = "Needs approval".into();
            } else if asks_the_user(&outcome.assistant_text) {
                needs_user_input = true;
                attention_detail = "Needs your input".into();
            }
            said.clone_from(&outcome.assistant_text);
            let mut messages = Vec::new();
            if !outcome.reasoning_text.is_empty() {
                messages.push(TimelineItem {
                    id: new_id("msg"),
                    role: "reasoning".into(),
                    content: outcome.reasoning_text.clone(),
                    tokens_out: outcome.reasoning_tokens,
                    node: outcome.node.clone(),
                    latency_ms: Some(outcome.latency_ms),
                    ..base.clone()
                });
            }
            if !outcome.assistant_text.is_empty() || !outcome.tool_trace.is_empty() || !outcome.notes.is_empty() || awaiting_approval {
                let older = outcome.tool_trace.len().saturating_sub(STEPS_IN_FULL);
                if !awaiting_approval {
                    match mode {
                        TurnMode::Plan => {
                            crate::plan_mode::record_plan(&state, &thread, &base.id, &reply_text(&outcome, false), needs_user_input);
                        }
                        TurnMode::Build if !needs_user_input => {
                            let steps = [earlier.tool_trace.clone(), outcome.tool_trace.clone()].concat();
                            crate::plan_mode::finish_progress(&state, &thread.id, &steps, &outcome.plan);
                        }
                        _ => {}
                    }
                }
                let compact_tools: Vec<Value> = outcome.tool_trace[older..]
                    .iter()
                    .map(|t| {
                        let id = t.get("id").or_else(|| t.get("call_id")).and_then(|v| v.as_str()).unwrap_or("");
                        let live = snap.tools.iter().find(|step| step.id == id);
                        json!({
                            "id": id,
                            "duration_ms": live.and_then(|step| step.duration_ms),
                            "name": t.get("name").and_then(|v| v.as_str()).unwrap_or("tool"),
                            "kind": t.get("kind").and_then(|v| v.as_str()).unwrap_or(""),
                            "arguments": saved_arguments(t.get("arguments").and_then(|v| v.as_str()).unwrap_or("")),
                            "output": nb_core::clip(&nb_core::redact_text(t.get("output").and_then(|v| v.as_str()).unwrap_or("")), 4000),
                            "is_error": t.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false),
                        })
                    })
                    .collect();
                messages.push(TimelineItem {
                    content: reply_text(&outcome, awaiting_approval),
                    metadata_json: json!({
                        "tool_calls": outcome.tool_trace.len(),
                        "tools": compact_tools,
                        "older_steps": crate::orchestrator::older_steps(&outcome.tool_trace[..older]),
                        "notes": outcome.notes,
                        "plan": outcome.plan,
                        "duration_ms": outcome.latency_ms,
                        "reasoning_chars": outcome.reasoning_text.len(),
                        "spawned_lanes": outcome.spawned_lanes,
                        "awaiting_approval": awaiting_approval,
                        "finish_reason": outcome.finish_reason,
                        "context": outcome.context,
                        "session": snap.session,
                        "mode": mode,
                        "guidance": guidance,
                    })
                    .to_string(),
                    tokens_in: outcome.prompt_tokens,
                    tokens_out: outcome.completion_tokens,
                    cached_tokens: outcome.cached_tokens,
                    node: outcome.node.clone(),
                    latency_ms: Some(outcome.latency_ms),
                    ..base
                });
            }
            tokio::spawn(crate::pull_requests::after_turn(
                state.clone(),
                thread.id.clone(),
                run.effective_workspace_root.clone().into(),
                outcome.tool_trace.clone(),
            ));
            if load_user_settings().privacy.local_training_capture {
                state.training.capture(TrainingCaptureInput {
                    project_id: project.id.clone(),
                    project_title: project.title.clone(),
                    epoch_id: epoch.id,
                    lane_id: None,
                    agent_role: if is_master { "steward".into() } else { "task_thread".into() },
                    is_open_weight: provider.is_open_weight,
                    provider_id: provider.id.clone(),
                    model: model.clone(),
                    effort: effort.clone(),
                    node: outcome.node,
                    system_prompt,
                    user_prompt: run.req.content.clone(),
                    reasoning: earlier.reasoning_text + &outcome.reasoning_text,
                    assistant_response: earlier.assistant_text + &outcome.assistant_text,
                    notes,
                    tool_trace: [earlier.tool_trace, outcome.tool_trace].concat(),
                    outcome: Some(if is_master { "master_turn".into() } else { "task_turn".into() }),
                    tokens_in: outcome.prompt_tokens,
                    tokens_out: outcome.completion_tokens,
                    cached_tokens: outcome.cached_tokens,
                    latency_ms: outcome.latency_ms,
                });
            }
            messages
        }
        Err(err) => {
            let error = format!("{err:#}");
            state.aqua_health.record_if_sec_trust_fault(&provider.id, &error);
            let code = snap.error.as_deref().and_then(|e| e.split_once(": ")).map(|(code, _)| code);
            let mut failure = if is_lost {
                TurnFailure::connection_lost(&error)
            } else if err.is::<crate::environments::Trouble>() {
                TurnFailure::in_its_place(&error)
            } else {
                TurnFailure::from_error(&provider.display_name, code, &error)
            };
            if failure.cause == "rate_limit" {
                let known = fetch_live_status_cached(&state).await;
                failure = failure.with_limits(&provider.display_name, known.pools.iter().find(|pool| pool.pool == provider.id));
            }
            // One that is too long again right after it was summed up would only go round in circles. After a good
            // piece of work in between, it is a long job that needs room once more.
            let got_somewhere = snap.steps() >= crate::compaction::WORK_BETWEEN;
            let was_summed_up = || state.store.message_kind(&run.user_msg_id).ok().flatten().as_deref() == Some(ROOM_RESUME);
            if failure.cause == "context_full" && (got_somewhere || !was_summed_up()) {
                needs_room = true;
                failure = TurnFailure::makes_room(&error);
            }
            attention_detail = failure.reason.clone();
            let refused = crate::retries::Refused {
                whose: nb_core::retries::Whose::Thread(thread.id.clone()),
                provider: &provider,
                model: &model,
                failure: &failure,
                got_on: snap.steps() > 0,
                task: &run.task,
                max_output_tokens: run.req.max_output_tokens,
                goal: crate::goals::active(&state, &thread.id).map(|goal| goal.id),
            };
            retry = crate::retries::wait(&state, refused).await;
            if retry.is_some() && run.tries_again && !snap.has_begun() {
                // The refusal before it already says all of this.
                let _ = state.store.take_out_message(&run.user_msg_id);
                Vec::new()
            } else {
                interrupted_reply(base, &snap, &failure)
            }
        }
    };
    if let Err(reason) = state.save_reply(messages).await {
        succeeded = false;
        attention_detail = crate::unsaved::not_saved(&reason);
    }
    let had: Vec<String> =
        guidance["memories"].as_array().into_iter().flatten().filter_map(|memory| Some(memory["id"].as_str()?.into())).collect();
    if succeeded && let Err(e) = state.store.memories_helped(&had) {
        tracing::warn!("could not count the memories of a reply: {e:#}");
    }

    if needs_room {
        crate::goals::pause(&state, &thread.id, crate::goals::MAKES_ROOM);
    } else if !succeeded {
        crate::goals::pause(&state, &thread.id, &format!("The agent could not go on: {attention_detail}"));
    } else if awaiting_approval {
        crate::goals::wait_for_person(&state, &thread.id, "The agent asks for your approval.");
    }
    if let Some(retry) = &retry {
        attention_detail = crate::retries::in_words(retry);
    } else {
        let _ = state.store.forget_retry(&thread.id);
    }
    let goal = crate::goals::active(&state, &thread.id).filter(|_| !awaiting_approval);
    let is_plain = succeeded && !awaiting_approval && !needs_user_input;
    // It goes on without them, and says so in the chat.
    let is_quiet = is_lost || needs_room || (is_plain && crate::leading::is_between_threads(&state, &thread, &run.user_msg_id));
    // Nobody waits for each step of a job the agent does by itself. They hear of it once it's done.
    let update = (is_plain && !is_quiet && goal.is_none() && !crate::check_in::has_open_request(&state, &thread.id).await)
        .then(|| {
            let (asked_by_person, told) = crate::leading::asked_and_told(&state, &thread, &run.user_msg_id);
            crate::check_in::update(&state, &thread, &format!("{told}\n{said}"), asked_by_person)
        })
        .flatten();

    // Surface clear, distinct semantic state:
    // "approval" (amber) | "input" (violet) | "done" (emerald Reply ready) | "error" (red) | "update" (needs nobody)
    let is_update = update.is_some();
    let attention_kind = if goal.is_some() {
        // Whether the person is needed is up to the check that follows.
        attention_detail = "Checking the goal…".into();
        "working"
    } else if retry.is_some() {
        crate::retries::WAITING
    } else if !succeeded {
        "error"
    } else if awaiting_approval {
        "approval"
    } else if needs_user_input {
        "input"
    } else if let Some(words) = update {
        attention_detail = words;
        crate::check_in::UPDATE
    } else {
        "done"
    };
    if is_quiet && goal.is_none() {
        state.clear_thread_activity(&thread.id);
    } else {
        state.set_thread_activity(&thread.id, attention_kind, attention_detail.clone());
    }
    if retry.is_some() && state.stop_was_asked(&thread.id) {
        crate::retries::stop(&state, &thread.id);
    }
    if is_stopped(&state, &thread.id) {
        // Stop came while this was being saved, so what the agent left running is still there.
        nb_providers::end_background_work(&thread.id).await;
    }
    let sending_queue = succeeded.then(|| SendingQueue::of(&state, &thread.id));
    state.end_run(&thread.id, run_id);
    let failed_note = (!succeeded).then(|| attention_detail.as_str());
    crate::project_manager::record_turn_reflection(&state, &thread.id, failed_note);
    // They can answer while the reply still ends. A yes then waits in the queue, and after a no nothing is open any more.
    // Whoever answers from here on finds the thread free, and goes on from there.
    let answer = if succeeded && awaiting_approval { state.store.last_answer(&thread.id).unwrap_or_default() } else { None };
    if !state.is_busy(&thread.id) {
        match answer {
            Some(true) => state.clear_thread_activity(&thread.id),
            Some(false) => after_a_no(&state, &thread.id),
            None => {}
        }
    }
    let sending_queue = sending_queue.filter(|_| !awaiting_approval || answer.is_some());
    crate::leading::changed(&state, &thread.id);
    if matches!(attention_kind, "done" | "error") && !is_quiet {
        tokio::spawn(crate::arena::candidate_finished(state.clone(), thread.id.clone()));
    }
    // Set or resumed a moment ago, while this turn still had the thread. So nobody else goes on with it.
    let late_goal = crate::goals::active(&state, &thread.id).filter(|_| goal.is_none() && !awaiting_approval);
    crate::background::tell(&state, &thread);
    // Refresh sidebar code-change badge immediately after each agent turn finishes!
    let workspace = std::path::Path::new(&run.effective_workspace_root);
    crate::git_diff::invalidate_diff_cache(workspace);
    let _ = crate::git_diff::cached_diff_stats(workspace, Use::Nobody, None).await;

    let compact_waits = !awaiting_approval
        && retry.is_none()
        && !is_stopped(&state, &thread.id)
        && !state.stop_was_asked(&thread.id)
        && state.compaction.is_manual_pending(&thread.id)
        && !nb_providers::has_acp_background_work(&thread.id);
    state.emit_ws_event(
        &thread.id,
        &project.id,
        json!({
            "type": if goal.is_some() { "goal_checking" } else if is_quiet || is_update || retry.is_some() || answer.is_some() || compact_waits { "turn_waits" } else { "turn_complete" },
            "ok": succeeded,
            "awaiting_approval": awaiting_approval && answer.is_none(),
            "needs_input": needs_user_input,
            "attention": if answer.is_some() { "done" } else { attention_kind },
            "detail": attention_detail,
        }),
    );
    if let Ok(tree) = crate::checkpoints::quick_tree(workspace, true).await {
        let _ = state.store.finish_reply(&run.user_msg_id, &tree);
    }

    if is_lost || needs_room {
        let entry = crate::orchestrator::PendingResumeThread {
            thread_id: thread.id.clone(),
            project_id: project.id.clone(),
            provider_id: provider.id.clone(),
            model,
            effort,
            max_output_tokens: run.req.max_output_tokens,
            original_prompt: run.task,
            progress_summary: String::new(),
            completed_tools: snap.steps(),
        };
        if needs_room {
            crate::compaction::make_room_and_go_on(state, entry, None);
        } else {
            crate::away::go_on_when_back(state, project, entry, run.user_msg_id, None);
        }
        return;
    }

    // The queue goes out even if the user switched chats, and even when the reply asks something:
    // a queued message is the user's next word. After a failure it waits for them instead.
    // On the thread's own model, which a message during the reply may have changed.
    let route = MasterMessageReq { max_output_tokens: run.req.max_output_tokens, ..Default::default() };
    let ran_manual_compact =
        if !awaiting_approval && retry.is_none() && !is_stopped(&state, &thread.id) && !state.stop_was_asked(&thread.id) {
            crate::compaction::run_pending_manual(&state, &thread).await
        } else {
            false
        };
    if is_stopped(&state, &thread.id) {
        return;
    }
    if answer.is_some() {
        let _ = send_queued(&state, &thread.id, route).await;
    } else if succeeded && !awaiting_approval {
        let queue = send_queued(&state, &thread.id, route.clone()).await;
        drop(sending_queue);
        if matches!(queue, Ok(Some(_))) {
            return;
        }
        crate::titles::after_reply(state.clone(), thread.id.clone(), run.user_msg_id.clone());
        if goal.is_none() {
            crate::organize::turn_finished(&state, &thread.id);
        }
        let window = {
            // CLI agents report their own context window; calling `said_context_window` on them would spawn the CLI to probe models.
            let known = if run.nb_code_runs_the_turn {
                said_context_window(&provider, &model, measured_window).await
            } else {
                measured_window.unwrap_or_else(|| estimate_context_window(&model))
            };
            let chosen = thread.context_window_override.map(|tokens| tokens as i64);
            chosen.map_or(known, |chosen| chosen.min(known))
        };
        let room = run.nb_code_runs_the_turn.then_some(window - instruction_tokens as i64);
        let compact = crate::compaction::AutoCompactCheck {
            measured: measured_context,
            window,
            room,
            already_compacted: already_compacted || ran_manual_compact,
        };
        if let Some(goal) = goal {
            crate::goals::after_turn(&state, crate::goals::Turn { goal, began: run.goal, checked, project_id: project.id, route, compact })
                .await;
        } else if late_goal.is_some() {
            crate::compaction::run_auto_if_needed(&state, &thread.id, compact).await;
        } else if !ran_manual_compact {
            crate::compaction::spawn_auto_if_needed(state.clone(), thread.id, compact);
        }
    }
    if let Some(goal) = late_goal {
        let _ = crate::goals::begin_again(&state, &goal).await; // It says itself why it can't.
    }
}

/// A tool call's arguments as they stay with the chat: without secrets, and shortened when they are very long.
pub(crate) fn saved_arguments(arguments: &str) -> String {
    let clean = serde_json::from_str(arguments)
        .map_or_else(|_| nb_core::redact_text(arguments), |parsed| nb_core::redact_json(&parsed).to_string());
    nb_core::clip_arguments(&clean, nb_core::ARGUMENT_CHARS)
}

/// Takes out of the outcome what was saved when the model read a message halfway: its thoughts, its text, its notes and its steps.
pub(super) fn take_saved_part(outcome: &mut TurnOutcome, snap: &crate::orchestrator::ActiveRunSnapshot) -> TurnOutcome {
    let is_saved = |step: &Value| {
        let id = step.get("id").or_else(|| step.get("call_id")).and_then(Value::as_str);
        id.is_some_and(|id| snap.saved_tools.iter().any(|saved| saved == id))
    };
    let mut saved = TurnOutcome::default();
    (saved.tool_trace, outcome.tool_trace) = std::mem::take(&mut outcome.tool_trace).into_iter().partition(is_saved);
    outcome.notes.drain(..snap.saved_notes.min(outcome.notes.len()));
    for note in &mut outcome.notes {
        note.at = note.at.saturating_sub(saved.tool_trace.len());
    }
    for thoughts in &snap.saved_reasoning {
        if let Some(rest) = outcome.reasoning_text.strip_prefix(thoughts.trim()) {
            saved.reasoning_text += &format!("{}\n\n", thoughts.trim());
            outcome.reasoning_text = rest.trim_start().to_string();
        }
    }
    if outcome.assistant_text.starts_with(&snap.saved_text) {
        let rest = outcome.assistant_text.split_off(snap.saved_text.len());
        saved.assistant_text = std::mem::replace(&mut outcome.assistant_text, rest.trim_start().to_string());
    }
    saved
}

/// Whether a reply ends by asking for something.
pub(super) fn asks_the_user(reply: &str) -> bool {
    let start = reply.char_indices().rev().nth(319).map_or(0, |(i, _)| i);
    let tail = &reply[start..];
    let last_prose_line = tail
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("```") && !l.starts_with("http"))
        .unwrap_or("")
        .trim_end_matches(['*', '_']);
    // The choices may follow the question: "Which database? (Postgres / SQLite)".
    let question = last_prose_line
        .strip_suffix(')')
        .and_then(|line| line.rsplit_once('('))
        .map_or(last_prose_line, |(before, _)| before.trim_end().trim_end_matches(['*', '_']));
    let tail_lc = tail.to_ascii_lowercase();
    question.ends_with('?')
        || ["want me to", "would you like", "should i ", "which option", "please confirm", "let me know if you"]
            .iter()
            .any(|ask| tail_lc.contains(ask))
}

/// What a finished turn says in the conversation, also when the model only used tools.
pub(super) fn reply_text(outcome: &TurnOutcome, awaiting_approval: bool) -> String {
    if !outcome.assistant_text.trim().is_empty() {
        return outcome.assistant_text.clone();
    }
    let tool_count = outcome.tool_trace.len();
    let calls = if tool_count == 1 { "call" } else { "calls" };
    if !awaiting_approval {
        return format!("Completed {tool_count} tool {calls}.");
    }
    let pending_reasons: Vec<String> = outcome
        .tool_trace
        .iter()
        .filter_map(|t| t.get("output").and_then(|v| v.as_str()))
        .filter(|out| out.contains("Approval required") || out.contains("TEAM COLLISION PAUSE"))
        .map(|out| out.chars().take(260).collect())
        .collect();
    if pending_reasons.is_empty() {
        format!("Paused for approval after {tool_count} tool {calls}. Click **Approve and continue** below to continue.")
    } else {
        format!(
            "Paused for approval after {tool_count} tool {calls}:\n- {}\n\nClick **Approve and continue** below to continue.",
            pending_reasons.join("\n- ")
        )
    }
}

/// The reply of a turn that was cut off: what arrived, then why it ended.
pub(super) fn interrupted_reply(
    base: TimelineItem,
    snap: &crate::orchestrator::ActiveRunSnapshot,
    failure: &TurnFailure,
) -> Vec<TimelineItem> {
    snap.with_thoughts(TimelineItem {
        content: format!("{}\n\n⚠ {}", snap.text.trim(), failure.reason).trim_start().to_string(),
        metadata_json: snap.work(json!({ "plan": snap.plan, "interrupted": true, "session": snap.session, "failure": failure })),
        ..base
    })
}

/// Saves what a turn that ends early had thought, written and done.
pub(super) async fn save_cut_short(
    state: &Arc<AppState>,
    thread: &nb_core::Thread,
    snap: &crate::orchestrator::ActiveRunSnapshot,
    content: String,
    details: Value,
) {
    match unfinished_reply(state, thread, snap) {
        Ok(reply) => {
            let _ = state.save_reply(snap.with_thoughts(TimelineItem { content, metadata_json: snap.work(details), ..reply })).await;
        }
        Err(e) => tracing::error!("could not read thread {} to save its reply: {e:#}", thread.id),
    }
}

pub(super) fn unfinished_reply(
    state: &AppState,
    thread: &nb_core::Thread,
    snap: &crate::orchestrator::ActiveRunSnapshot,
) -> anyhow::Result<TimelineItem> {
    Ok(TimelineItem {
        id: new_id("msg"),
        project_id: thread.project_id.clone(),
        epoch_id: state.store.get_active_epoch(&thread.project_id)?.id,
        thread_id: Some(thread.id.clone()),
        lane_id: None,
        role: "assistant".into(),
        content: String::new(),
        metadata_json: "{}".into(),
        tokens_in: 0,
        tokens_out: 0,
        cached_tokens: 0,
        provider_id: Some(snap.provider_id.clone()),
        model: Some(snap.model.clone()),
        node: snap.node.clone(),
        latency_ms: None,
        created_at: Utc::now(),
    })
}

/// Saves the replies that were cut off when the app last went away, so nothing written is lost and
/// no thread looks as if it was never answered.
pub fn recover_interrupted_turns(state: &Arc<AppState>) {
    crate::orchestrator::end_cut_off_lanes(state);
    let stopped = crate::orchestrator::pending_update_resume().map(|pending| pending.threads).unwrap_or_default();
    crate::leading::come_back(state, stopped.into_iter().map(|entry| entry.thread_id));
    crate::goals::pause_cut_off(state);
    if let Err(e) = state.store.end_cut_off_reviews() {
        tracing::warn!("Could not end the reviews that were cut off: {e}");
    }
    for (thread_id, snapshot) in state.store.list_running_turns().unwrap_or_default() {
        if let Ok(snap) = serde_json::from_str::<crate::orchestrator::ActiveRunSnapshot>(&snapshot)
            && let Err(e) = save_cut_off_reply(state, &snap)
        {
            tracing::warn!("Could not save the cut-off reply of thread {thread_id}: {e}");
            continue;
        }
        let _ = state.store.clear_running_turn(&thread_id);
    }
}

pub(crate) fn save_cut_off_reply(state: &AppState, snap: &crate::orchestrator::ActiveRunSnapshot) -> anyhow::Result<()> {
    let Some(thread) = state.store.get_thread(&snap.thread_id)? else {
        return Ok(());
    };
    let mut since = state.store.list_thread_timeline(&thread.id, 20)?;
    since.retain(|m| m.created_at.timestamp_millis() >= snap.started_at_ms);
    // The app can also go away between saving the reply and forgetting the turn, or before the message was saved.
    let answered = since.iter().any(|m| m.role == "assistant" && !m.metadata_json.contains(r#""goes_on":true"#));
    let never_asked = since.is_empty() && snap.text.is_empty() && snap.tools.is_empty() && snap.session.is_none();
    if answered || never_asked {
        return Ok(());
    }
    let failure = TurnFailure::app_closed();
    state.store.append_together(&interrupted_reply(unfinished_reply(state, &thread, snap)?, snap, &failure))?;
    state.set_thread_activity(&thread.id, "error", failure.reason);
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct SetProjectIconReq {
    pub(super) data_url: Option<String>,
    pub(super) filename: Option<String>,
    pub(super) path: Option<String>,
    #[serde(default)]
    pub(super) clear: bool,
}
