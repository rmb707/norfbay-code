#[allow(unused_imports)]
use super::*;

/// What is said to whoever sends something to a chat that the person stopped.
pub(crate) const KEPT: &str = "stopped by the person, message kept";

/// When that can't be read, it is.
pub(crate) fn is_stopped(state: &AppState, thread_id: &str) -> bool {
    state.store.is_stopped_by_person(thread_id).unwrap_or(true)
}

/// The person writes in a chat, answers there or tries again, so one they had stopped goes on. What was kept for it goes
/// out before their message, as long as the guard is held.
pub(crate) fn person_goes_on(state: &Arc<AppState>, thread_id: &str) -> Option<SendingQueue> {
    let was_stopped = state.store.set_stopped_by_person(thread_id, false).unwrap_or(false);
    was_stopped.then(|| {
        tell_that_it_changed(state, thread_id);
        SendingQueue::of(state, thread_id)
    })
}

pub(super) fn tell_that_it_changed(state: &AppState, thread_id: &str) {
    if let Ok(Some(thread)) = state.store.get_thread(thread_id) {
        state.emit_ws_event(thread_id, &thread.project_id, json!({ "type": "thread_updated" }));
    }
}

/// Gives a message to the agents it names. In a chat the person stopped only their own message does that, and leaves the
/// chat's own agent stopped.
pub(super) async fn named_agents_answer(
    state: &Arc<AppState>,
    thread_id: &str,
    message: &str,
    is_by_agent: bool,
) -> Option<crate::goals::Reply> {
    if is_by_agent && is_stopped(state, thread_id) {
        return None;
    }
    crate::crew::answer(state, thread_id, None, message).await
}

/// Starts a turn with this message, or queues it behind the one that already runs: a second window
/// must never cut off a reply. In a chat the person stopped it waits for them. `None` when it was queued.
pub(crate) async fn send_or_queue(
    state: &Arc<AppState>,
    thread_id: &str,
    req: MasterMessageReq,
) -> Result<Option<SpawnedTurnMeta>, (StatusCode, Json<Value>)> {
    let content = req.content.clone();
    let thread = state.store.get_thread(thread_id).ok().flatten();
    let project_id = thread.as_ref().map(|t| t.project_id.clone()).unwrap_or_default();
    // The queue is about to go out: this message is the last of it, and doesn't overtake the others.
    let is_after_queue = state.sending_queues.read().expect("sending_queues lock").contains(thread_id)
        && !state.store.list_queued_thoughts_for_thread(&project_id, thread_id).unwrap_or_default().is_empty();
    if is_after_queue {
        if let Some(thread) = &thread {
            reroute(state, thread, &req)?;
        }
        let route = MasterMessageReq { content: String::new(), ..req };
        return queue_message_with(state, &project_id, thread_id, &content, route).await.map(|(_, sent)| sent);
    }
    match spawn_thread_turn(state.clone(), thread_id.to_string(), req.clone(), None).await {
        Err((StatusCode::CONFLICT | StatusCode::LOCKED, _)) => {}
        started => return started.map(Some),
    }
    if let Some(thread) = &thread {
        // What waits is sent on the thread's own route.
        reroute(state, thread, &req)?;
    }
    queue_message_with(state, &project_id, thread_id, &content, MasterMessageReq { by_agent: req.by_agent, ..Default::default() }).await?;
    Ok(None)
}

/// Held from the end of a reply until its queue is sent. The files are saved in between, which takes a while in a large project.
pub(crate) struct SendingQueue(Arc<AppState>, String);

impl SendingQueue {
    pub(crate) fn of(state: &Arc<AppState>, thread_id: &str) -> Self {
        state.sending_queues.write().expect("sending_queues lock").insert(thread_id.into());
        Self(state.clone(), thread_id.into())
    }
}

impl Drop for SendingQueue {
    fn drop(&mut self) {
        self.0.sending_queues.write().expect("sending_queues lock").remove(&self.1);
        // When the queue could not go out, the thread is done after all.
        crate::leading::changed(&self.0, &self.1);
    }
}

