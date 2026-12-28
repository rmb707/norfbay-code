#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// STALE-WHILE-REVALIDATE PERFORMANCE CACHES (Eliminates 1s-7s UI pauses!)
// ---------------------------------------------------------------------------

pub(super) static CLUSTER_CACHE: OnceLock<RwLock<Option<(Instant, ClusterAndSubStatus)>>> = OnceLock::new();
pub(super) static CLUSTER_REFRESHING: AtomicBool = AtomicBool::new(false);

/// The agents and accounts have said for the first time since the start what is left.
pub(super) static LIMITS_KNOWN: AtomicBool = AtomicBool::new(false);

pub(super) static BALANCE_CACHE: OnceLock<RwLock<Option<(Instant, Vec<ProviderBalance>)>>> = OnceLock::new();
pub(super) static BALANCE_REFRESHING: AtomicBool = AtomicBool::new(false);

pub(super) static TAILSCALE_CACHE: OnceLock<RwLock<Option<(Instant, TailscaleStatus)>>> = OnceLock::new();
pub(super) static TAILSCALE_REFRESHING: AtomicBool = AtomicBool::new(false);

pub(super) static ORGANIZER_CACHE: OnceLock<RwLock<Option<(Instant, OrganizerReport)>>> = OnceLock::new();
pub(super) static ORGANIZER_REFRESHING: AtomicBool = AtomicBool::new(false);

pub(super) type CachedPackEntry = (Instant, nb_context::ProjectRadar, nb_context::CompiledContextPack);
pub(super) static PACK_CACHE: OnceLock<RwLock<std::collections::HashMap<String, CachedPackEntry>>> = OnceLock::new();
pub(super) static PACK_REFRESHING: OnceLock<RwLock<std::collections::HashSet<String>>> = OnceLock::new();

pub(super) static SKILLS_CACHE: OnceLock<RwLock<std::collections::HashMap<String, (Instant, Value)>>> = OnceLock::new();
pub(super) static SKILLS_REFRESHING: OnceLock<RwLock<std::collections::HashSet<String>>> = OnceLock::new();

/// The next question for the skills looks into the folders again.
pub fn forget_skills() {
    if let Some(Ok(mut cache)) = SKILLS_CACHE.get().map(RwLock::write) {
        cache.clear();
    }
}

pub(super) async fn fleet_skills_catalog_cached(cwd: Option<&str>, q: Option<&str>) -> Value {
    // Only cache unfiltered catalog lookups (by cwd); filtered live searches filter the cached catalog in <0.1ms!
    let cwd_key = cwd.unwrap_or("").trim().to_string();
    let cache = SKILLS_CACHE.get_or_init(|| RwLock::new(std::collections::HashMap::new()));
    let existing = cache.read().ok().and_then(|g| g.get(&cwd_key).cloned());
    let base_catalog = if let Some((ts, val)) = existing {
        if ts.elapsed() > Duration::from_secs(30) {
            let inflight = SKILLS_REFRESHING.get_or_init(|| RwLock::new(std::collections::HashSet::new()));
            let should_spawn = inflight.write().map(|mut s| s.insert(cwd_key.clone())).unwrap_or(false);
            if should_spawn {
                let ck = cwd_key.clone();
                tokio::spawn(async move {
                    let fresh = crate::fleet_harness::fleet_skills_catalog((!ck.is_empty()).then_some(ck.as_str()), None).await;
                    if let Ok(mut w) = SKILLS_CACHE.get_or_init(|| RwLock::new(std::collections::HashMap::new())).write() {
                        w.insert(ck.clone(), (Instant::now(), fresh));
                    }
                    if let Ok(mut s) = SKILLS_REFRESHING.get_or_init(|| RwLock::new(std::collections::HashSet::new())).write() {
                        s.remove(&ck);
                    }
                });
            }
        }
        val
    } else {
        let fresh = crate::fleet_harness::fleet_skills_catalog((!cwd_key.is_empty()).then_some(cwd_key.as_str()), None).await;
        if let Ok(mut w) = cache.write() {
            w.insert(cwd_key, (Instant::now(), fresh.clone()));
        }
        fresh
    };

    let Some(query) = q.map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()) else {
        return base_catalog;
    };
    let mut filtered = base_catalog;
    for key in ["commands", "skills"] {
        if let Some(arr) = filtered.get_mut(key).and_then(|v| v.as_array_mut()) {
            arr.retain(|item| {
                let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                let desc = item.get("description").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                name.contains(&query) || desc.contains(&query)
            });
        }
    }
    filtered
}

