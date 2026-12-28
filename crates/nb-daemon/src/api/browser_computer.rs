#[allow(unused_imports)]
use super::*;

pub(super) async fn thread_page_api(
    State(state): State<Arc<AppState>>,
    ByAgent(agent): ByAgent,
    Path((thread, page)): Path<(String, String)>,
) -> Response {
    if !agent
        && in_chat(&state, &thread, &page)
        && let Some(view) = state.browser.thread_view(&page).await
    {
        return Json(view).into_response();
    }
    fail(StatusCode::NOT_FOUND, "Page unavailable")
}

pub(super) async fn close_thread_page_api(
    State(state): State<Arc<AppState>>,
    ByAgent(agent): ByAgent,
    Path((thread, page)): Path<(String, String)>,
) -> Response {
    if agent || !in_chat(&state, &thread, &page) {
        return fail(StatusCode::NOT_FOUND, "Page unavailable");
    }
    Json(json!({"ok": state.browser.close_session(&page).await})).into_response()
}

pub(super) async fn browser_list_api(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    by_browser: Option<axum::Extension<AgentBrowser>>,
) -> impl IntoResponse {
    let mut sessions = state.browser.list_sessions().await;
    if by_browser.is_some() {
        sessions.clear();
    } else if headers.contains_key(crate::nb_mcp::ASKER_HEADER) {
        let owner = crate::nb_mcp::page_owner(&headers).unwrap_or_default();
        sessions.retain(|s| state.browser.agent_may_use(&s.session_id, &owner));
    }
    Json(json!({
        "available": state.browser.executable_path().is_some(),
        "binary": state.browser.executable_path().map(|p| p.display().to_string()),
        "sessions": sessions,
    }))
}