/// Whether a reply has ended and the next message, which came before that, goes out in a moment.
pub(crate) fn next_message_goes_out(state: &AppState, thread_id: &str) -> bool {
    let is_sending = state.sending_queues.read().expect("sending_queues lock").contains(thread_id);
    let has_messages = |thread: nb_core::Thread| {
        state.store.list_queued_thoughts_for_thread(&thread.project_id, thread_id).is_ok_and(|messages| !messages.is_empty())
    };
    is_sending && state.store.get_thread(thread_id).ok().flatten().is_some_and(has_messages)
}

/// Starts a turn whose message says less in the conversation than the model gets. Fails while another runs. In a chat the
/// person stopped it is kept in full, as the word of NB Code.
pub async fn start_shown(state: &Arc<AppState>, thread_id: &str, shown: String, details: Value, full: String) -> Result<(), String> {
    start_shown_with(state, thread_id, shown, details, MasterMessageReq { content: full, ..Default::default() }).await
}

/// The same, on the model `req` names.
pub async fn start_shown_with(
    state: &Arc<AppState>,
    thread_id: &str,
    shown: String,
    details: Value,
    req: MasterMessageReq,
) -> Result<(), String> {
    let message = TurnMessage::Shown { task: shown.clone(), text: shown, details };
    let content = crate::fleet_harness::from_agent("NB Code") + &req.content;
    let started = match spawn_thread_turn_with(state.clone(), thread_id.to_string(), req, None, message).await {
        Err((StatusCode::LOCKED, _)) => {
            let project_id = state.store.get_thread(thread_id).ok().flatten().map(|t| t.project_id).unwrap_or_default();
            queue_message(state, &project_id, thread_id, &content).await.map(|_| ())
        }
        started => started.map(|_| ()),
    };
    started.map_err(|(_, Json(body))| body["error"].as_str().unwrap_or("The agent could not start.").to_string())
}

/// The same, or in full behind the turn that runs. Says whether it was queued.
pub async fn send_or_queue_shown(
    state: &Arc<AppState>,
    thread_id: &str,
    shown: String,
    details: Value,
    full: String,
) -> Result<bool, String> {
    if !state.is_busy(thread_id) {
        return start_shown(state, thread_id, shown, details, full).await.map(|_| false);
    }
    let project_id = state.store.get_thread(thread_id).ok().flatten().map(|t| t.project_id).unwrap_or_default();
    let queued = queue_message(state, &project_id, thread_id, &full).await;
    queued.map(|_| true).map_err(|(_, Json(body))| body["error"].as_str().unwrap_or("The message could not be queued.").to_string())
}

pub(super) fn sent_reply(state: &AppState, thread_id: &str, sent: Option<SpawnedTurnMeta>, mode: &str) -> (StatusCode, Json<Value>) {
    let body = match sent {
        Some(meta) => json!({
            "ok": true,
            "started": true,
            "mode": mode,
            "thread_id": meta.thread_id,
            "project_id": meta.project_id,
            "provider_id": meta.provider_id,
            "model": meta.model,
            "effort": meta.effort,
        }),
        None if is_stopped(state, thread_id) => {
            json!({ "ok": true, "queued": true, "mode": "kept", "note": KEPT, "thread_id": thread_id })
        }
        None => json!({ "ok": true, "queued": true, "mode": "queued", "thread_id": thread_id }),
    };
    (StatusCode::ACCEPTED, Json(body))
}

/// Puts a message behind the turn that runs. When that turn ended a moment ago nobody else would
/// send it, so it goes out right away.
pub(crate) async fn queue_message(
    state: &Arc<AppState>,
    project_id: &str,
    thread_id: &str,
    content: &str,
) -> Result<nb_core::QueuedThought, (StatusCode, Json<Value>)> {
    queue_message_with(state, project_id, thread_id, content, MasterMessageReq::default()).await.map(|(thought, _)| thought)
}

/// The same, with the route to send it on if it goes out right away, and the turn that starts then.
pub(super) async fn queue_message_with(
    state: &Arc<AppState>,
    project_id: &str,
    thread_id: &str,
    content: &str,
    route: MasterMessageReq,
) -> Result<(nb_core::QueuedThought, Option<SpawnedTurnMeta>), (StatusCode, Json<Value>)> {
    let thought = state
        .store
        .enqueue_from(project_id, thread_id, content, route.by_agent)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
    state.emit_ws_event(thread_id, project_id, json!({ "type": "queue_updated" }));
    // When the turn can't start it stays queued, which the page shows.
    let sent = if state.is_busy(thread_id) { None } else { send_queued(state, thread_id, route).await.ok().flatten() };
    Ok((thought, sent))
}