/// Non-blocking stale-while-revalidate cache for project radar & context pack (30s TTL).
/// NEVER blocks chat switching — even on a brand-new cold repo, returns instant stub in <0.1ms
/// while scanning git/Repowise/Obsidian asynchronously in the background!
pub(super) async fn build_master_pack_cached(
    state: &Arc<AppState>,
    project: &Project,
) -> anyhow::Result<(nb_context::ProjectRadar, nb_context::CompiledContextPack)> {
    let cache = PACK_CACHE.get_or_init(|| RwLock::new(std::collections::HashMap::new()));
    let existing = cache.read().ok().and_then(|g| g.get(&project.id).cloned());
    let spawn_bg = |st: Arc<AppState>, proj: Project| {
        let inflight = PACK_REFRESHING.get_or_init(|| RwLock::new(std::collections::HashSet::new()));
        let should_spawn = inflight.write().map(|mut s| s.insert(proj.id.clone())).unwrap_or(false);
        if should_spawn {
            tokio::spawn(async move {
                let _git_permit = crate::governor::acquire_git_op().await;
                if let Ok((r, p)) = build_master_pack(&st, &proj).await
                    && let Ok(mut w) = PACK_CACHE.get_or_init(|| RwLock::new(std::collections::HashMap::new())).write()
                {
                    w.insert(proj.id.clone(), (Instant::now(), r, p));
                }
                if let Ok(mut s) = PACK_REFRESHING.get_or_init(|| RwLock::new(std::collections::HashSet::new())).write() {
                    s.remove(&proj.id);
                }
            });
        }
    };
    if let Some((ts, radar, pack)) = existing {
        if ts.elapsed() > Duration::from_secs(30) {
            spawn_bg(state.clone(), project.clone());
        }
        return Ok((radar, pack));
    }
    spawn_bg(state.clone(), project.clone());
    let fast_radar = nb_context::ProjectRadar {
        project_id: project.id.clone(),
        workspace_root: project.workspace_root.clone(),
        scanned_at: Utc::now().to_rfc3339(),
        git: nb_context::GitRadar {
            is_git_repo: PathBuf::from(&project.workspace_root).join(".git").exists(),
            branch: String::new(),
            head_sha: String::new(),
            dirty_count: 0,
            untracked_count: 0,
            dirty_sample: Vec::new(),
            ahead: 0,
            behind: 0,
            has_network_remote: false,
            worktrees: Vec::new(),
            lines_added: 0,
            lines_deleted: 0,
            changed_files: 0,
        },
        repowise: nb_context::RepowiseSnapshot {
            binary_available: false,
            indexed: false,
            index_age_secs: None,
            health_summary: String::new(),
            doc_drift_summary: String::new(),
            events_summary: String::new(),
        },
        obsidian_card: None,
        detected_findings: Vec::new(),
    };
    let fast_pack = nb_context::CompiledContextPack {
        static_prefix: String::new(),
        prefix_hash: String::new(),
        dynamic_tail: String::new(),
        estimated_prefix_tokens: 0,
        estimated_dynamic_tokens: 0,
        should_rollover_epoch: false,
        epoch_number: 1,
    };
    Ok((fast_radar, fast_pack))
}

pub(crate) async fn fetch_live_status_cached(state: &AppState) -> ClusterAndSubStatus {
    let providers = state.providers.read().expect("providers lock").clone();
    let lock = CLUSTER_CACHE.get_or_init(|| RwLock::new(None));
    let cached = lock.read().ok().and_then(|g| g.clone());
    if let Some((ts, val)) = cached {
        if ts.elapsed() > Duration::from_secs(20) && !CLUSTER_REFRESHING.swap(true, Ordering::SeqCst) {
            tokio::spawn(async move {
                let fresh = fetch_live_status(&providers).await;
                if let Ok(mut w) = CLUSTER_CACHE.get_or_init(|| RwLock::new(None)).write() {
                    *w = Some((Instant::now(), fresh));
                }
                CLUSTER_REFRESHING.store(false, Ordering::SeqCst);
            });
        }
        return val;
    }
    let fresh = fetch_live_status(&providers).await;
    if let Ok(mut w) = lock.write() {
        *w = Some((Instant::now(), fresh.clone()));
    }
    fresh
}

/// Whether the owner's own machines answer. Right after the start only they are asked: someone waits for their new project.
pub(crate) async fn local_router_answers(state: &AppState) -> bool {
    if CLUSTER_CACHE.get().is_some_and(|lock| lock.read().is_ok_and(|status| status.is_some())) {
        return fetch_live_status_cached(state).await.local_router_ok;
    }
    nb_providers::local_router_answers().await
}

