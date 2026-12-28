#[allow(unused_imports)]
use super::*;

pub(super) async fn list_thread_checkpoints_api(State(state): State<Arc<AppState>>, Path(thread_id): Path<String>) -> impl IntoResponse {
    match state.store.list_checkpoints(&thread_id, 60) {
        Ok(checkpoints) => Json(json!({ "ok": true, "checkpoints": checkpoints })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize, Default)]
pub(super) struct CreateCheckpointReq {
    pub(super) label: Option<String>,
}

pub(super) async fn create_thread_checkpoint_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Json(req): Json<CreateCheckpointReq>,
) -> impl IntoResponse {
    let Ok(Some(thread)) = state.store.get_thread(&thread_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "thread not found" }))).into_response();
    };
    let Ok(Some(project)) = state.store.get_project(&thread.project_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let ws_root =
        thread.worktree_path.as_deref().filter(|p| nb_core::inside::exists(std::path::Path::new(p))).unwrap_or(&project.workspace_root);
    match crate::checkpoints::capture_workspace_snapshot(std::path::Path::new(ws_root)).await {
        Ok(Some(snap)) => {
            let cp = nb_core::TurnCheckpoint {
                id: new_id("ckpt"),
                thread_id: thread.id.clone(),
                project_id: project.id.clone(),
                timeline_item_id: None,
                workspace_path: ws_root.to_string(),
                tree_sha: snap.tree_sha,
                head_sha: snap.head_sha,
                branch: snap.branch,
                dirty_files: snap.dirty_files,
                label: req.label.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "Manual snapshot".into()),
                created_at: Utc::now(),
            };
            if let Err(e) = state.store.create_checkpoint(&cp) {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e.to_string() }))).into_response();
            }
            Json(json!({ "ok": true, "checkpoint": cp })).into_response()
        }
        Ok(None) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "Workspace is not a Git repository" }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn checkpoint_changes_api(
    State(state): State<Arc<AppState>>,
    Path((_, checkpoint_id)): Path<(String, String)>,
) -> impl IntoResponse {
    let Ok(Some(cp)) = state.store.get_checkpoint(&checkpoint_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "checkpoint not found" }))).into_response();
    };
    match crate::git_diff::changes_back_to(std::path::Path::new(&cp.workspace_path), &cp.tree_sha).await {
        Ok(files) => {
            let files: Vec<Value> = files.iter().map(|(path, change)| json!({ "path": path, "change": change })).collect();
            Json(json!({ "files": files })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

/// Another thread that is running a turn in the same folder.
pub(crate) fn busy_neighbour(state: &AppState, thread_id: &str, folder: &str) -> Option<String> {
    state.active_run_thread_ids().into_iter().filter(|id| id != thread_id).find_map(|id| {
        let thread = state.store.get_thread(&id).ok()??;
        let own = match &thread.worktree_path {
            Some(path) => path.clone(),
            None => state.store.get_project(&thread.project_id).ok()??.workspace_root,
        };
        (std::path::Path::new(&own) == std::path::Path::new(folder)).then_some(thread.title)
    })
}

#[derive(Deserialize, Default)]
pub(crate) struct RewindCheckpointReq {
    pub(crate) mode: Option<String>,
}

pub(crate) async fn rewind_thread_checkpoint_api(
    State(state): State<Arc<AppState>>,
    Path((thread_id, checkpoint_id)): Path<(String, String)>,
    Json(req): Json<RewindCheckpointReq>,
) -> impl IntoResponse {
    let Ok(Some(cp)) = state.store.get_checkpoint(&checkpoint_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "checkpoint not found" }))).into_response();
    };
    if cp.thread_id != thread_id {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "checkpoint does not belong to this thread" }))).into_response();
    }
    let mode = req.mode.as_deref().unwrap_or("code_and_chat");
    let (rewind_code, rewind_chat) = match mode {
        "code_and_chat" => (true, true),
        "code_only" => (true, false),
        "chat_only" => (false, true),
        _ => return fail(StatusCode::BAD_REQUEST, format!("unknown rewind mode `{mode}`")),
    };
    let Some(_hold) = crate::orchestrator::ThreadHold::take(&state, &thread_id) else {
        return fail(StatusCode::CONFLICT, "Wait for the current reply to finish, or stop it, before you rewind.");
    };
    if let (true, Ok(Some(thread))) = (rewind_code, state.store.get_thread(&thread_id))
        && let Err(e) = crate::away::settle(&state, &thread).await
    {
        return fail(StatusCode::CONFLICT, format!("{e:#}"));
    }

    let mut files_restored = 0usize;
    let mut untracked_removed = 0usize;
    let mut safety_checkpoint_id: Option<String> = None;

    if rewind_code {
        if let Some(title) = busy_neighbour(&state, &thread_id, &cp.workspace_path) {
            return fail(
                StatusCode::CONFLICT,
                format!("\"{title}\" is working in the same folder. Wait for it to finish, or stop it, before you rewind."),
            );
        }
        let ws = std::path::Path::new(&cp.workspace_path);
        let rewind = match crate::checkpoints::Rewind::prepare(ws, &cp.tree_sha).await {
            Ok(rewind) => rewind,
            Err(e) => return fail(StatusCode::BAD_REQUEST, format!("Could not rewind the files: {e:#}")),
        };
        // On record before the first file changes, so the way back exists whatever happens next.
        let safety = nb_core::TurnCheckpoint {
            id: new_id("ckpt"),
            thread_id: cp.thread_id.clone(),
            project_id: cp.project_id.clone(),
            timeline_item_id: None,
            workspace_path: cp.workspace_path.clone(),
            tree_sha: rewind.safety.tree_sha.clone(),
            head_sha: rewind.safety.head_sha.clone(),
            branch: rewind.safety.branch.clone(),
            dirty_files: rewind.safety.dirty_files,
            label: format!("Before rewinding to {}", cp.label),
            created_at: Utc::now(),
        };
        if let Err(e) = state.store.create_checkpoint(&safety) {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not save the current files first, so nothing was changed: {e}"));
        }
        let restored = rewind.apply().await;
        crate::git_diff::invalidate_diff_cache(ws);
        match restored {
            Ok(res) => {
                files_restored = res.files_restored;
                untracked_removed = res.untracked_removed;
                safety_checkpoint_id = Some(safety.id);
            }
            Err(e) => {
                return fail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("The rewind stopped halfway: {e:#}. Your files from before it are saved as \"{}\".", safety.label),
                );
            }
        }
    }

    let mut deleted_items = 0usize;
    let mut restored_prompt: Option<String> = None;
    if rewind_chat {
        match state.store.rewind_thread_timeline(&thread_id, cp.timeline_item_id.as_deref(), cp.created_at) {
            Ok((n, prompt)) => {
                deleted_items = n;
                restored_prompt = prompt;
                crate::goals::rewound(&state, &thread_id, cp.created_at);
                crate::retries::stop(&state, &thread_id);
            }
            Err(e) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e.to_string() }))).into_response();
            }
        }
    }

    state.emit_ws_event(&thread_id, &cp.project_id, json!({ "type": "resync" }));
    Json(json!({
        "ok": true,
        "mode": mode,
        "files_restored": files_restored,
        "untracked_removed": untracked_removed,
        "deleted_items": deleted_items,
        "restored_prompt": restored_prompt,
        "safety_checkpoint_id": safety_checkpoint_id,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
pub(super) struct EnableWorktreeReq {
    pub(super) base_branch: Option<String>,
    /// Where the thread's agent runs: `boat`, or empty for this computer.
    #[serde(default)]
    pub(super) runs_on: String,
}

pub(super) async fn thread_worktree_enable_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    by: ByAgent,
    Json(req): Json<EnableWorktreeReq>,
) -> impl IntoResponse {
    let Some(_hold) = crate::orchestrator::ThreadHold::take(&state, &thread_id) else {
        return fail(StatusCode::CONFLICT, "Wait for the current reply to finish, or stop it, before you change where it works.");
    };
    let Ok(Some(thread)) = state.store.get_thread(&thread_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "thread not found" }))).into_response();
    };
    if thread.worktree_path.is_some() {
        return Json(json!({ "ok": true, "thread": thread })).into_response();
    }
    // It has a place already, and gets a copy there with its next message.
    if Environment::of(&thread).is_elsewhere() {
        return fail(StatusCode::CONFLICT, "Choose another place for this chat above it.");
    }
    let place = if req.runs_on == crate::away::ON_BOAT { Environment::Boat } else { Environment::Worktree };
    if let Err(e) = place.check() {
        return fail(StatusCode::BAD_REQUEST, format!("{e:#}"));
    }
    if by.0 && place == Environment::Boat {
        return fail(StatusCode::FORBIDDEN, "Only a person can move a chat, in their own window.");
    }
    let Ok(Some(project)) = state.store.get_project(&thread.project_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    match crate::thread_worktrees::create_thread_worktree(
        std::path::Path::new(&project.workspace_root),
        &thread.id,
        &thread.title,
        req.base_branch.as_deref(),
    )
    .await
    {
        Ok(created) => {
            if let Err(e) = crate::new_threads::note_whose(&state, &project.id, &created) {
                let root = std::path::Path::new(&project.workspace_root);
                let _ = crate::thread_worktrees::discard_thread_worktree(root, created.worktree_path.as_ref(), &created.branch).await;
                return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("There is no copy: {e:#}"));
            }
            let store = &state.store;
            // First, so that it never has its copy without the place it is for.
            let saved = place.save(&state, &thread.id).and_then(|_| {
                store.set_thread_worktree(&thread.id, Some(&created.worktree_path), Some(&created.branch), Some(&created.base_branch))
            });
            let updated = match saved {
                Ok(updated) => updated.unwrap_or(thread),
                Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
            };
            crate::copy_setup::prepare(&state, &updated).await;
            state.emit_ws_event(&thread_id, &project.id, json!({ "type": "resync" }));
            Json(json!({ "ok": true, "thread": updated })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn thread_worktree_status_api(State(state): State<Arc<AppState>>, Path(thread_id): Path<String>) -> impl IntoResponse {
    let Ok(Some(thread)) = state.store.get_thread(&thread_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "thread not found" }))).into_response();
    };
    let Some(ref wt_path) = thread.worktree_path else {
        return Json(json!({ "ok": true, "status": Value::Null })).into_response();
    };
    let Ok(Some(project)) = state.store.get_project(&thread.project_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let status = crate::thread_worktrees::inspect_thread_worktree(
        std::path::Path::new(&project.workspace_root),
        std::path::Path::new(wt_path),
        thread.branch.as_deref().unwrap_or(""),
        thread.worktree_base_branch.as_deref().unwrap_or("HEAD"),
    )
    .await;
    match status {
        Ok(status) => Json(json!({ "ok": true, "status": status })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize, Default)]
pub(super) struct ThreadWorktreeMergeReq {
    #[serde(default)]
    pub(super) squash: bool,
    pub(super) commit_message: Option<String>,
    #[serde(default = "default_true_flag")]
    pub(super) cleanup: bool,
    #[serde(default)]
    pub(super) anyway: bool,
}

pub(super) fn default_true_flag() -> bool {
    true
}

pub(super) async fn thread_worktree_merge_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    ByAgent(by_agent): ByAgent,
    Json(req): Json<ThreadWorktreeMergeReq>,
) -> impl IntoResponse {
    let Some(_hold) = crate::orchestrator::ThreadHold::take(&state, &thread_id) else {
        return fail(StatusCode::CONFLICT, "Wait for the current reply to finish, or stop it, before you merge its worktree.");
    };
    let Ok(Some(thread)) = state.store.get_thread(&thread_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "thread not found" }))).into_response();
    };
    if req.cleanup {
        if let Err((status, why)) = crate::environments::may_go(&state, &thread, req.anyway && !by_agent).await {
            return fail(status, why);
        }
        crate::environments::close_terminals(&thread).await;
    }
    if let Err(e) = crate::away::settle(&state, &thread).await {
        return fail(StatusCode::CONFLICT, format!("{e:#}"));
    }
    let (Some(wt_path), Some(branch)) = (thread.worktree_path.as_deref(), thread.branch.as_deref()) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "Thread does not have an isolated worktree" })))
            .into_response();
    };
    let Ok(Some(project)) = state.store.get_project(&thread.project_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let base = thread.worktree_base_branch.as_deref().unwrap_or("HEAD");
    let tidy_up = crate::copy_setup::tidy_up(&state, &project, Some(&thread.id), wt_path);
    let merge = crate::thread_worktrees::merge_thread_worktree(
        std::path::Path::new(&project.workspace_root),
        std::path::Path::new(wt_path),
        branch,
        base,
        req.squash,
        req.commit_message.as_deref(),
        req.cleanup.then_some(tidy_up),
    );
    let leaving = Leaving::of(&thread);
    // A hook can be one of the files that came from outside, and Git would start it with the merge.
    let from_outside = state.store.is_outside_copy(wt_path).unwrap_or(true);
    match if from_outside { nb_core::git::without_hooks(merge).await } else { merge.await } {
        Ok(res) => {
            if res.ok && res.cleaned_up {
                leaving.go(&state).await;
                let _ = state.store.set_thread_worktree(&thread.id, None, None, None);
            }
            let by = nb_core::SwarmCaller { thread_id: Some(thread.id.clone()), lane_id: None };
            state.record_merge(&project.id, &by, &thread.title, &res, false);
            state.emit_ws_event(&thread.id, &project.id, json!({ "type": "resync" }));
            Json(res).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn thread_worktree_discard_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    ByAgent(by_agent): ByAgent,
    Query(yes): Query<Anyway>,
) -> impl IntoResponse {
    let Some(_hold) = crate::orchestrator::ThreadHold::take(&state, &thread_id) else {
        return fail(StatusCode::CONFLICT, "Wait for the current reply to finish, or stop it, before you delete its worktree.");
    };
    let Ok(Some(thread)) = state.store.get_thread(&thread_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "thread not found" }))).into_response();
    };
    if let Err((status, why)) = crate::environments::may_go(&state, &thread, yes.anyway && !by_agent).await {
        return fail(status, why);
    }
    let Ok(Some(project)) = state.store.get_project(&thread.project_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    if let Err((status, error)) = discard_worktree(&state, &project, &thread).await {
        return (status, Json(json!({ "error": error }))).into_response();
    }
    let updated = state.store.get_thread(&thread.id).ok().flatten();
    state.emit_ws_event(&thread.id, &project.id, json!({ "type": "resync" }));
    Json(json!({ "ok": true, "thread": updated })).into_response()
}