pub(super) async fn browser_create_api(
    Query(query): Query<LiveQuery>,
    ByAgent(by_agent): ByAgent,
    State(state): State<Arc<AppState>>,
    axum::Extension(caller): axum::Extension<crate::access::Caller>,
    headers: axum::http::HeaderMap,
    Json(req): Json<nb_providers::BrowserOpenOptions>,
) -> impl IntoResponse {
    let page = PageRequest::new(state.clone(), String::new(), &caller, &headers);
    let opened = if let Some(chat) = query.thread {
        if by_agent || state.store.get_thread(&chat).ok().flatten().is_none() {
            return fail(StatusCode::FORBIDDEN, "Unavailable thread");
        }
        state.browser.open_for_chat(req, chat).await
    } else {
        state.browser.open_session(req, &page.actor).await
    };
    match opened {
        Ok(obs) => Json(json!({ "observation": obs })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn browser_close_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let closed = state.browser.close_session(&id).await;
    Json(json!({ "ok": closed })).into_response()
}

pub(super) async fn browser_state_api(
    State(state): State<Arc<AppState>>,
    crate::access::ByAgent(by_agent): crate::access::ByAgent,
    Path(id): Path<String>,
) -> impl IntoResponse {
    match state.browser.observe(&id, true, by_agent).await {
        Ok(obs) => Json(json!({ "observation": obs })).into_response(),
        Err(e) => {
            let asks = e.downcast_ref::<&str>() == Some(&nb_providers::QUESTION_OPEN);
            fail(if asks { StatusCode::CONFLICT } else { StatusCode::NOT_FOUND }, e.to_string())
        }
    }
}

/// The browser action of a request, and who asks for it.
pub(crate) struct PageRequest {
    pub(super) state: Arc<AppState>,
    pub(super) session_id: String,
    pub(crate) actor: Actor,
    /// The chat of the agent that asks.
    pub(super) chat: Option<nb_core::Thread>,
    pub(super) asker: Asker,
}

impl PageRequest {
    /// An agent's tools name the chat they serve. A request that names nobody comes from a person or a program of
    /// theirs, and one from another computer may only look at NB Code's own window.
    pub(crate) fn new(state: Arc<AppState>, session_id: String, caller: &crate::access::Caller, headers: &axum::http::HeaderMap) -> Self {
        let asker = headers.get(crate::nb_mcp::ASKER_HEADER).map(|asker| asker.to_str().unwrap_or_default());
        let chat = asker.and_then(|id| state.store.get_thread(id).ok().flatten());
        let sandbox = Asker::of(&state, headers);
        let provider = chat.as_ref().map(|chat| chat.provider_id.clone()).unwrap_or_default();
        let agent = Some(Agent { chat: crate::nb_mcp::page_owner(headers).unwrap_or_default(), provider });
        let actor = match (asker, &chat) {
            (None, _) => Actor { uses_own_window: !caller.is_remote(), ..Actor::default() },
            (Some(crate::nb_mcp::ANOTHER_COMPUTER), _) => Actor { agent, ..Actor::default() },
            (Some(_), chat) => {
                let project = chat.as_ref().and_then(|chat| state.store.get_project(&chat.project_id).ok().flatten());
                let may_not_sign_in = project.as_ref().is_some_and(|project| !Capability::SignIn.is_on(&project.id));
                let folder = chat.as_ref().and_then(|chat| chat.worktree_path.as_ref());
                let is_strangers = folder.is_some_and(|folder| nb_core::outside::is_strangers(std::path::Path::new(folder)));
                let chat_id = chat.as_ref().map(|chat| chat.id.as_str());
                let free = project.is_some_and(|project| state.store.autonomy_in(&project, chat_id).allows_bypass()) && !is_strangers;
                // That window can turn off the sandbox.
                let uses_own_window = free && !sandbox.0.is_active();
                Actor { uses_own_window, asks_first: !free, may_not_sign_in, in_sandbox: sandbox.0.is_active(), agent }
            }
        };
        Self { state, session_id, actor, chat, asker: sandbox }
    }

    /// The folder the agent works in.
    fn folder(&self) -> Option<String> {
        self.chat.as_ref().and_then(|chat| crate::browser_api::folder(&self.state, &chat.project_id, Some(chat)))
    }

    /// The files an agent named, as far as it may read them.
    fn check_files(&self, files: &mut [String]) -> Result<(), String> {
        let folder = match &self.chat {
            Some(_) if self.actor.asks_first => self.folder(),
            // The browser reads these files, and it runs outside.
            Some(_) if self.asker.0.is_active() => self.folder(),
            _ if self.actor.asks_first || !self.actor.uses_own_window => Some(nb_core::nb_home_dir().join("media").display().to_string()),
            _ => None,
        };
        for file in files {
            *file = nb_providers::file_to_upload(folder.as_deref().map(std::path::Path::new), file)?;
        }
        Ok(())
    }

    /// Asks once per chat and computer before an agent uses a mouse and keyboard, for one whose person wants to be asked.
    async fn ask_for_desktop(&self, req: &ComputerActionReq) -> anyhow::Result<()> {
        anyhow::ensure!(!self.asker.0.is_active(), nb_providers::sandbox::NO_DESKTOP);
        let Some(host) = self.state.computer.host_of(req).await.filter(|_| self.actor.asks_first) else { return Ok(()) };
        let chat = self.chat.as_ref().context("nobody is here to allow this. Go on without it and say so in your reply")?;
        if self.state.computer.is_allowed(&chat.id, &host).await {
            return Ok(());
        }
        let question = format!("The agent wants to use the mouse and keyboard of {host}. It could then do anything you can do there.");
        let options = vec![ALLOW.into(), DENY.into()];
        let (_, answer) = ask_in_chat(&self.state, &chat.id, question, options, None, Duration::from_secs(600)).await;
        if answer.ok().flatten().as_deref() != Some(ALLOW) {
            anyhow::bail!("The person did not allow this. Go on without it and say so in your reply.");
        }
        self.state.computer.allow(&chat.id, &host).await;
        Ok(())
    }

    /// Asks in the agent's chat for what the browser refused to do without the person. After an `Ok` it does it.
    async fn ask(&self, refused: anyhow::Error) -> anyhow::Result<()> {
        let Some(ask) = refused.downcast_ref::<AskFirst>() else {
            return Err(refused);
        };
        let chat = self.chat.as_ref().context("nobody is here to allow this. Go on without it and say so in your reply")?;
        let everything = ask.site.as_ref().map(|site| format!("Allow everything on {site} until the page closes"));
        let options = [Some(ALLOW.into()), everything.clone(), Some(DENY.into())].into_iter().flatten().collect();
        let question = format!("The agent wants to {}.", ask.wants_to);
        let (_, answer) = ask_in_chat(&self.state, &chat.id, question, options, Some(OR_SAY.into()), Duration::from_secs(600)).await;
        let answer = answer.map(Option::unwrap_or_default);
        if let Ok(yes) = &answer
            && (yes == ALLOW || everything.as_ref() == Some(yes))
        {
            return self.state.browser.allow(&self.session_id, ask, yes != ALLOW).await;
        }
        self.state.browser.refuse(&self.session_id, ask).await;
        match answer.context("nobody answered in time. Go on without it and say so in your reply")?.as_str() {
            DENY | "" => anyhow::bail!("The person did not allow this. Go on without it and say so in your reply."),
            said => anyhow::bail!("The person did not allow this and said: {said}"),
        }
    }
}

pub(super) async fn browser_act_api(
    State(state): State<Arc<AppState>>,
    axum::Extension(caller): axum::Extension<crate::access::Caller>,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
    Json(mut req): Json<BrowserActionReq>,
) -> impl IntoResponse {
    let page = PageRequest::new(state.clone(), id.clone(), &caller, &headers);
    if let Err(problem) = page.check_files(req.files.as_deref_mut().unwrap_or_default()) {
        return fail(StatusCode::BAD_REQUEST, problem);
    }
    req.project = page.folder().map(Into::into);
    // One click can need more than one answer.
    let done = loop {
        match state.browser.act(&id, req.clone(), &page.actor).await {
            Err(refused) => {
                if let Err(e) = page.ask(refused).await {
                    break Err(e);
                }
            }
            done => break done,
        }
    };
    match done {
        Ok(obs) => Json(json!({ "observation": obs })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

/// The page as pictures (binary) and notes about it (JSON), and the viewer's mouse and keys back. An agent that has
/// NB Code open in its browser only sees the pictures.
#[derive(Deserialize)]
pub(super) struct LiveQuery {
    pub(super) thread: Option<String>,
}

pub(super) async fn browser_live_ws(
    State(state): State<Arc<AppState>>,
    Query(query): Query<LiveQuery>,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    guest: crate::web_pairing::Guest,
    Path(id): Path<String>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    if query.thread.is_some_and(|thread| !in_chat(&state, &thread, &id)) {
        return fail(StatusCode::NOT_FOUND, "Page unavailable");
    }
    ws.protocols([SOCKET_PROTOCOL]).on_upgrade(move |socket| async move {
        let (mut to_viewer, mut from_viewer) = socket.split();
        let (input, page_input) = mpsc::unbounded_channel();
        let (page_events, mut events) = mpsc::channel(4);
        let page = async {
            let ended = state.browser.watch_page(&id, page_input, page_events.clone()).await;
            if let Err(error) = ended {
                let _ = page_events.send(LiveEvent::Note(json!({ "type": "gone", "message": error.to_string() }))).await;
            }
            drop(page_events);
            std::future::pending::<()>().await;
        };
        // A phone that went to sleep never says goodbye.
        let mut ping = tokio::time::interval(Duration::from_secs(30));
        let viewer = async {
            loop {
                let sent = tokio::select! {
                    event = events.recv() => match event {
                        Some(LiveEvent::Picture(jpeg)) => to_viewer.send(WsMessage::Binary(jpeg.into())).await,
                        Some(LiveEvent::Note(note)) => to_viewer.send(WsMessage::Text(note.to_string().into())).await,
                        None => break,
                    },
                    _ = ping.tick() => to_viewer.send(WsMessage::Ping(Vec::new().into())).await,
                    message = from_viewer.next() => match message {
                        Some(Ok(WsMessage::Text(text))) => {
                            if let Ok(action) = serde_json::from_str::<LiveInput>(&text)
                                && (by_agent.is_none() || matches!(action, LiveInput::Drawn))
                            {
                                let _ = input.send(action);
                            }
                            Ok(())
                        }
                        Some(Ok(WsMessage::Close(_)) | Err(_)) | None => break,
                        Some(Ok(_)) => Ok(()),
                    },
                };
                if sent.is_err() {
                    break;
                }
            }
        };
        // The viewer ends the view: it still has to pass on what the page said last.
        tokio::select! {
            () = page => {}
            () = viewer => {}
            () = crate::web_pairing::access_ended(guest) => {}
        }
    })
}

#[derive(Deserialize)]
pub(super) struct BrowserEvaluateReq {
    pub(super) script: String,
}

pub(super) async fn browser_evaluate_api(
    State(state): State<Arc<AppState>>,
    axum::Extension(caller): axum::Extension<crate::access::Caller>,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
    Json(req): Json<BrowserEvaluateReq>,
) -> impl IntoResponse {
    let page = PageRequest::new(state.clone(), id.clone(), &caller, &headers);
    let done = loop {
        match state.browser.evaluate(&id, &req.script, &page.actor).await {
            Err(refused) => {
                if let Err(e) = page.ask(refused).await {
                    break Err(e);
                }
            }
            done => break done,
        }
    };
    match done {
        Ok(result) => Json(json!({ "ok": true, "result": result })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize, Default)]
pub(super) struct ComputerTargetsQuery {
    pub(super) probe: Option<String>,
}

pub(super) async fn computer_targets_api(State(state): State<Arc<AppState>>, Query(q): Query<ComputerTargetsQuery>) -> impl IntoResponse {
    let should_probe = matches!(q.probe.as_deref().map(str::trim), Some("1") | Some("true") | Some("yes"));
    let targets = if should_probe { state.computer.probe_targets().await } else { state.computer.list_targets() };
    Json(json!({
        "available": state.computer.is_available(),
        "targets": targets,
    }))
}

pub(super) async fn computer_permissions_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(state.computer.check_mac_permissions().await)
}

#[derive(Deserialize)]
pub(super) struct ComputerOpenSettingsReq {
    pub(super) pane: String,
}

pub(super) async fn computer_open_settings_api(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ComputerOpenSettingsReq>,
) -> impl IntoResponse {
    match state.computer.open_mac_privacy_settings(&req.pane).await {
        Ok(message) => Json(json!({ "ok": true, "message": message })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct ComputerScreenReq {
    pub(super) host: String,
}

/// Puts NB Code Screen on a Windows PC, or updates it there.
pub(super) async fn computer_screen_api(State(state): State<Arc<AppState>>, Json(req): Json<ComputerScreenReq>) -> impl IntoResponse {
    screen_set_up(state, req.host, false).await
}

pub(super) async fn computer_screen_remove_api(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ComputerScreenReq>,
) -> impl IntoResponse {
    screen_set_up(state, req.host, true).await
}

pub(super) async fn screen_set_up(state: Arc<AppState>, host: String, remove: bool) -> Response {
    // It goes on when the page is closed meanwhile: a half-done installation helps nobody.
    let done = tokio::spawn(async move { state.computer.set_up_screen(&host, remove).await }).await;
    match done {
        Ok(Ok(())) => Json(json!({ "ok": true })).into_response(),
        Ok(Err(e)) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub(super) struct ComputerWindowsQuery {
    pub(super) host: Option<String>,
}

pub(super) async fn computer_windows_api(State(state): State<Arc<AppState>>, Query(q): Query<ComputerWindowsQuery>) -> impl IntoResponse {
    let host = q.host.as_deref().unwrap_or("mac");
    match state.computer.list_windows(Some(host)).await {
        Ok(windows) => Json(json!({
            "available": state.computer.is_available(),
            "host": host,
            "windows": windows,
        }))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct ComputerObserveReq {
    pub(super) host: Option<String>,
    pub(super) app: String,
    pub(super) window_id: Option<String>,
    pub(super) pid: Option<u64>,
    pub(super) window_title: Option<String>,
    pub(super) with_screenshot: Option<bool>,
}

pub(super) async fn computer_observe_api(
    State(state): State<Arc<AppState>>,
    asker: Asker,
    Json(req): Json<ComputerObserveReq>,
) -> impl IntoResponse {
    if asker.0.is_active() {
        return fail(StatusCode::FORBIDDEN, nb_providers::sandbox::NO_DESKTOP);
    }
    match state
        .computer
        .observe(
            req.host.as_deref(),
            &req.app,
            req.window_id.as_deref(),
            req.pid,
            req.window_title.as_deref(),
            req.with_screenshot.unwrap_or(true),
        )
        .await
    {
        Ok(obs) => Json(json!({ "observation": obs })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn computer_act_api(
    State(state): State<Arc<AppState>>,
    axum::Extension(caller): axum::Extension<crate::access::Caller>,
    headers: axum::http::HeaderMap,
    Json(req): Json<ComputerActionReq>,
) -> impl IntoResponse {
    let asker = PageRequest::new(state.clone(), String::new(), &caller, &headers);
    if let Err(e) = asker.ask_for_desktop(&req).await {
        return fail(StatusCode::BAD_REQUEST, format!("{e:#}"));
    }
    match state.computer.act(asker.chat.as_ref().map(|chat| chat.id.as_str()), req).await {
        Ok(msg) => Json(json!({ "ok": true, "result": msg })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct FleetWorkflowReq {
    pub(super) workflow: String,
    pub(super) project_id: Option<String>,
    pub(super) task: Option<String>,
    pub(super) dry_run: Option<bool>,
}

pub(super) async fn fleet_harness_workflow_api(
    State(state): State<Arc<AppState>>,
    asker: Asker,
    Json(req): Json<FleetWorkflowReq>,
) -> impl IntoResponse {
    let (project, dry_run) =
        (req.project_id.as_deref().and_then(|id| state.store.get_project(id).ok().flatten()), req.dry_run == Some(true));
    // Its agents and commands are started by the router, where no sandbox can be put around them.
    if !dry_run && project.as_ref().map_or(SandboxMode::Off, |project| project.sandbox_mode).max(asker.0).is_active() {
        return fail(
            StatusCode::FORBIDDEN,
            "A workflow runs outside of the sandbox. Do a dry run, or turn the sandbox off for this project.",
        );
    }
    let cwd = project.map_or_else(nb_core::nb_home_dir, |project| project.workspace_root.into());
    match fleet_harness::run_fleet_workflow(&req.workflow, &cwd, req.task.as_deref(), dry_run).await {
        Ok(val) => Json(val).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn dismiss_finding(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    match state.store.update_finding_status(&id, "dismissed", None) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn list_approvals(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let approvals = state.store.list_pending_approvals().unwrap_or_default();
    Json(json!({ "approvals": approvals })).into_response()
}

/// What the message starts with that lets a chat go on after the owner said yes to a call.
pub const APPROVED: &str = "[Owner approved `";

#[derive(Deserialize)]
pub struct DecideApprovalReq {
    pub approved: bool,
}

/// After a no the agent does nothing by itself. Only what already waits in the queue still goes out.
pub(super) fn after_a_no(state: &AppState, thread_id: &str) {
    crate::goals::wait_for_person(state, thread_id, "You said no to what the agent asked for. Write how it should go on.");
    state.clear_thread_activity(thread_id);
}

pub async fn decide_approval(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<DecideApprovalReq>,
) -> impl IntoResponse {
    let decided = match state.store.decide_approval(&id, req.approved) {
        Ok(Some(decided)) => decided,
        Ok(None) => return fail(StatusCode::CONFLICT, "This request was already answered."),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let _kept_first = decided.thread_id.as_deref().filter(|_| req.approved).and_then(|id| person_goes_on(&state, id));
    let mut resumed_lane = None;
    let mut resumed_thread_id = None;
    let resumed = match (decided.lane_id.as_deref(), decided.thread_id.as_deref()) {
        (Some(lane_id), _) if req.approved => {
            resume_approved_lane(state.clone(), &decided.project_id, lane_id, &decided.tool_name, &decided.reason)
                .await
                .map(|lane| resumed_lane = Some(lane))
                .map_err(|e| e.to_string())
        }
        (Some(lane_id), _) => cancel_subagent_lane_cascade(&state, lane_id)
            .and_then(|_| state.store.update_lane_activity(lane_id, Some("Approval denied")))
            .map_err(|e| e.to_string()),
        (None, Some(thread_id)) if req.approved => {
            let resume_req = MasterMessageReq {
                content: format!(
                    "{APPROVED}{}` (call_digest `{}`): {}]\nProceed immediately — execute the approved action and complete your task.",
                    decided.tool_name, decided.call_digest, decided.reason
                ),
                ..Default::default()
            };
            send_or_queue(&state, thread_id, resume_req)
                .await
                .map(|_| resumed_thread_id = Some(thread_id.to_string()))
                .map_err(|(_, body)| body.0["error"].as_str().unwrap_or_default().to_string())
        }
        (None, Some(thread_id)) => {
            // The end of a reply that still runs does the same.
            let is_over = !state.is_busy(thread_id);
            if is_over {
                after_a_no(&state, thread_id);
            }
            state.emit_ws_event(
                thread_id,
                &decided.project_id,
                json!({
                    "type": "approval_decided",
                    "approval_id": decided.id,
                    "approved": false,
                }),
            );
            if is_over {
                let _ = send_queued(&state, thread_id, MasterMessageReq::default()).await;
            }
            Ok(())
        }
        (None, None) => Ok(()),
    };
    if let Err(e) = resumed {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("Your answer is saved, but the work could not continue: {e}"));
    }
    Json(json!({
        "approval": decided,
        "resumed_lane": resumed_lane,
        "resumed_thread_id": resumed_thread_id,
    }))
    .into_response()
}

pub(super) async fn training_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let mut status = training_now(&state).await;
    // Not in the status itself, which is asked for all the time.
    status.rclone_remotes = nb_training::rclone_remotes().await;
    Json(status).into_response()
}

pub(super) async fn training_sync_now(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.training.sync_now().await {
        Ok(status) => Json(status).into_response(),
        Err(e) => fail(StatusCode::CONFLICT, e),
    }
}

#[derive(Deserialize, Default)]
pub(super) struct GitPathsReq {
    #[serde(default)]
    pub(super) paths: Vec<String>,
    /// Work in this thread's own worktree, when it has one.
    pub(super) thread_id: Option<String>,
}

pub(super) async fn project_git_stage_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<GitPathsReq>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let root = resolve_git_target_root(&state, &project, req.thread_id.as_deref());
    match crate::git_diff::git_stage_files(&root, &req.paths).await {
        Ok(()) => {
            let diff = crate::changes::uncommitted(&root).await;
            Json(json!({ "ok": true, "diff": diff })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn project_git_unstage_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<GitPathsReq>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let root = resolve_git_target_root(&state, &project, req.thread_id.as_deref());
    match crate::git_diff::git_unstage_files(&root, &req.paths).await {
        Ok(()) => {
            let diff = crate::changes::uncommitted(&root).await;
            Json(json!({ "ok": true, "diff": diff })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn project_git_discard_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<GitPathsReq>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let root = resolve_git_target_root(&state, &project, req.thread_id.as_deref());
    match crate::git_diff::git_discard_files(&root, &req.paths).await {
        Ok(snapshot) => {
            let diff = crate::changes::uncommitted(&root).await;
            Json(json!({ "ok": true, "diff": diff, "snapshot": snapshot })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": format!("{e:#}") }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct GitUndoDiscardReq {
    /// What the discard answered with.
    pub(super) snapshot: String,
    pub(super) paths: Vec<String>,
    pub(super) thread_id: Option<String>,
}

pub(super) async fn project_git_undo_discard_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<GitUndoDiscardReq>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let root = resolve_git_target_root(&state, &project, req.thread_id.as_deref());
    match crate::git_diff::git_undo_discard(&root, &req.snapshot, &req.paths).await {
        Ok(()) => {
            let diff = crate::changes::uncommitted(&root).await;
            Json(json!({ "ok": true, "diff": diff })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": format!("{e:#}") }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct GitCommitReq {
    pub(super) message: String,
    pub(super) thread_id: Option<String>,
}

pub(super) async fn project_git_commit_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<GitCommitReq>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let root = resolve_git_target_root(&state, &project, req.thread_id.as_deref());
    match crate::git_diff::git_commit_staged(&root, &req.message).await {
        Ok(sha) => {
            let diff = crate::changes::uncommitted(&root).await;
            Json(json!({ "ok": true, "sha": sha, "diff": diff })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct GitTargetQuery {
    pub(super) thread_id: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct AllowPrograms {
    pub(super) thread_id: Option<String>,
    /// Of the question that the person answers.
    pub(super) digest: Option<String>,
    /// The same for the settings of agents.
    pub(super) settings: Option<String>,
    /// And for an address on another computer.
    pub(super) way: Option<String>,
}

/// Lets the hooks, filters and other programs that the project's own settings name run from now on.
pub(super) async fn project_git_allow_programs_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<AllowPrograms>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return fail(StatusCode::NOT_FOUND, "project not found");
    };
    let root = resolve_git_target_root(&state, &project, req.thread_id.as_deref());
    if nb_core::outside::is_open(&root) {
        let why = "This chat's container can change these files at any time. Stop it first: open Container above this chat.";
        return fail(StatusCode::CONFLICT, why);
    }
    let answer = tokio::task::spawn_blocking(move || {
        // These wait for Git.
        req.digest.map_or(Ok(()), |digest| nb_core::git::allow_this(&root, &digest))?;
        req.settings.map_or(Ok(()), |settings| nb_core::agent_settings::allow_this(&root, &settings))?;
        req.way.map_or(Ok(()), |way| nb_core::git::own_repository::allow(&root, &way))?;
        anyhow::Ok(root)
    });
    match answer.await.map_err(Into::into).flatten() {
        Ok(root) => Json(json!({ "ok": true, "diff": collect_workspace_diff(&root).await })).into_response(),
        Err(e) => fail(StatusCode::CONFLICT, e),
    }
}

pub(super) async fn project_git_branches_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<GitTargetQuery>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let root = resolve_git_target_root(&state, &project, q.thread_id.as_deref());
    match crate::git_diff::git_list_branches(&root).await {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct GitCheckoutReq {
    pub(super) branch: String,
    #[serde(default)]
    pub(super) create: bool,
    pub(super) thread_id: Option<String>,
}

pub(super) async fn project_git_checkout_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<GitCheckoutReq>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let root = resolve_git_target_root(&state, &project, req.thread_id.as_deref());
    match crate::git_diff::git_checkout_branch(&root, &req.branch, req.create).await {
        Ok(branch) => {
            let branches = crate::git_diff::git_list_branches(&root).await.ok();
            let diff = crate::changes::uncommitted(&root).await;
            Json(json!({ "ok": true, "branch": branch, "branches": branches, "diff": diff })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct TerminalWsQuery {
    pub(super) cwd: Option<String>,
    /// A terminal for a thread that works in a container or on another computer opens there.
    pub(super) thread_id: Option<String>,
    /// The page's name for this shell. Coming back with the same one shows the same shell.
    pub(super) session: String,
    pub(super) cols: u16,
    pub(super) rows: u16,
}

pub(super) async fn project_terminals_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    Json(json!({ "terminals": crate::project_actions::terminals(&state, &id).await }))
}

pub(super) async fn project_terminal_close_api(Path((id, terminal_id)): Path<(String, String)>) -> impl IntoResponse {
    if terminal_id.starts_with(pty::ACTION_TAB) {
        crate::project_actions::stop(&terminal_id).await;
    }
    pty::close_shell(&id, &terminal_id);
    Json(json!({ "ok": true }))
}

pub(super) async fn project_terminal_ws(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<TerminalWsQuery>,
    guest: crate::web_pairing::Guest,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let wt_base = nb_core::nb_home_dir().join("worktrees");
    let proj_root = PathBuf::from(&project.workspace_root);
    let cwd = q
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| nb_core::inside::exists(p) && (p.starts_with(&proj_root) || p.starts_with(&wt_base)))
        .unwrap_or(proj_root);
    let Ok(thread) = q.thread_id.as_deref().map(|thread| state.store.get_thread(thread)).transpose() else {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "It can't be read where this chat works.");
    };
    let thread = thread.flatten().filter(|thread| thread.project_id == id);
    let elsewhere = match &thread {
        Some(thread) => match crate::environments::terminal(thread).await {
            Ok(command) => command,
            Err(e) => return fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
        },
        None => None,
    };
    let ended = crate::web_pairing::access_ended(guest);
    let may_start = move || thread.map_or(Ok(()), |thread| crate::environments::is_still_there(&state, &thread));
    let work = move |socket| handle_pty_socket(socket, (id, q.session), elsewhere, cwd, pty::size(q.cols, q.rows), may_start, ended);
    ws.protocols([SOCKET_PROTOCOL]).on_upgrade(work).into_response()
}

/// The rented machine that the project's chats work on, if it has one.
pub(super) async fn project_machine_api(State(state): State<Arc<AppState>>, Path(project_id): Path<String>) -> impl IntoResponse {
    // The page asks once a minute, and the answer takes a few seconds.
    let (all, project) = (state.clone(), project_id.clone());
    tokio::spawn(async move { all.away.machines.look(&project).await });
    Json(state.away.machines.of(&project_id))
}

pub(super) async fn boat_status_api() -> impl IntoResponse {
    Json(crate::away::machines::status().await)
}

#[derive(Deserialize)]
pub(super) struct BoatStopReq {
    pub(super) task: String,
}

pub(super) async fn boat_stop_api(State(state): State<Arc<AppState>>, Json(req): Json<BoatStopReq>) -> impl IntoResponse {
    match state.away.machines.stop(&req.task).await {
        Ok(val) => Json(val).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

// ---------------------------------------------------------------------------
// CANONICAL WORKSPACE ORGANIZER & MULTI-PC DEDUPLICATION API
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
pub(super) struct RefreshQuery {
    pub(super) refresh: Option<bool>,
}
