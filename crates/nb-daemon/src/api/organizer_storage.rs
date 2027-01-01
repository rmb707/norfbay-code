#[allow(unused_imports)]
use super::*;

pub(super) async fn organizer_scan_api(State(state): State<Arc<AppState>>, Query(q): Query<RefreshQuery>) -> impl IntoResponse {
    match scan_organizer_cached(state.store.clone(), q.refresh.unwrap_or(false)).await {
        Ok(report) => Json(report).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct ConsolidateReq {
    pub(super) primary_project_id: Option<String>,
    pub(super) duplicate_project_ids: Option<Vec<String>>,
    pub(super) clean_title: Option<String>,
    pub(super) all: Option<bool>,
}

pub(super) async fn organizer_consolidate_api(State(state): State<Arc<AppState>>, Json(req): Json<ConsolidateReq>) -> impl IntoResponse {
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<nb_core::ConsolidateResult>> {
        let store = &state.store;
        // A reply that finishes after its project is gone could not be saved.
        let stop_if_working = |ids: &[String]| -> anyhow::Result<()> {
            for thread_id in state.active_run_thread_ids() {
                if let Some(thread) = store.get_thread(&thread_id)?
                    && ids.contains(&thread.project_id)
                {
                    anyhow::bail!("An agent is working in \"{}\". Wait for it to finish or stop it, then merge.", thread.title);
                }
            }
            Ok(())
        };
        if req.all.unwrap_or(false) {
            let report = scan_organizer(store)?;
            let mut results = Vec::new();
            for cluster in report.duplicate_clusters.into_iter().filter(|c| c.same_repository) {
                let primary = cluster.recommended_primary_id;
                let dups: Vec<String> = cluster.members.into_iter().map(|m| m.project_id).filter(|id| id != &primary).collect();
                if !dups.is_empty() {
                    stop_if_working(&dups)?;
                    let r = store.consolidate_projects(&primary, &dups, Some(&cluster.suggested_title))?;
                    results.push(r);
                }
            }
            return Ok(results);
        }
        let primary = req.primary_project_id.ok_or_else(|| anyhow::anyhow!("primary_project_id required unless all=true"))?;
        let dups = req.duplicate_project_ids.unwrap_or_default();
        stop_if_working(&dups)?;
        let r = store.consolidate_projects(&primary, &dups, req.clean_title.as_deref())?;
        Ok(vec![r])
    })
    .await;

    match res {
        Ok(Ok(results)) => {
            invalidate_organizer_cache();
            Json(json!({ "results": results })).into_response()
        }
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct PromoteCheckoutReq {
    pub(super) project_id: String,
    pub(super) workspace_root: String,
}

pub(super) async fn organizer_promote_api(State(state): State<Arc<AppState>>, Json(req): Json<PromoteCheckoutReq>) -> impl IntoResponse {
    if !std::path::Path::new(&req.workspace_root).is_dir() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("There is no folder at {} on this computer.", req.workspace_root) })),
        )
            .into_response();
    }
    match state.store.promote_project_root(&req.project_id, &req.workspace_root) {
        Ok(project) => {
            invalidate_organizer_cache();
            Json(json!({ "project": project })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) async fn organizer_cluster_scan_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match scan_cluster_mirrors(&state.store).await {
        Ok(res) => {
            invalidate_organizer_cache();
            Json(res).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct ArchiveProjectReq {
    pub(super) archived: bool,
}

pub(super) async fn archive_project_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<ArchiveProjectReq>,
) -> impl IntoResponse {
    match state.store.set_project_archived(&id, req.archived) {
        Ok(()) => {
            for thread in state.store.list_threads(&id, true).unwrap_or_default().iter().filter(|_| req.archived) {
                crate::going_on::stop(&state, &thread.id, PUT_AWAY);
            }
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub(super) fn copies_in_project(state: &AppState, project_id: &str) -> Vec<SubagentLane> {
    let all = state.store.lanes_with_a_copy(None).unwrap_or_default();
    all.into_iter().filter(|lane| lane.project_id == project_id).collect()
}

/// What deleting a thread or project would take away, and where copies of it stay.
pub(super) async fn contents_api(
    state: Arc<AppState>,
    copies: Vec<SubagentLane>,
    read: impl FnOnce(&nb_core::Store) -> anyhow::Result<nb_core::deletion::Contents> + Send + 'static,
) -> Response {
    let changed = |lane: &SubagentLane| lane.receipt.as_ref().map_or(0, |receipt| receipt.changed_files.len());
    let answer = tokio::task::spawn_blocking(move || {
        anyhow::Ok(json!({
            "contents": read(&state.store)?,
            // What agents changed in copies of their own, and nobody added to the project yet.
            "not_added": copies.iter().map(changed).sum::<usize>(),
            "backups": state.store.backups().len(),
            "kept_for_training": state.training.status().shard_count > 0,
        }))
    });
    match answer.await.map_err(anyhow::Error::from).flatten() {
        Ok(answer) => Json(answer).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("{e:#}") }))).into_response(),
    }
}

pub(super) async fn thread_contents_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let copies = state.store.lanes_with_a_copy(Some(&id)).unwrap_or_default();
    contents_api(state, copies, move |store| store.thread_contents(&id)).await
}

pub(super) async fn project_contents_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let copies = copies_in_project(&state, &id);
    contents_api(state, copies, move |store| store.project_contents(&id)).await
}