/// Deletes the worktree of a thread that nothing runs in, and keeps what is needed to bring it back.
pub(crate) async fn discard_worktree(
    state: &Arc<AppState>,
    project: &Project,
    thread: &nb_core::Thread,
) -> Result<(), (StatusCode, String)> {
    crate::environments::close_terminals(thread).await;
    let arrived = crate::away::arrived(state, &thread.id).await.map_err(|e| (StatusCode::CONFLICT, format!("{e:#}")))?;
    let leaving = Leaving::of(thread);
    if let Some(copy) = thread.worktree_path.as_deref() {
        let Some(branch) = thread.branch.as_deref() else {
            return Err((
                StatusCode::CONFLICT,
                format!("Its files stay in {copy}, because they are on no branch that could bring them back."),
            ));
        };
        let (root, wt_path) = (std::path::Path::new(&project.workspace_root), std::path::Path::new(copy));
        crate::project_actions::end_in(wt_path).await;
        crate::thread_worktrees::keep_thread_worktree(root, wt_path, branch)
            .await
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("Nothing was discarded, because a copy to undo it could not be kept: {e:#}")))?;
        crate::copy_setup::tidy_up(state, project, Some(&thread.id), copy).await;
        crate::thread_worktrees::discard_thread_worktree(root, wt_path, branch)
            .await
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    }
    // Leaving another computer waits for the same.
    drop(arrived);
    leaving.go(state).await;
    state.store.set_thread_worktree(&thread.id, None, None, None).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct RestoreWorktreeReq {
    pub(super) worktree_path: String,
    pub(super) branch: String,
    pub(super) base_branch: String,
}