pub(super) fn invalidate_balance_cache() {
    if let Some(lock) = BALANCE_CACHE.get()
        && let Ok(mut w) = lock.write()
    {
        *w = None;
    }
}

pub(super) async fn fetch_provider_balances_cached(providers: Vec<ProviderInstanceConfig>) -> Vec<ProviderBalance> {
    let lock = BALANCE_CACHE.get_or_init(|| RwLock::new(None));
    let cached = lock.read().ok().and_then(|g| g.clone());
    if let Some((ts, val)) = cached {
        if ts.elapsed() > Duration::from_secs(30) && !BALANCE_REFRESHING.swap(true, Ordering::SeqCst) {
            tokio::spawn(async move {
                let fresh = fetch_provider_balances(&providers).await;
                if let Ok(mut w) = BALANCE_CACHE.get_or_init(|| RwLock::new(None)).write() {
                    *w = Some((Instant::now(), fresh));
                }
                BALANCE_REFRESHING.store(false, Ordering::SeqCst);
            });
        }
        return val;
    }
    let fresh = fetch_provider_balances(&providers).await;
    if let Ok(mut w) = lock.write() {
        *w = Some((Instant::now(), fresh.clone()));
    }
    fresh
}

pub(super) async fn discover_tailscale_cached(force: bool) -> TailscaleStatus {
    let lock = TAILSCALE_CACHE.get_or_init(|| RwLock::new(None));
    if !force {
        let cached = lock.read().ok().and_then(|g| g.clone());
        if let Some((ts, val)) = cached {
            if ts.elapsed() > Duration::from_secs(45) && !TAILSCALE_REFRESHING.swap(true, Ordering::SeqCst) {
                tokio::spawn(async move {
                    let cfg = load_user_settings();
                    let fresh = discover_tailscale_status(&cfg, 7337).await;
                    if let Ok(mut w) = TAILSCALE_CACHE.get_or_init(|| RwLock::new(None)).write() {
                        *w = Some((Instant::now(), fresh));
                    }
                    TAILSCALE_REFRESHING.store(false, Ordering::SeqCst);
                });
            }
            return val;
        }
    }
    let cfg = load_user_settings();
    let fresh = discover_tailscale_status(&cfg, 7337).await;
    if let Ok(mut w) = lock.write() {
        *w = Some((Instant::now(), fresh.clone()));
    }
    fresh
}

pub(super) fn invalidate_organizer_cache() {
    if let Some(lock) = ORGANIZER_CACHE.get()
        && let Ok(mut w) = lock.write()
    {
        *w = None;
    }
}

pub(super) async fn scan_organizer_cached(store: nb_core::Store, force: bool) -> anyhow::Result<OrganizerReport> {
    let lock = ORGANIZER_CACHE.get_or_init(|| RwLock::new(None));
    if !force {
        let cached = lock.read().ok().and_then(|g| g.clone());
        if let Some((ts, val)) = cached {
            if ts.elapsed() > Duration::from_secs(60) && !ORGANIZER_REFRESHING.swap(true, Ordering::SeqCst) {
                let bg_store = store.clone();
                tokio::spawn(async move {
                    if let Ok(Ok(fresh)) = tokio::task::spawn_blocking(move || scan_organizer(&bg_store)).await
                        && let Ok(mut w) = ORGANIZER_CACHE.get_or_init(|| RwLock::new(None)).write()
                    {
                        *w = Some((Instant::now(), fresh));
                    }
                    ORGANIZER_REFRESHING.store(false, Ordering::SeqCst);
                });
            }
            return Ok(val);
        }
    }
    let fresh = tokio::task::spawn_blocking(move || scan_organizer(&store)).await??;
    if let Ok(mut w) = lock.write() {
        *w = Some((Instant::now(), fresh.clone()));
    }
    Ok(fresh)
}