/// Sends what was queued while a thread was held, once the caller is done with it.
pub fn send_queued_later(state: Arc<AppState>, thread_id: String) {
    tokio::spawn(async move { send_queued(&state, &thread_id, MasterMessageReq::default()).await });
}

/// Sends everything queued for a thread as one message, with the route in `route`. The message is
/// saved and taken off the queue in one step, so it goes out exactly once. `None` when there is
/// nothing to send, or the person stopped the chat. A turn that can't start leaves the queue as it was.
pub(super) async fn send_queued(
    state: &Arc<AppState>,
    thread_id: &str,
    route: MasterMessageReq,
) -> Result<Option<SpawnedTurnMeta>, (StatusCode, Json<Value>)> {
    let Ok(Some(thread)) = state.store.get_thread(thread_id) else {
        return Ok(None);
    };
    if thread.stopped_by_person {
        return Ok(None);
    }
    let (mut tried, mut refused) = (Vec::new(), None);
    loop {
        let mut items = state.store.list_queued_thoughts_for_thread(&thread.project_id, thread_id).unwrap_or_default();
        let calls = |item: &nb_core::QueuedThought| crate::crew::calls_someone(state, thread_id, &item.content);
        // The first of them can be for a named agent, who starts now and leaves the thread free for the next. That takes a
        // moment in which the queue can be sent again, so whoever takes the message off the queue is who handles it.
        while items.first().is_some_and(calls) {
            let first = items.remove(0);
            if !state.store.take_queued_thought(&first.id).unwrap_or(false) {
                continue;
            }
            state.emit_ws_event(thread_id, &thread.project_id, json!({ "type": "queue_updated" }));
            // On its own, because a request that is broken off would leave the message nowhere.
            let (answering, id) = (state.clone(), thread_id.to_string());
            let (queued, content) = (first.id.clone(), first.content.clone());
            let answer = tokio::spawn(async move { crate::crew::answer_queued(&answering, &id, &queued, &content).await });
            if !answer.await.unwrap_or(false) {
                let _ = state.store.put_thoughts_back(Some(&first.id));
                state.emit_ws_event(thread_id, &thread.project_id, json!({ "type": "queue_updated" }));
                items.insert(0, first);
                break;
            }
        }
        // One that comes later waits for the messages before it.
        if let Some(at) = items.iter().position(calls) {
            items.truncate(at.max(1));
        }
        let items = crate::goals::next_in_queue(items);
        let ids: Vec<String> = items.iter().map(|t| t.id.clone()).collect();
        // The same queue twice means the turn can't start. A different one was edited meanwhile.
        if ids.is_empty() || ids == tried {
            return refused.filter(|_| !ids.is_empty()).map_or(Ok(None), Err);
        }
        let list = thread.kind == ThreadKind::Master && crate::goals::command(&items[0].content).is_none();
        let (content, parts) = queue_text(&items, list);
        let ranges = owner_ranges(&parts);
        let req = MasterMessageReq { content, by_agent: ranges.is_empty(), ..route.clone() };
        let message = TurnMessage::Queued(ids.clone(), ranges);
        match spawn_thread_turn_with(state.clone(), thread_id.to_string(), req, None, message).await {
            Ok(started) => {
                state.emit_ws_event(thread_id, &thread.project_id, json!({ "type": "queue_updated" }));
                return Ok(Some(started));
            }
            Err(why) => refused = Some(why),
        }
        tried = ids;
    }
}

fn queue_text(items: &[nb_core::QueuedThought], list: bool) -> (String, Vec<(usize, usize, bool)>) {
    let mut content = String::new();
    let mut parts = Vec::new();
    if list {
        content.push_str("[Queued messages captured while you were working — organize and address cleanly]:\n");
    }
    // Keep owner spans before combining the queue. Do not infer authorship
    // later by parsing arbitrary lines within an agent's report.
    for (n, (item, marked)) in items.iter().zip(crate::fleet_harness::with_senders(items)).enumerate() {
        if n > 0 {
            content.push_str(if list { "\n" } else { "\n\n" });
        }
        if list {
            content.push_str("- ");
        }
        content.push_str(&marked);
        let agent = item.by_agent || crate::fleet_harness::sender_mark(&item.content).is_some() || item.content.starts_with("[System:");
        parts.push((content.len() - item.content.len(), content.len(), agent));
    }
    (content, parts)
}