pub(super) async fn thread_worktree_restore_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Json(req): Json<RestoreWorktreeReq>,
) -> impl IntoResponse {
    let Some(_hold) = crate::orchestrator::ThreadHold::take(&state, &thread_id) else {
        return fail(StatusCode::CONFLICT, "Wait for the current reply to finish, or stop it, before you bring its worktree back.");
    };
    let Ok(Some(thread)) = state.store.get_thread(&thread_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "thread not found" }))).into_response();
    };
    let Ok(Some(project)) = state.store.get_project(&thread.project_id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    if thread.worktree_path.as_ref().is_some_and(|path| *path != req.worktree_path) {
        return (StatusCode::CONFLICT, Json(json!({ "error": "This thread has a new worktree already." }))).into_response();
    }
    let (root, wt_path) = (std::path::Path::new(&project.workspace_root), std::path::Path::new(&req.worktree_path));
    let restored = async {
        if thread.worktree_path.is_none() {
            crate::environments::forget_last(&state, &thread).await?;
        }
        crate::thread_worktrees::restore_thread_worktree(root, wt_path, &req.branch).await?;
        let copy = (Some(&*req.worktree_path), Some(&*req.branch), Some(&*req.base_branch));
        state.store.set_thread_worktree(&thread.id, copy.0, copy.1, copy.2)?.context("this chat is gone")
    };
    match restored.await {
        Ok(thread) => {
            crate::copy_setup::prepare(&state, &thread).await;
            state.emit_ws_event(&thread.id, &project.id, json!({ "type": "resync" }));
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize, Default)]
pub(super) struct GlobalSearchQuery {
    pub(super) q: Option<String>,
    pub(super) project_id: Option<String>,
    pub(super) role: Option<String>,
    pub(super) limit: Option<usize>,
}

pub(super) async fn global_search_api(State(state): State<Arc<AppState>>, Query(q): Query<GlobalSearchQuery>) -> impl IntoResponse {
    let query = q.q.as_deref().unwrap_or("").trim();
    if query.is_empty() {
        return Json(json!({ "ok": true, "hits": [] })).into_response();
    }
    let (store, query) = (state.store.clone(), query.to_string());
    let found = tokio::task::spawn_blocking(move || {
        store.search_messages(&query, q.project_id.as_deref(), q.role.as_deref(), q.limit.unwrap_or(40))
    });
    match found.await.map_err(anyhow::Error::from).flatten() {
        Ok(hits) => Json(json!({ "ok": true, "hits": hits, "indexing": state.store.is_indexing() })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string(), "hits": [] }))).into_response(),
    }
}