/// Warms all slow probes asynchronously right after daemon boot so the first UI click is <3ms.
pub fn warm_caches(state: Arc<AppState>) {
    updater::warm_updates_background(state.clone());
    tokio::spawn(async move {
        let mcp_state = state.clone();
        let org_store = state.store.clone();
        let bal_providers = state.providers.read().expect("providers lock").clone();
        let local = state.find_provider("fleet-local").filter(|provider| provider.enabled);
        let _ = tokio::join!(
            // What the owner's machines take has to be known before the first reply of a chat that nobody looks at.
            async move {
                if let Some(local) = local {
                    nb_providers::context_window(&local, &local.default_model).await;
                }
            },
            async {
                tokio::join!(fetch_live_status_cached(&state), fetch_provider_balances_cached(bal_providers));
                LIMITS_KNOWN.store(true, Ordering::SeqCst);
            },
            discover_tailscale_cached(true),
            async move {
                let _ = tokio::task::spawn_blocking(move || mcp_state.mcp.warm_keychain_cache()).await;
            },
            async move {
                let _ = scan_organizer_cached(org_store, true).await;
            },
            async move {
                let _ = fleet_skills_catalog_cached(None, None).await;
            },
        );
        tracing::info!("NB Code warm caches ready (status, tailscale, mcp keychain, organizer, skills)");
    });
}