pub(super) fn owner_ranges(parts: &[(usize, usize, bool)]) -> Vec<(usize, usize)> {
    parts.iter().filter_map(|&(start, end, agent)| (!agent).then_some((start, end))).collect()
}

/// Sends the queue now: as the next message, or to the agent at work. What can't go out stays queued.
pub(super) async fn send_queue_now_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    by: ByAgent,
    asker: Asker,
    Json(req): Json<MasterMessageReq>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    asker.may_direct(&state, &thread_id)?;
    if !by.0 && !req.by_agent {
        person_goes_on(&state, &thread_id);
    }
    match send_queued(&state, &thread_id, req.clone()).await {
        Err((StatusCode::CONFLICT, _)) => {}
        sent => return Ok(sent_reply(&state, &thread_id, sent?, "started")),
    }
    // On its own, because a request that is broken off would leave the messages nowhere.
    let sent = tokio::spawn(steer_with_queue(state, thread_id, by, req)).await;
    sent.unwrap_or_else(|e| Err((StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() })))))
}

pub(super) async fn steer_with_queue(
    state: Arc<AppState>,
    thread_id: String,
    by: ByAgent,
    req: MasterMessageReq,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let failed = |e: anyhow::Error| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() })));
    let Some(thread) = state.store.get_thread(&thread_id).map_err(failed)? else {
        return Ok(sent_reply(&state, &thread_id, None, "queued"));
    };
    let mut queued = state.store.take_queued_thoughts(&thread.project_id, &thread_id).map_err(failed)?;
    let mut sent = Ok(sent_reply(&state, &thread_id, None, "queued"));
    let is_goal = |message: &nb_core::QueuedThought| crate::goals::command(&message.content).is_some();
    let calls = |message: &nb_core::QueuedThought| crate::crew::calls_someone(&state, &thread_id, &message.content);
    // A goal starts with a turn of its own, so it stays with what comes after it.
    while queued.first().is_some_and(|next| !is_goal(next)) {
        // One for a named agent is not for the agent at work.
        if calls(&queued[0]) {
            let call = queued.remove(0);
            crate::crew::answer_queued(&state, &thread_id, &call.id, &call.content).await;
            continue;
        }
        let end = queued.iter().position(|message| is_goal(message) || calls(message)).unwrap_or(queued.len());
        let (content, parts) = queue_text(&queued[..end], false);
        let message = MasterMessageReq { content, by_agent: parts.iter().all(|part| part.2), ..req.clone() };
        sent = steer(state.clone(), thread.clone(), by, message, &queued[..end], &parts).await;
        if sent.is_err() {
            break;
        }
        queued.drain(..end);
    }
    for message in &queued {
        state.store.put_thoughts_back(Some(&message.id)).map_err(failed)?;
    }
    state.emit_ws_event(&thread_id, &thread.project_id, json!({ "type": "queue_updated" }));
    sent
}

/// The first reply of a Codex that can't take messages finds that out while it starts.
pub(crate) fn runs_on_an_old_codex(state: &AppState, thread_id: &str) -> bool {
    let provider = state.get_active_run(thread_id).and_then(|run| state.find_provider(&run.provider_id));
    provider.is_some_and(|p| p.driver == nb_core::ProviderDriverKind::CodexCli && !nb_providers::codex_takes_messages_while_it_works(&p))
}

#[derive(Deserialize, Default, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StoppedBy {
    #[default]
    Person,
    /// The agent that leads the thread, or another one with a tool.
    Leader,
}

#[derive(Deserialize, Default)]
pub(super) struct StopReq {
    /// Also every thread below it, and the subagents of all of them.
    #[serde(default)]
    pub(super) cascade: bool,
    #[serde(default)]
    pub(super) stopped_by: StoppedBy,
}