/// Runs a deletion, which may take a while: it looks through all messages for files that are still in use.
pub(super) async fn delete_for_good(
    state: Arc<AppState>,
    delete: impl FnOnce(&nb_core::Store) -> anyhow::Result<bool> + Send + 'static,
) -> anyhow::Result<bool> {
    tokio::task::spawn_blocking(move || delete(&state.store)).await?
}

/// What a chat says whose work was going to go on by itself.
pub(super) const PUT_AWAY: &str = "This chat was put away, so its work no longer waits. Send a message to go on.";

/// A yes to losing what only a container has, which `environments::may_go` asks a person for.
#[derive(Deserialize)]
pub(super) struct Anyway {
    #[serde(default)]
    pub(super) anyway: bool,
}

/// Deletes a thread for good. A worktree it has stays on disk, because it may hold work that was never committed.
pub(super) async fn delete_thread_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    ByAgent(by_agent): ByAgent,
    Query(yes): Query<Anyway>,
) -> impl IntoResponse {
    let refused = |why: &str| (StatusCode::CONFLICT, Json(json!({ "error": why }))).into_response();
    let thread = match state.store.get_thread(&id) {
        Ok(Some(thread)) => thread,
        Ok(None) => return (StatusCode::NOT_FOUND, Json(json!({ "error": "thread not found" }))).into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    };
    if state.store.is_loop_thread(&id).unwrap_or(true) {
        return refused("Stop and delete the Loop first. You can then delete its archived conversation.");
    }
    if by_agent && thread.kind == ThreadKind::Master {
        return fail(StatusCode::FORBIDDEN, "Only a person can delete a project's Master.");
    }
    let lanes = state.store.list_lanes_by_parent_thread(&thread.project_id, &id).unwrap_or_default();
    if state.get_active_run(&id).is_some() || lanes.iter().any(is_live) {
        return refused("This thread is still working. Stop it first.");
    }
    if let Err((status, why)) = crate::environments::may_go(&state, &thread, yes.anyway && !by_agent).await {
        return fail(status, why);
    }
    crate::going_on::stop(&state, &id, PUT_AWAY);
    // Its copy of the project stays, and should have everything.
    if let Err(e) = crate::environments::before_delete(&state, &thread).await {
        return refused(&format!("{e:#}"));
    }
    nb_providers::end_background_work(&id).await;
    crate::environments::Leaving::of(&thread).go(&state).await;
    crate::project_actions::end_of_thread(&state, &id).await;
    crate::helper_copy::throw_all_away(&state, state.store.lanes_with_a_copy(Some(&id)).unwrap_or_default()).await;
    match delete_for_good(state, move |store| store.delete_thread(&id)).await {
        Ok(_) => Json(json!({ "ok": true, "kept_worktree": crate::no_project::remove_folder(&thread) })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("{e:#}") }))).into_response(),
    }
}