/// What ended a reply that goes on by itself.
#[derive(Clone, Copy)]
pub(crate) enum CutOffBy<'a> {
    /// To this version.
    Update(&'a str),
    /// This version did not start, so the one before is back.
    FailedUpdate(&'a str),
    Respawn,
    LostConnection,
    /// The conversation was longer than the model can read.
    NoRoom,
}

/// What the message is called that goes on after `CutOffBy::NoRoom`.
pub(super) const ROOM_RESUME: &str = "room_resume";

impl<'a> CutOffBy<'a> {
    pub(crate) fn update_to(version: &'a str) -> Self {
        let was_taken_back = nb_core::is_version_newer(version, nb_core::current_app_version());
        if was_taken_back { Self::FailedUpdate(version) } else { Self::Update(version) }
    }

    fn told(self) -> String {
        let what = match self {
            Self::Update(version) => format!("NB Code just updated to v{version} and restarted cleanly."),
            Self::FailedUpdate(version) => {
                format!("NB Code restarted. The update to v{version} did not work, so the version before is back.")
            }
            Self::Respawn => {
                "NB Code automatically respawned its daemon into the live macOS Aqua session after a WindowServer/TLS reset.".into()
            }
            Self::LostConnection => {
                "The connection between NB Code and this computer was lost for a while. That ended what was running here.".to_string()
            }
            Self::NoRoom => "The conversation got longer than you can read at once, so its older part was summed up.".to_string(),
        };
        format!("[System: {what} Resume your active task right where you left off without repeating already completed steps.]")
    }

    fn shown(self) -> (&'static str, String) {
        match self {
            Self::Update(version) => ("update_resume", format!("Updated to v{version}. The work goes on.")),
            Self::FailedUpdate(version) => ("update_resume", format!("The update to v{version} did not work. The work goes on.")),
            Self::Respawn => ("aqua_heal_resume", "NB Code restarted. The work goes on.".into()),
            Self::LostConnection => ("connection_resume", "The connection is back. The work goes on.".into()),
            Self::NoRoom => (ROOM_RESUME, "Older messages are summed up to make room. The work goes on.".into()),
        }
    }
}

pub(crate) async fn resume_chat(
    state: &Arc<AppState>,
    entry: crate::orchestrator::PendingResumeThread,
    stopped_at_ms: i64,
    after: CutOffBy<'_>,
) {
    let mut content = after.told();
    // An agent that resumes its own conversation remembers the task. Repeating an old request would restart it.
    let thread = state.store.get_thread(&entry.thread_id).ok().flatten();
    let provider = state.find_provider(&entry.provider_id);
    let resumes = thread.zip(provider).is_some_and(|(t, p)| resumable_session(&t, &p).is_some());
    if !resumes && !entry.original_prompt.trim().is_empty() {
        let trimmed: String = entry.original_prompt.trim().chars().take(1200).collect();
        content.push_str(&format!("\n\nOriginal request:\n{trimmed}"));
    }
    if !resumes && !entry.progress_summary.trim().is_empty() {
        content.push_str(&format!("\n\nCheckpointed progress before restart:\n{}", entry.progress_summary));
    }

    let req = MasterMessageReq {
        content,
        provider_id: Some(entry.provider_id.clone()),
        model: Some(entry.model.clone()),
        effort: Some(entry.effort.clone()),
        max_output_tokens: entry.max_output_tokens,
        ..Default::default()
    };
    let (kind, text) = after.shown();
    let version = if let CutOffBy::Update(version) | CutOffBy::FailedUpdate(version) = after { Some(version) } else { None };
    let details = json!({ "kind": kind, "target_version": version, "completed_tools_before_restart": entry.completed_tools });
    let message = TurnMessage::Shown { text, details, task: entry.original_prompt };
    crate::goals::go_on_after(state, &entry.thread_id, stopped_at_ms);
    match spawn_thread_turn_with(state.clone(), entry.thread_id.clone(), req, None, message).await {
        Ok(_) => {
            tracing::info!("Auto-resumed thread {} ({kind})", entry.thread_id);
        }
        Err((code, body)) => {
            tracing::warn!("Could not auto-resume thread {} ({}): {}", entry.thread_id, code, body.0);
            // Otherwise the person wrote something meanwhile, which runs instead, or stopped the chat.
            if ![StatusCode::CONFLICT, StatusCode::LOCKED].contains(&code) {
                crate::goals::cut_off(state, &entry.thread_id);
                let why = body.0["error"].as_str().unwrap_or("Send a message to go on.");
                state.say(&entry.thread_id, &format!("The work did not go on by itself. {why}"), json!({ "interrupted": true }));
                state.set_thread_activity(&entry.thread_id, "error", "Did not go on after the restart");
            }
        }
    }
}

/// Goes on with the chats that were waiting for their connection or for room when NB Code closed.
pub async fn go_on_with_those_that_wait(state: &Arc<AppState>) {
    let since = Utc::now() - chrono::Duration::hours(1);
    for note in state.store.threads_that_end_with_a_note(since).unwrap_or_default() {
        let Ok(mut details) = serde_json::from_str::<Value>(&note.metadata_json) else { continue };
        let Ok(cut_off) = serde_json::from_value::<crate::orchestrator::PendingResumeThread>(details["goes_on"].take()) else { continue };
        match (details["kind"].as_str(), state.store.get_project(&cut_off.project_id)) {
            (Some(crate::compaction::MAKING_ROOM), _) => {
                crate::compaction::make_room_and_go_on(state.clone(), cut_off, Some(note.created_at))
            }
            (Some(crate::away::WAITING), Ok(Some(project))) => {
                let message = details["message"].as_str().unwrap_or_default().to_string();
                crate::away::go_on_when_back(state.clone(), project, cut_off, message, Some(note.created_at));
            }
            _ => {}
        }
    }
}

/// Automatically resumes any active chats and subagent lanes that were checkpointed right before
/// an in-app update restart (`~/.nb-code/pending-update-resume.json`).
pub async fn resume_interrupted_update_runs(state: Arc<AppState>) {
    let Some(manifest) = crate::orchestrator::claim_pending_update_resume() else {
        return crate::leading::all_are_back(&state);
    };
    let is_aqua_heal = manifest.resume_reason.as_deref() == Some("aqua_session_heal");
    tracing::info!(
        "Resuming {} chat(s) and {} lane(s) checkpointed before {} (v{})",
        manifest.threads.len(),
        manifest.lanes.len(),
        if is_aqua_heal { "macOS Aqua session self-heal" } else { "update" },
        manifest.target_version
    );

    // Each chat first saves a snapshot of its folder, which is slow for large ones, so they don't wait in line.
    let after = if is_aqua_heal { CutOffBy::Respawn } else { CutOffBy::update_to(&manifest.target_version) };
    let resume = async |entry: crate::orchestrator::PendingResumeThread| {
        let id = entry.thread_id.clone();
        resume_chat(&state, entry, manifest.created_at_ms, after).await;
        crate::leading::is_back(&state, &id);
    };
    futures::stream::iter(manifest.threads).for_each_concurrent(4, resume).await;

    for lane in manifest.lanes {
        match retry_subagent_lane(state.clone(), &lane.project_id, &lane.lane_id, false).await {
            Ok(_) => {
                tracing::info!("Auto-resumed subagent lane {} ({}) after update", lane.lane_id, lane.title);
            }
            Err(e) => {
                tracing::warn!("Could not auto-resume lane {}: {}", lane.lane_id, e);
                crate::orchestrator::answer_for(&state, &lane.lane_id, "failed", crate::orchestrator::CLOSED).await;
            }
        }
    }
}

pub(super) fn no_such_provider(state: &AppState, provider_id: &str) -> String {
    if state.providers.read().expect("providers lock").iter().any(|p| p.enabled) {
        format!("`{provider_id}` is not set up on this computer. Pick another model.")
    } else {
        "No model is set up yet. Add a provider in Settings → Providers.".into()
    }
}

/// A JSON error reply.
pub fn fail(status: StatusCode, error: impl std::fmt::Display) -> Response {
    (status, Json(json!({ "error": error.to_string() }))).into_response()
}