pub(super) async fn stop_thread_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    by: ByAgent,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    // The page sends no body.
    let mut req = match serde_json::from_slice::<StopReq>(if body.is_empty() { b"{}" } else { &body }) {
        Ok(req) => req,
        Err(e) => return fail(StatusCode::BAD_REQUEST, format!("This is not a way to stop a thread: {e}")),
    };
    let asker = Asker::of(&state, &headers);
    if by.0 {
        req.stopped_by = StoppedBy::Leader;
    }
    let by_person = req.stopped_by == StoppedBy::Person;
    let below: Vec<_> = if req.cascade {
        crate::leading::led_below(&state, &thread_id).into_iter().filter(|thread| asker.stays_in(&thread.project_id).is_ok()).collect()
    } else {
        Vec::new()
    };
    let all: Vec<&str> = std::iter::once(thread_id.as_str()).chain(below.iter().map(|thread| thread.id.as_str())).collect();
    if by_person {
        // Before anything ends, because the end of one wakes others.
        for id in &all {
            if let Err(e) = crate::loops::pause_from_chat(&state, id).await {
                return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
            }
            if let Err(e) = state.store.set_stopped_by_person(id, true) {
                return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
            }
        }
    }
    let Some(stopped) = stop_thread(&state, &thread_id, req.stopped_by).await else {
        return fail(StatusCode::NOT_FOUND, "thread not found");
    };
    let mut threads: Vec<&str> = if stopped { vec![&thread_id] } else { Vec::new() };
    // From the top, so that none is told of the end of one below it and goes on.
    for thread in &below {
        if stop_thread(&state, &thread.id, req.stopped_by).await == Some(true) {
            threads.push(&thread.id);
        }
    }
    let mut subagents = 0;
    if req.cascade || by_person {
        for id in &all {
            for lane in state.store.lanes_of_thread(id).unwrap_or_default().iter().filter(|lane| lane.is_at_work()) {
                // One below another is already gone with it.
                subagents += cancel_subagent_lane_cascade(&state, &lane.id).map_or(0, |(_, count)| count);
            }
        }
    }
    if by_person {
        // A yes that was given before, and arrives after this, must not set it going again.
        for open in state.store.list_pending_approvals().unwrap_or_default() {
            if open.thread_id.as_deref().is_some_and(|id| all.contains(&id))
                && matches!(state.store.decide_approval(&open.id, false), Ok(Some(_)))
            {
                let decided = json!({ "type": "approval_decided", "approval_id": open.id, "approved": false });
                state.emit_ws_event(open.thread_id.as_deref().unwrap_or_default(), &open.project_id, decided);
            }
        }
        for id in &all {
            // What it asked can't be answered there any more. A failed one keeps its mark, and with it the way to try again.
            let asks = state
                .live_threads
                .read()
                .expect("live_threads lock")
                .get(*id)
                .is_some_and(|(mark, _)| ["approval", "input"].contains(&mark.as_str()));
            if asks && !state.is_busy(id) {
                state.clear_thread_activity(id);
            }
            nb_providers::end_background_work(id).await;
            if let Ok(Some(thread)) = state.store.get_thread(id) {
                crate::environments::end_what_agents_left(&state, &thread).await;
            }
            tell_that_it_changed(&state, id);
        }
    }
    for thread in below.iter().filter_map(|thread| state.store.get_thread(&thread.id).ok().flatten()) {
        crate::leading::nothing_new(&state, &thread);
    }
    if let Ok(Some(thread)) = state.store.get_thread(&thread_id) {
        // An agent knows what it stopped itself.
        let asker = headers.get(crate::nb_mcp::ASKER_HEADER).and_then(|asker| asker.to_str().ok());
        if req.stopped_by == StoppedBy::Leader && asker.is_some() && asker == thread.led_by.as_deref() {
            crate::leading::nothing_new(&state, &thread);
        }
        crate::leading::changed(&state, &thread_id);
    }
    Json(json!({
        "ok": true,
        "thread_id": thread_id,
        "stopped": stopped,
        "stopped_threads": threads,
        "stopped_subagents": subagents,
    }))
    .into_response()
}