pub(crate) fn resolve_git_target_root(state: &AppState, project: &Project, thread_id: Option<&str>) -> PathBuf {
    if let Some(tid) = thread_id.filter(|s| !s.trim().is_empty())
        && let Ok(Some(t)) = state.store.get_thread(tid)
        && let Some(ref wt) = t.worktree_path
    {
        let p = PathBuf::from(wt);
        if nb_core::inside::exists(&p) {
            return p;
        }
    }
    PathBuf::from(&project.workspace_root)
}

#[derive(Deserialize, Default)]
pub(super) struct GitPrDraftReq {
    pub(super) base: Option<String>,
    #[serde(default)]
    pub(super) include_critic: bool,
    pub(super) thread_id: Option<String>,
}

pub(super) async fn project_git_pr_draft_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<GitPrDraftReq>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let root = resolve_git_target_root(&state, &project, req.thread_id.as_deref());
    let changes = match crate::git_diff::pull_request_changes(&root, req.base.as_deref()).await {
        Ok(changes) => changes,
        Err(e) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": format!("{e:#}") }))).into_response();
        }
    };
    let combined_patch = changes.patch;
    let (base, branch) = (changes.base, changes.branch);

    let (title, body, model) = if let Some((t, b)) = crate::fleet_harness::draft_pr_with_local_llm(&combined_patch, &branch, &base).await {
        (t, b, Some("local-fast"))
    } else {
        let title = changes.commits.last().cloned().unwrap_or_default();
        let body = changes.commits.iter().map(|subject| format!("- {subject}")).collect::<Vec<_>>().join("\n");
        (title, body, None)
    };

    let critic = if req.include_critic { crate::fleet_harness::run_fleet_critic_4100(&combined_patch, &title).await } else { None };

    Json(json!({
        "ok": true,
        "title": title,
        "body": body,
        "base_branch": base,
        "branch": branch,
        "model": model,
        "critic": critic,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(super) struct GitCreatePrReq {
    pub(super) title: String,
    #[serde(default)]
    pub(super) body: String,
    pub(super) base: Option<String>,
    #[serde(default)]
    pub(super) draft: bool,
    pub(super) thread_id: Option<String>,
}

pub(super) async fn project_git_pr_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<GitCreatePrReq>,
) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let root = resolve_git_target_root(&state, &project, req.thread_id.as_deref());
    let refused = |e: String| (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e, "output": e }))).into_response();
    let mut review_note = None;
    if !req.draft {
        let review = crate::code_review::CreateReviewReq {
            target: Some("branch".into()),
            thread_id: req.thread_id.clone(),
            base: req.base.clone(),
            ..Default::default()
        };
        let head = crate::code_review::head_of(&root).await;
        let limit = crate::code_review::REVIEW_BEFORE_PR_TIMEOUT;
        match crate::code_review::review_first(&state, &id, review, &head, limit).await {
            Ok(note) => review_note = note,
            Err(problems) => return refused(problems),
        }
    }
    let pushed = match crate::git_diff::push_for_pull_request(&root, &req.title, &req.body, req.base.as_deref(), req.draft).await {
        Ok(pushed) => pushed,
        Err(e) => return refused(e.to_string()),
    };
    let (branch, base_branch) = (pushed.branch.clone(), pushed.base.clone());
    let made = crate::pull_requests::create(&state, &root, req.thread_id.as_deref(), pushed).await;
    let result = match made {
        Ok(result) => crate::git_diff::GitPrResult { review_note, ..result },
        Err(problem) => crate::git_diff::GitPrResult {
            ok: false,
            url: crate::git_diff::pull_request_page(&root, &base_branch, &branch).await,
            branch,
            base_branch,
            output: format!("Your branch was pushed. {}", problem.text),
            review_note,
        },
    };
    Json(result).into_response()
}

#[derive(Deserialize, Default)]
pub(super) struct DevServersQuery {
    pub(super) worktree: Option<String>,
}

pub(super) async fn project_dev_servers_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<DevServersQuery>,
) -> impl IntoResponse {
    let proj_root = state.store.get_project(&id).ok().flatten().map(|p| PathBuf::from(p.workspace_root));
    let wt = q.worktree.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from);
    match crate::dev_servers::scan_local_dev_servers(proj_root.as_deref(), wt.as_deref()).await {
        Ok(servers) => Json(json!({ "ok": true, "servers": servers })).into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn project_stop_dev_server_api(
    State(state): State<Arc<AppState>>,
    Path((id, pid)): Path<(String, u32)>,
) -> impl IntoResponse {
    match crate::dev_servers::stop_local_dev_server(&state.store, &id, pid).await {
        Ok(()) => Json(json!({ "ok": true, "pid": pid })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}