/// Where the project's folder is, whether it can be deleted along with the project, and what would be lost with it.
pub(super) async fn project_folder_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let project = match state.store.get_project(&id) {
        Ok(Some(project)) => project,
        Ok(None) => return fail(StatusCode::NOT_FOUND, "project not found"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    match crate::project_folder::look(&state, &project).await {
        Ok(on_disk) => Json(on_disk).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
pub(super) struct DeleteProjectQuery {
    /// Also move its folder to the Trash.
    #[serde(default)]
    pub(super) from_disk: bool,
    #[serde(default)]
    pub(super) anyway: bool,
}

pub(super) async fn delete_project_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    ByAgent(by_agent): ByAgent,
    Query(q): Query<DeleteProjectQuery>,
) -> Response {
    match delete_project(&state, &id, q.from_disk, q.anyway && !by_agent).await {
        Ok(left) => Json(json!({ "ok": true, "left": left })).into_response(),
        Err((status, why)) => fail(status, why),
    }
}

/// Deletes a project's threads and settings for good. Its folder stays as it is, unless the person wants it gone too.
/// Returns the worktrees that did not go with it.
pub(super) async fn delete_project(
    state: &Arc<AppState>,
    id: &str,
    from_disk: bool,
    anyway: bool,
) -> Result<Vec<std::path::PathBuf>, (StatusCode, String)> {
    let broken = |e: anyhow::Error| (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
    let stays = |why: String| (StatusCode::CONFLICT, why);
    let still_working = || stays("A thread in this project is still working. Stop it first.".into());
    let unknown = || (StatusCode::NOT_FOUND, "project not found".to_string());
    let threads = || state.store.list_threads(id, true).map_err(broken);
    let nothing_runs = || {
        let lanes = state.store.list_lanes(id).map_err(broken)?;
        let runs = threads()?.iter().any(|thread| state.get_active_run(&thread.id).is_some()) || lanes.iter().any(is_live);
        if runs { Err(still_working()) } else { Ok(()) }
    };
    let project = state.store.get_project(id).map_err(broken)?.ok_or_else(unknown)?;
    nothing_runs()?;
    if from_disk {
        crate::project_folder::may_go(state, &project).await.map_err(stays)?;
    }
    for thread in threads()? {
        let of_thread = |(status, why)| (status, format!("{}: {why}", thread.title));
        crate::environments::may_go(state, &thread, anyway).await.map_err(of_thread)?;
    }
    for thread in threads()? {
        crate::going_on::stop(state, &thread.id, PUT_AWAY);
        crate::environments::before_delete(state, &thread).await.map_err(|e| stays(format!("{}: {e:#}", thread.title)))?;
    }
    // Fetching changes from another computer can take minutes. From here on a message waits, and goes out if the project stays.
    let threads = threads()?;
    let holds = threads.iter().map(|thread| crate::orchestrator::ThreadHold::take(state, &thread.id));
    let _holds = holds.collect::<Option<Vec<_>>>().ok_or_else(still_working)?;
    // What the agents left running, such as a dev server.
    futures::future::join_all(threads.iter().map(|thread| nb_providers::end_background_work(&thread.id))).await;
    crate::project_actions::end_of_project(id).await;
    nothing_runs()?;
    let folder = match from_disk {
        true => Some(crate::project_folder::may_go(state, &project).await.map_err(stays)?),
        false => None,
    };
    for thread in &threads {
        crate::environments::Leaving::of(thread).go(state).await;
    }
    crate::helper_copy::throw_all_away(state, copies_in_project(state, id)).await;
    let mut left = Vec::new();
    if let Some(folder) = &folder {
        for shell in crate::pty::list_shells(id).await {
            crate::pty::close_shell(id, &shell.id);
        }
        // Before the project itself: when its folder cannot go, nobody loses the threads.
        let moved = crate::project_folder::move_to_trash(state, &project, folder).await;
        left = moved.map_err(|e| broken(e.context("The folder could not go to the Trash, so the project is still here")))?;
    }
    invalidate_organizer_cache();
    let of = id.to_string();
    let deleted = delete_for_good(state.clone(), move |store| store.delete_project(&of)).await.map_err(|e| match folder {
        Some(_) => broken(e.context("The folder is in the Trash, but the project is still in NB Code. Remove it once more")),
        None => broken(e),
    })?;
    if !deleted {
        return Err(unknown());
    }
    crate::project_keys::forget(id).await;
    Ok(left)
}

pub(crate) fn is_live(lane: &nb_core::SubagentLane) -> bool {
    matches!(lane.status.as_str(), "running" | "queued")
}

pub(super) async fn storage_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let file = state.store.file();
    let size = |path: &std::path::Path| std::fs::metadata(path).ok().map(|file| file.len());
    // The newest chats are in the write-ahead log, on a new installation all of them.
    let bytes = file.as_ref().and_then(|file| Some(size(file)? + size(&file.with_extension("sqlite-wal")).unwrap_or(0)));
    Json(json!({
        "file": file,
        "bytes": bytes,
        "chats": state.store.chats(),
        "working": working_count(&state),
        "backups": state.store.backups(),
        "backup_problem": state.store.backup_problem(),
        "recovery": state.store.recovery(),
        "unread_settings": nb_core::settings::unread_settings(),
    }))
}

pub(super) async fn storage_backup_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let store = state.store.clone();
    match tokio::task::spawn_blocking(move || store.back_up()).await {
        Ok(Ok(backup)) => Json(json!({ "backup": backup })).into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("{e:#}") }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

/// Turns and subagents that run right now.
pub(super) fn working_count(state: &AppState) -> usize {
    state.active_run_count() + state.running_lanes.read().expect("running_lanes lock").len()
}

#[derive(Deserialize)]
pub(super) struct RestoreReq {
    /// The file name of the backup.
    pub(super) backup: String,
    #[serde(default)]
    pub(super) stop_work: bool,
}

pub(super) async fn storage_restore_api(State(state): State<Arc<AppState>>, Json(req): Json<RestoreReq>) -> Response {
    // On its own, so it comes to an end when a phone goes to sleep meanwhile.
    match tokio::spawn(restore_backup(state, req)).await {
        Ok(Ok(Some(kept))) => Json(json!({ "kept": kept })).into_response(),
        Ok(Ok(None)) => {
            let why = "NB Code is still working on a thread. Stop it first.";
            (StatusCode::CONFLICT, Json(json!({ "error": why }))).into_response()
        }
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("{e:#}") }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

/// `None` when something is still working.
pub(super) async fn restore_backup(state: Arc<AppState>, req: RestoreReq) -> anyhow::Result<Option<nb_core::backup::Backup>> {
    static RESTORING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let Ok(_restoring) = RESTORING.try_lock() else {
        anyhow::bail!("A backup is already being restored.");
    };
    if !req.stop_work && working_count(&state) > 0 {
        return Ok(None);
    }
    let store = state.store.clone();
    // Before anything is stopped: a backup that can't be used costs nobody their turn.
    let ready = tokio::task::spawn_blocking(move || store.ready_backup(&req.backup)).await??;
    if req.stop_work {
        stop_all_work(&state).await;
    }
    // What agents left running belongs to the chats that go away.
    nb_providers::end_all_background_work().await;
    tokio::task::spawn_blocking(move || {
        let Some(kept) = state.restore_chats(ready)? else {
            return Ok(None);
        };
        // What a start does with the chats it finds.
        recover_interrupted_turns(&state);
        invalidate_organizer_cache();
        if let Some(Ok(mut packs)) = PACK_CACHE.get().map(RwLock::write) {
            packs.clear();
        }
        let _ = state.events_tx.send(Arc::new(json!({ "event": { "type": "chats_restored" } })));
        std::thread::spawn(move || {
            if let Err(e) = state.store.finish_update() {
                tracing::error!("could not finish updating the restored chats: {e:#}");
            }
        });
        Ok(Some(kept))
    })
    .await?
}

/// Stops every turn and subagent, and waits until they have let go of the chats.
pub(super) async fn stop_all_work(state: &Arc<AppState>) {
    let mut ending = Vec::new();
    // Again and again: a reply that is just being saved can't be stopped, and a queued message may follow it.
    for _ in 0..200 {
        ending.extend(state.active_run_aborts.read().expect("active_run_aborts lock").values().cloned());
        for thread_id in state.active_run_thread_ids() {
            stop_thread(state, &thread_id, StoppedBy::Person).await;
        }
        let lanes: Vec<_> =
            state.running_lanes.read().expect("running_lanes lock").iter().map(|(id, lane)| (id.clone(), lane.task.clone())).collect();
        for (lane_id, task) in lanes {
            let _ = cancel_subagent_lane_cascade(state, &lane_id);
            ending.push(task);
        }
        ending.retain(|task| !task.is_finished());
        if ending.is_empty() && working_count(state) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