/// Ends the reply of a thread, or what its agent left running after it. Says whether there was a reply, and `None` when there
/// is no such thread.
pub(crate) async fn stop_thread(state: &Arc<AppState>, thread_id: &str, by: StoppedBy) -> Option<bool> {
    let (why, mark) = match by {
        StoppedBy::Person => ("You stopped it.", "Stopped by user"),
        StoppedBy::Leader => ("The agent that leads this thread stopped it.", "Stopped by the agent that leads this thread"),
    };
    crate::goals::pause(state, thread_id, why);
    state.compaction.clear_pending(state, thread_id);
    let waited = crate::going_on::stop(state, thread_id, why);
    let snap = state.stop_run(thread_id).map(|(snap, _)| snap);
    let waited = crate::retries::stop(state, thread_id) || waited;
    let stopped = waited || snap.is_some();
    if stopped {
        state.clear_thread_activity(thread_id);
    } else {
        // Nothing is being written, so this is about what the agent left running.
        nb_providers::end_background_work(thread_id).await;
    }
    let thread = state.store.get_thread(thread_id).ok().flatten();
    if let (Some(snap), Some(thread)) = (&snap, &thread)
        && snap.has_begun()
    {
        let steps = snap.steps();
        let said = match snap.text.trim() {
            "" => format!("Stopped after {steps} tool call{}.", if steps == 1 { "" } else { "s" }),
            text => format!("{text}\n\n_({mark})_"),
        };
        let details =
            json!({ "plan": snap.plan, "stopped_by_user": true, crate::leading::STOPPED_BY: by_name(by), "session": snap.session });
        save_cut_short(state, thread, snap, said, details).await;
    } else if stopped && by == StoppedBy::Leader
        // Nothing was written, so the message that got no answer says who ended it.
        && let Some(last) = state.store.list_thread_timeline(thread_id, 1).unwrap_or_default().pop()
    {
        let _ = state.store.update_message_details(&last.id, &json!({ crate::leading::STOPPED_BY: by_name(by) }));
    }
    if stopped {
        let project_id = thread.as_ref().map(|thread| thread.project_id.as_str()).unwrap_or_default();
        state.emit_ws_event(thread_id, project_id, json!({ "type": "stopped" }));
    }
    (stopped || thread.is_some()).then_some(stopped)
}

pub(super) fn by_name(by: StoppedBy) -> &'static str {
    match by {
        StoppedBy::Person => "person",
        StoppedBy::Leader => "leader",
    }
}

pub(super) async fn thread_message_async(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    by: ByAgent,
    asker: Asker,
    Json(req): Json<MasterMessageReq>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    asker.may_direct(&state, &thread_id)?;
    if let Some(done) = crate::goals::answer(&state, &thread_id, &req.content, by).await {
        return done;
    }
    if let Some(done) = crate::memory_api::listen(&state, &thread_id, &req.content, by.0 || req.by_agent) {
        return done;
    }
    let is_by_agent = by.0 || req.by_agent;
    let req = MasterMessageReq { by_agent: is_by_agent, ..req };
    if let Some(done) = named_agents_answer(&state, &thread_id, &req.content, is_by_agent).await {
        return done;
    }
    let _kept_first = if is_by_agent { None } else { person_goes_on(&state, &thread_id) };
    let sent = send_or_queue(&state, &thread_id, req).await?;
    Ok(sent_reply(&state, &thread_id, sent, "started"))
}

pub(super) async fn thread_message_sse(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    by: ByAgent,
    Json(req): Json<MasterMessageReq>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, (StatusCode, Json<Value>)> {
    if let Some(done) = crate::goals::answer(&state, &thread_id, &req.content, by).await {
        return Err(done.unwrap_or_else(|refused| refused));
    }
    if let Some(done) = crate::memory_api::listen(&state, &thread_id, &req.content, by.0 || req.by_agent) {
        return Err(done.unwrap_or_else(|refused| refused));
    }
    let is_by_agent = by.0 || req.by_agent;
    let req = MasterMessageReq { by_agent: is_by_agent, ..req };
    if let Some(done) = named_agents_answer(&state, &thread_id, &req.content, is_by_agent).await {
        return Err(done.unwrap_or_else(|refused| refused));
    }
    if is_by_agent && is_stopped(&state, &thread_id) {
        let sent = send_or_queue(&state, &thread_id, req).await?;
        return Err(sent_reply(&state, &thread_id, sent, "started"));
    }
    person_goes_on(&state, &thread_id);
    let (sse_tx, mut sse_rx) = mpsc::channel::<StreamEvent>(256);
    let _meta = spawn_thread_turn(state, thread_id, req, Some(sse_tx)).await?;
    let stream = async_stream::stream! {
        while let Some(ev) = sse_rx.recv().await {
            let payload = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
            yield Ok(Event::default().data(payload));
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}
