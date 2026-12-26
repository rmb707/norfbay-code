use crate::access::{AgentBrowser, ByAgent, SOCKET_PROTOCOL, Stranger};
use crate::environments::{Environment, Leaving, container};
use crate::fleet_harness;
use crate::git_diff::{DiffStatSummary, cached_diff_stats, collect_workspace_diff};
use crate::in_sandbox::{Asker, of_project};
use crate::metering::{Whose, run_metered};
use crate::new_threads::{NewThread, Opener};
use crate::orchestrator::{
    AppState, build_master_pack, build_rollover_card, cancel_subagent_lane, cancel_subagent_lane_cascade, resume_approved_lane,
    retry_subagent_lane, run_project_sweep, send_lane_message, spawn_subagent_lane, sync_card_to_obsidian,
};
use crate::project_setup;
use crate::provider_models;
use crate::pty::{self, handle_pty_socket};
use crate::quota_router;
use crate::turn_failure::TurnFailure;
use crate::updater;
use anyhow::Context;
use axum::extract::ws::{Message as WsMessage, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use chrono::Utc;
use futures::{FutureExt, SinkExt, Stream, StreamExt};
use nb_context::hybrid_recall;
use nb_core::work_log::{STEPS_IN_FULL, StepKind};
use nb_core::{
    AcceptanceGate, AgentRole, AutonomyPolicy, Capability, FullImportReport, FullImportRequest, HarnessConfig, LocalNodeConfig,
    ModelGovernanceConfig, OrganizerReport, Project, ProjectCheckout, ProviderInstanceConfig, SandboxMode, SaveProviderReq, SubagentLane,
    TailscaleStatus, ThreadKind, TimelineItem, TurnMode, UpdatePreferences, UserSettingsPayload, WorkspaceProfile,
    active_browser_profile_id, clear_profile_cookies, create_browser_profile, delete_browser_profile, derive_project_group,
    discover_browser_profiles, discover_tailscale_status, import_t3_chats, import_t3_projects, infer_profile_id, load_user_settings,
    new_id, parse_driver_kind, preview_ecosystem_import, profile_cookie_summary, record_peer_sync_time, save_provider_keychain_secret,
    save_user_settings, scan_cluster_mirrors, scan_organizer, set_active_browser_profile, update_browser_profile,
};
use nb_providers::browser_desk::Agent;
use nb_providers::browser_live::{LiveEvent, LiveInput};
use nb_providers::permission::{ALLOW, DENY, OR_SAY};
use nb_providers::sandbox::SandboxPolicy;
use nb_providers::{
    Actor, AskFirst, BrowserActionReq, ChatMessage, ClusterAndSubStatus, ComputerActionReq, ModelRequest, ProviderBalance,
    RouteRecommendation, SaveMcpReq, SessionPoint, StreamEvent, ToolContext, TurnOutcome, fetch_live_status, fetch_provider_balances,
    recommend_route, resolve_frontier_orchestrator,
};
use nb_training::TrainingCaptureInput;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tower_http::services::{ServeDir, ServeFile};

// ---------------------------------------------------------------------------
// STALE-WHILE-REVALIDATE PERFORMANCE CACHES (Eliminates 1s-7s UI pauses!)
// ---------------------------------------------------------------------------

static CLUSTER_CACHE: OnceLock<RwLock<Option<(Instant, ClusterAndSubStatus)>>> = OnceLock::new();
static CLUSTER_REFRESHING: AtomicBool = AtomicBool::new(false);

/// The agents and accounts have said for the first time since the start what is left.
static LIMITS_KNOWN: AtomicBool = AtomicBool::new(false);

static BALANCE_CACHE: OnceLock<RwLock<Option<(Instant, Vec<ProviderBalance>)>>> = OnceLock::new();
static BALANCE_REFRESHING: AtomicBool = AtomicBool::new(false);

static TAILSCALE_CACHE: OnceLock<RwLock<Option<(Instant, TailscaleStatus)>>> = OnceLock::new();
static TAILSCALE_REFRESHING: AtomicBool = AtomicBool::new(false);

static ORGANIZER_CACHE: OnceLock<RwLock<Option<(Instant, OrganizerReport)>>> = OnceLock::new();
static ORGANIZER_REFRESHING: AtomicBool = AtomicBool::new(false);

type CachedPackEntry = (Instant, nb_context::ProjectRadar, nb_context::CompiledContextPack);
static PACK_CACHE: OnceLock<RwLock<std::collections::HashMap<String, CachedPackEntry>>> = OnceLock::new();
static PACK_REFRESHING: OnceLock<RwLock<std::collections::HashSet<String>>> = OnceLock::new();

static SKILLS_CACHE: OnceLock<RwLock<std::collections::HashMap<String, (Instant, Value)>>> = OnceLock::new();
static SKILLS_REFRESHING: OnceLock<RwLock<std::collections::HashSet<String>>> = OnceLock::new();

/// The next question for the skills looks into the folders again.
pub fn forget_skills() {
    if let Some(Ok(mut cache)) = SKILLS_CACHE.get().map(RwLock::write) {
        cache.clear();
    }
}

async fn fleet_skills_catalog_cached(cwd: Option<&str>, q: Option<&str>) -> Value {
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
async fn build_master_pack_cached(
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

fn invalidate_balance_cache() {
    if let Some(lock) = BALANCE_CACHE.get()
        && let Ok(mut w) = lock.write()
    {
        *w = None;
    }
}

async fn fetch_provider_balances_cached(providers: Vec<ProviderInstanceConfig>) -> Vec<ProviderBalance> {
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

async fn discover_tailscale_cached(force: bool) -> TailscaleStatus {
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

fn invalidate_organizer_cache() {
    if let Some(lock) = ORGANIZER_CACHE.get()
        && let Ok(mut w) = lock.write()
    {
        *w = None;
    }
}

async fn scan_organizer_cached(store: nb_core::Store, force: bool) -> anyhow::Result<OrganizerReport> {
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
const ROOM_RESUME: &str = "room_resume";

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

fn no_such_provider(state: &AppState, provider_id: &str) -> String {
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

fn what_the_person_does_with_git(state: Arc<AppState>) -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/threads/{thread_id}/checkpoints/{checkpoint_id}/rewind", post(rewind_thread_checkpoint_api))
        .route("/api/threads/{thread_id}/worktree/enable", post(thread_worktree_enable_api))
        .route("/api/threads/{thread_id}/worktree/merge", post(thread_worktree_merge_api))
        .route("/api/threads/{thread_id}/lanes/{lane_id}/merge", post(merge_for_chat_api))
        .route("/api/threads/{thread_id}/worktree/restore", post(thread_worktree_restore_api))
        .route("/api/threads/{thread_id}/worktree/discard", post(thread_worktree_discard_api))
        .route("/api/projects/{id}/lanes/{lane_id}/merge", post(lane_merge_api))
        .route("/api/projects/{id}/lanes/{lane_id}/discard", post(lane_discard_api))
        .route("/api/projects/{id}/git/stage", post(project_git_stage_api))
        .route("/api/projects/{id}/git/unstage", post(project_git_unstage_api))
        .route("/api/projects/{id}/git/discard", post(project_git_discard_api))
        .route("/api/projects/{id}/git/undo-discard", post(project_git_undo_discard_api))
        .route("/api/projects/{id}/git/commit", post(project_git_commit_api))
        .route("/api/projects/{id}/git/checkout", post(project_git_checkout_api))
        .merge(crate::hunk_actions::routes())
        .route("/api/projects/{id}/git/undo-commit", post(crate::commits::undo_api))
        .route("/api/projects/{id}/git/pr", post(project_git_pr_api))
        .route_layer(axum::middleware::from_fn_with_state(state, crate::in_sandbox::done_by_the_person))
}

pub fn router(state: Arc<AppState>) -> Router {
    let dist = state.web_dist_dir.clone();
    let index_file = dist.join("index.html");
    let web = state.web.clone();
    let gate = crate::access::Gate {
        web: web.clone(),
        devices: state.devices.clone(),
        account: crate::account::here(),
        events: state.events_tx.clone(),
    };

    // What these change is in the list, the status or the open thread of other windows too, and nothing else tells them.
    let in_every_window = Router::new()
        .route("/api/projects", post(create_project))
        .route("/api/projects/import-t3", post(import_from_t3))
        .route("/api/import/run", post(import_run_api))
        .route("/api/mcps", post(mcp_save_api))
        .route("/api/mcps/sync", post(mcp_sync_api))
        .route("/api/mcps/{name}", delete(mcp_delete_api))
        .route("/api/mcps/{name}/toggle", post(mcp_toggle_api))
        .route("/api/settings/onboarding", post(settings_onboarding_api))
        .route("/api/browser/profile", post(browser_profile_set_api))
        .route("/api/organizer/consolidate", post(organizer_consolidate_api))
        .route("/api/organizer/promote", post(organizer_promote_api))
        .route("/api/organizer/cluster-scan", post(organizer_cluster_scan_api))
        .route("/api/projects/{id}/archive", post(archive_project_api))
        .route("/api/settings/providers", post(settings_save_provider_api))
        .route("/api/settings/providers/{id}", delete(settings_delete_provider_api))
        .route("/api/settings/providers/{id}/enabled", post(settings_provider_enabled_api))
        .route("/api/settings/local-nodes", post(settings_save_local_node_api))
        .route("/api/settings/local-nodes/{id}", delete(settings_delete_local_node_api))
        .route("/api/settings/harness", put(settings_save_harness_api))
        .route("/api/settings/model-governance", put(settings_save_governance_api))
        .route("/api/settings/privacy", put(settings_save_privacy_api))
        .route("/api/profiles", post(profiles_save_api))
        .route("/api/profiles/active", put(profiles_set_active_api))
        .route("/api/profiles/auto-assign", post(profiles_auto_assign_api))
        .route("/api/profiles/{id}", delete(profiles_delete_api))
        .route("/api/projects/{id}/profile", put(project_set_profile_api))
        .route("/api/updates/models/apply", post(updates_models_apply_api))
        .route("/api/tailscale/config", put(tailscale_config_api))
        .route("/api/projects/{id}", delete(delete_project_api))
        .route("/api/projects/{id}/icon", post(set_project_icon_api).layer(axum::extract::DefaultBodyLimit::max(28 * 1024 * 1024)))
        .route("/api/projects/{id}/pin", post(pin_project))
        .route("/api/projects/{id}/title", put(rename_project))
        .route("/api/projects/{id}/master", post(set_master))
        .route("/api/projects/{id}/master/enable", post(enable_master))
        .route("/api/projects/{id}/master/disable", post(disable_master))
        .route("/api/threads/{thread_id}", delete(delete_thread_api))
        .route("/api/threads/{thread_id}/fork", post(crate::branching::fork_api))
        .route("/api/threads/{thread_id}/compare", post(crate::branching::compare_api))
        .route("/api/projects/{id}/sweep", post(trigger_sweep))
        .route("/api/projects/{id}/epoch/rollover", post(rollover_epoch))
        .route("/api/projects/{id}/board", put(put_board_api))
        .route("/api/thoughts/{id}", delete(delete_thought_api))
        .route("/api/findings/{id}/dismiss", post(dismiss_finding))
        .route("/api/approvals/{id}/decide", post(decide_approval))
        .route("/api/training/sync", post(training_sync_now))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), tell_every_window));
    let api = Router::new()
        .merge(in_every_window)
        .merge(crate::nbrouter_api::routes(web.clone()))
        .merge(crate::mcp_catalog_api::routes())
        .merge(crate::editor_links::routes())
        .route("/api/health", get(health))
        .route("/api/system/prepare-aqua-respawn", post(prepare_aqua_respawn_api))
        .route("/api/system/prepare-update-restart", post(prepare_update_restart_api))
        .route("/api/status", get(system_status))
        .route("/api/sandbox/status", get(sandbox_status_api))
        .route("/api/agents", get(list_agents))
        .route("/api/switchyard/route", post(switchyard_route_api))
        .route("/api/providers", get(list_providers))
        .route("/api/providers/{id}/models", get(list_provider_models))
        .route("/api/workspace/tree", get(workspace_tree))
        .route("/api/projects", get(list_projects))
        .route("/api/import/preview", get(import_preview_api))
        .route("/api/mcps", get(mcp_list_api))
        .route("/api/mcps/oauth/callback", get(mcp_oauth_callback_api))
        .route("/api/mcps/oauth/client-metadata.json", get(mcp_oauth_client_metadata_api))
        .route("/api/mcps/{name}/probe", post(mcp_probe_api))
        .route("/api/mcps/{name}/auth", post(mcp_auth_api))
        .route("/api/activity/live", get(activity_live_api))
        .route(crate::outside_agents::HELD_PATH, get(crate::outside_agents::held_api))
        .route(crate::outside_agents::NOTE_PATH, get(crate::outside_agents::note_api))
        .route("/api/mcp", post(mcp_endpoint_api).layer(axum::extract::DefaultBodyLimit::max(28 * 1024 * 1024)))
        .route("/api/secrets", get(secrets_list_api).post(secret_store_api).delete(secret_delete_api))
        .route("/api/secrets/verify", post(secret_verify_api))
        .route("/api/secrets/run", post(secret_run_api))
        .route("/api/secrets/prompts", get(secret_prompts_list_api).post(secret_prompt_create_api))
        .route("/api/secrets/prompts/{id}/submit", post(secret_prompt_submit_api))
        .route("/api/secrets/prompts/{id}/cancel", post(secret_prompt_cancel_api))
        .route("/api/browser/profiles", get(browser_profiles_api).post(browser_create_profile_api))
        .route("/api/browser/profiles/{id}", patch(browser_update_profile_api).delete(browser_delete_profile_api))
        .route("/api/browser/profiles/{id}/cookies", get(browser_profile_cookies_api).delete(browser_clear_profile_cookies_api))
        .route("/api/organizer/scan", get(organizer_scan_api))
        .route("/api/storage", get(storage_api))
        .route("/api/storage/backup", post(storage_backup_api))
        .route("/api/storage/restore", post(storage_restore_api))
        .route("/api/settings", get(settings_get_api))
        .route("/api/settings/providers/{id}/test", post(settings_test_provider_api))
        .route("/api/settings/local-nodes/{id}/test", post(settings_test_local_node_api))
        .route("/api/profiles", get(profiles_list_api))
        .route("/api/updates/status", get(updates_status_api))
        .route("/api/updates/preferences", put(updates_preferences_api))
        .route("/api/updates/whats-new/ack", post(updates_whats_new_ack_api))
        .route("/api/updates/notice/dismiss", post(updates_notice_dismiss_api))
        .route("/api/updates/cli/{id}/update", post(updates_cli_run_api))
        .route("/api/updates/cli/update-all", post(updates_cli_run_all_api))
        .route("/api/updates/app/install", post(updates_app_install_api))
        .route("/api/updates/swap-status", get(updates_swap_status_api))
        .route("/api/voice/status", get(voice_status_api))
        .route("/api/voice/riku", get(voice_riku_api).post(voice_riku_download_api))
        .route("/api/voice/transcribe", post(voice_transcribe_api).layer(axum::extract::DefaultBodyLimit::max(28 * 1024 * 1024)))
        .route("/api/voice/speak", post(voice_speak_api))
        .route("/api/orchestrator/resolve", get(orchestrator_resolve_api))
        .route("/api/tailscale/status", get(tailscale_status_api))
        .route("/api/tailscale/bundle", get(tailscale_bundle_api))
        .route("/api/tailscale/apply", post(tailscale_apply_api))
        .route("/api/tailscale/sync", post(tailscale_sync_api))
        .route("/api/team/config", get(team_config_get_api).put(team_config_put_api))
        .route("/api/team/snapshot", get(team_snapshot_api))
        .route("/api/team/gossip", post(team_gossip_api))
        .route("/api/team/sync", post(team_sync_api))
        .route("/api/projects/{id}/team", get(project_team_state_api))
        .route("/api/projects/{id}/team/lease", post(project_team_lease_api))
        .route("/api/projects/{id}/team/handoff", post(project_team_handoff_api))
        .route("/api/projects/{id}/team/check-collision", post(project_team_check_collision_api))
        .route("/api/team/leases/{lease_id}", delete(team_release_lease_api))
        .route("/api/team/events/{event_id}/ack", post(team_ack_event_api))
        .route("/api/projects/{id}", patch(update_project))
        .route("/api/projects/{id}/contents", get(project_contents_api))
        .route("/api/projects/{id}/folder", get(project_folder_api))
        .route("/api/projects/{id}/sandbox-ports", put(save_sandbox_ports_api))
        .route("/api/projects/{id}/capabilities", get(project_capabilities_api).patch(save_project_capabilities_api))
        .route("/api/projects/apply-autonomy", post(apply_autonomy_all_api))
        .route("/api/projects/apply-sandbox", post(apply_sandbox_all_api))
        .route("/api/projects/{id}/icon/candidates", get(project_icon_candidates_api))
        .route("/api/projects/{id}/threads", get(list_project_threads).post(create_project_thread))
        .route("/api/events/ws", get(events_ws_api))
        .route("/api/threads/{thread_id}", patch(update_thread_api))
        .route("/api/threads/{thread_id}/contents", get(thread_contents_api))
        .route("/api/threads/{thread_id}/state", get(thread_state_api))
        .route("/api/messages/{id}/tools", get(message_tools_api))
        .route("/api/threads/{thread_id}/send", post(thread_message_async))
        .route("/api/threads/{thread_id}/steer", post(steer_thread_api))
        .route("/api/threads/{thread_id}/messages/{message_id}/take-back", post(crate::background::take_back_api))
        .route("/api/threads/{thread_id}/input", post(submit_thread_input_api))
        .route("/api/threads/{thread_id}/ask", post(thread_ask_user_api))
        .route("/api/threads/{thread_id}/stop", post(stop_thread_api))
        .merge(crate::master_tree::routes())
        .route("/api/threads/{thread_id}/leader", put(crate::leading::lead_api))
        .route("/api/threads/{thread_id}/heard", post(crate::leading::heard_api))
        .route("/api/threads/{thread_id}/tell", post(crate::leading::tell_api))
        .route("/api/threads/{thread_id}/ack", post(ack_thread_attention_api))
        .route("/api/threads/{thread_id}/message", post(thread_message_sse))
        .route("/api/threads/{thread_id}/queue/send", post(send_queue_now_api))
        .route("/api/threads/{thread_id}/compact", post(crate::compaction::compact_api).delete(crate::compaction::cancel_compact_api))
        .route("/api/app/screenshot", post(crate::app_view::screenshot_api))
        .route("/api/agent-client", get(crate::app_view::client_api))
        .route("/api/notify", post(crate::app_view::notify_api))
        .merge(crate::alerts::routes())
        .merge(crate::code_api::routes())
        .merge(crate::phone::routes())
        .merge(crate::devices::routes())
        .merge(crate::keep_awake::routes())
        .merge(crate::browser_api::routes())
        .merge(crate::sign_in_api::routes())
        .merge(crate::automations::routes())
        .merge(crate::organize::routes())
        .merge(crate::no_project::routes())
        .merge(crate::thread_rules::routes())
        .merge(crate::memory_api::routes())
        .merge(crate::goals::routes())
        .merge(crate::plan_mode::routes())
        .merge(crate::arena::routes())
        .merge(crate::webhooks::routes())
        .merge(crate::agent_history::routes())
        .merge(crate::jira::routes())
        .merge(crate::company::routes())
        .merge(crate::account::routes())
        .merge(crate::activity::routes())
        .merge(crate::pull_requests::routes())
        .merge(crate::retries::routes())
        .merge(crate::code_review::routes())
        .merge(crate::saved_prompts::routes())
        .merge(crate::skills::routes())
        .merge(crate::project_keys::routes())
        .merge(crate::crew::routes())
        .merge(crate::making_agents::routes())
        .merge(crate::sent_messages::routes())
        .merge(crate::environments::routes())
        .merge(crate::stash::routes())
        .merge(crate::suggestions::routes())
        .merge(crate::project_actions::routes())
        .merge(crate::hooks::routes())
        .merge(crate::setup::routes())
        .merge(crate::usage_api::routes())
        .merge(crate::health::routes())
        .merge(crate::shortcuts_api::routes())
        .merge(crate::favorite_models::routes())
        .merge(crate::coding_agents::routes())
        .merge(crate::inline_edit::routes())
        .route("/api/threads/{thread_id}/btw", post(thread_btw_api))
        .route("/api/projects/{id}/swarm", get(swarm_snapshot_api))
        .route("/api/projects/{id}/swarm/tools/{tool}", post(swarm_tool_api))
        .route("/api/projects/{id}/swarm/assign/{claim_id}", delete(swarm_free_api))
        .route("/api/projects/{id}/swarm/subtasks/{task_id}", patch(swarm_set_subtask_api))
        .route("/api/threads/{thread_id}/checkpoints", get(list_thread_checkpoints_api).post(create_thread_checkpoint_api))
        .route("/api/threads/{thread_id}/checkpoints/{checkpoint_id}/changes", get(checkpoint_changes_api))
        .route("/api/threads/{thread_id}/worktree", get(thread_worktree_status_api).delete(thread_worktree_discard_api))
        .route("/api/search", get(global_search_api))
        .route("/api/projects/{id}/state", get(project_state))
        .route("/api/projects/{id}/obsidian-card", put(save_obsidian_card))
        .route("/api/projects/{id}/board", get(get_board_api))
        .route("/api/projects/{id}/thoughts", post(enqueue_thought_api))
        .route("/api/projects/{id}/recall", post(recall_memory))
        .route("/api/projects/{id}/repowise", post(query_repowise))
        .route("/api/projects/{id}/repowise/reindex", post(reindex_repowise_api))
        .route("/api/projects/{id}/lanes", post(create_lane))
        .route("/api/projects/{id}/lanes/{lane_id}/timeline", get(lane_timeline))
        .route("/api/projects/{id}/lanes/{lane_id}/message", post(lane_message_api))
        .route("/api/projects/{id}/lanes/{lane_id}/cancel", post(lane_cancel_api))
        .route("/api/projects/{id}/lanes/{lane_id}/retry", post(lane_retry_api))
        .route(
            "/api/projects/{id}/file",
            get(crate::file_editor::read_api)
                .put(crate::file_editor::save_api)
                .layer(axum::extract::DefaultBodyLimit::max(28 * 1024 * 1024)),
        )
        .route("/api/projects/{id}/changes", get(crate::changes::list_api))
        .route("/api/projects/{id}/changes/patches", post(crate::changes::patches_api))
        .route("/api/projects/{id}/changes/find", get(crate::changes::find_api))
        .route("/api/projects/{id}/changes/choices", get(crate::commits::choices_api))
        .route("/api/projects/{id}/git/allow-programs", post(project_git_allow_programs_api))
        .route("/api/projects/{id}/git/branches", get(project_git_branches_api))
        .route("/api/projects/{id}/git/draft-message", post(crate::commits::draft_api))
        .route("/api/projects/{id}/git/pr-draft", post(project_git_pr_draft_api))
        .route("/api/projects/{id}/dev-servers", get(project_dev_servers_api))
        .route("/api/projects/{id}/dev-servers/{pid}/stop", post(project_stop_dev_server_api))
        .route("/api/projects/{id}/terminal/ws", get(project_terminal_ws))
        .route("/api/projects/{id}/terminals", get(project_terminals_api))
        .route("/api/projects/{id}/terminals/{terminal_id}", delete(project_terminal_close_api))
        .route("/api/fs/open", post(fs_open_api))
        .route("/api/fs/copy", post(fs_copy_api))
        .route("/api/fs/list", get(fs_list_api))
        .route("/api/fs/search", get(crate::file_index::search_api))
        .route("/api/fs/attachments", post(fs_attachments_api).layer(axum::extract::DefaultBodyLimit::max(28 * 1024 * 1024)))
        .route("/api/fs/attach-paths", post(fs_attach_paths_api))
        .route("/api/fs/raw", get(fs_raw_api))
        .route("/api/visual", get(crate::delivery::visual_page))
        .route("/api/fs/archive", get(crate::archives::list_api))
        .route("/api/browser/sessions", get(browser_list_api).post(browser_create_api))
        .route("/api/browser/sessions/{id}", delete(browser_close_api))
        .route("/api/browser/sessions/{id}/state", get(browser_state_api))
        .route("/api/browser/sessions/{id}/act", post(browser_act_api))
        .route("/api/browser/sessions/{id}/live", get(browser_live_ws))
        .route("/api/browser/sessions/{id}/evaluate", post(browser_evaluate_api))
        .route("/api/computer/targets", get(computer_targets_api))
        .route("/api/computer/permissions", get(computer_permissions_api))
        .route("/api/computer/permissions/open-settings", post(computer_open_settings_api))
        .route("/api/computer/windows", get(computer_windows_api))
        .route("/api/computer/screen", post(computer_screen_api).delete(computer_screen_remove_api))
        .route("/api/computer/observe", post(computer_observe_api))
        .route("/api/computer/act", post(computer_act_api))
        .route("/api/fleet-harness/status", get(fleet_harness_status_api))
        .route("/api/fleet-harness/control-plane", get(fleet_harness_control_plane_api))
        .route("/api/fleet-harness/control/target", post(fleet_harness_control_target_api))
        .route("/api/fleet-harness/events", get(fleet_harness_events_sse_api))
        .route("/api/fleet-harness/workflow", post(fleet_harness_workflow_api))
        .route("/api/skills", get(skills_catalog_api))
        .route("/api/skills/expand", post(skills_expand_api))
        .route("/api/boat/status", get(boat_status_api))
        .route("/api/projects/{id}/machine", get(project_machine_api))
        .route("/api/boat/stop", post(boat_stop_api))
        .route("/api/approvals", get(list_approvals))
        .route("/api/training/status", get(training_status))
        .merge(what_the_person_does_with_git(state.clone()))
        .route("/api/{*rest}", axum::routing::any(api_not_found));
    let api = api.layer(axum::middleware::from_fn_with_state(state.clone(), crate::in_sandbox::without_hooks));
    let api = api.layer(axum::middleware::from_fn_with_state(state.clone(), crate::in_sandbox::stays_in_its_project));
    let api = crate::sent_once::layer(api, &state).layer(axum::middleware::from_fn(finish_what_was_started)).with_state(state.clone());

    let app = if dist.is_dir() && index_file.is_file() {
        let assets_dir = dist.join("assets");
        let base = if assets_dir.is_dir() {
            // Serve hashed JS/CSS assets strictly without SPA index.html fallback so stale chunks return clean 404 (never fake text/html)
            api.nest_service("/assets", ServeDir::new(assets_dir).precompressed_br())
        } else {
            api
        };
        let spa = ServeDir::new(dist).not_found_service(ServeFile::new(index_file));
        base.fallback_service(spa).layer(axum::middleware::from_fn(no_store_html_and_manifest))
    } else {
        tracing::warn!("There is no interface in {}. {BUILD_INTERFACE}", dist.display());
        api.fallback(|| async { (StatusCode::NOT_FOUND, BUILD_INTERFACE) })
    };

    let app = crate::delivery::layer(app)
        .layer(axum::middleware::from_fn_with_state(state, crate::outside_agents::guard))
        .layer(axum::middleware::from_fn_with_state(gate, crate::access::guard))
        .layer(axum::middleware::from_fn(crate::delivery::protect));
    // A layer of the router itself would run after it chose the route.
    Router::new().fallback_service(app).layer(axum::middleware::from_fn(crate::access::take_way_in))
}

const BUILD_INTERFACE: &str =
    "The interface of NB Code is not built yet. Run `bun install && bun run build` in apps/web, then restart NB Code.";

async fn tell_every_window(
    State(state): State<Arc<AppState>>,
    req: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    let done = next.run(req).await;
    if done.status().is_success() {
        state.list_changed();
    }
    done
}

/// Work on a chat, its files or its queue goes on when the window that asked for it goes away, and so does deleting. Dropped
/// halfway, it would lose the message, leave Git locked, or take a project's folder and not the project. Everything else
/// ends with its caller, such as an agent's question.
async fn finish_what_was_started(req: axum::http::Request<axum::body::Body>, next: axum::middleware::Next) -> Response {
    const WORK: [&str; 41] = [
        "/take-back",
        "/broadcast",
        "/stop",
        "/send",
        "/steer",
        "/thoughts",
        "/message",
        "/decide",
        "/lanes",
        "/retry",
        "/fork",
        "/compare",
        "/compact",
        "/goal",
        "/rewind",
        "/worktree",
        "/enable",
        "/merge",
        "/discard",
        "/restore",
        "/pr",
        "/commit",
        "/checkout",
        "/undo-discard",
        "/stage",
        "/unstage",
        "-hunk",
        "/undo-commit",
        "/work-on",
        "/pull-requests/ask",
        "/pull-requests/act",
        "/answer",
        "/into-project",
        "/organize",
        "/put-back",
        "/threads/rules",
        "/actions/run",
        "/approve",
        "/revise",
        "/run-check",
        "/pick",
    ];
    let path = req.uri().path();
    let goes_on = req.method() == axum::http::Method::DELETE || WORK.iter().any(|end| path.ends_with(end));
    if req.method() == axum::http::Method::GET || !goes_on {
        return next.run(req).await;
    }
    let done = tokio::spawn(next.run(req)).await;
    done.unwrap_or_else(|_| fail(StatusCode::INTERNAL_SERVER_ERROR, "NB Code hit an internal error. Try again."))
}

async fn no_store_html_and_manifest(req: axum::http::Request<axum::body::Body>, next: axum::middleware::Next) -> axum::response::Response {
    let is_manifest = req.uri().path() == "/nb-build.json";
    let mut resp = next.run(req).await;
    let is_html = resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|ct| ct.starts_with("text/html"))
        .unwrap_or(false);
    if is_manifest || is_html {
        let headers = resp.headers_mut();
        headers.insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store, no-cache, must-revalidate"));
        headers.insert(axum::http::header::PRAGMA, axum::http::HeaderValue::from_static("no-cache"));
        headers.insert(axum::http::header::EXPIRES, axum::http::HeaderValue::from_static("0"));
    }
    resp
}

/// What other computers in the tailnet can reach directly. They can exchange who works on what: presence,
/// claims on files, notes about finished work and names of projects, all without secrets.
/// No route here runs anything: no threads, agents, terminals, browser, desktops or settings.
/// The project and MCP bundle (`/api/tailscale/*`) is only for the owner's own devices.
pub fn tailscale_peer_router(state: Arc<AppState>) -> Router {
    let gate = crate::access::Gate {
        web: state.web.clone(),
        devices: state.devices.clone(),
        account: crate::account::here(),
        events: state.events_tx.clone(),
    };
    Router::new()
        // The full answer names folders and running threads. Peers only ask whether NB Code is here.
        .route("/api/health", get(|| async { Json(json!({ "ok": true })) }))
        .route("/api/tailscale/bundle", get(tailscale_bundle_api))
        .route("/api/tailscale/apply", post(tailscale_apply_api))
        .route("/api/team/snapshot", get(team_snapshot_api))
        .route("/api/team/gossip", post(team_gossip_api))
        .with_state(state)
        .layer(axum::middleware::from_fn_with_state(gate, crate::access::peer_guard))
        .layer(axum::middleware::from_fn(crate::delivery::protect))
}

async fn api_not_found() -> impl IntoResponse {
    (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": "API route not found" })))
}

fn read_web_dist_build_sha(dist_dir: &std::path::Path) -> Option<String> {
    let raw = std::fs::read_to_string(dist_dir.join("nb-build.json")).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.get("sha").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Someone without a key learns only which version answers. An update waits for that, and a page left open from the
/// version before loads itself again when it sees it.
const HEALTH_FOR_ALL: [&str; 9] =
    ["ok", "allowed", "name", "version", "build_sha", "role", "web_dist_sha", "frontend_backend_matched", "pid"];

async fn health(State(state): State<Arc<AppState>>, stranger: Option<axum::Extension<Stranger>>) -> Json<Value> {
    let active_thread_ids = state.active_run_thread_ids();
    let active_runs = active_thread_ids.len();
    let running_lanes = state.store.count_running_lanes();
    let build_sha = env!("NB_BUILD_SHA");
    let web_dist_sha = read_web_dist_build_sha(&state.web_dist_dir);
    let frontend_backend_matched = web_dist_sha.as_deref().map(|s| s.eq_ignore_ascii_case(build_sha)).unwrap_or(true);
    let role = std::env::var("NB_CODE_ROLE").unwrap_or_else(|_| "live".into());
    let aqua_session = state.aqua_health.snapshot();
    let mut health = json!({
        "ok": true,
        "allowed": stranger.is_none(),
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
    });
    if let Some(facts) = health.as_object_mut().filter(|_| stranger.is_some()) {
        facts.retain(|name, _| HEALTH_FOR_ALL.contains(&name.as_str()));
    }
    Json(health)
}

#[derive(Deserialize, Default)]
struct PrepareAquaRespawnReq {
    #[serde(default)]
    reason: Option<String>,
}

async fn prepare_aqua_respawn_api(State(state): State<Arc<AppState>>, body: Option<Json<PrepareAquaRespawnReq>>) -> Json<Value> {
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
struct PrepareUpdateRestartReq {
    #[serde(default)]
    target_version: Option<String>,
}

async fn prepare_update_restart_api(State(state): State<Arc<AppState>>, body: Option<Json<PrepareUpdateRestartReq>>) -> Json<Value> {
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

fn normalize_preferred_pool(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
}

fn provider_matches_pool(provider_id: &str, pool: &str) -> bool {
    let p = provider_id.to_lowercase();
    let q = pool.to_lowercase();
    p == q || p.starts_with(&q)
}

async fn resolve_live_frontier_orchestrator(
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

async fn orchestrator_resolve_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let cfg = load_user_settings();
    match resolve_live_frontier_orchestrator(&state, &cfg.model_governance, &cfg.harness.default_effort, None, None, None).await {
        Ok(rec) => Json(json!({ "ok": true, "resolved": rec })).into_response(),
        Err(err) => Json(json!({ "ok": false, "resolved": null, "error": err })).into_response(),
    }
}

async fn sandbox_status_api() -> Json<Value> {
    Json(json!(nb_providers::sandbox::sandbox_status()))
}

/// Counts all that is kept for training, so it is off the threads that answer everyone else.
pub(crate) async fn training_now(state: &AppState) -> nb_training::DriveSyncStatus {
    let training = state.training.clone();
    tokio::task::spawn_blocking(move || training.status()).await.expect("the training status")
}

#[derive(Deserialize)]
struct StatusQuery {
    /// Leaves out what is left of the subscriptions and accounts until that is known. Asking takes seconds after a start.
    #[serde(default)]
    at_once: bool,
}

async fn system_status(State(state): State<Arc<AppState>>, Query(q): Query<StatusQuery>) -> Json<Value> {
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
        "active_browser_sessions": browser_sessions.iter().filter(|tab| tab.beside.is_none()).count(),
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

async fn list_agents(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({ "agents": state.roster }))
}

#[derive(Deserialize)]
struct SwitchyardReq {
    role: AgentRole,
    prompt: String,
    failed_attempts: Option<u32>,
}

async fn switchyard_route_api(State(state): State<Arc<AppState>>, Json(req): Json<SwitchyardReq>) -> Json<Value> {
    let status = fetch_live_status_cached(&state).await;
    let providers = state.providers.read().expect("providers lock").clone();
    let gov = load_user_settings().model_governance;
    let rec = recommend_route(req.role, &req.prompt, req.failed_attempts.unwrap_or(0), &status, &providers, &gov);
    Json(json!({ "recommendation": rec }))
}

async fn resolve_live_persistent_orchestrator(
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
fn harness_capabilities_for(p: &ProviderInstanceConfig) -> Value {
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

fn with_capabilities(providers: Vec<ProviderInstanceConfig>) -> Vec<Value> {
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

async fn list_providers(State(state): State<Arc<AppState>>) -> Json<Value> {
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

fn canonical_model_for(provider_id: &str, raw_model: &str) -> String {
    let clean = nb_core::sanitize_model_id(raw_model);
    if provider_id == "cursor" && clean.eq_ignore_ascii_case("default") {
        return "auto".into();
    }
    clean
}

#[derive(Deserialize)]
struct AskedModels {
    /// The model to find out more about, when its agent has not described it yet.
    describe: Option<String>,
}

async fn list_provider_models(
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
struct ListProjectsQuery {
    #[serde(default)]
    hidden: bool,
}

async fn list_projects(State(state): State<Arc<AppState>>, asker: Asker, Query(q): Query<ListProjectsQuery>) -> impl IntoResponse {
    match if q.hidden { state.store.list_hidden_projects() } else { state.store.list_projects() } {
        Ok(mut projects) => {
            projects.retain(|project| asker.stays_in(&project.id).is_ok());
            Json(json!({ "projects": projects })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

/// A repository NB Code made came without settings from anyone else.
async fn allow_git_programs(root: &std::path::Path) {
    let folder = root.to_path_buf();
    if let Err(e) = tokio::task::spawn_blocking(move || nb_core::git::allow([&*folder])).await.map_err(Into::into).flatten() {
        tracing::warn!("Git hooks and filters stay off in {}: {e:#}", root.display());
    }
}

#[derive(Deserialize)]
struct CreateProjectReq {
    title: String,
    workspace_root: String,
    default_provider: Option<String>,
    default_model: Option<String>,
    default_effort: Option<String>,
    autonomy_policy: Option<AutonomyPolicy>,
    #[serde(default)]
    sandbox_mode: Option<SandboxMode>,
    master_enabled: Option<bool>,
    pinned: Option<bool>,
    profile_id: Option<String>,
    #[serde(default)]
    create_dir: bool,
    #[serde(default)]
    init_git: bool,
    /// Clone this repository into `workspace_root`.
    clone_url: Option<String>,
    #[serde(default)]
    target_host: Option<String>,
}

/// Written out directly: with thousands of threads, building it as a `Value` first takes most of the time.
#[derive(serde::Serialize)]
struct WorkspaceTree<'a> {
    nodes: &'a [nb_core::ProjectTreeNode],
    profiles: &'a [nb_core::WorkspaceProfile],
    active_profile_id: Option<&'a str>,
    default_thread_host: &'a str,
    project_sort: Option<&'a str>,
    project_order: &'a [String],
    /// The rows name their models, and must not wait for the status to do it.
    model_names: BTreeMap<String, String>,
    own_models: Option<&'a nb_core::OwnModels>,
}

async fn workspace_tree(State(state): State<Arc<AppState>>, asker: Asker, headers: axum::http::HeaderMap) -> impl IntoResponse {
    match state.store.list_workspace_tree() {
        Ok(mut nodes) => {
            nodes.retain(|node| asker.stays_in(&node.project.id).is_ok());
            {
                let at_work = crate::check_in::at_work(&state);
                let live = state.live_threads.read().expect("live_threads lock");
                for node in &mut nodes {
                    node.project.default_provider = canonical_provider_id(&state, &node.project.default_provider);
                    node.project.default_model = canonical_model_for(&node.project.default_provider, &node.project.default_model);
                    let mut active_count = 0usize;
                    for tn in &mut node.threads {
                        tn.left_running = nb_providers::left_running(&tn.thread.id).into_iter().map(|task| task.what).collect();
                        tn.thread.provider_id = canonical_provider_id(&state, &tn.thread.provider_id);
                        tn.thread.model = canonical_model_for(&tn.thread.provider_id, &tn.thread.model);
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
            let mut in_use = std::collections::HashSet::new();
            let returned = state.alerts.came_into_view();
            for node in nodes.iter().filter(|node| node.project.id != nb_core::organize::NO_PROJECT) {
                if !node.threads.is_empty() {
                    roots_to_scan.push((node.last_touched_at, &node.project.workspace_root));
                }
                let open = node.threads.iter().filter(|tn| tn.thread.status == "active");
                roots_to_scan.extend(open.filter_map(|tn| Some((tn.thread.updated_at, tn.thread.worktree_path.as_ref()?))));
                for tn in &node.threads {
                    // A helper with a copy of its own changes nothing here.
                    let helped = tn.lanes.iter().any(|lane| is_live(lane) && lane.worktree_path.is_none());
                    let works = helped || tn.live_status == "working" || !tn.left_running.is_empty() || at_work.contains(&tn.thread.id);
                    if works || on_screen.contains(&tn.thread.id) {
                        let own = tn.thread.worktree_path.as_ref().filter(|path| !path.is_empty());
                        in_use.insert(own.unwrap_or(&node.project.workspace_root).clone());
                    }
                }
            }
            roots_to_scan.retain(|(_, root)| !root.is_empty());
            roots_to_scan.sort_unstable_by(|a, b| b.cmp(a));
            let mut seen = std::collections::HashSet::new();
            let roots_to_scan: Vec<String> =
                roots_to_scan.into_iter().filter(|(_, root)| seen.insert(*root)).take(48).map(|(_, root)| root.clone()).collect();

            let mut stats_by_root = std::collections::HashMap::<String, DiffStatSummary>::new();
            let mut join_set = tokio::task::JoinSet::new();
            for root in roots_to_scan {
                let in_use = in_use.contains(&root);
                join_set.spawn(async move {
                    let s = cached_diff_stats(std::path::Path::new(&root), in_use, returned).await;
                    (root, s)
                });
            }
            while let Some(res) = join_set.join_next().await {
                if let Ok((root, summary)) = res {
                    stats_by_root.insert(root, summary);
                }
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
            crate::delivery::json_if_changed(
                &headers,
                &WorkspaceTree {
                    nodes: &nodes,
                    profiles: &cfg.profiles,
                    active_profile_id: cfg.active_profile_id.as_deref(),
                    default_thread_host: &cfg.default_thread_host,
                    project_sort: cfg.sidebar.project_sort.as_deref(),
                    project_order: &cfg.sidebar.project_order,
                    model_names: crate::coding_agents::model_names(),
                    own_models: cfg.own_models.as_ref(),
                },
            )
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

/// Without the space around what someone typed, unless there is a file or folder that is really called that.
fn typed_path(raw: &str, exists: impl Fn(&std::path::Path) -> bool) -> &str {
    if std::path::Path::new(raw).is_absolute() && exists(std::path::Path::new(raw)) { raw } else { raw.trim() }
}

fn expand_local_path(raw: &str) -> String {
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

async fn create_project(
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
struct PinProjectReq {
    pinned: bool,
}

async fn pin_project(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<PinProjectReq>) -> impl IntoResponse {
    match state.store.set_project_pinned(&id, req.pinned) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct RenameProjectReq {
    title: String,
}

async fn rename_project(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<RenameProjectReq>) -> Response {
    let title = req.title.trim();
    if title.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "A project needs a name.");
    }
    match state.store.set_project_title(&id, title) {
        Ok(()) => Json(json!({ "ok": true, "title": title })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// It works in the project folder, also where the person has chosen a container for the project's chats.
const ONLY_A_PERSON_HAS_A_MASTER: &str = "Only a person can choose a project's Master.";

#[derive(Deserialize)]
struct SetMasterReq {
    /// The thread that becomes the Master. Without one, the project's own is opened or made.
    thread_id: Option<String>,
}

async fn set_master(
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

async fn enable_master(State(state): State<Arc<AppState>>, Path(id): Path<String>, ByAgent(by_agent): ByAgent) -> Response {
    if by_agent {
        return fail(StatusCode::FORBIDDEN, ONLY_A_PERSON_HAS_A_MASTER);
    }
    match state.store.enable_project_master(&id) {
        Ok(thread) => Json(json!({ "thread": thread })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn disable_master(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    match state.store.disable_project_master(&id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct ListThreadsQuery {
    status: Option<String>,
}

async fn list_project_threads(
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
struct CreateThreadReq {
    kind: Option<ThreadKind>,
    title: Option<String>,
    provider_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    target_host: Option<String>,
    /// `worktree` for a copy of its own, or `boat` or `container` for one that works there.
    workspace_mode: Option<String>,
    /// Where it works, with the details of that place.
    environment: Option<Environment>,
    base_branch: Option<String>,
    mode: Option<TurnMode>,
    agent_mode: Option<String>,
    speed: Option<String>,
    /// The thread whose agent opens this one, and leads it from then on.
    led_by: Option<String>,
}

/// Refuses to let an agent that uses NB Code's own window lift a thread's limits or spend more.
fn keep_mode_and_speed(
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

async fn create_project_thread(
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
    let new = NewThread {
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
            }
            state.emit_ws_event(&thread.id, &id, json!({ "type": "thread_updated" }));
            Json(json!({ "thread": thread })).into_response()
        }
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// A provider, a model and an effort. What is left out is as usual.
type NewRoute = (Option<String>, Option<String>, Option<String>);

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
fn has_run_out(limits: &ClusterAndSubStatus, provider_id: &str, model: &str, now: chrono::DateTime<Utc>) -> bool {
    let pool = limits.pools.iter().find(|pool| pool.pool == provider_id);
    pool.is_some_and(|pool| pool.is_used_up(now) || pool.is_model_used_up(model, now))
}

#[derive(Deserialize)]
struct UpdateThreadReq {
    title: Option<String>,
    status: Option<String>,
    provider_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    target_host: Option<String>,
    mode: Option<TurnMode>,
    /// One of the modes only the thread's agent has, or empty for its usual one.
    agent_mode: Option<String>,
    /// One of the model's own speeds, or empty for the usual one.
    speed: Option<String>,
    /// Positive number sets explicit context window override; `0` or `-1` resets to model default.
    context_window_override: Option<i64>,
    /// Where its agent runs from the next reply on: `boat`, or empty for this computer.
    runs_on: Option<String>,
    /// The sandbox of this chat, or empty for the one of its project.
    sandbox_mode: Option<String>,
}

async fn update_thread_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    by: ByAgent,
    Json(req): Json<UpdateThreadReq>,
) -> impl IntoResponse {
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
        updated = match crate::environments::change(&state, &thread_id, to, false).await {
            Ok(thread) => thread,
            Err((status, why)) => return fail(status, why),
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
struct ThreadStateQuery {
    limit: Option<usize>,
    /// Return the page of messages just older than this one.
    before: Option<String>,
    /// `brief` leaves out what tools answered. `message_tools_api` has it.
    tools: Option<String>,
}

/// What tools were given and answered is most of a long thread and rarely opened, so the page asks for it when it is.
/// Until then it gets enough to name each step.
fn without_tool_output(metadata_json: &str) -> Option<String> {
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

async fn message_tools_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    match state.store.get_message(&id) {
        Ok(Some(message)) => {
            let metadata: Value = serde_json::from_str(&message.metadata_json).unwrap_or_default();
            Json(json!({ "tools": metadata.get("tools").and_then(Value::as_array).cloned().unwrap_or_default() })).into_response()
        }
        Ok(None) => (StatusCode::NOT_FOUND, Json(json!({ "error": "message not found" }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

fn thread_unreadable(error: &anyhow::Error) -> axum::response::Response {
    tracing::warn!("a thread could not be read: {error:#}");
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "This thread could not be read just now" }))).into_response()
}

async fn thread_state_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Query(q): Query<ThreadStateQuery>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    // "Not found" makes the app leave the thread, so only one that is really gone may be called that.
    let mut thread = match state.store.get_thread(&thread_id) {
        Ok(Some(thread)) => thread,
        Ok(None) => return (StatusCode::NOT_FOUND, Json(json!({ "error": "thread not found" }))).into_response(),
        Err(error) => return thread_unreadable(&error),
    };
    thread.provider_id = canonical_provider_id(&state, &thread.provider_id);
    thread.model = canonical_model_for(&thread.provider_id, &thread.model);
    let mut project = match state.store.get_project(&thread.project_id) {
        Ok(Some(project)) => project,
        Ok(None) => return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response(),
        Err(error) => return thread_unreadable(&error),
    };
    project.default_provider = canonical_provider_id(&state, &project.default_provider);
    project.default_model = canonical_model_for(&project.default_provider, &project.default_model);
    let Ok(epoch) = state.store.get_active_epoch(&project.id) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "epoch error" }))).into_response();
    };
    let epochs = state.store.list_epochs(&project.id).unwrap_or_default();
    // Asked before the messages are read, so that a reply which is not among them is one that still ends.
    let still_runs = state.turn_runs(&thread.id);
    let lim = q.limit.unwrap_or(60).clamp(10, 500);
    let fetch_lim = lim + 1;
    let mut timeline = if let Some(before) = &q.before {
        state.store.list_thread_timeline_before(&thread.id, before, fetch_lim).unwrap_or_default()
    } else if thread.kind == ThreadKind::Master {
        let by_thread = state.store.list_thread_timeline(&thread.id, fetch_lim).unwrap_or_default();
        if by_thread.is_empty() { state.store.list_unthreaded_timeline(&project.id, fetch_lim).unwrap_or_default() } else { by_thread }
    } else {
        state.store.list_thread_timeline(&thread.id, fetch_lim).unwrap_or_default()
    };
    let has_more = timeline.len() > lim;
    if has_more {
        let drop_n = timeline.len() - lim;
        timeline.drain(0..drop_n);
    }
    if q.tools.as_deref() == Some("brief") {
        for item in &mut timeline {
            if let Some(brief) = without_tool_output(&item.metadata_json) {
                item.metadata_json = brief;
            }
        }
    }
    if q.before.is_none() {
        state.add_unsaved(&mut timeline, |message| message.lane_id.is_none() && message.thread_id.as_ref() == Some(&thread.id));
    }
    let (turns, tokens_in, tokens_out, cached_tokens) = state.store.thread_usage(&thread.id).unwrap_or_default();
    let findings = state.store.list_findings(&project.id).unwrap_or_default();
    let lanes = state.store.list_lanes_for_thread(&project.id, &thread.id).unwrap_or_default();
    let approvals = state.store.list_pending_approvals().unwrap_or_default();
    let (radar, pack) = match build_master_pack_cached(&state, &project).await {
        Ok(x) => x,
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
    };

    let board = state.store.get_master_board(&project.id).ok();
    let queued_thoughts = state.store.list_queued_thoughts_for_thread(&project.id, &thread.id).unwrap_or_default();
    let active_run = state.get_active_run(&thread.id).or_else(|| state.question_without_run(&thread.id));
    let background = nb_providers::left_running(&thread.id);
    let checkpoints = state.store.list_checkpoints(&thread.id, 40).unwrap_or_default();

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
        "goal": state.store.goal(&thread.id).ok().flatten(),
        "retry": crate::retries::for_page(&state, &thread.id),
        "active_plan": state.store.latest_plan_for_thread(&thread.id).ok().flatten(),
        "arena_id": state.store.find_arena_by_candidate_thread(&thread.id).ok().flatten().map(|a| a.id),
    });
    crate::delivery::json_if_changed(&headers, &body)
}

pub struct SpawnedTurnMeta {
    thread_id: String,
    project_id: String,
    provider_id: String,
    model: String,
    effort: String,
}

#[derive(Deserialize)]
struct EventsQuery {
    /// The page wants `PackedEvents`. A page from before an update, or in an older browser, doesn't ask, and gets text.
    /// If the pieces ever change, this needs another name, so that a page and a daemon of different ages use text.
    #[serde(default)]
    pieces: bool,
}

/// A window that takes nothing for this long is gone or asleep. Pages give up a connection after 45 seconds
/// without an event, so this one is of no use to anybody, and until it ends it keeps its memory.
const STALLED: std::time::Duration = std::time::Duration::from_secs(60);

async fn events_ws_api(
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
        loop {
            let text = tokio::select! {
                ev = rx.recv() => {
                    match ev {
                        Ok(val) => val,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            json!({ "thread_id": "", "project_id": "", "event": { "type": "resync" } })
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                () = &mut ended => break,
                // A message, because pages never see protocol pings. Their absence tells a page
                // that the connection died, for instance while the computer slept.
                _ = ping_interval.tick() => json!({ "thread_id": "", "project_id": "", "event": { "type": "ping" } }),
                incoming = socket.recv() => {
                    match incoming {
                        Some(Ok(WsMessage::Close(_))) | None => break,
                        Some(Err(_)) => break,
                        // Nobody sits in front of a browser that an agent opened.
                        Some(Ok(WsMessage::Text(report))) if by_agent.is_none() => state.alerts.window_said(window, &report),
                        _ => {}
                    }
                    continue;
                }
            }
            .to_string();
            let message = match &mut packed {
                Some(packed) => match packed.add(text) {
                    Ok(piece) => WsMessage::Binary(piece.into()),
                    Err(_) => break,
                },
                None => WsMessage::Text(text.into()),
            };
            if !matches!(tokio::time::timeout(STALLED, socket.send(message)).await, Ok(Ok(()))) {
                break;
            }
        }
        state.alerts.window_closed(window);
    })
}

/// What a tool that can't take messages mid-turn is told after being stopped to hear one.
/// A resumed session remembers the rest, so only a tool without one needs the recap.
fn interrupted_steer_prompt(task: &str, snap: &crate::orchestrator::ActiveRunSnapshot, steer_text: &str, resumes_session: bool) -> String {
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

async fn steer_thread_api(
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
    steer(state, thread, by, req).await
}

/// Gives a message to the agent at work. `steer_thread_api` has listened to it before: what comes from the queue can be of
/// another thread, and was listened to when it was put there.
async fn steer(
    state: Arc<AppState>,
    thread: nb_core::Thread,
    by: ByAgent,
    req: MasterMessageReq,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)> {
    let (thread_id, steer_text) = (thread.id.clone(), req.content.trim().to_string());
    let is_by_agent = by.0 || req.by_agent;
    if let Some(done) = named_agents_answer(&state, &thread_id, &steer_text, is_by_agent).await {
        return done;
    }
    let _kept_first = if is_by_agent { None } else { person_goes_on(&state, &thread_id) };

    // Nothing to steer: it is a normal message.
    let Some(active_steer) = state.get_run_steering(&thread_id) else {
        let sent = send_or_queue(&state, &thread_id, req).await?;
        return Ok(sent_reply(&state, &thread_id, sent, "started"));
    };

    // Where the agent can take a message mid-turn, it gets one: nothing is stopped and nothing is lost.
    if active_steer.supports_live_inject && !runs_on_an_old_codex(&state, &thread_id) {
        if is_by_agent && let Some(why) = why_an_agent_waits(&state, &thread, &steer_text) {
            return Ok(next_with_reason(&state, &thread_id, send_or_queue(&state, &thread_id, req).await?, why));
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
            metadata_json: json!({ "kind": "steer", "mode": "live_inject", "hands_back": active_steer.hands_back }).to_string(),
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
            let sent = send_or_queue(&state, &thread_id, req).await?;
            return Ok(sent_reply(&state, &thread_id, sent, "started"));
        }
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
        return Ok(next_with_reason(&state, &thread_id, send_or_queue(&state, &thread_id, req).await?, &why));
    }

    // Before anything is stopped, because a model that isn't there would leave the thread with neither.
    reroute(&state, &thread, &req)?;
    // The others (Grok, Cursor and an old Codex) have to be stopped and resumed. What they had
    // written and done is saved first.
    let Some((s, Some(active_steer))) = state.stop_run(&thread_id) else {
        let sent = send_or_queue(&state, &thread_id, req).await?;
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
        details: json!({ "kind": "steer", "mode": "checkpoint_handoff" }),
        task: format!("{}\n\n{steer_text}", active_steer.original_prompt.trim()),
    };
    let sent = match spawn_thread_turn_with(state.clone(), thread_id.clone(), handoff_req, None, bubble).await {
        Err((StatusCode::CONFLICT | StatusCode::LOCKED, _)) => {
            queue_message(&state, &thread.project_id, &thread_id, &steer_text).await?;
            None
        }
        started => Some(started?),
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
fn why_an_agent_waits(state: &AppState, thread: &nb_core::Thread, message: &str) -> Option<&'static str> {
    if state.get_run_steering(&thread.id).is_some_and(|run| run.inbox.lock().expect("steering inbox lock").is_yes_for_reply()) {
        return Some("The person allowed something for the rest of this reply. That was for their own request, so this message is next.");
    }
    let folder = state.store.get_project(&thread.project_id).ok().flatten().map(|project| project.workspace_root);
    crate::fleet_harness::starts_with_command(message, folder.as_deref())
        .then_some("A command needs a reply of its own, so this one is next.")
}

fn next_with_reason(state: &AppState, thread_id: &str, sent: Option<SpawnedTurnMeta>, why: &str) -> (StatusCode, Json<Value>) {
    let (status, Json(mut reply)) = sent_reply(state, thread_id, sent, "started");
    if reply["mode"] == "queued" {
        reply["why"] = why.into();
    }
    (status, Json(reply))
}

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

fn tell_that_it_changed(state: &AppState, thread_id: &str) {
    if let Ok(Some(thread)) = state.store.get_thread(thread_id) {
        state.emit_ws_event(thread_id, &thread.project_id, json!({ "type": "thread_updated" }));
    }
}

/// Gives a message to the agents it names. In a chat the person stopped only their own message does that, and leaves the
/// chat's own agent stopped.
async fn named_agents_answer(state: &Arc<AppState>, thread_id: &str, message: &str, is_by_agent: bool) -> Option<crate::goals::Reply> {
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
    queue_message(state, &project_id, thread_id, &content).await?;
    Ok(None)
}

/// Held from the end of a reply until its queue is sent. The files are saved in between, which takes a while in a large project.
pub(crate) struct SendingQueue(Arc<AppState>, String);

impl SendingQueue {
    fn of(state: &Arc<AppState>, thread_id: &str) -> Self {
        state.sending_queues.write().expect("sending_queues lock").insert(thread_id.into());
        Self(state.clone(), thread_id.into())
    }
}

impl Drop for SendingQueue {
    fn drop(&mut self) {
        self.0.sending_queues.write().expect("sending_queues lock").remove(&self.1);
    }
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

fn sent_reply(state: &AppState, thread_id: &str, sent: Option<SpawnedTurnMeta>, mode: &str) -> (StatusCode, Json<Value>) {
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
async fn queue_message_with(
    state: &Arc<AppState>,
    project_id: &str,
    thread_id: &str,
    content: &str,
    route: MasterMessageReq,
) -> Result<(nb_core::QueuedThought, Option<SpawnedTurnMeta>), (StatusCode, Json<Value>)> {
    let thought = state
        .store
        .enqueue_thought(project_id, thread_id, content)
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
async fn send_queued(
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
        let content = if thread.kind == ThreadKind::Master && crate::goals::command(&items[0].content).is_none() {
            let list: Vec<String> = crate::fleet_harness::with_senders(&items).iter().map(|message| format!("- {message}")).collect();
            format!("[Queued messages captured while you were working — organize and address cleanly]:\n{}", list.join("\n"))
        } else {
            crate::fleet_harness::with_senders(&items).join("\n\n")
        };
        let req = MasterMessageReq { content, ..route.clone() };
        let message = TurnMessage::Queued(ids.clone());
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

/// Sends the queue now: as the next message, or to the agent at work. What can't go out stays queued.
async fn send_queue_now_api(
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

async fn steer_with_queue(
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
        let content = crate::fleet_harness::with_senders(&queued[..end]).join("\n\n");
        let message = MasterMessageReq { content, ..req.clone() };
        sent = steer(state.clone(), thread.clone(), by, message).await;
        if sent.is_err() {
            break;
        }
        state.store.end_taken_thoughts(&queued[..end]).map_err(failed)?;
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
struct StopReq {
    /// Also every thread below it, and the subagents of all of them.
    #[serde(default)]
    cascade: bool,
    #[serde(default)]
    stopped_by: StoppedBy,
}

async fn stop_thread_api(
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
        for id in &all {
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

fn by_name(by: StoppedBy) -> &'static str {
    match by {
        StoppedBy::Person => "person",
        StoppedBy::Leader => "leader",
    }
}

async fn thread_message_async(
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
    if let Some(done) = named_agents_answer(&state, &thread_id, &req.content, is_by_agent).await {
        return done;
    }
    let _kept_first = if is_by_agent { None } else { person_goes_on(&state, &thread_id) };
    let sent = send_or_queue(&state, &thread_id, req).await?;
    Ok(sent_reply(&state, &thread_id, sent, "started"))
}

async fn thread_message_sse(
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
    Queued(Vec<String>),
}

/// Everything one turn needs once its message is saved.
struct ThreadRun {
    state: Arc<AppState>,
    run_id: u64,
    thread: nb_core::Thread,
    project: Project,
    epoch: nb_core::Epoch,
    provider: ProviderInstanceConfig,
    model: String,
    effort: String,
    is_orchestrator: bool,
    req: MasterMessageReq,
    user_msg_id: String,
    task: String,
    goal: Option<nb_core::goals::Goal>,
    effective_workspace_root: String,
    thread_items: Vec<TimelineItem>,
    steering_inbox: nb_providers::SteeringInbox,
    /// Otherwise a command-line agent does, with a conversation of its own.
    nb_code_runs_the_turn: bool,
    /// A provider had refused the turn before this one.
    tries_again: bool,
    /// Nobody said anything: something the agent left running has ended, and it goes on.
    goes_on: bool,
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
        let new_goal = crate::goals::from_message(&thread, &req.content)
            .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))))?;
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
            TurnMessage::Queued(_) => false,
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
        let (provider, model, effort) = if is_persistent_orch {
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
        let _ =
            state.store.update_thread(&thread.id, None, None, Some(&persisted_provider_id), Some(&persisted_model), Some(&effort), None);

        let queued_ids = match &message {
            TurnMessage::Queued(ids) => ids.clone(),
            _ => Vec::new(),
        };
        let (shown_text, shown_details, task) = match message {
            TurnMessage::Shown { text, details, task } => (text, details, task),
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
        // First, so that a crash right after the message is saved can't leave it without a word about its reply.
        state.save_running_turn(&thread.id, run_id);
        let saved = state.store.send_queued_thoughts(&queued_ids, &user_item);
        if !matches!(saved, Ok(true)) {
            state.end_run(&thread.id, run_id);
            let error = match saved {
                Err(e) => format!("Your message could not be saved: {e}"),
                Ok(_) => "The queue changed in another window.".into(),
            };
            return Err((StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": error }))));
        }
        if !tries_again {
            // This message is newer than what waits for another try, and takes its place.
            let _ = state.store.forget_retry(&thread.id);
        } else if let Some(goal) = state.store.retry(&thread.id).ok().flatten().and_then(|retry| retry.why.goal) {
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
        state.save_running_turn(&thread.id, run_id);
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
        let task = tokio::spawn(async move {
            if started.await.is_ok() {
                run_thread_turn(run, sse_forward).await;
            }
        });
        if state.open_run(&meta.thread_id, run_id, steering, task.abort_handle()) {
            let _ = start.send(());
        } else if !state.is_busy(&meta.thread_id) {
            state.clear_thread_activity(&meta.thread_id);
            state.emit_ws_event(&meta.thread_id, &meta.project_id, json!({ "type": "stopped" }));
        }
        Ok(meta)
    })
}

async fn run_thread_turn(run: ThreadRun, sse_forward: Option<mpsc::Sender<StreamEvent>>) {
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
        tool_chars = json!(model_req.tools).to_string().len();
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
async fn prepare_thread_turn(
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
    let mut earlier_summary = None;
    for item in run.thread_items.iter().cloned() {
        match item.role.as_str() {
            "summary" => earlier_summary = Some(item.content),
            "user" | "assistant" => messages.push(ChatMessage {
                content: item.told().into_owned(),
                role: item.role,
                reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }),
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

/// Passes a turn's events to the page and keeps the live copy of its reply up to date.
async fn pump_turn_events(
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
        if !pending_r.is_empty() {
            let chunk = std::mem::take(pending_r);
            let ev = StreamEvent::ReasoningDelta { text: chunk };
            st.record_active_event_for_run(tid, run_id, &ev);
            if let Ok(val) = serde_json::to_value(&ev) {
                st.emit_ws_event(tid, pid, val);
            }
        }
        if !pending_t.is_empty() {
            let chunk = std::mem::take(pending_t);
            let ev = StreamEvent::TextDelta { text: chunk };
            st.record_active_event_for_run(tid, run_id, &ev);
            if let Ok(val) = serde_json::to_value(&ev) {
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
                        // A step may have changed files. This counts the lines again if the last time is a while ago, and tells
                        // the windows of another number.
                        if matches!(other, StreamEvent::ToolResult { .. }) && pump_state.alerts.any_window() {
                            let _ = cached_diff_stats(&folder, true, None).await;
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
async fn finish_thread_turn(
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
    let _ = crate::git_diff::cached_diff_stats(workspace, false, None).await;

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
fn take_saved_part(outcome: &mut TurnOutcome, snap: &crate::orchestrator::ActiveRunSnapshot) -> TurnOutcome {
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
fn asks_the_user(reply: &str) -> bool {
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
fn reply_text(outcome: &TurnOutcome, awaiting_approval: bool) -> String {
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
fn interrupted_reply(base: TimelineItem, snap: &crate::orchestrator::ActiveRunSnapshot, failure: &TurnFailure) -> Vec<TimelineItem> {
    snap.with_thoughts(TimelineItem {
        content: format!("{}\n\n⚠ {}", snap.text.trim(), failure.reason).trim_start().to_string(),
        metadata_json: snap.work(json!({ "plan": snap.plan, "interrupted": true, "session": snap.session, "failure": failure })),
        ..base
    })
}

/// Saves what a turn that ends early had thought, written and done.
async fn save_cut_short(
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

fn unfinished_reply(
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
struct SetProjectIconReq {
    data_url: Option<String>,
    filename: Option<String>,
    path: Option<String>,
    #[serde(default)]
    clear: bool,
}

#[derive(Deserialize)]
pub struct ThreadInputReq {
    pub answer: String,
    #[serde(default)]
    pub request_id: Option<String>,
}

pub async fn submit_thread_input_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Json(req): Json<ThreadInputReq>,
) -> impl IntoResponse {
    let answer = req.answer.trim().to_string();
    if answer.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "answer cannot be empty" }))).into_response();
    }

    // Path A: Active mid-turn `ask_user` waiting on oneshot -> deliver directly in the SAME turn!
    if let Some(resolved) = state.resolve_thread_input(&thread_id, req.request_id.as_deref(), answer.clone()) {
        person_goes_on(&state, &thread_id);
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "mode": "same_turn_input",
                "request_id": resolved.request_id,
            })),
        )
            .into_response();
    }

    // The question was answered in another window or nobody waits for it any more. A new turn would
    // answer something that is no longer asked.
    if req.request_id.is_some() {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": "This question is no longer open. It was already answered, or the agent moved on." })),
        )
            .into_response();
    }

    // Path B: the last reply ended in a question -> the answer is the next message.
    let cont_req = MasterMessageReq { content: answer, ..Default::default() };
    let _kept_first = person_goes_on(&state, &thread_id);
    match send_or_queue(&state, &thread_id, cont_req).await {
        Ok(sent) => sent_reply(&state, &thread_id, sent, "reply_turn").into_response(),
        Err((code, msg)) => (code, msg).into_response(),
    }
}

#[derive(Deserialize)]
struct ThreadAskUserReq {
    question: String,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default)]
    placeholder: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
}

/// Puts a question in a chat and waits for the answer, which is `None` when the question was closed without one.
pub async fn ask_in_chat(
    state: &Arc<AppState>,
    thread_id: &str,
    question: String,
    options: Vec<String>,
    placeholder: Option<String>,
    limit: Duration,
) -> (String, Result<Option<String>, tokio::time::error::Elapsed>) {
    let _turn = state.question_turn(thread_id).await;
    let (prompt, answer) = state.request_thread_input(thread_id, question, options, placeholder);
    let open = crate::orchestrator::OpenQuestion { state: state.clone(), prompt };
    let prompt = &open.prompt;
    state.set_thread_activity(thread_id, "input", "Needs your input");
    let project_id = state.store.get_thread(thread_id).ok().flatten().map(|t| t.project_id).unwrap_or_default();
    state.emit_ws_event(
        thread_id,
        &project_id,
        json!({
            "type": "user_input_required",
            "request_id": prompt.request_id,
            "question": prompt.question,
            "options": prompt.options,
            "placeholder": prompt.placeholder,
        }),
    );
    (prompt.request_id.clone(), tokio::time::timeout(limit, answer).await.map(Result::ok))
}

async fn thread_ask_user_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Json(req): Json<ThreadAskUserReq>,
) -> impl IntoResponse {
    let question = req.question.trim().to_string();
    if question.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "question cannot be empty" }))).into_response();
    }
    if !matches!(state.store.get_thread(&thread_id), Ok(Some(_))) {
        return fail(StatusCode::NOT_FOUND, "thread not found");
    }
    let limit = Duration::from_secs(req.timeout_secs.unwrap_or(300).clamp(10, 600));
    let (request_id, answer) = ask_in_chat(&state, &thread_id, question, req.options, req.placeholder, limit).await;
    match answer {
        Ok(Some(answer)) => Json(json!({
            "ok": true,
            "status": "answered",
            "request_id": request_id,
            "answer": answer,
        }))
        .into_response(),
        Ok(None) => Json(json!({
            "ok": false,
            "status": "cancelled",
            "request_id": request_id,
        }))
        .into_response(),
        Err(_) => (
            StatusCode::REQUEST_TIMEOUT,
            Json(json!({
                "ok": false,
                "status": "timeout",
                "request_id": request_id,
                "error": "Timed out waiting for user answer",
            })),
        )
            .into_response(),
    }
}

#[derive(Deserialize, Default)]
struct SecretsListQuery {
    prefix: Option<String>,
}

async fn secrets_list_api(Query(q): Query<SecretsListQuery>) -> impl IntoResponse {
    match crate::keychain_vault::list_keychain_entries(q.prefix.as_deref()).await {
        Ok(entries) => Json(json!({ "entries": entries, "store": nb_core::keychain::store_name() })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct SecretStoreReq {
    service: String,
    #[serde(default)]
    account: Option<String>,
    secret: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    env_var: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    portal_url: Option<String>,
}

async fn secret_store_api(State(state): State<Arc<AppState>>, Json(req): Json<SecretStoreReq>) -> impl IntoResponse {
    let account = req.account.as_deref().unwrap_or("default");
    match crate::keychain_vault::store_keychain_secret(
        &req.service,
        account,
        &req.secret,
        req.label.as_deref(),
        req.env_var.as_deref(),
        req.reason.as_deref(),
        req.portal_url.as_deref(),
    )
    .await
    {
        Ok(res) => Json(res).into_response(),
        Err(e) => {
            let msg = e.to_string();
            state.aqua_health.record_if_sec_trust_fault("keychain_store", &msg);
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": msg }))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct SecretDeleteQuery {
    service: String,
    #[serde(default)]
    account: Option<String>,
}

async fn secret_delete_api(State(state): State<Arc<AppState>>, Query(q): Query<SecretDeleteQuery>) -> impl IntoResponse {
    let account = q.account.as_deref().unwrap_or("default");
    match crate::keychain_vault::delete_keychain_secret(&q.service, account).await {
        Ok(ok) => Json(json!({ "ok": ok })).into_response(),
        Err(e) => {
            let msg = e.to_string();
            state.aqua_health.record_if_sec_trust_fault("keychain_delete", &msg);
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": msg }))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct SecretVerifyReq {
    service: String,
    #[serde(default)]
    account: Option<String>,
}

async fn secret_verify_api(State(state): State<Arc<AppState>>, Json(req): Json<SecretVerifyReq>) -> impl IntoResponse {
    let account = req.account.as_deref().unwrap_or("default");
    let res = crate::keychain_vault::verify_keychain_secret(&req.service, account).await;
    if !res.ok {
        state.aqua_health.record_if_sec_trust_fault("keychain_verify", &res.message);
    }
    Json(res)
}

async fn secret_run_api(
    State(state): State<Arc<AppState>>,
    asker: Asker,
    Json(mut req): Json<crate::keychain_vault::SecretRunReq>,
) -> impl IntoResponse {
    let (folder, ports) = match crate::project_keys::prepare(&state, &mut req) {
        Ok(place) => place,
        Err(e) => return fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    };
    // A model that NB Code runs itself names its chat only here.
    let mode = asker.0.max(Asker::who_works_for(&state, req.thread_id.as_deref(), req.lane_id.as_deref()).0);
    if mode.is_active()
        && let Err(e) = crate::project_keys::ask_for_others(&state, &req).await
    {
        return fail(StatusCode::FORBIDDEN, format!("{e:#}"));
    }
    match crate::keychain_vault::run_command_with_keychain_secrets(req, SandboxPolicy::new(mode, folder).with_ports(ports)).await {
        Ok(out) => Json(out).into_response(),
        Err(e) => {
            let msg = e.to_string();
            state.aqua_health.record_if_sec_trust_fault("keychain_run", &msg);
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": msg }))).into_response()
        }
    }
}

async fn secret_prompts_list_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(json!({ "prompts": state.keychain_hub.list_pending() }))
}

const KEY_NEEDED: &str = "A key is needed";

/// The person entered a key that an agent asked for. The project it works in has it from now on.
fn keep_for_project(prompt: &crate::keychain_vault::SecretPromptRequest) {
    let Some(project) = &prompt.for_project else { return };
    let fields = prompt.fields.iter().filter_map(|field| field.env_var.as_ref());
    for env_var in fields.chain(prompt.env_var.as_ref().filter(|_| prompt.fields.is_empty())) {
        if let Err(e) = crate::project_keys::link(project, env_var) {
            tracing::warn!("a new key was not given to its project: {e:#}");
        }
    }
}

/// Takes a request for a key off every screen once nobody waits for it: answered, timed out or cut off.
struct OpenKeyRequest {
    state: Arc<AppState>,
    thread_id: String,
    project_id: String,
    prompt_id: String,
}

impl Drop for OpenKeyRequest {
    fn drop(&mut self) {
        let event = json!({ "type": "secret_prompt_resolved", "prompt_id": self.prompt_id, "status": "closed" });
        self.state.emit_ws_event(&self.thread_id, &self.project_id, event);
    }
}

async fn secret_prompt_create_api(
    State(state): State<Arc<AppState>>,
    Json(mut req): Json<crate::keychain_vault::CreateSecretPromptReq>,
) -> impl IntoResponse {
    match crate::project_keys::project_asking(&state, req.thread_id.as_deref(), req.lane_id.as_deref()) {
        Ok(project) => req.for_project = project,
        Err(e) => return fail(StatusCode::FORBIDDEN, format!("{e:#}")),
    }
    req.project_title = req.for_project.as_deref().and_then(|id| state.store.get_project(id).ok().flatten()).map(|project| project.title);
    let tid = req.thread_id.clone().unwrap_or_default();
    let pid = req.project_id.clone().unwrap_or_default();
    let st_emit = state.clone();
    let tid_emit = tid.clone();
    let pid_emit = pid.clone();
    let mut open = None;
    let before = state.live_threads.read().expect("live_threads lock").get(&tid).cloned();
    let res = state
        .keychain_hub
        .request_secret(req, |prompt| {
            open = Some(OpenKeyRequest {
                state: state.clone(),
                thread_id: tid.clone(),
                project_id: pid.clone(),
                prompt_id: prompt.id.clone(),
            });
            if !tid_emit.is_empty() {
                st_emit.set_thread_activity(&tid_emit, "input", KEY_NEEDED);
            }
            st_emit.emit_ws_event(
                &tid_emit,
                &pid_emit,
                json!({
                    "type": "secret_prompt_requested",
                    "prompt": prompt,
                }),
            );
        })
        .await;
    drop(open);
    if state.live_threads.read().expect("live_threads lock").get(&tid).is_some_and(|(_, detail)| detail == KEY_NEEDED) {
        match before {
            Some((status, detail)) => state.set_thread_activity(&tid, &status, detail),
            None => state.clear_thread_activity(&tid),
        }
    }
    match res {
        Ok(outcome) => Json(outcome).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct SecretPromptSubmitReq {
    values: std::collections::HashMap<String, String>,
}

async fn secret_prompt_submit_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<SecretPromptSubmitReq>,
) -> impl IntoResponse {
    let meta = state.keychain_hub.get_pending(&id);
    match state.keychain_hub.submit_prompt(&id, req.values).await {
        Ok(outcome) => {
            let tid = meta.as_ref().and_then(|m| m.thread_id.as_deref()).unwrap_or("");
            let pid = meta.as_ref().and_then(|m| m.project_id.as_deref()).unwrap_or("");
            if let Some(prompt) = &meta {
                keep_for_project(prompt);
            }
            state.emit_ws_event(
                tid,
                pid,
                json!({
                    "type": "secret_prompt_resolved",
                    "prompt_id": id,
                    "status": outcome.status,
                }),
            );
            Json(outcome).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize, Default)]
struct SecretPromptCancelReq {
    reason: Option<String>,
}

async fn secret_prompt_cancel_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Option<Json<SecretPromptCancelReq>>,
) -> impl IntoResponse {
    let reason = body.and_then(|b| b.0.reason);
    if let Some(cancelled) = state.keychain_hub.cancel_prompt(&id, reason.as_deref()) {
        state.emit_ws_event(
            cancelled.thread_id.as_deref().unwrap_or(""),
            cancelled.project_id.as_deref().unwrap_or(""),
            json!({
                "type": "secret_prompt_resolved",
                "prompt_id": id,
                "status": "cancelled",
            }),
        );
        Json(json!({ "ok": true })).into_response()
    } else {
        (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": "Secret prompt not found" }))).into_response()
    }
}

#[derive(Deserialize, Default)]
struct AckThreadQuery {
    #[serde(default)]
    clear_input: bool,
}

async fn ack_thread_attention_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    Query(q): Query<AckThreadQuery>,
) -> impl IntoResponse {
    state.alerts.looked_at(&thread_id);
    let status = state.live_threads.read().expect("live_threads lock").get(&thread_id).map(|(status, _)| status.clone());
    let cleared = status.is_some_and(|status| crate::organize::is_read_by_looking(&status) || (q.clear_input && status == "input"));
    if cleared {
        state.clear_thread_activity(&thread_id);
    }
    let _ = state.store.forget_wake(&thread_id);
    Json(json!({ "ok": true, "thread_id": thread_id, "cleared": cleared }))
}

async fn project_icon_candidates_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let root = PathBuf::from(&project.workspace_root);
    let rel_probes = [
        "app-icon.png",
        "icon.png",
        "icon.svg",
        "logo.png",
        "logo.svg",
        "favicon.png",
        "favicon.svg",
        "apps/web/src-tauri/app-icon.png",
        "apps/web/src-tauri/icons/128x128.png",
        "apps/web/src-tauri/icons/128x128@2x.png",
        "apps/web/public/icon.png",
        "apps/web/public/logo.png",
        "apps/web/public/favicon.png",
        "apps/web/public/favicon.svg",
        "src-tauri/app-icon.png",
        "src-tauri/icons/128x128.png",
        "assets/icon.png",
        "assets/logo.png",
        "assets/images/icon.png",
        "assets/images/adaptive-icon.png",
        "public/icon.png",
        "public/logo.png",
        "public/favicon.png",
        "public/favicon.svg",
        "resources/icon.png",
        "build/icon.png",
        "static/favicon.png",
        "static/logo.png",
    ];
    let mut found: Vec<Value> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    if root.is_dir() {
        for rel in rel_probes {
            let p = root.join(rel);
            if p.is_file() {
                let s = p.display().to_string();
                if seen.insert(s.clone()) {
                    found.push(json!({ "label": rel, "path": s }));
                }
            }
        }
        // Also scan top-level dir for any *icon* or *logo* image files
        if let Ok(rd) = std::fs::read_dir(&root) {
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_file() {
                    continue;
                }
                let name = p.file_name().and_then(|v| v.to_str()).unwrap_or("").to_ascii_lowercase();
                let is_img = name.ends_with(".png")
                    || name.ends_with(".jpg")
                    || name.ends_with(".jpeg")
                    || name.ends_with(".webp")
                    || name.ends_with(".svg");
                if is_img && (name.contains("icon") || name.contains("logo") || name.contains("brand")) {
                    let s = p.display().to_string();
                    if seen.insert(s.clone()) {
                        found.push(json!({ "label": p.file_name().and_then(|v| v.to_str()).unwrap_or("icon"), "path": s }));
                    }
                }
                if found.len() >= 12 {
                    break;
                }
            }
        }
    }
    Json(json!({ "project_id": id, "candidates": found })).into_response()
}

async fn set_project_icon_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<SetProjectIconReq>,
) -> impl IntoResponse {
    use base64::Engine as _;
    let Ok(Some(_project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let icons_dir = nb_core::nb_home_dir().join("project-icons");
    let _ = std::fs::create_dir_all(&icons_dir);

    let cleanup_old = |dir: &PathBuf, pid: &str, keep: Option<&PathBuf>| {
        if let Ok(rd) = std::fs::read_dir(dir) {
            let prefix = format!("{pid}-");
            for ent in rd.flatten() {
                let p = ent.path();
                if keep.is_some_and(|k| k == &p) {
                    continue;
                }
                if p.file_name().and_then(|v| v.to_str()).is_some_and(|n| n.starts_with(&prefix) || n.starts_with(&format!("{pid}."))) {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    };

    if req.clear {
        cleanup_old(&icons_dir, &id, None);
        return match state.store.set_project_icon(&id, None) {
            Ok(()) => Json(json!({ "ok": true, "project_id": id, "icon_path": Value::Null })).into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
        };
    }

    let ts = Utc::now().timestamp_millis();

    if let Some(data_url) = req.data_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let Some((header, b64)) = data_url.split_once(',') else {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid image data_url" }))).into_response();
        };
        let hdr_lc = header.to_ascii_lowercase();
        let ext: String = if hdr_lc.contains("image/png") {
            "png".into()
        } else if hdr_lc.contains("image/jpeg") || hdr_lc.contains("image/jpg") {
            "jpg".into()
        } else if hdr_lc.contains("image/webp") {
            "webp".into()
        } else if hdr_lc.contains("image/gif") {
            "gif".into()
        } else if hdr_lc.contains("image/svg+xml") {
            "svg".into()
        } else if hdr_lc.contains("image/x-icon") || hdr_lc.contains("image/vnd.microsoft.icon") {
            "ico".into()
        } else {
            req.filename
                .as_deref()
                .and_then(|f| std::path::Path::new(f).extension().and_then(|e| e.to_str()))
                .map(|e| e.to_ascii_lowercase())
                .filter(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "ico"))
                .unwrap_or_else(|| "png".into())
        };
        let bytes = match base64::engine::general_purpose::STANDARD.decode(b64.trim()) {
            Ok(b) => b,
            Err(e) => {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("base64 decode failed: {e}") }))).into_response();
            }
        };
        if bytes.is_empty() || bytes.len() > 8 * 1024 * 1024 {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "image must be between 1 byte and 8 MB" }))).into_response();
        }
        let dest = icons_dir.join(format!("{id}-{ts}.{ext}"));
        if let Err(e) = std::fs::write(&dest, &bytes) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
        cleanup_old(&icons_dir, &id, Some(&dest));
        let dest_str = dest.display().to_string();
        return match state.store.set_project_icon(&id, Some(&dest_str)) {
            Ok(()) => Json(json!({ "ok": true, "project_id": id, "icon_path": dest_str })).into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
        };
    }

    if let Some(raw_path) = req.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let expanded = if let Some(rest) = raw_path.strip_prefix("~/") {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
            PathBuf::from(home).join(rest)
        } else {
            PathBuf::from(raw_path.strip_prefix("file://").unwrap_or(raw_path))
        };
        if !expanded.is_file() {
            return (StatusCode::NOT_FOUND, Json(json!({ "error": format!("icon file not found: {}", expanded.display()) })))
                .into_response();
        }
        let ext = expanded.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "ico" | "avif" | "icns") {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "file must be a supported image (png, jpg, webp, svg, gif, ico)" })))
                .into_response();
        }
        let dest = icons_dir.join(format!("{id}-{ts}.{ext}"));
        if let Err(e) = std::fs::copy(&expanded, &dest) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
        cleanup_old(&icons_dir, &id, Some(&dest));
        let dest_str = dest.display().to_string();
        return match state.store.set_project_icon(&id, Some(&dest_str)) {
            Ok(()) => Json(json!({ "ok": true, "project_id": id, "icon_path": dest_str })).into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
        };
    }

    (StatusCode::BAD_REQUEST, Json(json!({ "error": "provide data_url, path, or clear:true" }))).into_response()
}

#[derive(Deserialize)]
struct UpdateProjectReq {
    default_provider: String,
    default_model: String,
    default_effort: String,
    autonomy_policy: AutonomyPolicy,
    #[serde(default)]
    sandbox_mode: Option<SandboxMode>,
}

/// Refuses to let an agent that uses NB Code's own window change how much agents may do.
fn keep_autonomy(by_agent: Option<axum::Extension<AgentBrowser>>, unchanged: bool) -> Result<(), Response> {
    if by_agent.is_none() || unchanged {
        return Ok(());
    }
    Err(fail(StatusCode::FORBIDDEN, "Only a person can change what agents may do without asking, in their own window."))
}

/// The same for the sandbox, also for an agent that asks through its tools.
fn keep_sandbox(ByAgent(by_agent): ByAgent, unchanged: bool) -> Result<(), Response> {
    if !by_agent || unchanged {
        return Ok(());
    }
    Err(fail(StatusCode::FORBIDDEN, "Only a person can change the sandbox, in their own window."))
}

async fn update_project(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    by: ByAgent,
    Json(req): Json<UpdateProjectReq>,
) -> impl IntoResponse {
    let now = state.store.get_project(&id).ok().flatten();
    if let Err(refused) = keep_autonomy(by_agent, now.as_ref().map(|p| p.autonomy_policy) == Some(req.autonomy_policy)) {
        return refused.into_response();
    }
    if let Err(refused) = keep_sandbox(by, req.sandbox_mode.is_none_or(|mode| now.as_ref().map(|p| p.sandbox_mode) == Some(mode))) {
        return refused.into_response();
    }
    match state.store.update_project_routing(&id, &req.default_provider, &req.default_model, &req.default_effort, req.autonomy_policy) {
        Ok(()) => {
            if let Some(mode) = req.sandbox_mode
                && let Err(e) = state.store.set_project_sandbox_mode(&id, mode)
            {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
            }
            let _ = state.events_tx.send(json!({
                "project_id": id,
                "event": {
                    "type": "resync",
                    "reason": "update_project",
                    "autonomy_policy": req.autonomy_policy.as_str(),
                }
            }));
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

/// The ports of this computer that agents in the sandbox of a project may use, such as that of a database.
async fn save_sandbox_ports_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    by: ByAgent,
    Json(ports): Json<BTreeSet<u16>>,
) -> Response {
    if let Err(refused) = keep_sandbox(by, false) {
        return refused;
    }
    let ports: Vec<u16> = ports.into_iter().collect();
    match state.store.set_project_sandbox_ports(&id, &ports) {
        Ok(()) => {
            let _ = state.events_tx.send(json!({ "project_id": id, "event": { "type": "resync", "reason": "sandbox_ports" } }));
            Json(json!({ "ports": ports })).into_response()
        }
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// What agents may do for a project outside its folder.
async fn project_capabilities_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    if !matches!(state.store.get_project(&id), Ok(Some(_))) {
        return fail(StatusCode::NOT_FOUND, "project not found");
    }
    Json(Capability::ALL.map(|capability| (capability, capability.is_on(&id))).into_iter().collect::<BTreeMap<_, _>>()).into_response()
}

/// Changes those that are named.
async fn save_project_capabilities_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    headers: axum::http::HeaderMap,
    Json(chosen): Json<BTreeMap<Capability, bool>>,
) -> Response {
    if by_agent.is_some() || headers.contains_key(crate::nb_mcp::ASKER_HEADER) {
        return fail(StatusCode::FORBIDDEN, "Only a person can change what agents may do.");
    }
    if !matches!(state.store.get_project(&id), Ok(Some(_))) {
        return fail(StatusCode::NOT_FOUND, "project not found");
    }
    match Capability::choose(&id, chosen) {
        Ok(()) => project_capabilities_api(State(state), Path(id)).await,
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct ApplyAutonomyAllReq {
    policy: AutonomyPolicy,
}

async fn apply_autonomy_all_api(State(state): State<Arc<AppState>>, Json(req): Json<ApplyAutonomyAllReq>) -> impl IntoResponse {
    match state.store.set_all_projects_autonomy_policy(req.policy) {
        Ok(updated) => {
            let _ = state.events_tx.send(json!({
                "event": {
                    "type": "resync",
                    "reason": "apply_autonomy_all",
                    "policy": req.policy.as_str(),
                }
            }));
            Json(json!({
                "ok": true,
                "policy": req.policy.as_str(),
                "updated": updated,
            }))
            .into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct ApplySandboxAllReq {
    mode: SandboxMode,
}

async fn apply_sandbox_all_api(State(state): State<Arc<AppState>>, by: ByAgent, Json(req): Json<ApplySandboxAllReq>) -> impl IntoResponse {
    if let Err(refused) = keep_sandbox(by, false) {
        return refused.into_response();
    }
    match state.store.set_all_projects_sandbox_mode(req.mode) {
        Ok(updated) => {
            let _ = state.events_tx.send(json!({
                "event": {
                    "type": "resync",
                    "reason": "apply_sandbox_all",
                    "mode": req.mode.as_str(),
                }
            }));
            Json(json!({
                "ok": true,
                "mode": req.mode.as_str(),
                "updated": updated,
            }))
            .into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn bring_t3_providers() -> Result<(), Response> {
    let brought = tokio::task::spawn_blocking(|| crate::orchestrator::bring_t3_providers(true)).await;
    let failed = match brought {
        Ok(Ok(())) => {
            nb_providers::acp_install::adopt_antigravity();
            return Ok(());
        }
        Ok(Err(e)) => format!("{e:#}"),
        Err(e) => e.to_string(),
    };
    Err(fail(StatusCode::INTERNAL_SERVER_ERROR, format!("the accounts of T3 Code could not be taken over: {failed}")))
}

async fn import_from_t3(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match import_t3_projects(&state.store, None) {
        Ok(report) => {
            if let Err(refused) = bring_t3_providers().await {
                return refused.into_response();
            }
            let discovered = crate::orchestrator::discover_all_providers();
            *state.providers.write().expect("providers lock") = discovered;
            Json(json!({ "report": report })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn import_preview_api() -> impl IntoResponse {
    let preview = tokio::task::spawn_blocking(|| preview_ecosystem_import(None)).await.unwrap_or_else(|_| preview_ecosystem_import(None));
    Json(preview)
}

async fn import_run_api(State(state): State<Arc<AppState>>, Json(req): Json<FullImportRequest>) -> impl IntoResponse {
    let projects_report = if req.projects {
        let store = state.store.clone();
        let dedup = req.deduplicate_projects;
        match tokio::task::spawn_blocking(move || nb_core::import_t3_projects_with_opts(&store, None, dedup)).await {
            Ok(Ok(r)) => Some(r),
            Ok(Err(e)) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Project import failed: {e}") })))
                    .into_response();
            }
            Err(e) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Project import task error: {e}") })))
                    .into_response();
            }
        }
    } else {
        None
    };

    let chats_report = if req.chats {
        let store = state.store.clone();
        let cap = req.max_chats_per_project;
        match tokio::task::spawn_blocking(move || import_t3_chats(&store, cap, None)).await {
            Ok(Ok(r)) => Some(r),
            Ok(Err(e)) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Chat import failed: {e}") }))).into_response();
            }
            Err(e) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Chat import task error: {e}") })))
                    .into_response();
            }
        }
    } else {
        None
    };

    let (mcps_imported, mcps_enabled) = if req.mcps {
        match state.mcp.sync_from_ecosystem() {
            Ok(list) => {
                let en = list.iter().filter(|m| m.enabled).count();
                (list.len(), en)
            }
            Err(e) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("MCP import failed: {e}") }))).into_response();
            }
        }
    } else {
        let cur = state.mcp.list();
        (cur.len(), cur.iter().filter(|m| m.enabled).count())
    };

    let subscriptions_synced = if req.subscriptions {
        if let Err(refused) = bring_t3_providers().await {
            return refused.into_response();
        }
        let discovered = crate::orchestrator::discover_all_providers();
        let count = discovered.len();
        *state.providers.write().expect("providers lock") = discovered;
        count
    } else {
        state.providers.read().expect("providers lock").len()
    };

    let active_browser_profile_id = if let Some(pid) = req.browser_profile_id.as_deref()
        && !pid.trim().is_empty()
    {
        match set_active_browser_profile(pid) {
            Ok(id) => id,
            Err(e) => {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("Browser profile switch failed: {e}") }))).into_response();
            }
        }
    } else {
        active_browser_profile_id()
    };

    let report = FullImportReport {
        projects: projects_report,
        chats: chats_report,
        mcps_imported,
        mcps_enabled,
        subscriptions_synced,
        active_browser_profile_id,
    };
    Json(json!({ "report": report })).into_response()
}

async fn mcp_list_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let servers = state.mcp.list();
    let connectors = state.mcp.list_connectors();
    let enabled = servers.iter().filter(|s| s.enabled).count();
    Json(json!({
        "servers": servers,
        "connectors": connectors,
        "total": servers.len(),
        "enabled": enabled,
    }))
}

async fn mcp_save_api(State(state): State<Arc<AppState>>, Json(req): Json<SaveMcpReq>) -> impl IntoResponse {
    match state.mcp.save_custom(req) {
        Ok(server) => Json(json!({
            "server": server,
            "connectors": state.mcp.list_connectors(),
        }))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn mcp_delete_api(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> impl IntoResponse {
    match state.mcp.remove_server(&name) {
        Ok(removed) => Json(json!({
            "ok": removed,
            "connectors": state.mcp.list_connectors(),
        }))
        .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct McpAuthReq {
    bearer_token: Option<String>,
    clear: Option<bool>,
    open_browser: Option<bool>,
    dry_run: Option<bool>,
    use_official_stdio: Option<bool>,
}

#[derive(Deserialize)]
struct McpOAuthCallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

async fn mcp_oauth_client_metadata_api() -> impl IntoResponse {
    Json(json!({
        "client_id": std::env::var("NB_MCP_CLIENT_METADATA_URL")
            .unwrap_or_else(|_| nb_providers::mcp::oauth_callback_url().replace("/callback", "/client-metadata.json")),
        "client_name": "NB Code (NorfBay Code)",
        "redirect_uris": [nb_providers::mcp::oauth_callback_url()],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none"
    }))
}

fn html_escape(input: &str) -> String {
    input.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

async fn mcp_oauth_callback_api(State(state): State<Arc<AppState>>, Query(q): Query<McpOAuthCallbackQuery>) -> impl IntoResponse {
    if let Some(err) = q.error {
        let err_esc = html_escape(&err);
        let desc_esc = html_escape(&q.error_description.unwrap_or_default());
        let html = format!(
            "<!doctype html><html><head><meta charset='utf-8'><title>NB Code OAuth</title>\
            <style>body{{font-family:-apple-system,BlinkMacSystemFont,sans-serif;background:#0b0c10;color:#e8eaf0;display:grid;place-items:center;min-height:100vh;margin:0}}\
            .card{{max-width:440px;padding:28px;border-radius:16px;background:#14161e;border:1px solid #2b2f3d}}\
            h1{{font-size:17px;margin:0 0 8px;color:#f87171}}p{{font-size:13px;color:#a5adbe;line-height:1.5;margin:0}}</style></head>\
            <body><div class='card'><h1>The sign-in was cancelled</h1><p>{err_esc} {desc_esc}</p></div></body></html>"
        );
        return (StatusCode::BAD_REQUEST, Html(html)).into_response();
    }
    let (Some(code), Some(oauth_state)) = (q.code, q.state) else {
        return (
            StatusCode::BAD_REQUEST,
            Html("<!doctype html><html><body>This address only works at the end of a sign-in. Start one in Settings → Integrations.</body></html>".to_string()),
        )
            .into_response();
    };
    let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|_| "/tmp".into());
    match state.mcp.complete_oauth_callback(&oauth_state, &code, &cwd).await {
        Ok((display_name, probe)) => {
            // One sign-in unlocks both agent tools and built-in issue / PR features.
            let lower = probe.name.to_ascii_lowercase();
            if lower == "linear" {
                let _ = crate::code_host::integrations::update(|cfg| cfg.linear.enabled = true);
            } else if lower == "gitlab" {
                let _ = crate::code_host::integrations::update(|cfg| {
                    if cfg.gitlab.host == "gitlab.com" {
                        cfg.gitlab.enabled = true;
                    }
                });
            }
            let name_esc = html_escape(&display_name);
            let detail =
                if probe.ok { probe.message } else { format!("You are signed in, but the connector does not work yet. {}", probe.message) };
            let detail_esc = html_escape(&detail);
            let html = format!(
                "<!doctype html><html><head><meta charset='utf-8'><title>Connected to {name_esc} — NB Code</title>\
                <style>body{{font-family:-apple-system,BlinkMacSystemFont,sans-serif;background:#0b0c10;color:#e8eaf0;display:grid;place-items:center;min-height:100vh;margin:0}}\
                .card{{max-width:440px;padding:28px;border-radius:16px;background:#14161e;border:1px solid #263144;text-align:center}}\
                .pill{{display:inline-block;padding:4px 10px;border-radius:999px;background:rgba(52,211,153,.14);color:#34d399;font-size:12px;font-weight:600;margin-bottom:12px}}\
                h1{{font-size:18px;margin:0 0 8px}}p{{font-size:13px;color:#9aa3b5;line-height:1.5;margin:0}}</style></head>\
                <body><div class='card'><div class='pill'>✓ Connected</div><h1>{name_esc}</h1><p>{detail_esc}<br/><br/>You can close this tab and return to NB Code.</p></div></body></html>"
            );
            (StatusCode::OK, Html(html)).into_response()
        }
        Err(e) => {
            let err_esc = html_escape(&e.to_string());
            let html = format!(
                "<!doctype html><html><head><meta charset='utf-8'><title>NB Code OAuth Error</title>\
                <style>body{{font-family:-apple-system,BlinkMacSystemFont,sans-serif;background:#0b0c10;color:#e8eaf0;display:grid;place-items:center;min-height:100vh;margin:0}}\
                .card{{max-width:460px;padding:28px;border-radius:16px;background:#14161e;border:1px solid #40262a}}\
                h1{{font-size:17px;margin:0 0 8px;color:#f87171}}p{{font-size:13px;color:#a5adbe;line-height:1.5;margin:0}}</style></head>\
                <body><div class='card'><h1>The sign-in did not work</h1><p>{err_esc}</p></div></body></html>"
            );
            (StatusCode::BAD_REQUEST, Html(html)).into_response()
        }
    }
}

async fn mcp_auth_api(State(state): State<Arc<AppState>>, Path(name): Path<String>, Json(req): Json<McpAuthReq>) -> impl IntoResponse {
    if req.clear.unwrap_or(false) {
        let _ = state.mcp.clear_keychain_token(&name);
        return Json(json!({ "ok": true, "message": format!("Removed the saved key for {name}") })).into_response();
    }
    if req.use_official_stdio.unwrap_or(false) {
        let lower = name.trim().to_lowercase();
        let save_req = if lower.contains("elevenlabs") {
            SaveMcpReq {
                name: "elevenlabs".into(),
                transport: "stdio".into(),
                command: Some("uvx".into()),
                args: vec!["elevenlabs-mcp".into()],
                url: None,
                enabled: true,
                bearer_token: req.bearer_token.clone(),
                env: Default::default(),
            }
        } else {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("No official local stdio preset registered for {name}") })))
                .into_response();
        };
        return match state.mcp.save_custom(save_req) {
            Ok(_) => Json(json!({
                "ok": true,
                "mode": "stdio_local",
                "connectors": state.mcp.list_connectors(),
                "message": "ElevenLabs now runs on this computer. It needs `uv` installed and your API key.",
            }))
            .into_response(),
            Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
        };
    }
    if req.open_browser.unwrap_or(false) {
        let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|_| "/tmp".into());
        match state.mcp.start_oauth_flow(&name, &cwd).await {
            Ok(res) => {
                // Only open the REAL official OAuth authorization_endpoint URL in the user's browser!
                // NEVER open a raw POST-only /mcp URL (which causes 405 Method Not Allowed).
                let mut opened_external = false;
                if let Some(url) = res.authorization_url.as_deref().and_then(crate::opener::web_address)
                    && !req.dry_run.unwrap_or(false)
                {
                    opened_external = crate::opener::open_web(&url).await.is_ok();
                }
                return Json(json!({
                    "ok": res.ok,
                    "mode": res.mode,
                    "opened_external": opened_external,
                    "authorization_url": res.authorization_url,
                    "key_portal_url": res.key_portal_url,
                    "probe": res.probe,
                    "message": res.message,
                }))
                .into_response();
            }
            Err(e) => {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response();
            }
        }
    }
    let Some(tok) = req.bearer_token.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "bearer_token required" }))).into_response();
    };
    match state.mcp.set_keychain_token(&name, tok) {
        Ok(()) => {
            let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|_| "/tmp".into());
            let probe = state.mcp.probe_server(&name, &cwd).await;
            Json(json!({
                "ok": true,
                "probe": probe,
                "message": format!("Saved the key for {name}"),
            }))
            .into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn activity_live_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let now = Utc::now();
    let mut items: Vec<Value> = Vec::new();
    let projects = state.store.list_projects().unwrap_or_default();
    let proj_titles: std::collections::HashMap<String, String> =
        projects.iter().map(|p| (p.id.clone(), nb_core::clean_project_title(&p.title))).collect();

    // 1. Live streaming / active threads, and those whose work goes on after their reply
    {
        let at_work = crate::check_in::at_work(&state);
        let mut live = state.live_threads.read().expect("live_threads lock").clone();
        for id in &at_work {
            live.entry(id.clone()).or_insert_with(|| (crate::check_in::UPDATE.into(), String::new()));
        }
        for (tid, (status, detail)) in &live {
            if let Ok(Some(t)) = state.store.get_thread(tid) {
                let goes_on = status == crate::check_in::UPDATE && at_work.contains(tid);
                let waits_for = if goes_on { crate::check_in::waits_for(&state, &t, &at_work) } else { None };
                let detail = waits_for.as_ref().unwrap_or(detail);
                let status = if goes_on { "working" } else { status };
                items.push(json!({
                    "kind": "thread",
                    "id": t.id,
                    "project_id": t.project_id,
                    "project_title": proj_titles.get(&t.project_id).cloned().unwrap_or_default(),
                    "title": t.title,
                    "role": if t.kind == ThreadKind::Master { "master" } else { "thread" },
                    "status": status,
                    "detail": detail,
                    "provider": t.provider_id,
                    "model": t.model,
                    "elapsed_secs": (now - t.updated_at).num_seconds().max(0),
                }));
            }
        }
    }

    // 2. Running / queued / approval-waiting subagent lanes across all projects
    for p in &projects {
        if let Ok(lanes) = state.store.list_lanes(&p.id) {
            for l in lanes {
                if matches!(l.status.as_str(), "running" | "queued" | "awaiting_approval") {
                    items.push(json!({
                        "kind": "subagent",
                        "id": l.id,
                        "project_id": p.id,
                        "project_title": proj_titles.get(&p.id).cloned().unwrap_or_default(),
                        "title": l.title,
                        "role": l.agent_role.as_str(),
                        "status": l.status,
                        "detail": l.activity_detail.unwrap_or_else(|| l.status.clone()),
                        "provider": l.provider_id,
                        "model": l.model,
                        "elapsed_secs": (now - l.created_at).num_seconds().max(0),
                    }));
                }
            }
        }
    }

    // 3. Any open headless browser sessions
    for bs in state.browser.list_sessions().await.into_iter().filter(|page| page.beside.is_none()) {
        items.push(json!({
            "kind": "browser",
            "id": bs.session_id,
            "project_id": null,
            "project_title": "Browser",
            "title": bs.label,
            "role": "browser",
            "status": if bs.auth_gate.is_some() { "approval" } else { "working" },
            "detail": bs.url,
            "provider": "cdp",
            "model": "chromium",
            "elapsed_secs": (now - bs.created_at).num_seconds().max(0),
        }));
    }

    Json(json!({
        "active_count": items.len(),
        "items": items,
    }))
}

#[derive(Deserialize)]
struct OnboardingReq {
    completed: bool,
}

async fn settings_onboarding_api(Json(req): Json<OnboardingReq>) -> impl IntoResponse {
    let mut cfg = nb_core::edit_user_settings();
    cfg.onboarding_completed = req.completed;
    match save_user_settings(&cfg) {
        Ok(()) => Json(json!({ "ok": true, "onboarding_completed": cfg.onboarding_completed })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn mcp_sync_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.mcp.sync_from_ecosystem() {
        Ok(servers) => {
            let connectors = state.mcp.list_connectors();
            let enabled = servers.iter().filter(|s| s.enabled).count();
            Json(json!({
                "servers": servers,
                "connectors": connectors,
                "total": servers.len(),
                "enabled": enabled,
            }))
            .into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct McpToggleReq {
    enabled: bool,
}

async fn mcp_toggle_api(State(state): State<Arc<AppState>>, Path(name): Path<String>, Json(req): Json<McpToggleReq>) -> impl IntoResponse {
    match state.mcp.set_enabled(&name, req.enabled) {
        Ok(server) => Json(json!({ "server": server })).into_response(),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn mcp_probe_api(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> impl IntoResponse {
    let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|_| "/tmp".into());
    let res = state.mcp.probe_server(&name, &cwd).await;
    Json(res)
}

#[derive(Deserialize)]
struct McpEndpointQuery {
    /// Which tools to list. See `nb_mcp_toolsets`.
    toolsets: Option<String>,
    /// The name of an agent that asks before each change, when its tools pass a call on.
    asks_as: Option<String>,
}

async fn mcp_endpoint_api(
    axum::Extension(caller): axum::Extension<crate::access::Caller>,
    held: Option<axum::Extension<crate::access::Held>>,
    agent: Option<axum::Extension<crate::outside_agents::Agent>>,
    Query(McpEndpointQuery { toolsets, asks_as }): Query<McpEndpointQuery>,
    Json(req): Json<Value>,
) -> Response {
    use crate::nb_mcp_toolsets::Choice;
    let base_url = crate::app_view::internal_url();
    let held = held.map(|axum::Extension(held)| held.0);
    let choice = held.as_ref().map_or(Choice { toolsets, has_own_files: false }, Choice::in_sandbox);
    let reply = match (agent, held) {
        (Some(axum::Extension(agent)), held) => crate::outside_agents::answer(agent, held.unwrap_or_default(), &choice, asks_as, req).await,
        (None, Some(mut held)) => {
            held.extend(asks_as.map(|agent| ("NB_CODE_ASK_AS".into(), agent)));
            crate::nb_mcp::handle_from_sandbox(&base_url, held, req).await
        }
        (None, None) => crate::nb_mcp::handle_mcp_message(&base_url, caller.is_remote(), &choice, req).await,
    };
    match reply {
        Some(reply) => Json(reply).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

async fn browser_profiles_api() -> impl IntoResponse {
    let (profiles, active_id) = discover_browser_profiles();
    let chrome_profiles = nb_core::discover_system_chrome_profiles();
    Json(json!({
        "profiles": profiles,
        "active_profile_id": active_id,
        "chrome_profiles": chrome_profiles,
    }))
}

#[derive(Deserialize)]
struct BrowserProfileCreateReq {
    name: String,
    color: Option<String>,
}

async fn browser_create_profile_api(Json(req): Json<BrowserProfileCreateReq>) -> impl IntoResponse {
    match create_browser_profile(&req.name, req.color.as_deref()) {
        Ok(profile) => Json(json!({ "profile": profile })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct BrowserProfileUpdateReq {
    name: Option<String>,
    color: Option<String>,
}

async fn browser_update_profile_api(Path(id): Path<String>, Json(req): Json<BrowserProfileUpdateReq>) -> impl IntoResponse {
    match update_browser_profile(&id, req.name.as_deref(), req.color.as_deref()) {
        Ok(profile) => Json(json!({ "profile": profile })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn browser_delete_profile_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    // Only these can be deleted.
    if id.starts_with("prof_") {
        state.browser.close_profile(&id).await;
    }
    match delete_browser_profile(&id) {
        Ok(ok) => Json(json!({ "ok": ok })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn browser_profile_cookies_api(Path(id): Path<String>) -> impl IntoResponse {
    match profile_cookie_summary(&id) {
        Ok(domains) => Json(json!({ "profile_id": id, "domains": domains })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn browser_clear_profile_cookies_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    state.browser.close_profile(&id).await;
    match clear_profile_cookies(&id) {
        Ok(cleared) => Json(json!({ "ok": true, "cleared": cleared })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct BrowserProfileSetReq {
    profile_id: String,
}

async fn browser_profile_set_api(Json(req): Json<BrowserProfileSetReq>) -> impl IntoResponse {
    match set_active_browser_profile(&req.profile_id) {
        Ok(active_id) => Json(json!({ "ok": true, "active_profile_id": active_id })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn project_state(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let Ok(Some(mut project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    project.default_provider = canonical_provider_id(&state, &project.default_provider);
    project.default_model = nb_core::sanitize_model_id(&project.default_model);
    let Ok(epoch) = state.store.get_active_epoch(&id) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "epoch load failed" }))).into_response();
    };
    let epochs = state.store.list_epochs(&id).unwrap_or_default();
    let timeline = state.store.list_timeline(&id, None, None, 120).unwrap_or_default();
    let findings = state.store.list_findings(&id).unwrap_or_default();
    let lanes = state.store.list_lanes(&id).unwrap_or_default();
    let approvals = state.store.list_pending_approvals().unwrap_or_default();

    let (radar, pack) = match build_master_pack_cached(&state, &project).await {
        Ok(x) => x,
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
    };

    Json(json!({
        "project": project,
        "active_epoch": epoch,
        "epochs": epochs,
        "timeline": timeline,
        "findings": findings,
        "lanes": lanes,
        "radar": radar,
        "context_pack": pack,
        "approvals": approvals,
    }))
    .into_response()
}

async fn trigger_sweep(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    match run_project_sweep(state.clone(), &id).await {
        Ok(radar) => {
            let findings = state.store.list_findings(&id).unwrap_or_default();
            let lanes = state.store.list_lanes(&id).unwrap_or_default();
            Json(json!({ "radar": radar, "findings": findings, "lanes": lanes })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Clone, Default, Deserialize)]
pub struct MasterMessageReq {
    #[serde(default)]
    pub content: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    /// For steering: an agent that would have to be stopped to hear this gets it after its reply.
    #[serde(default)]
    pub never_stop: bool,
    /// Sent with NB Code's tools, also by an agent that NB Code didn't start.
    #[serde(default)]
    pub by_agent: bool,
}

#[derive(Deserialize)]
struct RolloverReq {
    summary_card: Option<String>,
}

async fn rollover_epoch(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<RolloverReq>) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let Ok(active) = state.store.get_active_epoch(&id) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "epoch error" }))).into_response();
    };
    let epoch_items = state.store.list_timeline(&id, Some(&active.id), None, 80).unwrap_or_default();
    let radar = nb_context::scan_project_radar(&project, state.obsidian.as_ref(), &state.repowise, &|cmd| {
        of_project(&state.store, &project).apply(cmd)
    })
    .await;
    let card_md = build_rollover_card(&project, &radar, &epoch_items, req.summary_card);
    let obs_card = sync_card_to_obsidian(&state, &project, &card_md);
    if let Some(obs) = &state.obsidian {
        let _ =
            obs.append_daily_log(&project.title, &format!("Rolled Master Epoch {} -> {}", active.epoch_number, active.epoch_number + 1));
    }
    let new_epoch = match state.store.rollover_epoch(&id, &card_md) {
        Ok(epoch) => epoch,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    // The Master starts the new epoch from the card, not from the old messages.
    let threads = state.store.list_threads(&id, false).unwrap_or_default();
    if let Some(master) = threads.iter().find(|t| t.kind == ThreadKind::Master)
        && let Err(e) = crate::compaction::record_summary(&state, master, &card_md, json!({ "epoch": new_epoch.epoch_number }))
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({ "epoch": new_epoch, "obsidian_card": obs_card })).into_response()
}

#[derive(Deserialize)]
struct SaveCardReq {
    markdown: String,
}

async fn save_obsidian_card(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<SaveCardReq>) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let Some(obs) = &state.obsidian else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Obsidian vault not found on host" }))).into_response();
    };
    let key = nb_context::obsidian::thread_key_for_project(&project.id, &project.workspace_root);
    match obs.write_card(&key, &project.title, &req.markdown) {
        Ok(card) => Json(json!({ "card": card })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn get_board_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let board = state.store.get_master_board(&id).ok();
    let queued_thoughts = state.store.list_queued_thoughts(&id).unwrap_or_default();
    Json(json!({ "board": board, "queued_thoughts": queued_thoughts })).into_response()
}

#[derive(Deserialize)]
struct PutBoardReq {
    focus: String,
    thoughts: Vec<String>,
    next_up: Vec<String>,
    learned: Vec<String>,
}

async fn put_board_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<PutBoardReq>) -> impl IntoResponse {
    let board = nb_core::MasterBoard {
        project_id: id.clone(),
        focus: req.focus.trim().to_string(),
        thoughts: req.thoughts,
        next_up: req.next_up,
        learned: req.learned,
        updated_at: Utc::now(),
    };
    match state.store.upsert_master_board(&board) {
        Ok(()) => Json(json!({ "board": board })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct EnqueueThoughtReq {
    thread_id: String,
    content: String,
    /// What the thread goes on with once this is sent.
    provider_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    #[serde(default)]
    by_agent: bool,
}

async fn enqueue_thought_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    by: ByAgent,
    asker: Asker,
    Json(req): Json<EnqueueThoughtReq>,
) -> impl IntoResponse {
    if let Err(refused) = asker.may_use(&state, &id, Some(&req.thread_id)) {
        return refused.into_response();
    }
    if req.content.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "empty thought" }))).into_response();
    }
    // Written without a connection, it can arrive after the thread was deleted. Nobody would ever see it then.
    let thread = state.store.get_thread(&req.thread_id);
    if matches!(thread, Ok(None)) {
        return fail(StatusCode::NOT_FOUND, "This thread was deleted");
    }
    if let Some(done) = crate::goals::answer(&state, &req.thread_id, &req.content, by).await {
        return done.into_response();
    }
    let is_by_agent = by.0 || req.by_agent;
    if let Some(done) = crate::memory_api::listen(&state, &req.thread_id, &req.content, is_by_agent) {
        return done.into_response();
    }
    if !is_by_agent {
        person_goes_on(&state, &req.thread_id);
    }
    let route = MasterMessageReq { provider_id: req.provider_id, model: req.model, effort: req.effort, ..Default::default() };
    if let Ok(Some(thread)) = thread
        && let Err(refused) = reroute(&state, &thread, &route)
    {
        return refused.into_response();
    }
    match queue_message(&state, &id, &req.thread_id, &req.content).await {
        Ok(t) if is_stopped(&state, &req.thread_id) => Json(json!({ "thought": t, "mode": "kept", "note": KEPT })).into_response(),
        Ok(t) => Json(json!({ "thought": t })).into_response(),
        Err((code, msg)) => (code, msg).into_response(),
    }
}

async fn delete_thought_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    match state.store.delete_queued_thought(&id) {
        Ok(removed) => Json(json!({ "ok": true, "removed": removed })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct RecallReq {
    query: String,
    limit: Option<usize>,
}

async fn recall_memory(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<RecallReq>) -> impl IntoResponse {
    let resp = hybrid_recall(&state.store, &id, state.obsidian.as_ref(), &req.query, req.limit.unwrap_or(8).clamp(1, 20)).await;
    Json(resp).into_response()
}

#[derive(Deserialize)]
struct RepowiseReq {
    query: String,
}

async fn query_repowise(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<RepowiseReq>) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let out = state
        .repowise
        .query_context(project.workspace_root.as_ref(), &req.query, &|cmd| of_project(&state.store, &project).apply(cmd))
        .await;
    Json(json!({ "query": req.query, "output": out })).into_response()
}

#[derive(Deserialize)]
struct CreateLaneReq {
    /// Not needed for a named `agent`, which has abilities of its own.
    role: Option<AgentRole>,
    /// The name of an agent the person made, who takes the task into the parent thread.
    agent: Option<String>,
    title: String,
    prompt: String,
    parent_thread_id: Option<String>,
    parent_lane_id: Option<String>,
    provider_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    finding_id: Option<String>,
    gates: Option<Vec<AcceptanceGate>>,
}

async fn create_lane(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    by: ByAgent,
    asker: Asker,
    Json(req): Json<CreateLaneReq>,
) -> impl IntoResponse {
    // A named agent works in the project of its chat.
    let chat = req.parent_thread_id.as_deref();
    let home = chat.filter(|_| req.agent.is_some()).and_then(|chat| state.store.get_thread(chat).ok().flatten());
    if let Err(refused) = asker.may_use(&state, home.as_ref().map_or(&id, |chat| &chat.project_id), chat) {
        return refused.into_response();
    }
    let mut checks = req.gates.unwrap_or_default();
    // A command that came with the task never counts as one the person named, whatever it says of itself.
    for check in checks.iter_mut().filter(|check| check.command.is_some()) {
        check.kind = crate::helper_work::COMMAND.into();
    }
    if let Some(name) = req.agent {
        let (thread, helper) = (req.parent_thread_id, req.parent_lane_id);
        let route = crate::crew::Route { provider_id: req.provider_id, model: req.model, effort: req.effort };
        return match crate::crew::hand_over(&state, thread.as_deref(), helper, &name, req.title, req.prompt, checks, route, by).await {
            Ok(lane) => Json(json!({ "lane": lane })).into_response(),
            Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
        };
    }
    let Some(role) = req.role else {
        return fail(StatusCode::BAD_REQUEST, "Say which `role` or which `agent` does it.");
    };
    match crate::orchestrator::spawn_lane(
        state.clone(),
        &id,
        req.parent_thread_id,
        req.parent_lane_id,
        role,
        req.title,
        req.prompt,
        req.provider_id,
        req.model,
        req.effort,
        checks,
        None,
        by.0,
    )
    .await
    {
        Ok(lane) => {
            if let Some(fid) = req.finding_id {
                let _ = state.store.update_finding_status(&fid, "dispatched", Some(&lane.id));
            }
            Json(json!({ "lane": lane })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn lane_timeline(State(state): State<Arc<AppState>>, Path((project_id, lane_id)): Path<(String, String)>) -> impl IntoResponse {
    let lane = state.store.get_lane(&lane_id).ok().flatten();
    // A chat can open a helper that works in another project.
    let project_id = lane.as_ref().map_or(project_id, |l| l.project_id.clone());
    let project = state.store.get_project(&project_id).ok().flatten();
    let mut items = state.store.list_timeline(&project_id, None, Some(&lane_id), 200).unwrap_or_default();
    state.add_unsaved(&mut items, |message| message.lane_id.as_ref() == Some(&lane_id));
    let tokens_in: i64 = items.iter().map(|i| i.tokens_in).max().unwrap_or(0);
    let tokens_out: i64 = items.iter().map(|i| i.tokens_out).sum();
    let cached_tokens: i64 = items.iter().map(|i| i.cached_tokens).max().unwrap_or(0);
    let last_node = items.iter().rev().find_map(|i| i.node.clone());
    // Zero when the model's server never said.
    let context = items.iter().rev().find_map(|item| {
        let saved: Value = serde_json::from_str(&item.metadata_json).ok()?;
        serde_json::from_value::<nb_providers::ContextSize>(saved["context"].clone()).ok()
    });
    let context = context.unwrap_or_default();
    let working_dir = lane.as_ref().and_then(|l| l.worktree_path.clone()).or_else(|| project.map(|p| p.workspace_root)).unwrap_or_default();
    let parent_lane = lane.as_ref().and_then(|l| l.parent_lane_id.as_deref()).and_then(|plid| state.store.get_lane(plid).ok().flatten());
    let child_lanes = state.store.list_child_lanes(&lane_id).unwrap_or_default();
    let is_active = state.running_lanes.read().expect("running_lanes lock").contains_key(&lane_id);
    Json(json!({
        "lane": lane,
        "parent_lane": parent_lane,
        "child_lanes": child_lanes,
        "timeline": items,
        "stats": {
            "working_dir": working_dir,
            "host": last_node.unwrap_or_else(|| "This computer".into()),
            "tokens_in": tokens_in,
            "tokens_out": tokens_out,
            "cached_tokens": cached_tokens,
            "context_tokens": context.tokens,
            "context_window": context.window,
            "is_active": is_active,
        }
    }))
    .into_response()
}

/// The folder a thread works in. Its own copy of the project comes back when it was put away meanwhile.
pub(crate) async fn folder_to_work_in(state: &Arc<AppState>, project: &Project, thread: &mut nb_core::Thread) -> anyhow::Result<String> {
    if project.id == nb_core::organize::NO_PROJECT {
        return crate::no_project::folder_of(state, thread);
    }
    let is_elsewhere = Environment::of(thread).is_elsewhere();
    if is_elsewhere && thread.worktree_path.is_none() {
        let made = crate::environments::new_copy(state, project, thread).await;
        made.context("This chat needs a new copy of the project to go on where it works, and that could not be made")?;
    }
    let Some(path) = thread.worktree_path.clone().filter(|path| !path.trim().is_empty()) else {
        if state.store.is_from_outside(&thread.id) {
            anyhow::bail!(
                "Somebody else asked for this work, so it stays out of your own folder, and its separate copy is gone. Choose “Separate copy” under + to give it a new one."
            );
        }
        return Ok(project.workspace_root.clone());
    };
    let (root, folder) = (std::path::Path::new(&project.workspace_root), std::path::Path::new(&path));
    let gone = !nb_core::inside::exists(folder);
    // Never fall back to the project folder: the thread was kept out of it on purpose.
    crate::thread_worktrees::restore_worktree(root, folder, thread.branch.as_deref().unwrap_or("")).await.map_err(|e| {
        let next = if is_elsewhere { "go on in a new one" } else { "work in the project folder" };
        anyhow::anyhow!("The worktree folder of this thread is gone and could not be brought back. Discard the worktree to {next}. ({e:#})")
    })?;
    if gone {
        crate::copy_setup::prepare(state, thread).await;
    }
    Ok(path)
}

/// The conversation this provider already has for the thread, if it has one. Another provider's is no use to it.
pub(crate) fn resumable_session(thread: &nb_core::Thread, provider: &nb_core::ProviderInstanceConfig) -> Option<String> {
    let owner = thread.provider_session_driver.as_deref();
    thread
        .provider_session_id
        .clone()
        .filter(|id| !id.trim().is_empty())
        .filter(|_| owner.is_none_or(|driver| driver.eq_ignore_ascii_case(&provider_driver_tag(provider))))
}

pub(crate) fn provider_driver_tag(provider: &ProviderInstanceConfig) -> String {
    let tag = match provider.driver {
        // Every added agent has conversations of its own.
        nb_core::ProviderDriverKind::AcpAgent => &provider.id,
        nb_core::ProviderDriverKind::AntigravityAcp => "antigravity",
        nb_core::ProviderDriverKind::ClaudeCli => "claudeAgent",
        nb_core::ProviderDriverKind::CodexCli => "codex",
        nb_core::ProviderDriverKind::CursorCli => "cursor",
        nb_core::ProviderDriverKind::MuseCli => "muse",
        nb_core::ProviderDriverKind::GrokAcp => "grok",
        nb_core::ProviderDriverKind::OpenAiCompat => "fleet",
        nb_core::ProviderDriverKind::AnthropicApi => "anthropic",
    };
    tag.to_string()
}

/// How many tokens a model reads at once: the least of what its reply, its server and the menus say.
pub(crate) async fn said_context_window(provider: &ProviderInstanceConfig, model: &str, measured: Option<i64>) -> i64 {
    let asked = match provider.driver {
        nb_core::ProviderDriverKind::OpenAiCompat => nb_providers::context_window(provider, model).await,
        _ => None,
    };
    let listed = crate::provider_models::window(provider, model).await;
    let said = asked.into_iter().chain(listed).map(|window| window as i64).chain(measured).min();
    said.unwrap_or_else(|| estimate_context_window(model))
}

fn estimate_context_window(model: &str) -> i64 {
    if let Some(spec) = nb_core::model_spec(model) {
        return spec.context_window as i64;
    }
    let m = model.to_lowercase();
    if m.contains("gemma4") || m.contains("triage") || m.contains("audio") {
        16_384
    } else if m.starts_with("local-") || nb_core::own_models().include(&m) {
        crate::local_models::USUAL_WINDOW as i64
    } else if m.contains("bld") {
        81_920
    } else if m.contains("claude") || m.contains("fable") || m.contains("opus") || m.contains("sonnet") {
        200_000
    } else if m.contains("gemini") {
        1_000_000
    } else {
        262_144
    }
}

/// The work of a helper that a person goes on with is theirs from then on, and no longer the agent's to add.
fn goes_on_with(state: &AppState, lane_id: &str, ByAgent(by_agent): ByAgent) -> anyhow::Result<()> {
    if by_agent { Ok(()) } else { state.store.person_called_lane(lane_id) }
}

#[derive(Deserialize)]
struct LaneMessageReq {
    content: String,
    provider_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
}

async fn lane_message_api(
    State(state): State<Arc<AppState>>,
    Path((project_id, lane_id)): Path<(String, String)>,
    by: ByAgent,
    asker: Asker,
    Json(req): Json<LaneMessageReq>,
) -> impl IntoResponse {
    if let Ok(Some(lane)) = state.store.get_lane(&lane_id)
        && let Err(refused) = asker.may_use(&state, &lane.project_id, lane.parent_thread_id.as_deref())
    {
        return refused.into_response();
    }
    if req.content.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "message content required" }))).into_response();
    }
    if let Err(e) = goes_on_with(&state, &lane_id, by) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    match send_lane_message(state, &project_id, &lane_id, req.content, req.provider_id, req.model, req.effort).await {
        Ok(lane) => Json(json!({ "lane": lane })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn lane_cancel_api(State(state): State<Arc<AppState>>, Path((_project_id, lane_id)): Path<(String, String)>) -> impl IntoResponse {
    match cancel_subagent_lane(&state, &lane_id) {
        Ok(lane) => Json(json!({ "ok": true, "lane": lane })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct LaneRetryReq {
    escalate: Option<bool>,
}

async fn lane_retry_api(
    State(state): State<Arc<AppState>>,
    Path((project_id, lane_id)): Path<(String, String)>,
    by: ByAgent,
    Json(req): Json<LaneRetryReq>,
) -> impl IntoResponse {
    if let Err(e) = goes_on_with(&state, &lane_id, by) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    match retry_subagent_lane(state, &project_id, &lane_id, req.escalate.unwrap_or(false)).await {
        Ok(lane) => Json(json!({ "lane": lane })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn lane_merge_api(State(state): State<Arc<AppState>>, Path((project_id, lane_id)): Path<(String, String)>) -> impl IntoResponse {
    match crate::orchestrator::merge_subagent_lane_worktree(&state, &project_id, &lane_id).await {
        Ok(res) => Json(res).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

/// For the agent of a chat: adds what a helper it called has changed, once the person agrees where they are asked.
async fn merge_for_chat_api(State(state): State<Arc<AppState>>, Path((thread_id, lane_id)): Path<(String, String)>) -> Response {
    match crate::orchestrator::ask_and_merge(&state, &thread_id, &lane_id).await {
        Ok(message) => Json(json!({ "ok": true, "message": message })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("Nothing was added: {e:#}")),
    }
}

async fn lane_discard_api(State(state): State<Arc<AppState>>, Path((project_id, lane_id)): Path<(String, String)>) -> impl IntoResponse {
    match crate::orchestrator::discard_subagent_lane_worktree(&state, &project_id, &lane_id).await {
        Ok(res) => Json(res).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

async fn reindex_repowise_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "project not found" }))).into_response();
    };
    let mut repowise = tokio::process::Command::new("repowise");
    repowise.arg("index").current_dir(&project.workspace_root);
    if let Err(e) = nb_core::git::guard(&mut repowise, std::path::Path::new(&project.workspace_root)).await {
        return fail(StatusCode::BAD_REQUEST, e);
    }
    if let Err(e) = of_project(&state.store, &project).apply(&mut repowise) {
        return fail(StatusCode::BAD_REQUEST, e);
    }
    let res = tokio::time::timeout(Duration::from_secs(60), repowise.kill_on_drop(true).output()).await;
    match res {
        Ok(Ok(out)) if out.status.success() => Json(json!({
            "ok": true,
            "output": String::from_utf8_lossy(&out.stdout).trim().to_string(),
        }))
        .into_response(),
        Ok(Ok(out)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": String::from_utf8_lossy(&out.stderr).trim().to_string(),
            })),
        )
            .into_response(),
        Ok(Err(e)) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": format!("repowise unavailable: {e}") }))).into_response()
        }
        Err(_) => {
            (StatusCode::GATEWAY_TIMEOUT, Json(json!({ "ok": false, "error": "repowise index timed out after 60s" }))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct FsPathQuery {
    path: String,
}

pub(crate) fn normalize_local_fs_path(raw: &str) -> PathBuf {
    normalize_path(raw, nb_core::inside::exists)
}

/// The same for a path that isn't whole. `exists` knows where it begins.
pub(crate) fn normalize_path(raw: &str, exists: impl Fn(&std::path::Path) -> bool) -> PathBuf {
    let is_far = |path: &str| nb_core::inside::is_far(std::path::Path::new(path));
    let mut s = typed_path(raw, &exists).to_string();
    if let Some(rest) = s.strip_prefix("file://") {
        s = rest.to_string();
    }
    // A file may really have `#`, `%` or `:12` in its name.
    if std::path::Path::new(&s).is_absolute() && exists(std::path::Path::new(&s)) {
        return PathBuf::from(s);
    }
    // Strip URL fragment (#L10-L20) and :line(:col) suffix
    if let Some(hash) = s.find('#') {
        s.truncate(hash);
    }
    // Decode percent-encoded spaces/chars
    let decoded = percent_decode_path(&s);
    // Whoever wrote it hides a path to another computer in there, and Windows signs in on that one just to look. As it is
    // written it names no file.
    if is_far(&decoded) && !is_far(&s) {
        return PathBuf::from(s);
    }
    s = decoded;
    while !exists(std::path::Path::new(&s))
        && let Some((file, line)) = s.rsplit_once(':')
        && !line.is_empty()
        && line.chars().all(|c| c.is_ascii_digit())
    {
        s = file.to_string();
    }
    if let Some(rest) = s.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
        && let Ok(path) = nb_core::inside::join(std::path::Path::new(&home), rest)
    {
        return path;
    }
    PathBuf::from(s)
}

fn percent_decode_path(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h1 = (bytes[i + 1] as char).to_digit(16);
            let h2 = (bytes[i + 2] as char).to_digit(16);
            if let (Some(a), Some(b)) = (h1, h2) {
                out.push((a * 16 + b) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) fn mime_for_path(p: &std::path::Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).map(|s| s.to_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("avif") => "image/avif",
        Some("bmp") => "image/bmp",
        Some("heic") => "image/heic",
        Some("mp4") | Some("m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") | Some("opus") => "audio/ogg",
        Some("m4a") => "audio/mp4",
        Some("aac") => "audio/aac",
        Some("flac") => "audio/flac",
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some(ext) => nb_providers::tools::model_mime(ext).unwrap_or("text/plain; charset=utf-8"),
        None => "text/plain; charset=utf-8",
    }
}

fn parse_byte_range(range_header: &str, file_len: u64) -> Option<(u64, u64)> {
    if file_len == 0 {
        return None;
    }
    let spec = range_header.trim().strip_prefix("bytes=")?;
    // Support single range (multi-range not needed for HTML5 media playback)
    let first = spec.split(',').next()?.trim();
    let (start_s, end_s) = first.split_once('-')?;
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = file_len.saturating_sub(suffix);
        return Some((start, file_len - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= file_len {
        return None;
    }
    let end = if end_s.is_empty() {
        // Cap open-ended video chunks to 4 MiB so WKWebView/Safari streams smoothly without buffering whole clips in RAM
        start.saturating_add(4 * 1024 * 1024 - 1).min(file_len - 1)
    } else {
        let parsed: u64 = end_s.parse().ok()?;
        if parsed < start {
            return None;
        }
        parsed.min(file_len - 1)
    };
    Some((start, end))
}

pub(crate) const KEPT_FROM_AGENTS: &str = "This is where keys and passwords are kept. Agents can't open it.";

/// Agents' own tools don't open the places where keys are kept, so their browser doesn't show them either.
pub(crate) fn keep_keys(by_agent: Option<axum::Extension<AgentBrowser>>, path: &std::path::Path) -> Result<(), Response> {
    let real = nb_core::inside::real(path).unwrap_or_else(|_| path.to_path_buf());
    if by_agent.is_none() || !nb_providers::shell_policy::is_secret_store(&real.to_string_lossy()) {
        return Ok(());
    }
    Err(fail(StatusCode::FORBIDDEN, KEPT_FROM_AGENTS))
}

async fn fs_raw_api(
    headers: axum::http::HeaderMap,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    Query(q): Query<FsPathQuery>,
) -> impl IntoResponse {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let p = normalize_local_fs_path(&q.path);
    let real = nb_core::inside::real(&p).unwrap_or_else(|_| p.clone());
    if let Err(refused) = keep_keys(by_agent, &real) {
        return refused.into_response();
    }
    // Just the file that was looked at, also when something else is in its place by now.
    let opened = nb_core::inside::open_real(&real).and_then(|file| Ok((file.metadata()?, file)));
    let Some((meta, file)) = opened.ok().filter(|(meta, _)| meta.is_file()) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": format!("File not found: {}", p.display()) }))).into_response();
    };
    let mut file = tokio::fs::File::from_std(file);
    let file_len = meta.len();
    let mime = mime_for_path(&p);
    // The browser's PDF viewer doesn't work in a sandbox, and keeps a PDF's scripts away from the app itself.
    let policy = if mime == "application/pdf" { "frame-ancestors 'self'" } else { crate::delivery::UNTRUSTED_PAGE_POLICY };

    if let Some(range_val) = headers.get(axum::http::header::RANGE).and_then(|v| v.to_str().ok()) {
        let Some((start, end)) = parse_byte_range(range_val, file_len) else {
            return (
                StatusCode::RANGE_NOT_SATISFIABLE,
                [
                    (axum::http::header::ACCEPT_RANGES, "bytes".to_string()),
                    (axum::http::header::CONTENT_RANGE, format!("bytes */{file_len}")),
                ],
                Vec::<u8>::new(),
            )
                .into_response();
        };
        let chunk_len = (end - start) + 1;
        let capped_len = chunk_len.min(16 * 1024 * 1024) as usize;
        let actual_end = start + (capped_len as u64) - 1;
        if let Err(e) = file.seek(std::io::SeekFrom::Start(start)).await {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
        let mut buf = vec![0u8; capped_len];
        let mut read_total = 0usize;
        while read_total < capped_len {
            match file.read(&mut buf[read_total..]).await {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(e) => {
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
                }
            }
        }
        buf.truncate(read_total);
        return (
            StatusCode::PARTIAL_CONTENT,
            [
                (axum::http::header::CONTENT_TYPE, mime.to_string()),
                (axum::http::header::CONTENT_SECURITY_POLICY, policy.to_string()),
                (axum::http::header::ACCEPT_RANGES, "bytes".to_string()),
                (axum::http::header::CONTENT_RANGE, format!("bytes {start}-{actual_end}/{file_len}")),
                (axum::http::header::CONTENT_LENGTH, buf.len().to_string()),
                (axum::http::header::CACHE_CONTROL, "private, max-age=60".to_string()),
            ],
            buf,
        )
            .into_response();
    }

    if file_len > 80 * 1024 * 1024 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "File exceeds 80 MB full-read limit — request with Range header or open externally" })),
        )
            .into_response();
    }
    let mut bytes = Vec::new();
    match file.read_to_end(&mut bytes).await {
        Ok(_) => (
            StatusCode::OK,
            [
                (axum::http::header::CONTENT_TYPE, mime.to_string()),
                (axum::http::header::CONTENT_SECURITY_POLICY, policy.to_string()),
                (axum::http::header::ACCEPT_RANGES, "bytes".to_string()),
                (axum::http::header::CONTENT_LENGTH, bytes.len().to_string()),
                (axum::http::header::CACHE_CONTROL, "private, max-age=60".to_string()),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct FsOpenReq {
    path: String,
    reveal: Option<bool>,
    #[serde(default)]
    app: Option<String>,
}

async fn fs_open_api(Json(req): Json<FsOpenReq>) -> Response {
    if let Some(url) = crate::opener::web_address(&req.path) {
        return match crate::opener::open_web(&url).await {
            Ok(()) => Json(json!({ "ok": true, "path": url.as_str(), "revealed": false })).into_response(),
            Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
        };
    }
    let p = normalize_local_fs_path(&req.path);
    if !p.exists() {
        return fail(StatusCode::NOT_FOUND, format!("Path does not exist: {}", p.display()));
    }
    const APPS: &[&str] =
        &["Finder", "Antigravity", "Antigravity IDE", "Cursor", "Visual Studio Code", "Xcode", "Terminal", "Ghostty", "Warp", "iTerm"];
    let app = req.app.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let Some(app) = app.filter(|app| !APPS.iter().any(|known| known.eq_ignore_ascii_case(app))) {
        return fail(StatusCode::BAD_REQUEST, format!("Unsupported app target: {app}"));
    }
    match crate::opener::open_path(&p, app, req.reveal.unwrap_or(false)).await {
        Ok(revealed) => Json(json!({ "ok": true, "path": p.display().to_string(), "revealed": revealed })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct FsCopyReq {
    path: String,
}

async fn fs_copy_api(Json(req): Json<FsCopyReq>) -> Response {
    let path = normalize_local_fs_path(&req.path);
    if !path.exists() {
        return fail(StatusCode::NOT_FOUND, "The file is gone.");
    }
    match crate::opener::copy_file(&path).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct FsListQuery {
    path: String,
    /// List the files as well, and every folder.
    #[serde(default)]
    files: bool,
}

async fn fs_list_api(Query(q): Query<FsListQuery>) -> impl IntoResponse {
    use nb_core::inside;
    let p = PathBuf::from(expand_local_path(&q.path));
    if !inside::is_dir(&p) {
        return fail(StatusCode::BAD_REQUEST, format!("There is no folder at {}.", p.display()));
    }
    let entries = match inside::entries(&p) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return fail(StatusCode::FORBIDDEN, format!("NB Code has no permission to read {}.", p.display()));
        }
        Err(e) => return fail(StatusCode::BAD_REQUEST, format!("Could not read {}: {e}", p.display())),
    };
    let (folders, files): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .filter(|entry| entry.name != ".DS_Store" && !(q.files && entry.name == ".git"))
        .partition(|entry| entry.is_dir || !entry.is_file && inside::is_dir(&p.join(&entry.name)));
    let most = if q.files { 1000 } else { 500 };
    let listed = |entries: &[inside::Entry]| -> Vec<Value> {
        let mut names: Vec<String> = entries.iter().map(|entry| entry.name.to_string_lossy().into_owned()).collect();
        // Hidden folders last when choosing a folder: they are rarely the one, and there can be many.
        names.sort_by_cached_key(|name| (!q.files && name.starts_with('.'), name.to_lowercase()));
        names.truncate(most);
        names.iter().map(|name| json!({ "name": name, "path": p.join(name).display().to_string() })).collect()
    };
    Json(json!({
        "path": p.display().to_string(),
        "parent": p.parent().map(|up| up.display().to_string()),
        "dirs": listed(&folders),
        "more": folders.len().saturating_sub(most),
        "file_count": files.len(),
        "files": if q.files { listed(&files) } else { Vec::new() },
        "is_git": inside::exists(&p.join(".git")),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct FsAttachmentReq {
    filename: Option<String>,
    mime_type: Option<String>,
    data_base64: String,
}

/// The same photo in a format that browsers and models read, next to the attachments.
async fn heic_as_jpeg(photo: &std::path::Path) -> Option<std::path::PathBuf> {
    let folder = nb_core::nb_home_dir().join("attachments");
    std::fs::create_dir_all(&folder).ok()?;
    let name = photo.file_stem()?.to_string_lossy();
    let (from, to) = (photo.to_path_buf(), folder.join(format!("{}-{name}.jpg", new_id("photo"))));
    let saved = tokio::task::spawn_blocking(move || nb_providers::multimodal::save_as_jpeg(&from, &to, 2576).then_some(to));
    saved.await.ok().flatten()
}

async fn fs_attachments_api(Json(req): Json<FsAttachmentReq>) -> impl IntoResponse {
    use base64::Engine as _;

    let raw_b64 = req.data_base64.trim();
    let (detected_mime, b64_payload) = if let Some((hdr, body)) = raw_b64.split_once(',') {
        let mime = hdr.strip_prefix("data:").and_then(|s| s.split(';').next()).map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        (mime, body.trim())
    } else {
        (None, raw_b64)
    };

    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64_payload) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Invalid base64 payload" }))).into_response();
    };
    if bytes.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Empty attachment" }))).into_response();
    }
    if bytes.len() > 25 * 1024 * 1024 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "Attachment exceeds 25 MB limit (drag directly from Finder in NB Code.app for zero-copy unlimited file size)" })),
        )
            .into_response();
    }

    let raw_name_probe = req.filename.as_deref().unwrap_or("");
    let ext_mime = std::path::Path::new(raw_name_probe)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .and_then(|e| match e.as_str() {
            "png" => Some("image/png"),
            "jpg" | "jpeg" => Some("image/jpeg"),
            "webp" => Some("image/webp"),
            "gif" => Some("image/gif"),
            "svg" => Some("image/svg+xml"),
            "heic" => Some("image/heic"),
            "pdf" => Some("application/pdf"),
            "mp4" => Some("video/mp4"),
            "mov" => Some("video/quicktime"),
            "webm" => Some("video/webm"),
            "mp3" => Some("audio/mpeg"),
            "wav" => Some("audio/wav"),
            "m4a" => Some("audio/mp4"),
            "md" => Some("text/markdown"),
            "txt" | "log" => Some("text/plain"),
            "json" => Some("application/json"),
            "csv" => Some("text/csv"),
            _ => nb_providers::tools::model_mime(&e),
        })
        .map(String::from);

    let mime = req
        .mime_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("application/octet-stream"))
        .map(String::from)
        .or(detected_mime.filter(|s| !s.eq_ignore_ascii_case("application/octet-stream")))
        .or(ext_mime)
        .unwrap_or_else(|| "application/octet-stream".to_string());
    let mime_lc = mime.to_ascii_lowercase();

    let default_ext = if mime_lc.contains("png") {
        "png"
    } else if mime_lc.contains("jpeg") || mime_lc.contains("jpg") {
        "jpg"
    } else if mime_lc.contains("webp") {
        "webp"
    } else if mime_lc.contains("gif") {
        "gif"
    } else if mime_lc.contains("svg") {
        "svg"
    } else if mime_lc.contains("pdf") {
        "pdf"
    } else if mime_lc.contains("text/plain") {
        "txt"
    } else {
        "bin"
    };

    let raw_name = req.filename.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("attachment");
    let safe_base: String = raw_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
        .collect::<String>()
        .trim_matches('.')
        .to_string();
    let clean_name = if safe_base.is_empty() {
        format!("attachment.{default_ext}")
    } else if safe_base.contains('.') {
        safe_base
    } else {
        format!("{safe_base}.{default_ext}")
    };

    let dir = nb_core::nb_home_dir().join("attachments");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Could not create attachments dir: {e}") })))
            .into_response();
    }

    static ATT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = ATT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let unique = format!("{}-{:04x}-{}", Utc::now().timestamp_millis(), seq & 0xffff, clean_name);
    let dest = dir.join(unique);
    if let Err(e) = tokio::fs::write(&dest, &bytes).await {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Failed to write attachment: {e}") }))).into_response();
    }

    let (mut dest, mut clean_name, mut mime) = (dest, clean_name, mime);
    if nb_providers::multimodal::is_heic(&bytes) {
        let Some(photo) = heic_as_jpeg(&dest).await else {
            let _ = std::fs::remove_file(&dest);
            return fail(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "NB Code can't open HEIC photos on this computer. Save it as a JPEG and attach that one.",
            );
        };
        let _ = std::fs::remove_file(&dest);
        dest = photo;
        clean_name = std::path::Path::new(&clean_name).with_extension("jpg").display().to_string();
        mime = "image/jpeg".into();
    }

    let abs = dest.display().to_string();
    let mut enc_abs = String::with_capacity(abs.len() + 16);
    for b in abs.as_bytes() {
        let ch = *b as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            enc_abs.push(ch);
        } else {
            use std::fmt::Write as _;
            let _ = write!(enc_abs, "%{b:02X}");
        }
    }
    let preview_url = format!("/api/fs/raw?path={enc_abs}");
    Json(json!({
        "ok": true,
        "path": abs,
        "filename": clean_name,
        "mime_type": mime,
        "size_bytes": bytes.len(),
        "is_image": mime.to_ascii_lowercase().starts_with("image/"),
        "preview_url": preview_url,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct FsAttachPathsReq {
    paths: Vec<String>,
}

fn percent_encode_query_path(abs: &str) -> String {
    let mut enc = String::with_capacity(abs.len() + 16);
    for b in abs.as_bytes() {
        let ch = *b as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            enc.push(ch);
        } else {
            use std::fmt::Write as _;
            let _ = write!(enc, "%{b:02X}");
        }
    }
    enc
}

/// Zero-copy attachment resolver for native macOS Finder drag-and-drop (Tauri `WindowEvent::DragDrop`):
/// accepts arbitrary-size local images, PDFs, videos, docs, or folders without base64 upload limits!
async fn fs_attach_paths_api(Json(req): Json<FsAttachPathsReq>) -> impl IntoResponse {
    let mut out = Vec::new();
    for raw in req.paths.into_iter().take(16) {
        let mut p = normalize_local_fs_path(&raw);
        if p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("heic") || ext.eq_ignore_ascii_case("heif"))
            && let Some(photo) = heic_as_jpeg(&p).await
        {
            p = photo;
        }
        let Ok(meta) = nb_core::inside::metadata(&p) else {
            continue;
        };
        let abs = p.display().to_string();
        let filename = p.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_string();
        let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
        let mime = if meta.is_dir() {
            "inode/directory"
        } else {
            match ext.as_str() {
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "webp" => "image/webp",
                "gif" => "image/gif",
                "svg" => "image/svg+xml",
                "heic" => "image/heic",
                "bmp" => "image/bmp",
                "ico" => "image/x-icon",
                "pdf" => "application/pdf",
                "mp4" => "video/mp4",
                "mov" => "video/quicktime",
                "webm" => "video/webm",
                "mp3" => "audio/mpeg",
                "wav" => "audio/wav",
                "m4a" => "audio/mp4",
                "md" => "text/markdown",
                "txt" | "log" => "text/plain",
                "json" => "application/json",
                "csv" => "text/csv",
                _ => nb_providers::tools::model_mime(&ext).unwrap_or("application/octet-stream"),
            }
        };
        let is_image = mime.starts_with("image/");
        let is_pdf = mime == "application/pdf";
        let preview_url = format!("/api/fs/raw?path={}", percent_encode_query_path(&abs));
        out.push(json!({
            "path": abs,
            "filename": filename,
            "mime_type": mime,
            "size_bytes": meta.len(),
            "is_image": is_image,
            "is_pdf": is_pdf,
            "is_dir": meta.is_dir(),
            "preview_url": preview_url,
        }));
    }
    Json(json!({ "ok": true, "attachments": out })).into_response()
}

#[derive(Deserialize)]
struct SkillsCatalogQuery {
    cwd: Option<String>,
    q: Option<String>,
}

async fn skills_catalog_api(Query(query): Query<SkillsCatalogQuery>) -> impl IntoResponse {
    Json(fleet_skills_catalog_cached(query.cwd.as_deref(), query.q.as_deref()).await)
}

#[derive(Deserialize)]
struct SkillsExpandReq {
    prompt: String,
    cwd: Option<String>,
}

async fn skills_expand_api(Json(req): Json<SkillsExpandReq>) -> impl IntoResponse {
    match crate::fleet_harness::fleet_skills_expand(&req.prompt, req.cwd.as_deref()).await {
        Some(v) => Json(v).into_response(),
        None => Json(json!({ "ok": true, "matched": false })).into_response(),
    }
}

async fn fleet_harness_status_api() -> impl IntoResponse {
    Json(fleet_harness::fleet_harness_status().await)
}

async fn fleet_harness_control_plane_api() -> impl IntoResponse {
    Json(fleet_harness::fleet_control_plane().await)
}

/// Live quota controls for one frontier pool target (enable, priority, concurrency,
/// effort cap, minimum-remaining floor). fleet-harness applies and persists them.
async fn fleet_harness_control_target_api(Json(body): Json<Value>) -> impl IntoResponse {
    let result = fleet_harness::fleet_control_target(&body).await;
    let ok = result.get("ok").and_then(Value::as_bool) == Some(true);
    (if ok { StatusCode::OK } else { StatusCode::BAD_GATEWAY }, Json(result))
}

/// Proxies the live `fleet-harness` SSE stream (`GET :4100/fleet/events`) onto the NB Code origin
/// so the UI receives `hello`, `route`, `cooldown`, `usage`, and `persistent` events with zero CORS issues.
async fn fleet_harness_events_sse_api() -> Response {
    let Some(origin) = fleet_harness::fleet_proxy_origin() else {
        // Tells the browser not to connect again.
        return StatusCode::NO_CONTENT.into_response();
    };
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);

    tokio::spawn(async move {
        let client = reqwest::Client::builder().connect_timeout(Duration::from_secs(2)).build().unwrap_or_default();
        let Ok(resp) = client.get(format!("{origin}/fleet/events")).send().await else {
            let _ = tx.send(Ok(Event::default().event("offline").data(r#"{"type":"offline","reason":"fleet-harness unreachable"}"#))).await;
            return;
        };
        if !resp.status().is_success() {
            let _ = tx
                .send(Ok(Event::default().event("offline").data(format!(r#"{{"type":"offline","status":{}}}"#, resp.status().as_u16()))))
                .await;
            return;
        }
        use futures::StreamExt;
        let mut bytes_stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut current_event = String::new();
        while let Some(chunk_res) = bytes_stream.next().await {
            if tx.is_closed() {
                break;
            }
            let Ok(chunk) = chunk_res else {
                break;
            };
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buf.find("\n\n") {
                let frame = buf[..pos].to_string();
                buf = buf[pos + 2..].to_string();
                let mut data_lines: Vec<String> = Vec::new();
                for line in frame.lines() {
                    let line = line.trim_end_matches('\r');
                    if let Some(ev) = line.strip_prefix("event:") {
                        current_event = ev.trim().to_string();
                    } else if let Some(d) = line.strip_prefix("data:") {
                        data_lines.push(d.trim().to_string());
                    }
                }
                if !data_lines.is_empty() {
                    let mut ev = Event::default().data(data_lines.join("\n"));
                    if !current_event.is_empty() {
                        ev = ev.event(current_event.clone());
                    }
                    if tx.send(Ok(ev)).await.is_err() {
                        return;
                    }
                }
                current_event.clear();
            }
        }
    });

    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    Sse::new(stream).keep_alive(KeepAlive::default()).into_response()
}

async fn browser_list_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let sessions = state.browser.list_sessions().await;
    Json(json!({
        "available": state.browser.executable_path().is_some(),
        "binary": state.browser.executable_path().map(|p| p.display().to_string()),
        "sessions": sessions,
    }))
}

async fn browser_create_api(
    State(state): State<Arc<AppState>>,
    axum::Extension(caller): axum::Extension<crate::access::Caller>,
    headers: axum::http::HeaderMap,
    Json(req): Json<nb_providers::BrowserOpenOptions>,
) -> impl IntoResponse {
    let page = PageRequest::new(state.clone(), String::new(), &caller, &headers);
    match state.browser.open_session(req, &page.actor).await {
        Ok(obs) => Json(json!({ "observation": obs })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn browser_close_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let closed = state.browser.close_session(&id).await;
    Json(json!({ "ok": closed })).into_response()
}

async fn browser_state_api(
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
    state: Arc<AppState>,
    session_id: String,
    pub(crate) actor: Actor,
    /// The chat of the agent that asks.
    chat: Option<nb_core::Thread>,
    asker: Asker,
}

impl PageRequest {
    /// An agent's tools name the chat they serve. A request that names nobody comes from a person or a program of
    /// theirs, and one from another computer may only look at NB Code's own window.
    pub(crate) fn new(state: Arc<AppState>, session_id: String, caller: &crate::access::Caller, headers: &axum::http::HeaderMap) -> Self {
        let asker = headers.get(crate::nb_mcp::ASKER_HEADER).map(|asker| asker.to_str().unwrap_or_default());
        let chat = asker.and_then(|id| state.store.get_thread(id).ok().flatten());
        let sandbox = Asker::of(&state, headers);
        let actor = match (asker, &chat) {
            (None, _) => Actor { uses_own_window: !caller.is_remote(), ..Actor::default() },
            (Some(crate::nb_mcp::ANOTHER_COMPUTER), _) => Actor { agent: Some(Agent::default()), ..Actor::default() },
            (Some(_), chat) => {
                let project = chat.as_ref().and_then(|chat| state.store.get_project(&chat.project_id).ok().flatten());
                let may_not_sign_in = project.as_ref().is_some_and(|project| !Capability::SignIn.is_on(&project.id));
                let folder = chat.as_ref().and_then(|chat| chat.worktree_path.as_ref());
                let is_strangers = folder.is_some_and(|folder| nb_core::outside::is_strangers(std::path::Path::new(folder)));
                let chat_id = chat.as_ref().map(|chat| chat.id.as_str());
                let free = project.is_some_and(|project| state.store.autonomy_in(&project, chat_id).allows_bypass()) && !is_strangers;
                let agent = chat.as_ref().map(|chat| Agent { chat: chat.id.clone(), provider: chat.provider_id.clone() });
                // That window can turn off the sandbox.
                let uses_own_window = free && !sandbox.0.is_active();
                Actor {
                    uses_own_window,
                    asks_first: !free,
                    may_not_sign_in,
                    in_sandbox: sandbox.0.is_active(),
                    agent: Some(agent.unwrap_or_default()),
                }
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
        self.state.browser.refuse(&self.session_id).await;
        match answer.context("nobody answered in time. Go on without it and say so in your reply")?.as_str() {
            DENY | "" => anyhow::bail!("The person did not allow this. Go on without it and say so in your reply."),
            said => anyhow::bail!("The person did not allow this and said: {said}"),
        }
    }
}

async fn browser_act_api(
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
async fn browser_live_ws(
    State(state): State<Arc<AppState>>,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    guest: crate::web_pairing::Guest,
    Path(id): Path<String>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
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
struct BrowserEvaluateReq {
    script: String,
}

async fn browser_evaluate_api(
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
struct ComputerTargetsQuery {
    probe: Option<String>,
}

async fn computer_targets_api(State(state): State<Arc<AppState>>, Query(q): Query<ComputerTargetsQuery>) -> impl IntoResponse {
    let should_probe = matches!(q.probe.as_deref().map(str::trim), Some("1") | Some("true") | Some("yes"));
    let targets = if should_probe { state.computer.probe_targets().await } else { state.computer.list_targets() };
    Json(json!({
        "available": state.computer.is_available(),
        "targets": targets,
    }))
}

async fn computer_permissions_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(state.computer.check_mac_permissions().await)
}

#[derive(Deserialize)]
struct ComputerOpenSettingsReq {
    pane: String,
}

async fn computer_open_settings_api(State(state): State<Arc<AppState>>, Json(req): Json<ComputerOpenSettingsReq>) -> impl IntoResponse {
    match state.computer.open_mac_privacy_settings(&req.pane).await {
        Ok(message) => Json(json!({ "ok": true, "message": message })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct ComputerScreenReq {
    host: String,
}

/// Puts NB Code Screen on a Windows PC, or updates it there.
async fn computer_screen_api(State(state): State<Arc<AppState>>, Json(req): Json<ComputerScreenReq>) -> impl IntoResponse {
    screen_set_up(state, req.host, false).await
}

async fn computer_screen_remove_api(State(state): State<Arc<AppState>>, Json(req): Json<ComputerScreenReq>) -> impl IntoResponse {
    screen_set_up(state, req.host, true).await
}

async fn screen_set_up(state: Arc<AppState>, host: String, remove: bool) -> Response {
    // It goes on when the page is closed meanwhile: a half-done installation helps nobody.
    let done = tokio::spawn(async move { state.computer.set_up_screen(&host, remove).await }).await;
    match done {
        Ok(Ok(())) => Json(json!({ "ok": true })).into_response(),
        Ok(Err(e)) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct ComputerWindowsQuery {
    host: Option<String>,
}

async fn computer_windows_api(State(state): State<Arc<AppState>>, Query(q): Query<ComputerWindowsQuery>) -> impl IntoResponse {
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
struct ComputerObserveReq {
    host: Option<String>,
    app: String,
    window_id: Option<String>,
    pid: Option<u64>,
    window_title: Option<String>,
    with_screenshot: Option<bool>,
}

async fn computer_observe_api(State(state): State<Arc<AppState>>, asker: Asker, Json(req): Json<ComputerObserveReq>) -> impl IntoResponse {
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

async fn computer_act_api(
    State(state): State<Arc<AppState>>,
    axum::Extension(caller): axum::Extension<crate::access::Caller>,
    headers: axum::http::HeaderMap,
    Json(req): Json<ComputerActionReq>,
) -> impl IntoResponse {
    let asker = PageRequest::new(state.clone(), String::new(), &caller, &headers);
    if let Err(e) = asker.ask_for_desktop(&req).await {
        return fail(StatusCode::BAD_REQUEST, format!("{e:#}"));
    }
    match state.computer.act(req).await {
        Ok(msg) => Json(json!({ "ok": true, "result": msg })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct FleetWorkflowReq {
    workflow: String,
    project_id: Option<String>,
    task: Option<String>,
    dry_run: Option<bool>,
}

async fn fleet_harness_workflow_api(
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

async fn dismiss_finding(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    match state.store.update_finding_status(&id, "dismissed", None) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn list_approvals(State(state): State<Arc<AppState>>) -> impl IntoResponse {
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
fn after_a_no(state: &AppState, thread_id: &str) {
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

async fn training_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let mut status = training_now(&state).await;
    // Not in the status itself, which is asked for all the time.
    status.rclone_remotes = nb_training::rclone_remotes().await;
    Json(status).into_response()
}

async fn training_sync_now(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.training.sync_now().await {
        Ok(status) => Json(status).into_response(),
        Err(e) => fail(StatusCode::CONFLICT, e),
    }
}

#[derive(Deserialize, Default)]
struct GitPathsReq {
    #[serde(default)]
    paths: Vec<String>,
    /// Work in this thread's own worktree, when it has one.
    thread_id: Option<String>,
}

async fn project_git_stage_api(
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

async fn project_git_unstage_api(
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

async fn project_git_discard_api(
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
struct GitUndoDiscardReq {
    /// What the discard answered with.
    snapshot: String,
    paths: Vec<String>,
    thread_id: Option<String>,
}

async fn project_git_undo_discard_api(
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
struct GitCommitReq {
    message: String,
    thread_id: Option<String>,
}

async fn project_git_commit_api(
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
struct GitTargetQuery {
    thread_id: Option<String>,
}

#[derive(Deserialize)]
struct AllowPrograms {
    thread_id: Option<String>,
    /// Of the question that the person answers.
    digest: Option<String>,
    /// The same for the settings of agents.
    settings: Option<String>,
    /// And for an address on another computer.
    way: Option<String>,
}

/// Lets the hooks, filters and other programs that the project's own settings name run from now on.
async fn project_git_allow_programs_api(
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

async fn project_git_branches_api(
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
struct GitCheckoutReq {
    branch: String,
    #[serde(default)]
    create: bool,
    thread_id: Option<String>,
}

async fn project_git_checkout_api(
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
struct TerminalWsQuery {
    cwd: Option<String>,
    /// A terminal for a thread that works in a container or on another computer opens there.
    thread_id: Option<String>,
    /// The page's name for this shell. Coming back with the same one shows the same shell.
    session: String,
    cols: u16,
    rows: u16,
}

async fn project_terminals_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    Json(json!({ "terminals": crate::project_actions::terminals(&state, &id).await }))
}

async fn project_terminal_close_api(Path((id, terminal_id)): Path<(String, String)>) -> impl IntoResponse {
    if terminal_id.starts_with(pty::ACTION_TAB) {
        crate::project_actions::stop(&terminal_id).await;
    }
    pty::close_shell(&id, &terminal_id);
    Json(json!({ "ok": true }))
}

async fn project_terminal_ws(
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
    let elsewhere = match thread.flatten().filter(|thread| thread.project_id == id) {
        Some(thread) => match crate::environments::terminal(&thread).await {
            Ok(command) => command,
            Err(e) => return fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
        },
        None => None,
    };
    let ended = crate::web_pairing::access_ended(guest);
    let work = move |socket| handle_pty_socket(socket, (id, q.session), elsewhere, cwd, pty::size(q.cols, q.rows), ended);
    ws.protocols([SOCKET_PROTOCOL]).on_upgrade(work).into_response()
}

/// The rented machine that the project's chats work on, if it has one.
async fn project_machine_api(State(state): State<Arc<AppState>>, Path(project_id): Path<String>) -> impl IntoResponse {
    // The page asks once a minute, and the answer takes a few seconds.
    let (all, project) = (state.clone(), project_id.clone());
    tokio::spawn(async move { all.away.machines.look(&project).await });
    Json(state.away.machines.of(&project_id))
}

async fn boat_status_api() -> impl IntoResponse {
    Json(crate::away::machines::status().await)
}

#[derive(Deserialize)]
struct BoatStopReq {
    task: String,
}

async fn boat_stop_api(State(state): State<Arc<AppState>>, Json(req): Json<BoatStopReq>) -> impl IntoResponse {
    match state.away.machines.stop(&req.task).await {
        Ok(val) => Json(val).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

// ---------------------------------------------------------------------------
// CANONICAL WORKSPACE ORGANIZER & MULTI-PC DEDUPLICATION API
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct RefreshQuery {
    refresh: Option<bool>,
}

async fn organizer_scan_api(State(state): State<Arc<AppState>>, Query(q): Query<RefreshQuery>) -> impl IntoResponse {
    match scan_organizer_cached(state.store.clone(), q.refresh.unwrap_or(false)).await {
        Ok(report) => Json(report).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct ConsolidateReq {
    primary_project_id: Option<String>,
    duplicate_project_ids: Option<Vec<String>>,
    clean_title: Option<String>,
    all: Option<bool>,
}

async fn organizer_consolidate_api(State(state): State<Arc<AppState>>, Json(req): Json<ConsolidateReq>) -> impl IntoResponse {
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
struct PromoteCheckoutReq {
    project_id: String,
    workspace_root: String,
}

async fn organizer_promote_api(State(state): State<Arc<AppState>>, Json(req): Json<PromoteCheckoutReq>) -> impl IntoResponse {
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

async fn organizer_cluster_scan_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match scan_cluster_mirrors(&state.store).await {
        Ok(res) => {
            invalidate_organizer_cache();
            Json(res).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct ArchiveProjectReq {
    archived: bool,
}

async fn archive_project_api(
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

fn copies_in_project(state: &AppState, project_id: &str) -> Vec<SubagentLane> {
    let all = state.store.lanes_with_a_copy(None).unwrap_or_default();
    all.into_iter().filter(|lane| lane.project_id == project_id).collect()
}

/// What deleting a thread or project would take away, and where copies of it stay.
async fn contents_api(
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

async fn thread_contents_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let copies = state.store.lanes_with_a_copy(Some(&id)).unwrap_or_default();
    contents_api(state, copies, move |store| store.thread_contents(&id)).await
}

async fn project_contents_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let copies = copies_in_project(&state, &id);
    contents_api(state, copies, move |store| store.project_contents(&id)).await
}

/// Runs a deletion, which may take a while: it looks through all messages for files that are still in use.
async fn delete_for_good(
    state: Arc<AppState>,
    delete: impl FnOnce(&nb_core::Store) -> anyhow::Result<bool> + Send + 'static,
) -> anyhow::Result<bool> {
    tokio::task::spawn_blocking(move || delete(&state.store)).await?
}

/// What a chat says whose work was going to go on by itself.
const PUT_AWAY: &str = "This chat was put away, so its work no longer waits. Send a message to go on.";

/// A yes to losing what only a container has, which `environments::may_go` asks a person for.
#[derive(Deserialize)]
struct Anyway {
    #[serde(default)]
    anyway: bool,
}

/// Deletes a thread for good. A worktree it has stays on disk, because it may hold work that was never committed.
async fn delete_thread_api(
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
    if thread.kind == ThreadKind::Master {
        return refused("The project's master thread cannot be deleted. Turn it off instead.");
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
async fn project_folder_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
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
struct DeleteProjectQuery {
    /// Also move its folder to the Trash.
    #[serde(default)]
    from_disk: bool,
    #[serde(default)]
    anyway: bool,
}

async fn delete_project_api(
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
async fn delete_project(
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

async fn storage_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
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

async fn storage_backup_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let store = state.store.clone();
    match tokio::task::spawn_blocking(move || store.back_up()).await {
        Ok(Ok(backup)) => Json(json!({ "backup": backup })).into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("{e:#}") }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

/// Turns and subagents that run right now.
fn working_count(state: &AppState) -> usize {
    state.active_run_count() + state.running_lanes.read().expect("running_lanes lock").len()
}

#[derive(Deserialize)]
struct RestoreReq {
    /// The file name of the backup.
    backup: String,
    #[serde(default)]
    stop_work: bool,
}

async fn storage_restore_api(State(state): State<Arc<AppState>>, Json(req): Json<RestoreReq>) -> Response {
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
async fn restore_backup(state: Arc<AppState>, req: RestoreReq) -> anyhow::Result<Option<nb_core::backup::Backup>> {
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
        let _ = state.events_tx.send(json!({ "event": { "type": "chats_restored" } }));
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
async fn stop_all_work(state: &Arc<AppState>) {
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

// ---------------------------------------------------------------------------
// FULL-CONTROL SETTINGS (PROVIDERS · LOCAL LLMS · HARNESS · PRIVACY · TAILSCALE)
// ---------------------------------------------------------------------------

async fn settings_get_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let cfg = load_user_settings();
    let providers = state.providers.read().expect("providers lock").clone();
    let tailscale = discover_tailscale_cached(false).await;
    let payload = UserSettingsPayload {
        providers,
        local_nodes: cfg.local_nodes,
        harness: cfg.harness,
        model_governance: cfg.model_governance,
        tailscale,
        team: cfg.team,
        privacy: cfg.privacy,
        updates: cfg.updates,
        onboarding_completed: cfg.onboarding_completed,
        profiles: cfg.profiles,
        active_profile_id: cfg.active_profile_id,
        default_thread_host: cfg.default_thread_host,
    };
    Json(payload)
}

#[derive(Deserialize)]
struct SaveProfileReq {
    id: Option<String>,
    name: String,
    icon: Option<String>,
    color: Option<String>,
    description: Option<String>,
    default_provider: Option<String>,
    default_model: Option<String>,
}

#[derive(Deserialize)]
struct SetActiveProfileReq {
    profile_id: Option<String>,
}

#[derive(Deserialize)]
struct SetProjectProfileReq {
    profile_id: Option<String>,
}

async fn profiles_list_api() -> impl IntoResponse {
    let cfg = load_user_settings();
    Json(json!({
        "profiles": cfg.profiles,
        "active_profile_id": cfg.active_profile_id,
    }))
}

async fn profiles_save_api(Json(req): Json<SaveProfileReq>) -> impl IntoResponse {
    let name = req.name.trim().to_string();
    if name.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Profile name is required" }))).into_response();
    }
    let mut cfg = nb_core::edit_user_settings();
    let id = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| {
        let slug: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        let clean = slug.trim_matches('-').to_string();
        if clean.is_empty() { new_id("prof") } else { clean }
    });
    let next_order = cfg.profiles.iter().find(|p| p.id == id).map(|p| p.sort_order).unwrap_or(cfg.profiles.len() as i32);
    let prof = WorkspaceProfile {
        id: id.clone(),
        name,
        icon: req.icon.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "folder".into()),
        color: req.color.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "#60a5fa".into()),
        description: req.description.unwrap_or_default().trim().to_string(),
        default_provider: req.default_provider.filter(|s| !s.trim().is_empty()),
        default_model: req.default_model.filter(|s| !s.trim().is_empty()),
        sort_order: next_order,
    };
    cfg.profiles.retain(|p| p.id != id);
    cfg.profiles.push(prof.clone());
    cfg.profiles.sort_by_key(|p| p.sort_order);
    if let Err(e) = save_user_settings(&cfg) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }
    Json(json!({
        "ok": true,
        "profile": prof,
        "profiles": cfg.profiles,
        "active_profile_id": cfg.active_profile_id,
    }))
    .into_response()
}

async fn profiles_delete_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let mut cfg = nb_core::edit_user_settings();
    let before = cfg.profiles.len();
    cfg.profiles.retain(|p| p.id != id);
    if cfg.profiles.len() == before {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": format!("Profile `{id}` not found") }))).into_response();
    }
    if cfg.active_profile_id.as_deref() == Some(id.as_str()) {
        cfg.active_profile_id = None;
    }
    let unassigned = state.store.clear_profile_from_projects(&id).unwrap_or(0);
    if let Err(e) = save_user_settings(&cfg) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }
    Json(json!({
        "ok": true,
        "unassigned_projects": unassigned,
        "profiles": cfg.profiles,
        "active_profile_id": cfg.active_profile_id,
    }))
    .into_response()
}

async fn profiles_set_active_api(Json(req): Json<SetActiveProfileReq>) -> impl IntoResponse {
    let mut cfg = nb_core::edit_user_settings();
    let next = req.profile_id.filter(|s| !s.trim().is_empty() && s != "all");
    if let Some(ref pid) = next
        && !cfg.profiles.iter().any(|p| &p.id == pid)
    {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("Unknown profile `{pid}`") }))).into_response();
    }
    cfg.active_profile_id = next.clone();
    if let Err(e) = save_user_settings(&cfg) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }
    Json(json!({ "ok": true, "active_profile_id": next })).into_response()
}

async fn profiles_auto_assign_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let cfg = load_user_settings();
    let valid: Vec<String> = cfg.profiles.iter().map(|p| p.id.clone()).collect();
    match state.store.auto_assign_unassigned_profiles(&valid) {
        Ok(assigned) => Json(json!({
            "ok": true,
            "assigned": assigned,
            "profiles": cfg.profiles,
        }))
        .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn project_set_profile_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<SetProjectProfileReq>,
) -> impl IntoResponse {
    let next = req.profile_id.filter(|s| !s.trim().is_empty());
    match state.store.set_project_profile(&id, next.as_deref()) {
        Ok(()) => Json(json!({ "ok": true, "project_id": id, "profile_id": next })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn settings_save_governance_api(State(state): State<Arc<AppState>>, Json(mut gov): Json<ModelGovernanceConfig>) -> impl IntoResponse {
    // Clean whitespace & deduplicate lists
    gov.disabled_models = gov.disabled_models.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    gov.disabled_efforts = gov.disabled_efforts.into_iter().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
    gov.max_output_tokens_by_model = gov
        .max_output_tokens_by_model
        .into_iter()
        .filter_map(|(k, v)| {
            let clean_k = k.trim().to_string();
            let clean_v = nb_core::sanitize_max_tokens(Some(v))?;
            if clean_k.is_empty() { None } else { Some((clean_k, clean_v)) }
        })
        .collect();
    let cfg = {
        let mut cfg = nb_core::edit_user_settings();
        cfg.model_governance = gov.clone();
        if let Err(e) = save_user_settings(&cfg) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
        cfg.finish()
    };
    let preview = resolve_live_frontier_orchestrator(&state, &gov, &cfg.harness.default_effort, None, None, None).await.ok();
    Json(json!({
        "ok": true,
        "model_governance": gov,
        "orchestrator_preview": preview,
    }))
    .into_response()
}

/// A new provider never replaces one that already has the same name.
pub(crate) fn new_provider_id(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let slug: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let base = match slug.trim_matches('-') {
        "" => "custom-provider".to_string(),
        slug => format!("custom-{slug}"),
    };
    if !taken(&base) {
        return base;
    }
    (2..).map(|n| format!("{base}-{n}")).find(|id| !taken(id)).expect("some number is free")
}

#[derive(Deserialize)]
struct ProviderEnabledReq {
    enabled: bool,
}

/// Turns a provider on or off without copying the rest of it into the saved settings, so one that is
/// found automatically keeps following what is installed.
async fn settings_provider_enabled_api(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<ProviderEnabledReq>,
) -> Response {
    if state.find_provider(&id).is_none() {
        return fail(StatusCode::NOT_FOUND, "provider not found");
    }
    let mut cfg = nb_core::edit_user_settings();
    cfg.disabled_provider_ids.retain(|x| x != &id);
    if !req.enabled {
        cfg.disabled_provider_ids.push(id.clone());
    }
    if let Some(saved) = cfg.custom_providers.iter_mut().find(|p| p.id == id) {
        saved.enabled = req.enabled;
    }
    if let Err(e) = save_user_settings(&cfg) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *state.providers.write().expect("providers lock") = crate::orchestrator::discover_all_providers();
    invalidate_balance_cache();
    Json(json!({ "ok": true })).into_response()
}

async fn settings_save_provider_api(State(state): State<Arc<AppState>>, Json(req): Json<SaveProviderReq>) -> impl IntoResponse {
    let saved = load_user_settings().custom_providers;
    let driver = parse_driver_kind(&req.driver);
    let base_url = req.base_url.as_deref().map(str::trim).filter(|url| !url.is_empty());
    let web_address = |url: &str| reqwest::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host());
    let problem = if req.display_name.trim().is_empty() {
        Some("Enter a name for the provider.")
    } else if base_url.is_some_and(|url| !web_address(url)) {
        Some("Enter the base URL in full, for example https://api.example.com/v1 or http://localhost:11434/v1.")
    } else if req.id.is_none() && base_url.is_none() && driver == nb_core::ProviderDriverKind::OpenAiCompat {
        Some("Enter the base URL of the server, for example https://api.example.com/v1.")
    } else if driver == nb_core::ProviderDriverKind::AcpAgent {
        // Older versions can't read settings with such a provider in them.
        Some("Add or change this one under Settings, Providers, Browse.")
    } else {
        None
    };
    if let Some(problem) = problem {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": problem }))).into_response();
    }
    let id =
        req.id.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
            new_provider_id(&req.display_name, |id| state.find_provider(id).is_some() || saved.iter().any(|p| p.id == id))
        });

    let mut api_key_ref = saved
        .iter()
        .find(|p| p.id == id)
        .and_then(|p| p.api_key_ref.clone())
        .or_else(|| state.find_provider(&id).and_then(|p| p.api_key_ref));

    if let Some(raw_key) = req.api_key.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if let Err(e) = save_provider_keychain_secret(&id, raw_key) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("The API key could not be saved: {e}") })))
                .into_response();
        }
        api_key_ref = Some(format!("keychain:dev.nbcode.provider.{id}"));
    }

    let tier = req
        .provider_tier
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| matches!(s.as_str(), "local" | "open_router" | "frontier"))
        .unwrap_or_default();
    let is_open_weight = req.is_open_weight || matches!(tier.as_str(), "local" | "open_router");
    let existing_live = state.find_provider(&id);
    let mut provider = ProviderInstanceConfig {
        id: id.clone(),
        display_name: req.display_name.trim().to_string(),
        driver,
        enabled: req.enabled,
        is_open_weight,
        provider_tier: tier,
        base_url: base_url.map(String::from),
        binary_path: existing_live.as_ref().and_then(|p| p.binary_path.clone()),
        home_path: existing_live.as_ref().and_then(|p| p.home_path.clone()),
        default_model: req.default_model.trim().to_string(),
        allowed_models: if req.allowed_models.is_empty() { vec![req.default_model.trim().to_string()] } else { req.allowed_models },
        extra_body: existing_live.and_then(|p| p.extra_body),
        api_key_ref,
    };
    provider.provider_tier = nb_core::infer_provider_tier(&provider);
    // Another account at the maker: its login has to be apart from the one that is there. One that had an address until now
    // has no folder yet.
    if provider.home_path.is_none()
        && !matches!(id.as_str(), "claude-code" | "codex")
        && !id.contains("-hub")
        && provider.base_url.is_none()
        && matches!(provider.driver, nb_core::ProviderDriverKind::ClaudeCli | nb_core::ProviderDriverKind::CodexCli)
    {
        let home = nb_core::nb_home_dir().join("accounts").join(&id);
        if let Err(e) = nb_core::files::private_folder(&home) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("The account has no folder: {e}") })))
                .into_response();
        }
        provider.home_path = Some(home.display().to_string());
    }
    // Nobody can guess what a local server calls its models.
    if req.id.is_none()
        && provider.provider_tier == "local"
        && let Ok(models) = nb_providers::discover_openai_models(&provider).await
        && !models.iter().any(|model| model.id == provider.default_model)
        && let Some(first) = models.first()
    {
        provider.default_model = first.id.clone();
        provider.allowed_models = vec![first.id.clone()];
    }

    {
        let mut cfg = nb_core::edit_user_settings();
        cfg.disabled_provider_ids.retain(|x| x != &id);
        if !req.enabled {
            cfg.disabled_provider_ids.push(id.clone());
        }
        cfg.custom_providers.retain(|p| p.id != id);
        cfg.custom_providers.push(provider.clone());
        if let Err(e) = save_user_settings(&cfg) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
    }

    let refreshed = crate::orchestrator::discover_all_providers();
    *state.providers.write().expect("providers lock") = refreshed;
    invalidate_balance_cache();
    Json(json!({ "provider": provider })).into_response()
}

async fn settings_delete_provider_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    if nb_core::agents::added_agent(&id).is_some() {
        return crate::coding_agents::remove(State(state), Path(id)).await;
    }
    let saved = {
        let mut cfg = nb_core::edit_user_settings();
        let at = cfg.custom_providers.iter().position(|p| p.id == id);
        let saved = at.map(|at| cfg.custom_providers.remove(at));
        if saved.is_none() && !cfg.disabled_provider_ids.contains(&id) {
            cfg.disabled_provider_ids.push(id.clone());
        }
        if let Err(e) = save_user_settings(&cfg) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
        saved
    };
    *state.providers.write().expect("providers lock") = crate::orchestrator::discover_all_providers();
    invalidate_balance_cache();

    let service = format!("dev.nbcode.provider.{id}");
    let had_key = saved.is_some_and(|p| p.api_key_ref == Some(format!("keychain:{service}")));
    let key_error =
        if had_key { crate::keychain_vault::delete_keychain_secret(&service, &id).await.err().map(|e| e.to_string()) } else { None };
    // One that is found automatically can only be turned off: it would come back at the next start.
    let removed = state.find_provider(&id).is_none();
    Json(json!({ "ok": true, "removed": removed, "key_error": key_error })).into_response()
}

async fn settings_test_provider_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let Some(provider) = state.find_provider(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "provider not found" }))).into_response();
    };
    let start = std::time::Instant::now();
    let (ok, message, models) = match provider_models::check(&provider).await {
        Ok((message, models)) => (true, message, models),
        Err(e) => (false, format!("{e:#}"), 0),
    };
    Json(json!({
        "ok": ok,
        "latency_ms": start.elapsed().as_millis() as u64,
        "models_found": models,
        "message": message,
    }))
    .into_response()
}

async fn settings_save_local_node_api(State(state): State<Arc<AppState>>, Json(mut node): Json<LocalNodeConfig>) -> impl IntoResponse {
    if node.id.trim().is_empty() {
        node.id = new_id("lnode");
    }
    let mut cfg = nb_core::edit_user_settings();
    cfg.local_nodes.retain(|n| n.id != node.id);
    cfg.local_nodes.push(node);
    cfg.local_nodes.sort_by_key(|node| std::cmp::Reverse(node.priority));
    if let Err(e) = save_user_settings(&cfg) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }
    let refreshed = crate::orchestrator::discover_all_providers();
    *state.providers.write().expect("providers lock") = refreshed;
    Json(json!({ "nodes": cfg.local_nodes })).into_response()
}

async fn settings_delete_local_node_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    let mut cfg = nb_core::edit_user_settings();
    cfg.local_nodes.retain(|n| n.id != id);
    if let Err(e) = save_user_settings(&cfg) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
    }
    let refreshed = crate::orchestrator::discover_all_providers();
    *state.providers.write().expect("providers lock") = refreshed;
    Json(json!({ "nodes": cfg.local_nodes })).into_response()
}

async fn settings_test_local_node_api(Path(id): Path<String>) -> impl IntoResponse {
    let cfg = load_user_settings();
    let Some(node) = cfg.local_nodes.into_iter().find(|n| n.id == id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "local node not found" }))).into_response();
    };
    let start = std::time::Instant::now();
    let base = node.base_url.trim().trim_end_matches('/');
    let url = if base.ends_with("/v1") { format!("{base}/models") } else { format!("{base}/v1/models") };
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(5)).build().unwrap_or_default();
    match client.get(&url).send().await {
        Ok(resp) if resp.status().is_success() => {
            let val: Value = resp.json().await.unwrap_or_default();
            let count = val.get("data").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(1);
            Json(json!({
                "ok": true,
                "latency_ms": start.elapsed().as_millis() as u64,
                "models_found": count,
                "message": format!("Online · {count} models · {}ms", start.elapsed().as_millis()),
            }))
            .into_response()
        }
        Ok(resp) => Json(json!({
            "ok": false,
            "latency_ms": start.elapsed().as_millis() as u64,
            "models_found": 0,
            "message": format!("HTTP {} from {url}", resp.status()),
        }))
        .into_response(),
        Err(e) => Json(json!({
            "ok": false,
            "latency_ms": start.elapsed().as_millis() as u64,
            "models_found": 0,
            "message": format!("Unreachable: {e}"),
        }))
        .into_response(),
    }
}

async fn settings_save_harness_api(
    State(state): State<Arc<AppState>>,
    by_agent: Option<axum::Extension<AgentBrowser>>,
    by: ByAgent,
    Json(mut harness): Json<HarnessConfig>,
) -> impl IntoResponse {
    harness.auto_compact_percent = nb_core::sanitize_auto_compact_percent(harness.auto_compact_percent);
    let mut cfg = nb_core::edit_user_settings();
    let decides = |harness: &HarnessConfig| (harness.default_full_bypass, harness.fleet_harness_dir.clone(), harness.remember_corrections);
    let unchanged = decides(&cfg.harness) == decides(&harness);
    if let Err(refused) = keep_autonomy(by_agent, unchanged) {
        return refused.into_response();
    }
    if let Err(refused) = keep_sandbox(by, cfg.harness.default_sandbox_mode == harness.default_sandbox_mode) {
        return refused.into_response();
    }
    cfg.harness = harness.clone();
    match save_user_settings(&cfg) {
        Ok(()) => {
            state.emit_ws_event("", "", json!({ "type": "settings_updated" }));
            Json(json!({ "harness": harness })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct SavePrivacyReq {
    local_training_capture: bool,
    google_drive_sync_enabled: bool,
    rclone_remote: String,
    #[serde(default)]
    training_destination: Option<String>,
    #[serde(default)]
    local_export_folder: Option<String>,
}

async fn settings_save_privacy_api(State(state): State<Arc<AppState>>, Json(req): Json<SavePrivacyReq>) -> impl IntoResponse {
    let mut cfg = nb_core::edit_user_settings();
    let before = cfg.privacy.clone();
    cfg.privacy.external_telemetry = false;
    cfg.privacy.local_training_capture = req.local_training_capture;
    cfg.privacy.rclone_remote = req.rclone_remote.trim().to_string();
    if let Some(folder) = req.local_export_folder {
        cfg.privacy.local_export_folder = folder.trim().to_string();
    }
    let dest = match req.training_destination.as_deref().map(str::trim) {
        Some("folder") => "folder",
        Some("rclone") => "rclone",
        Some("local") => "local",
        _ if req.google_drive_sync_enabled => "rclone",
        _ => "local",
    };
    cfg.privacy.training_destination = dest.to_string();
    cfg.privacy.google_drive_sync_enabled = dest == "rclone";
    match save_user_settings(&cfg).and_then(|()| state.training.place_changed(&before, &cfg.privacy)) {
        Ok(()) => Json(json!({ "privacy": cfg.privacy })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn tailscale_status_api(Query(q): Query<RefreshQuery>) -> impl IntoResponse {
    Json(discover_tailscale_cached(q.refresh.unwrap_or(false)).await)
}

#[derive(Deserialize)]
struct TailscaleConfigReq {
    tailscale_bind_enabled: Option<bool>,
    default_thread_host: Option<String>,
    manual_peers: Option<Vec<String>>,
}

async fn tailscale_config_api(Json(req): Json<TailscaleConfigReq>) -> impl IntoResponse {
    let peers_changed = req.manual_peers.is_some();
    let cfg = {
        let mut cfg = nb_core::edit_user_settings();
        if let Some(b) = req.tailscale_bind_enabled {
            cfg.tailscale_bind_enabled = b;
        }
        if let Some(host) = req.default_thread_host {
            let norm = host.trim().to_lowercase();
            cfg.default_thread_host = if norm.is_empty() { "mac".into() } else { norm };
        }
        if let Some(peers) = req.manual_peers {
            cfg.manual_peers = peers.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        }
        if let Err(e) = save_user_settings(&cfg) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response();
        }
        cfg.finish()
    };
    // Fast-path: updating default_thread_host or bind toggle updates cached status in <1ms without blocking on peer probes
    if !peers_changed
        && let Some(lock) = TAILSCALE_CACHE.get()
        && let Ok(mut guard) = lock.write()
        && let Some((ts, ref mut val)) = *guard
    {
        val.tailscale_bind_enabled = cfg.tailscale_bind_enabled;
        val.default_thread_host = cfg.default_thread_host.clone();
        let snapshot = val.clone();
        let _ = ts;
        return Json(snapshot).into_response();
    }
    Json(discover_tailscale_cached(peers_changed).await).into_response()
}

/// Exports a non-secret canonical sync bundle over Tailscale (projects + remotes + checkouts + MCP configs + local nodes + harness).
async fn tailscale_bundle_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let cfg = load_user_settings();
    let ts = discover_tailscale_status(&cfg, 7337).await;
    let host_name = ts.self_hostname.unwrap_or_else(|| "mac".into());
    let projects = state.store.list_projects().unwrap_or_default();
    let checkouts = state.store.list_all_project_checkouts().unwrap_or_default();
    let mcps = state.mcp.list();
    let proj_entries: Vec<Value> = fingerprints(projects)
        .await
        .iter()
        .map(|(p, fp)| {
            json!({
                "title": fp.clean_title,
                "canonical_key": fp.canonical_key,
                "canonical_slug": fp.canonical_slug,
                "git_remote": fp.git_remote,
                "host": host_name,
                "workspace_root": p.workspace_root,
                "branch": fp.branch,
                "dirty_files": fp.dirty_files,
                "pinned": p.pinned,
                "master_enabled": p.master_enabled,
            })
        })
        .collect();
    Json(json!({
        "host": host_name,
        "generated_at": Utc::now().to_rfc3339(),
        "projects": proj_entries,
        "checkouts": checkouts,
        "mcps": mcps,
        "local_nodes": cfg.local_nodes,
        "harness": cfg.harness,
    }))
}

#[derive(Deserialize)]
struct TailscaleSyncReq {
    peer_url: String,
}

async fn tailscale_apply_api(State(state): State<Arc<AppState>>, Json(bundle): Json<Value>) -> impl IntoResponse {
    let applied = apply_peer_bundle(&state, &bundle).await;
    Json(applied)
}

async fn tailscale_sync_api(State(state): State<Arc<AppState>>, Json(req): Json<TailscaleSyncReq>) -> impl IntoResponse {
    let peer = req.peer_url.trim().trim_end_matches('/').to_string();
    if peer.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "peer_url required" }))).into_response();
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        // Following a peer's redirect would let it send requests as this Mac.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default();

    // 1. Pull peer's canonical bundle and merge into our local canonical registry
    let pull_url = format!("{peer}/api/tailscale/bundle");
    let pulled = match client.get(&pull_url).send().await {
        Ok(r) if r.status().is_success() => match r.json::<Value>().await {
            Ok(v) => v,
            Err(e) => {
                return (StatusCode::BAD_GATEWAY, Json(json!({ "error": format!("Invalid bundle from {peer}: {e}") }))).into_response();
            }
        },
        Ok(r) => {
            return (StatusCode::BAD_GATEWAY, Json(json!({ "error": format!("Peer {peer} returned HTTP {}", r.status()) })))
                .into_response();
        }
        Err(e) => {
            return (StatusCode::BAD_GATEWAY, Json(json!({ "error": format!("Cannot reach NB Code on {peer}: {e}") }))).into_response();
        }
    };

    let stats = apply_peer_bundle(&state, &pulled).await;

    // 2. Push our own bundle back so sync is 1-click bidirectional!
    let my_cfg = load_user_settings();
    let ts = discover_tailscale_status(&my_cfg, 7337).await;
    let my_host = ts.self_hostname.unwrap_or_else(|| "mac".into());
    let my_projects = state.store.list_projects().unwrap_or_default();
    let my_entries: Vec<Value> = fingerprints(my_projects)
        .await
        .iter()
        .map(|(p, fp)| {
            json!({
                "title": fp.clean_title,
                "canonical_key": fp.canonical_key,
                "canonical_slug": fp.canonical_slug,
                "git_remote": fp.git_remote,
                "host": my_host,
                "workspace_root": p.workspace_root,
                "branch": fp.branch,
                "dirty_files": fp.dirty_files,
                "pinned": p.pinned,
                "master_enabled": p.master_enabled,
            })
        })
        .collect();
    let push_payload = json!({
        "host": my_host,
        "generated_at": Utc::now().to_rfc3339(),
        "projects": my_entries,
        "checkouts": state.store.list_all_project_checkouts().unwrap_or_default(),
        "mcps": state.mcp.list(),
        "local_nodes": my_cfg.local_nodes,
        "harness": my_cfg.harness,
    });
    let _ = client.post(format!("{peer}/api/tailscale/apply")).json(&push_payload).send().await;

    record_peer_sync_time(&peer);
    Json(json!({
        "ok": true,
        "peer_url": peer,
        "projects_synced": stats["projects_synced"],
        "checkouts_synced": stats["checkouts_synced"],
        "mcps_synced": stats["mcps_synced"],
        "message": format!(
            "Synced with {} ({} checkouts linked, {} MCP servers added, turned off until you review them)",
            peer, stats["checkouts_synced"], stats["mcps_synced"]
        ),
    }))
    .into_response()
}

/// Waits for Git where that holds nothing up.
async fn fingerprints(projects: Vec<Project>) -> Vec<(Project, nb_core::WorkspaceFingerprint)> {
    let look = move || {
        let look = |project: Project| {
            let print = nb_core::fingerprint_project(&project, 0);
            (project, print)
        };
        projects.into_iter().map(look).collect()
    };
    // None at all would look as if there were no projects.
    tokio::task::spawn_blocking(look).await.unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()))
}

async fn apply_peer_bundle(state: &AppState, bundle: &Value) -> Value {
    let prints = fingerprints(state.store.list_projects().unwrap_or_default()).await;
    let mut by_key: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut by_slug: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for (p, fp) in &prints {
        by_key.insert(fp.canonical_key.clone(), p.id.clone());
        by_slug.insert(fp.canonical_slug.clone(), p.id.clone());
    }

    let now = Utc::now().to_rfc3339();
    let mut projects_synced = 0usize;
    let mut checkouts_synced = 0usize;
    let peer_host = bundle["host"].as_str().unwrap_or("peer").to_string();

    if let Some(arr) = bundle["projects"].as_array() {
        for item in arr {
            let key = item["canonical_key"].as_str().unwrap_or("");
            let slug = item["canonical_slug"].as_str().unwrap_or("");
            let root = item["workspace_root"].as_str().unwrap_or("");
            if root.is_empty() {
                continue;
            }
            if let Some(pid) = by_key.get(key).or_else(|| by_slug.get(slug)) {
                projects_synced += 1;
                let chk = ProjectCheckout {
                    id: new_id("chk"),
                    project_id: pid.clone(),
                    host: item["host"].as_str().unwrap_or(&peer_host).to_string(),
                    workspace_root: root.to_string(),
                    role: "mirror".into(),
                    git_remote: item["git_remote"].as_str().map(String::from),
                    branch: item["branch"].as_str().map(String::from),
                    dirty_files: item["dirty_files"].as_u64().unwrap_or(0) as usize,
                    last_commit_ago: None,
                    last_seen_at: now.clone(),
                };
                if state.store.upsert_project_checkout(&chk).is_ok() {
                    checkouts_synced += 1;
                }
            }
        }
    }

    // MCP servers this Mac doesn't have yet. They can run commands and give agents instructions, so
    // they stay off until someone here has looked at them.
    let mut mcps_synced = 0usize;
    for m in bundle["mcps"].as_array().into_iter().flatten() {
        let Ok(server) = serde_json::from_value::<nb_core::McpServerConfig>(m.clone()) else { continue };
        let key = |name: &str| name.to_lowercase().replace('_', "-");
        if state.mcp.list().iter().any(|known| key(&known.name) == key(&server.name)) {
            continue;
        }
        let saved = state.mcp.save_custom(SaveMcpReq {
            name: server.name,
            enabled: false,
            transport: server.transport,
            command: server.command,
            args: server.args,
            url: server.url,
            bearer_token: None,
            env: Default::default(),
        });
        mcps_synced += usize::from(saved.is_ok());
    }

    json!({
        "ok": true,
        "projects_synced": projects_synced,
        "checkouts_synced": checkouts_synced,
        "mcps_synced": mcps_synced,
    })
}

// ---------------------------------------------------------------------------
// LIVE FRONTIER CLI MONITOR, FRONTIER MODEL OFFERS & CUSTOM APP UPDATER API
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct UpdatesQuery {
    force: Option<bool>,
}

async fn updates_status_api(State(state): State<Arc<AppState>>, Query(q): Query<UpdatesQuery>) -> impl IntoResponse {
    let summary = updater::get_updates_status(state, q.force.unwrap_or(false)).await;
    Json(summary)
}

async fn updates_preferences_api(State(state): State<Arc<AppState>>, Json(prefs): Json<UpdatePreferences>) -> impl IntoResponse {
    match updater::save_update_preferences(prefs) {
        Ok(saved) => {
            let summary = updater::get_updates_status(state, false).await;
            Json(json!({ "ok": true, "preferences": saved, "summary": summary })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct WhatsNewAckReq {
    version: Option<String>,
}

async fn updates_whats_new_ack_api(State(state): State<Arc<AppState>>, Json(req): Json<WhatsNewAckReq>) -> impl IntoResponse {
    match updater::acknowledge_whats_new(req.version) {
        Ok(prefs) => {
            let summary = updater::get_updates_status(state, false).await;
            Json(json!({ "ok": true, "preferences": prefs, "summary": summary })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct DismissNoticeReq {
    version: String,
}

async fn updates_notice_dismiss_api(State(state): State<Arc<AppState>>, Json(req): Json<DismissNoticeReq>) -> impl IntoResponse {
    match updater::dismiss_update_notice(req.version) {
        Ok(prefs) => {
            let summary = updater::get_updates_status(state, false).await;
            Json(json!({ "ok": true, "preferences": prefs, "summary": summary })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn updates_cli_run_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> impl IntoResponse {
    match updater::run_cli_update(state.clone(), &id).await {
        Ok(exec) => {
            let summary = updater::get_updates_status(state, false).await;
            Json(json!({ "ok": exec.ok, "execution": exec, "summary": summary })).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

async fn updates_cli_run_all_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let executions = updater::run_all_cli_updates(state.clone()).await;
    let all_ok = executions.iter().all(|e| e.ok);
    let summary = updater::get_updates_status(state, false).await;
    Json(json!({ "ok": all_ok, "executions": executions, "summary": summary }))
}

#[derive(Deserialize)]
struct ApplyModelOfferItem {
    provider_id: String,
    model_id: String,
}

#[derive(Deserialize)]
struct ApplyModelsReq {
    models: Vec<ApplyModelOfferItem>,
}

async fn updates_models_apply_api(State(state): State<Arc<AppState>>, Json(req): Json<ApplyModelsReq>) -> impl IntoResponse {
    let targets: Vec<(String, String)> = req.models.into_iter().map(|m| (m.provider_id, m.model_id)).collect();
    match updater::apply_frontier_model_offers(state, targets).await {
        Ok((added, summary)) => Json(json!({ "ok": true, "added": added, "summary": summary })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

async fn updates_swap_status_api() -> impl IntoResponse {
    Json(updater::get_swap_status())
}

async fn voice_status_api() -> impl IntoResponse {
    Json(crate::voice::voice_status_async().await)
}

async fn voice_riku_api() -> impl IntoResponse {
    Json(crate::voice::riku_offer().await)
}

async fn voice_riku_download_api() -> impl IntoResponse {
    match crate::voice::riku_download().await {
        Ok(reply) => Json(reply).into_response(),
        Err(error) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": format!("Riku couldn't be downloaded. {error:#}") }))).into_response()
        }
    }
}

async fn voice_transcribe_api(Json(req): Json<crate::voice::TranscribeReq>) -> impl IntoResponse {
    match crate::voice::transcribe_audio(req).await {
        Ok(val) => Json(val).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

async fn voice_speak_api(Json(req): Json<crate::voice::SpeakReq>) -> impl IntoResponse {
    match crate::voice::speak_text(req).await {
        Ok(val) => Json(val).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

async fn updates_app_install_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match updater::install_app_update(state).await {
        Ok(res) => Json(res).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

// ============================================================================
// Team: what others in the tailnet are working on. Nobody can start anything here from another computer.
// ============================================================================

async fn team_config_get_api() -> impl IntoResponse {
    Json(load_user_settings().team)
}

#[derive(Deserialize)]
struct TeamConfigUpdateReq {
    enabled: Option<bool>,
    member_name: Option<String>,
    member_color: Option<String>,
    collision_policy: Option<String>,
    share_active_claims: Option<bool>,
    share_turn_receipts: Option<bool>,
    auto_sync_interval_secs: Option<u64>,
    lease_ttl_secs: Option<u64>,
}

async fn team_config_put_api(Json(req): Json<TeamConfigUpdateReq>) -> impl IntoResponse {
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

async fn team_snapshot_api(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(crate::team::build_local_snapshot(&state))
}

async fn team_gossip_api(State(state): State<Arc<AppState>>, Json(snapshot): Json<nb_core::TeamPeerSnapshot>) -> Response {
    if !load_user_settings().team.enabled {
        return fail(StatusCode::FORBIDDEN, "team presence is off on this computer");
    }
    Json(crate::team::ingest_peer_snapshot(&state, &snapshot)).into_response()
}

#[derive(Deserialize, Default)]
struct TeamSyncReq {
    #[serde(default)]
    peer_url: Option<String>,
}

async fn team_sync_api(State(state): State<Arc<AppState>>, body: Option<Json<TeamSyncReq>>) -> impl IntoResponse {
    let peer_url = body.and_then(|b| b.0.peer_url);
    Json(crate::team::sync_team_with_peers(state, peer_url).await)
}

async fn project_team_state_api(State(state): State<Arc<AppState>>, Path(project_id): Path<String>) -> impl IntoResponse {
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
struct CreateTeamLeaseReq {
    file_paths: Vec<String>,
    #[serde(default)]
    symbols: Vec<String>,
    intent: String,
    #[serde(default)]
    ttl_secs: Option<u64>,
}

async fn project_team_lease_api(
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

async fn team_release_lease_api(State(state): State<Arc<AppState>>, Path(lease_id): Path<String>) -> impl IntoResponse {
    let released = state.store.release_team_lease(&lease_id).unwrap_or(false);
    Json(json!({ "ok": released, "lease_id": lease_id }))
}

#[derive(Deserialize)]
struct CreateTeamHandoffReq {
    #[serde(default)]
    kind: Option<String>, // "handoff" | "note" | "turn_receipt"
    summary: String,
    #[serde(default)]
    target_member: Option<String>,
    #[serde(default)]
    files_changed: Vec<String>,
    #[serde(default)]
    commit_sha: Option<String>,
    #[serde(default)]
    lines_added: usize,
    #[serde(default)]
    lines_deleted: usize,
    #[serde(default)]
    verify_passed: Option<bool>,
}

async fn project_team_handoff_api(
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

async fn team_ack_event_api(State(state): State<Arc<AppState>>, Path(event_id): Path<String>) -> impl IntoResponse {
    let ok = state.store.acknowledge_team_event(&event_id).unwrap_or(false);
    Json(json!({ "ok": ok, "event_id": event_id }))
}

#[derive(Deserialize)]
struct CheckCollisionReq {
    file_path: String,
    #[serde(default)]
    symbols: Vec<String>,
    #[serde(default)]
    blast_paths: Vec<String>,
}

async fn project_team_check_collision_api(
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
struct ThreadBtwReq {
    question: String,
    provider_id: Option<String>,
    model: Option<String>,
}

async fn swarm_snapshot_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match state.store.swarm_board(&id, "", 60) {
        Ok(board) => Json(board).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

fn swarm_response(state: &AppState, project_id: &str, changes: bool, reply: anyhow::Result<nb_core::SwarmReply>) -> Response {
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
struct SwarmToolReq {
    thread_id: Option<String>,
    lane_id: Option<String>,
    #[serde(default)]
    args: Value,
}

async fn swarm_tool_api(
    State(state): State<Arc<AppState>>,
    Path((id, tool)): Path<(String, String)>,
    Json(req): Json<SwarmToolReq>,
) -> Response {
    let caller = nb_core::SwarmCaller { thread_id: req.thread_id, lane_id: req.lane_id };
    swarm_response(&state, &id, nb_core::changes_board(&tool), state.store.swarm_tool(&id, &caller, &tool, &req.args))
}

async fn swarm_free_api(State(state): State<Arc<AppState>>, Path((id, claim_id)): Path<(String, String)>) -> Response {
    let freed = state.store.swarm_free(&id, &claim_id);
    swarm_response(&state, &id, true, freed.map(|freed| Ok(json!({ "ok": true, "released": freed }))))
}

#[derive(Deserialize)]
struct SwarmSetSubtaskReq {
    status: String,
}

async fn swarm_set_subtask_api(
    State(state): State<Arc<AppState>>,
    Path((id, task_id)): Path<(String, String)>,
    Json(req): Json<SwarmSetSubtaskReq>,
) -> Response {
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

async fn thread_btw_api(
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

async fn list_thread_checkpoints_api(State(state): State<Arc<AppState>>, Path(thread_id): Path<String>) -> impl IntoResponse {
    match state.store.list_checkpoints(&thread_id, 60) {
        Ok(checkpoints) => Json(json!({ "ok": true, "checkpoints": checkpoints })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize, Default)]
struct CreateCheckpointReq {
    label: Option<String>,
}

async fn create_thread_checkpoint_api(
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

async fn checkpoint_changes_api(State(state): State<Arc<AppState>>, Path((_, checkpoint_id)): Path<(String, String)>) -> impl IntoResponse {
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
struct EnableWorktreeReq {
    base_branch: Option<String>,
    /// Where the thread's agent runs: `boat`, or empty for this computer.
    #[serde(default)]
    runs_on: String,
}

async fn thread_worktree_enable_api(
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

async fn thread_worktree_status_api(State(state): State<Arc<AppState>>, Path(thread_id): Path<String>) -> impl IntoResponse {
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
struct ThreadWorktreeMergeReq {
    #[serde(default)]
    squash: bool,
    commit_message: Option<String>,
    #[serde(default = "default_true_flag")]
    cleanup: bool,
    #[serde(default)]
    anyway: bool,
}

fn default_true_flag() -> bool {
    true
}

async fn thread_worktree_merge_api(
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

async fn thread_worktree_discard_api(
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
struct RestoreWorktreeReq {
    worktree_path: String,
    branch: String,
    base_branch: String,
}

async fn thread_worktree_restore_api(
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
struct GlobalSearchQuery {
    q: Option<String>,
    project_id: Option<String>,
    role: Option<String>,
    limit: Option<usize>,
}

async fn global_search_api(State(state): State<Arc<AppState>>, Query(q): Query<GlobalSearchQuery>) -> impl IntoResponse {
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
struct GitPrDraftReq {
    base: Option<String>,
    #[serde(default)]
    include_critic: bool,
    thread_id: Option<String>,
}

async fn project_git_pr_draft_api(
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
struct GitCreatePrReq {
    title: String,
    #[serde(default)]
    body: String,
    base: Option<String>,
    #[serde(default)]
    draft: bool,
    thread_id: Option<String>,
}

async fn project_git_pr_api(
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
struct DevServersQuery {
    worktree: Option<String>,
}

async fn project_dev_servers_api(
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

async fn project_stop_dev_server_api(Path((_id, pid)): Path<(String, u32)>) -> impl IntoResponse {
    match crate::dev_servers::stop_local_dev_server(pid).await {
        Ok(()) => Json(json!({ "ok": true, "pid": pid })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

#[cfg(test)]
mod team_tests {
    use super::*;

    #[test]
    fn a_chat_never_moves_to_another_account_because_its_own_was_turned_off() {
        let (state, ..) = crate::orchestrator::tests::make_test_state();
        let provider = |id: &str, enabled| -> ProviderInstanceConfig {
            serde_json::from_value(
                json!({ "id": id, "display_name": id, "driver": "codex_cli", "enabled": enabled, "is_open_weight": false,
                "default_model": "gpt-6.3-astra", "allowed_models": [] }),
            )
            .unwrap()
        };
        *state.providers.write().unwrap() = vec![provider("codex", true), provider("codex-work", false)];
        assert_eq!(canonical_provider_id(&state, "codex-work"), "codex-work");
        assert_eq!(canonical_provider_id(&state, "codex-gone"), "codex", "one that isn't here goes on with what is");
    }

    #[test]
    fn a_second_provider_with_the_same_name_gets_its_own_id() {
        let taken = ["custom-openrouter", "custom-openrouter-2"];
        assert_eq!(new_provider_id("OpenRouter", |id| taken.contains(&id)), "custom-openrouter-3");
        assert_eq!(new_provider_id(" My Server! ", |_| false), "custom-my-server");
        assert_eq!(new_provider_id("模型", |id| id == "custom-provider"), "custom-provider-2");
    }

    #[tokio::test]
    async fn an_agent_can_not_choose_that_its_suggestions_count_at_once() {
        let _choice = crate::turn_tests::memory::CORRECTIONS.lock().await;
        let mut harness = load_user_settings().harness;
        harness.remember_corrections = nb_core::settings::Remembering::Save;
        let refused = settings_save_harness_api(State(test_state()), Some(axum::Extension(AgentBrowser)), ByAgent(true), Json(harness))
            .await
            .into_response();
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn only_a_person_chooses_a_mode_or_a_speed() {
        let agent = || Some(axum::Extension(AgentBrowser));
        for (mode, own, speed) in [(Some(TurnMode::Build), None, None), (None, Some("reviewer"), None), (None, None, Some("fast"))] {
            assert!(keep_mode_and_speed(agent(), mode, own, speed).is_err() && keep_mode_and_speed(None, mode, own, speed).is_ok());
        }
        assert!(keep_mode_and_speed(agent(), None, Some(""), Some("")).is_ok());
    }

    use nb_core::{Store, shipped_agent_roster};
    use std::collections::{HashMap, HashSet};
    use std::sync::RwLock;

    #[test]
    fn a_provider_has_run_out_when_its_plan_or_the_limit_of_the_model_is_used_up() {
        let window = |model: Option<&str>, left_percent: f64| nb_providers::QuotaWindowSummary {
            model: model.map(String::from),
            left_percent,
            resets_at_utc: Some((Utc::now() + chrono::TimeDelta::hours(3)).to_rfc3339()),
            ..Default::default()
        };
        let pool = |id: &str, windows| nb_providers::PoolQuota { pool: id.into(), windows, ..Default::default() };
        let pools = vec![
            pool("empty", vec![window(None, 0.0)]),
            pool("half", vec![window(None, 50.0)]),
            pool("one-model", vec![window(None, 50.0), window(Some("opus"), 0.0)]),
        ];
        let limits = ClusterAndSubStatus { pools, ..Default::default() };
        let cases =
            [("empty", "m", true), ("half", "m", false), ("one-model", "opus", true), ("one-model", "m", false), ("unknown", "m", false)];
        for (provider, model, out) in cases {
            assert_eq!(has_run_out(&limits, provider, model, Utc::now()), out, "{provider} {model}");
        }
    }

    fn test_state() -> Arc<AppState> {
        let store = Store::open_in_memory().unwrap();
        let training = Arc::new(nb_training::TrainingLake::new(store.clone()));
        Arc::new(AppState {
            store,
            obsidian: None,
            repowise: nb_context::RepowiseBridge::discover(),
            training,
            providers: RwLock::new(vec![]),
            roster: shipped_agent_roster(),
            web_dist_dir: PathBuf::from("/tmp"),
            live_threads: RwLock::new(HashMap::new()),
            active_runs: RwLock::new(HashMap::new()),
            run_seq: std::sync::atomic::AtomicU64::new(0),
            active_run_aborts: RwLock::new(HashMap::new()),
            active_run_steering: RwLock::new(HashMap::new()),
            pending_inputs: RwLock::new(HashMap::new()),
            events_tx: tokio::sync::broadcast::channel(256).0,
            running_lanes: RwLock::new(HashMap::new()),
            starting_automations: RwLock::new(HashSet::new()),
            sending_queues: Default::default(),
            question_turns: Default::default(),
            unsaved: Default::default(),
            browser: Arc::new(nb_providers::BrowserController::new()),
            computer: Arc::new(nb_providers::ComputerController::new()),
            mcp: Arc::new(nb_providers::McpManager::new()),
            keychain_hub: Arc::new(crate::keychain_vault::KeychainPromptHub::default()),
            aqua_health: Arc::new(crate::aqua_health::AquaSessionHealth::with_boot_state(
                crate::aqua_health::query_windowserver_pid(),
                Some("Aqua".into()),
            )),
            alerts: Default::default(),
            visuals: Default::default(),
            away: Default::default(),
            going_on: Default::default(),
            compaction: Default::default(),
            leading: Default::default(),
            devices: Default::default(),
            web: crate::web_pairing::WebPairingStore::open(std::env::temp_dir().join(nb_core::new_id("web-pairing"))),
            to_tell: Default::default(),
            lsp: crate::lsp::LspManager::new(),
        })
    }

    type Window = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

    /// A window with this address for its events, and the state of the daemon it is connected to.
    async fn window(caller: crate::access::Caller, path: &str) -> (Arc<AppState>, Window) {
        let state = test_state();
        let app = Router::new().route("/api/events/ws", get(events_ws_api)).layer(axum::Extension(caller)).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(4096).unwrap();
        let stream = socket.connect(address).await.unwrap();
        let (window, _) = tokio_tungstenite::client_async(format!("ws://{address}{path}"), stream).await.unwrap();
        (state, window)
    }

    fn elsewhere() -> crate::access::Caller {
        crate::access::Caller::Tailnet { login: "owner@example.com".into(), address: "100.64.0.9".into() }
    }

    #[tokio::test]
    async fn only_a_window_elsewhere_that_asks_gets_pieces() {
        for (caller, path, in_pieces) in [
            (elsewhere(), "/api/events/ws?pieces=true", true),
            (elsewhere(), "/api/events/ws", false),
            // What a page asked for before pieces had a check.
            (elsewhere(), "/api/events/ws?packed=true", false),
            (crate::access::Caller::Local, "/api/events/ws?pieces=true", false),
        ] {
            let (_state, mut window) = window(caller, path).await;
            let first = window.next().await.unwrap().unwrap();
            assert_eq!((first.is_binary(), first.is_text()), (in_pieces, !in_pieces), "{path}");
        }
    }

    #[tokio::test]
    async fn a_window_that_takes_nothing_is_let_go_and_one_that_reads_stays() {
        // Of what can't be packed well.
        let text: String = (0..30_000).map(|_| nb_core::new_id("")).collect();
        for path in ["/api/events/ws?pieces=true", "/api/events/ws"] {
            for reads in [false, true] {
                let (state, mut window) = window(elsewhere(), path).await;
                window.next().await.unwrap().unwrap();
                let page = tokio::spawn(async move {
                    while reads && matches!(window.next().await, Some(Ok(_))) {}
                    std::future::pending::<()>().await;
                    drop(window);
                });
                // For one that takes nothing, more than the system keeps for a connection.
                for _ in 0..if reads { 1 } else { 12 } {
                    let _ = state.events_tx.send(json!({ "event": { "type": "text_delta", "text": text } }));
                    tokio::task::yield_now().await;
                }
                // From here on, time passes as soon as nobody has anything to do.
                tokio::time::pause();
                let begin = tokio::time::Instant::now();
                while state.events_tx.receiver_count() > 0 && begin.elapsed().as_secs() < 300 {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
                assert_eq!(state.events_tx.receiver_count() > 0, reads, "{path}");
                assert!(reads || (59..=65).contains(&begin.elapsed().as_secs()), "{path}: {:?}", begin.elapsed());
                tokio::time::resume();
                page.abort();
            }
        }
    }

    #[tokio::test]
    async fn other_computers_can_start_nothing() {
        let state = test_state();
        let app = tailscale_peer_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<crate::access::Peer>()).await;
        });

        let base = format!("http://{addr}");
        let cli = reqwest::Client::new();

        // ALLOWED passive read-only/state routes MUST return 200 OK
        let health_r = cli.get(format!("{base}/api/health")).send().await.unwrap();
        assert_eq!(health_r.status(), reqwest::StatusCode::OK);

        let snap_r = cli.get(format!("{base}/api/team/snapshot")).send().await.unwrap();
        assert_eq!(snap_r.status(), reqwest::StatusCode::OK);
        let snap: nb_core::TeamPeerSnapshot = snap_r.json().await.unwrap();
        assert_eq!(snap.sovereignty_mode, "strict_byo_seat");

        // Taking in what a peer says starts no agents and no training.
        let peer_snap = nb_core::TeamPeerSnapshot {
            protocol_version: 1,
            sovereignty_mode: "strict_byo_seat".into(),
            peer_id: "teammate-remote-99".into(),
            member_name: "Jordan".into(),
            member_color: "#34d399".into(),
            generated_at: Utc::now(),
            presence: vec![],
            leases: vec![],
            events: vec![nb_core::TeamEvent {
                id: "tev_remote_sec_1".into(),
                kind: "handoff".into(),
                peer_id: "teammate-remote-99".into(),
                member_name: "Jordan".into(),
                member_color: "#34d399".into(),
                repo_slug: "acme/shop".into(),
                branch: "feat/ui".into(),
                commit_sha: Some("deadbee".into()),
                engine_label: "Local model".into(),
                summary: "Landed UI polish; secret sk-ant-api03-123456789012345678901234567890".into(),
                files_changed: vec!["apps/web/src/App.tsx".into()],
                lines_added: 20,
                lines_deleted: 4,
                verify_passed: Some(true),
                target_member: Some("ann".into()),
                acknowledged: false,
                is_local: false,
                created_at: Utc::now(),
            }],
        };
        let gossip_r = cli.post(format!("{base}/api/team/gossip")).json(&peer_snap).send().await.unwrap();
        let expected = if load_user_settings().team.enabled { StatusCode::OK } else { StatusCode::FORBIDDEN };
        assert_eq!(gossip_r.status(), expected);
        crate::team::ingest_peer_snapshot(&state, &peer_snap);
        let stored_events = state.store.list_team_events(Some("acme/shop"), 10).unwrap();
        assert_eq!(stored_events.len(), 1);
        assert!(!stored_events[0].summary.contains("sk-ant-api03"));
        assert!(stored_events[0].summary.contains("[TOKEN]"));
        assert!(!stored_events[0].is_local);

        // This caller isn't one of the owner's tailnet devices, so the bundle MUST be refused.
        let bundle_r = cli.get(format!("{base}/api/tailscale/bundle")).send().await.unwrap();
        assert_eq!(bundle_r.status(), reqwest::StatusCode::FORBIDDEN);
        let apply_r = cli.post(format!("{base}/api/tailscale/apply")).json(&json!({})).send().await.unwrap();
        assert_eq!(apply_r.status(), reqwest::StatusCode::FORBIDDEN);

        // FORBIDDEN remote-execution routes MUST return 404 Not Found!
        for (method, path) in [
            ("POST", "/api/threads/t1/message"),
            ("POST", "/api/threads/t1/queue/send"),
            ("POST", "/api/projects/p1/lanes"),
            ("GET", "/api/projects/p1/terminal/ws"),
            ("GET", "/api/settings"),
            ("POST", "/api/team/sync"),
            ("POST", "/api/projects/p1/sweep"),
        ] {
            let r = match method {
                "POST" => cli.post(format!("{base}{path}")).json(&json!({})).send().await.unwrap(),
                _ => cli.get(format!("{base}{path}")).send().await.unwrap(),
            };
            assert_eq!(
                r.status(),
                reqwest::StatusCode::NOT_FOUND,
                "Tailscale peer router MUST NOT expose execution/local route {method} {path}"
            );
        }

        server.abort();
    }

    #[test]
    fn tool_output_is_left_out_and_marked() {
        let brief: Value = serde_json::from_str(
            &without_tool_output(
                r#"{"plan":[1],"tools":[{"id":"a","output":"long"},{"id":"b","output":""},{"id":"c","output":null},{"id":"d"}]}"#,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            brief,
            json!({ "plan": [1], "tools": [{ "id": "a", "has_output": true }, { "id": "b" }, { "id": "c" }, { "id": "d" }] })
        );
        for other in ["", "{}", "[]", r#"{"tools":3}"#, r#"{"tools":["x"]}"#] {
            assert!(without_tool_output(other).is_none(), "{other}");
        }
    }

    #[test]
    fn a_teammate_cannot_overwrite_ours_or_send_endless_text() {
        let state = test_state();
        let now = Utc::now();
        let far = now + chrono::Duration::days(9000);
        let lease = |id: &str, peer: &str, intent: &str| nb_core::TeamIntentLease {
            id: id.into(),
            peer_id: peer.into(),
            member_name: "Jordan".into(),
            member_color: "url(https://evil.example)".into(),
            repo_slug: "o/r".into(),
            branch: "main".into(),
            file_paths: vec!["src/a.rs".into(); 5000],
            symbols: vec![],
            intent: intent.into(),
            lane_id: None,
            is_local: peer == "this-mac",
            created_at: now,
            expires_at: far,
        };
        let event = |id: String, summary: &str| nb_core::TeamEvent {
            id,
            kind: "handoff".into(),
            peer_id: "jordan".into(),
            member_name: "J".repeat(5000),
            member_color: "#34d399".into(),
            repo_slug: "o/r".into(),
            branch: "main".into(),
            commit_sha: None,
            engine_label: String::new(),
            summary: summary.into(),
            files_changed: vec![],
            lines_added: 0,
            lines_deleted: 0,
            verify_passed: None,
            target_member: None,
            acknowledged: false,
            is_local: false,
            created_at: far,
        };
        let send = |leases, events| {
            let snapshot = nb_core::TeamPeerSnapshot {
                protocol_version: 1,
                sovereignty_mode: String::new(),
                peer_id: "jordan".into(),
                member_name: String::new(),
                member_color: String::new(),
                generated_at: now,
                presence: vec![],
                leases,
                events,
            };
            crate::team::ingest_peer_snapshot(&state, &snapshot)
        };
        state.store.upsert_team_lease(&lease("ours", "this-mac", "our plan")).unwrap();
        let ours = nb_core::TeamEvent { peer_id: "this-mac".into(), is_local: true, ..event("our_event".into(), "our note") };
        state.store.upsert_team_event(&ours).unwrap();

        send(vec![lease("ours", "jordan", "stolen"), lease("theirs", "jordan", "their plan")], vec![event("our_event".into(), "stolen")]);
        let leases = state.store.list_active_team_leases(Some("o/r")).unwrap();
        assert_eq!(leases.iter().find(|l| l.id == "ours").unwrap().intent, "our plan");
        let theirs = leases.iter().find(|l| l.id == "theirs").unwrap();
        assert!(theirs.expires_at <= now + chrono::Duration::hours(3) && theirs.file_paths.len() < 100);
        assert_eq!(theirs.member_color, "#60a5fa");
        assert_eq!(state.store.list_team_events(Some("o/r"), 10).unwrap()[0].summary, "our note");

        send(vec![], (0..40).map(|n| event(format!("long_{n}"), &"x".repeat(9000))).collect());
        let events = state.store.list_team_events(Some("o/r"), 200).unwrap();
        assert!(events.iter().all(|e| e.is_local || (e.summary.len() <= 1000 && e.member_name.len() <= 60 && e.created_at <= Utc::now())));
    }

    #[tokio::test]
    async fn opening_a_folder_again_keeps_its_project() {
        let state = test_state();
        let app = router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/projects", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<crate::access::Peer>()).await;
        });
        let cli = crate::access::own_client();
        let folder = std::env::temp_dir().join(new_id("open"));
        let open = async |path: String, extra: Value| {
            let mut body = json!({ "title": "From the folder name", "workspace_root": path });
            body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let reply = cli.post(&base).json(&body).send().await.unwrap();
            (reply.status().as_u16(), reply.json::<Value>().await.unwrap())
        };
        let path = folder.display().to_string();

        let (_, made) = open(path.clone(), json!({ "create_dir": true, "title": "Mine" })).await;
        let id = made["project"]["id"].as_str().unwrap().to_string();
        state.store.update_project_routing(&id, "anthropic", "opus", "low", AutonomyPolicy::Manual).unwrap();
        state.store.set_project_archived(&id, true).unwrap();

        // The same folder, typed with a trailing slash, by someone who had hidden the project.
        let (_, again) = open(format!("{path}/"), json!({ "autonomy_policy": "full_bypass" })).await;
        assert_eq!((again["existing"].as_bool(), again["project"]["id"].as_str()), (Some(true), Some(id.as_str())));
        let shown = state.store.list_projects().unwrap();
        assert_eq!(shown.len(), 1);
        assert_eq!(
            (shown[0].title.as_str(), shown[0].default_model.as_str(), shown[0].autonomy_policy),
            ("Mine", "opus", AutonomyPolicy::Manual)
        );

        // A path that isn't a full one would land in whatever folder the daemon runs from.
        let (status, relative) = open("some/folder".into(), json!({ "create_dir": true })).await;
        assert_eq!(status, 400);
        assert!(relative["error"].as_str().unwrap().contains("full path"));
        assert!(!std::path::Path::new("some/folder").exists());

        std::fs::remove_dir_all(folder).unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn every_window_hears_of_a_change_that_has_no_event_of_its_own() {
        let (state, project, thread) = crate::orchestrator::tests::make_test_state();
        let app = router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<crate::access::Peer>()).await;
        });
        let cli = crate::access::own_client();
        let ask = |method: &str, path: String, body: Value| {
            let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
            let request = cli.request(method, format!("{base}{path}")).json(&body);
            async move { request.send().await.unwrap().status().as_u16() }
        };
        let mut windows = state.events_tx.subscribe();
        let mut told = || {
            let mut told = false;
            while let Ok(event) = windows.try_recv() {
                told |= event["event"]["type"] == "list_changed";
            }
            told
        };
        let thought = state.store.enqueue_thought(&project.id, &thread.id, "later").unwrap();
        let of_project = |what: &str| format!("/api/projects/{}{what}", project.id);
        for (method, path, body) in [
            ("PUT", of_project("/title"), json!({ "title": "Another name" })),
            ("POST", of_project("/pin"), json!({ "pinned": true })),
            ("PUT", of_project("/board"), json!({ "focus": "This", "thoughts": [], "next_up": [], "learned": [] })),
            ("DELETE", format!("/api/thoughts/{}", thought.id), json!({})),
            ("DELETE", of_project(""), json!({})),
        ] {
            assert_eq!((ask(method, path.clone(), body).await, told()), (200, true), "{method} {path}");
        }
        // The other methods of those paths, and what was refused, change nothing.
        assert_eq!((ask("GET", "/api/projects".into(), json!({})).await, told()), (200, false));
        assert_eq!((ask("POST", "/api/projects".into(), json!({ "title": " ", "workspace_root": "/" })).await, told()), (400, false));
        server.abort();
    }

    #[tokio::test]
    async fn a_request_for_a_key_that_nobody_waits_for_leaves_every_screen() {
        let (state, _project, thread) = crate::orchestrator::tests::make_test_state();
        let mut windows = state.events_tx.subscribe();
        let wanted = json!({
            "service": new_id("nb-test"), "account": "me", "label": "A key", "reason": "For a test", "thread_id": thread.id, "force_prompt": true,
        });
        let asks = secret_prompt_create_api(State(state.clone()), Json(serde_json::from_value(wanted).unwrap()));
        // Whoever asked goes away.
        assert!(tokio::time::timeout(Duration::from_millis(300), asks).await.is_err());
        let mut events = Vec::new();
        while let Ok(event) = windows.try_recv() {
            events.push(event["event"].clone());
        }
        let asked = events.iter().find(|event| event["type"] == "secret_prompt_requested").unwrap();
        assert!(events.iter().any(|event| event["type"] == "secret_prompt_resolved" && event["prompt_id"] == asked["prompt"]["id"]));
        assert!(state.keychain_hub.list_pending().is_empty());
    }

    #[tokio::test]
    async fn work_goes_on_when_the_page_that_asked_for_it_is_closed() {
        use tower::ServiceExt;
        let paths = [
            "/api/projects/p/pull-requests/work-on",
            "/api/threads/t/pull-requests/ask",
            "/api/pull-requests/act",
            "/api/threads/t/into-project",
            "/api/threads/organize",
            "/api/threads/put-back",
            "/api/threads/rules",
        ];
        let paths = paths.map(|path| (axum::http::Method::POST, path)).into_iter();
        for (method, path) in paths.chain([(axum::http::Method::DELETE, "/api/projects/p")]) {
            let steps = || tokio::sync::mpsc::channel::<()>(1);
            let ((begun, mut begins), (go, goes), (done, mut finishes)) = (steps(), steps(), steps());
            let goes = Arc::new(tokio::sync::Mutex::new(goes));
            let work = move || async move {
                begun.send(()).await.unwrap();
                goes.lock().await.recv().await;
                done.send(()).await.unwrap();
            };
            let app = Router::new().route(path, post(work.clone()).delete(work)).layer(axum::middleware::from_fn(finish_what_was_started));
            let request = axum::http::Request::builder().method(method).uri(path).body(axum::body::Body::empty()).unwrap();
            tokio::select! {
                _ = app.oneshot(request) => panic!("{path} waits"),
                _ = begins.recv() => {}
            }
            let _ = go.send(()).await;
            assert_eq!(finishes.recv().await, Some(()), "{path}");
        }
    }

    #[tokio::test]
    async fn a_folder_lists_its_files_without_gits_own() {
        let project = std::env::temp_dir().join(new_id("nb-files-test"));
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::write(project.join(".gitignore"), "src/\n").unwrap();
        let listed = fs_list_api(Query(FsListQuery { path: project.display().to_string(), files: true })).await;
        let listed = axum::body::to_bytes(listed.into_response().into_body(), usize::MAX).await.unwrap();
        let listed: Value = serde_json::from_slice(&listed).unwrap();
        assert_eq!((listed["dirs"][0]["name"].as_str(), listed["files"][0]["name"].as_str()), (Some("src"), Some(".gitignore")));
        assert_eq!(listed["dirs"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[tokio::test]
    async fn health_and_swap_status_expose_build_sha_and_404_json() {
        let state = test_state();
        let app = router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<crate::access::Peer>()).await;
        });

        let base = format!("http://{addr}");
        let cli = crate::access::own_client();

        let h: Value = cli.get(format!("{base}/api/health")).send().await.unwrap().json().await.unwrap();
        assert_eq!(h["ok"], true);
        assert!(h["build_sha"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(h["safe_to_swap"], true);
        assert_eq!(h["aqua_session"]["needs_respawn"], false);
        assert_eq!(h["aqua_session"]["sec_trust_fault_count"], 0);

        // Simulate a runtime OSStatus -26276 SecTrust fault and verify /api/health flags needs_respawn=true
        assert!(
            state.aqua_health.record_if_sec_trust_fault("antigravity", "Post https://cloudcode-pa.googleapis.com: x509: OSStatus -26276")
        );
        let h_fault: Value = cli.get(format!("{base}/api/health")).send().await.unwrap().json().await.unwrap();
        assert_eq!(h_fault["aqua_session"]["needs_respawn"], true);
        assert_eq!(h_fault["aqua_session"]["sec_trust_fault_count"], 1);

        // Verify prepare-aqua-respawn endpoint works on localhost router
        let prep_r = cli
            .post(format!("{base}/api/system/prepare-aqua-respawn"))
            .json(&json!({ "reason": "unit_test_aqua_heal" }))
            .send()
            .await
            .unwrap();
        assert_eq!(prep_r.status(), reqwest::StatusCode::OK);
        let prep: Value = prep_r.json().await.unwrap();
        assert_eq!(prep["ok"], true);
        assert_eq!(prep["reason"], "unit_test_aqua_heal");

        // Verify prepare-update-restart endpoint works on localhost router
        let upd_r =
            cli.post(format!("{base}/api/system/prepare-update-restart")).json(&json!({ "target_version": "0.7.2" })).send().await.unwrap();
        assert_eq!(upd_r.status(), reqwest::StatusCode::OK);
        let upd: Value = upd_r.json().await.unwrap();
        assert_eq!(upd["ok"], true);
        assert_eq!(upd["target_version"], "0.7.2");
        assert_eq!(upd["checkpointed_threads"], 0);
        assert_eq!(upd["checkpointed_lanes"], 0);

        let sw_r = cli.get(format!("{base}/api/updates/swap-status")).send().await.unwrap();
        assert_eq!(sw_r.status(), reqwest::StatusCode::OK);
        let sw: Value = sw_r.json().await.unwrap();
        assert_eq!(sw["ok"], true);

        let nf = cli.get(format!("{base}/api/__does_not_exist_unit__")).send().await.unwrap();
        assert_eq!(nf.status(), reqwest::StatusCode::NOT_FOUND);
        let nf_body: Value = nf.json().await.unwrap();
        assert_eq!(nf_body["ok"], false);

        server.abort();
    }

    #[test]
    fn an_interrupted_agent_hears_the_message_first_and_a_recap_only_if_it_forgot() {
        let snap = crate::orchestrator::ActiveRunSnapshot {
            run_id: 1,
            thread_id: "t1".into(),
            started_at_ms: 0,
            provider_id: "antigravity".into(),
            model: "gemini-4-neon".into(),
            notes: vec![nb_core::work_log::WorkNote::new(0, "Already updated ComposerDock width.")],
            tools: vec![crate::orchestrator::ActiveToolStep {
                id: "tc1".into(),
                name: "edit_file".into(),
                arguments: "{\"path\":\"ComposerDock.tsx\"}".into(),
                output: Some("Replaced 1 block".into()),
                is_error: false,
                call_digest: None,
                status: "done".into(),
                started_at_ms: 0,
                duration_ms: None,
            }],
            plan: vec![nb_providers::PlanStepEntry { content: "Widen middle canvas".into(), status: "completed".into() }],
            ..Default::default()
        };
        let steer = "Keep user bubbles right-aligned at 82% max width";
        let remembers = interrupted_steer_prompt("Make the chat layout edge-to-edge", &snap, steer, true);
        assert!(remembers.starts_with(steer));
        assert!(!remembers.contains("edge-to-edge") && !remembers.contains("edit_file"));

        let prompt = interrupted_steer_prompt("Make the chat layout edge-to-edge", &snap, steer, false);
        assert!(prompt.starts_with(steer));
        assert!(prompt.contains("Make the chat layout edge-to-edge"));
        assert!(prompt.contains("Widen middle canvas"));
        assert!(prompt.contains("edit_file"));
        assert!(prompt.contains("Already updated ComposerDock width."));
    }

    #[tokio::test]
    async fn live_steer_endpoint_injects_into_active_inbox_without_abort() {
        let state = test_state();
        let proj = state
            .store
            .upsert_project(&nb_core::Project {
                id: "p_steer".into(),
                title: "SteerTest".into(),
                workspace_root: "/tmp".into(),
                default_provider: "fleet-local".into(),
                default_model: "local-coder".into(),
                default_effort: "high".into(),
                autonomy_policy: nb_core::AutonomyPolicy::Propose,
                sandbox_mode: SandboxMode::Off,
                sandbox_ports: Vec::new(),
                master_enabled: true,
                pinned: false,
                group_name: None,
                profile_id: None,
                icon_path: None,
                obsidian_note: None,
                sweep_interval_secs: 1800,
                imported_from_t3: false,
                active_epoch_id: None,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            })
            .unwrap();
        let thread = state.store.create_thread(&proj.id, ThreadKind::Task, "Live Steer".into(), None, None, None, None).unwrap();
        let inbox = nb_providers::new_steering_inbox();
        let run_id = state.begin_run(&thread.id, "fleet-local", "local-coder").unwrap();
        state.open_run(
            &thread.id,
            run_id,
            crate::orchestrator::ActiveRunSteering {
                inbox: inbox.clone(),
                supports_live_inject: true,
                hands_back: true,
                original_prompt: "Build feature X".into(),
                persisted_provider_id: "fleet-local".into(),
                persisted_model: "local-coder".into(),
                effort: "high".into(),
                max_output_tokens: None,
            },
            tokio::spawn(std::future::pending::<()>()).abort_handle(),
        );

        let app = router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<crate::access::Peer>()).await;
        });

        let cli = crate::access::own_client();
        let resp = cli
            .post(format!("http://{addr}/api/threads/{}/steer", thread.id))
            .json(&json!({ "content": "Also add unit tests for edge cases" }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::ACCEPTED);
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["ok"], true);
        assert_eq!(body["mode"], "live_inject");

        // Verify inbox received exact steer AND active_run remained alive (never aborted!)
        let drained = nb_providers::drain_steering_inbox(&Some(inbox));
        assert_eq!(drained, vec!["Also add unit tests for edge cases".to_string()]);
        let active = state.get_active_run(&thread.id).expect("active run must stay alive");
        assert_eq!(active.unread.len(), 1);

        server.abort();
    }

    #[test]
    fn wave_c_fork_thread_clones_timeline_up_to_selected_item_and_quarantines_peer_stdio_mcp() {
        let state = test_state();
        let now = Utc::now();
        let proj = state
            .store
            .upsert_project(&nb_core::Project {
                id: new_id("proj"),
                title: "Fork & team".into(),
                workspace_root: "/tmp".into(),
                default_provider: "fleet-local".into(),
                default_model: "local-coder".into(),
                default_effort: "high".into(),
                autonomy_policy: AutonomyPolicy::Propose,
                sandbox_mode: SandboxMode::Off,
                sandbox_ports: Vec::new(),
                master_enabled: false,
                pinned: false,
                group_name: None,
                profile_id: None,
                icon_path: None,
                obsidian_note: None,
                sweep_interval_secs: 1800,
                imported_from_t3: false,
                active_epoch_id: None,
                created_at: now,
                updated_at: now,
            })
            .unwrap();
        let ep = state.store.get_active_epoch(&proj.id).unwrap();
        let src = state.store.create_thread(&proj.id, ThreadKind::Task, "Main Chat".into(), None, None, None, None).unwrap();

        let m1_id = new_id("msg");
        let m2_id = new_id("msg");
        let m3_id = new_id("msg");
        for (id, role, content) in [
            (m1_id.clone(), "user", "First prompt"),
            (m2_id.clone(), "assistant", "First reply"),
            (m3_id.clone(), "user", "Second prompt after fork point"),
        ] {
            state
                .store
                .append_timeline(&TimelineItem {
                    id,
                    project_id: proj.id.clone(),
                    epoch_id: ep.id.clone(),
                    thread_id: Some(src.id.clone()),
                    lane_id: None,
                    role: role.into(),
                    content: content.into(),
                    metadata_json: "{}".into(),
                    tokens_in: 0,
                    tokens_out: 0,
                    cached_tokens: 0,
                    provider_id: None,
                    model: None,
                    node: None,
                    latency_ms: None,
                    created_at: Utc::now(),
                })
                .unwrap();
        }

        let (forked, count) = state.store.fork_thread(&src.id, Some(&m2_id), None).unwrap();
        assert_eq!(count, 2);
        assert!(forked.title.contains("Fork"));
        let forked_items = state.store.list_thread_timeline(&forked.id, 50).unwrap();
        assert_eq!(forked_items.len(), 2);
        assert_eq!(forked_items[0].content, "First prompt");
        assert_eq!(forked_items[1].content, "First reply");
    }

    #[test]
    fn parse_byte_range_handles_media_seek_and_rejects_invalid() {
        assert_eq!(parse_byte_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_byte_range("bytes=500-2000", 1000), Some((500, 999)));
        assert_eq!(parse_byte_range("bytes=100-", 1000), Some((100, 999)));
        assert_eq!(parse_byte_range("bytes=-50", 1000), Some((950, 999)));
        assert_eq!(parse_byte_range("bytes=0-", 10 * 1024 * 1024), Some((0, 4 * 1024 * 1024 - 1)));
        assert_eq!(parse_byte_range("bytes=1000-", 1000), None);
        assert_eq!(parse_byte_range("bytes=50-10", 1000), None);
        assert_eq!(parse_byte_range("bytes=-0", 1000), None);
        assert_eq!(parse_byte_range("bytes=0-10", 0), None);
        assert_eq!(parse_byte_range("items=0-10", 1000), None);
    }

    #[tokio::test]
    async fn sandbox_api_endpoints_enforce_and_persist_settings() {
        let state = test_state();
        let now = Utc::now();
        let proj1 = state
            .store
            .upsert_project(&nb_core::Project {
                id: new_id("proj"),
                title: "Sandbox One".into(),
                workspace_root: "/tmp/nb-sandbox-api-1".into(),
                default_provider: "fleet-local".into(),
                default_model: "local-coder".into(),
                default_effort: "high".into(),
                autonomy_policy: AutonomyPolicy::Propose,
                sandbox_mode: SandboxMode::WorkspaceWrite,
                sandbox_ports: Vec::new(),
                master_enabled: false,
                pinned: false,
                group_name: None,
                profile_id: None,
                icon_path: None,
                obsidian_note: None,
                sweep_interval_secs: 1800,
                imported_from_t3: false,
                active_epoch_id: None,
                created_at: now,
                updated_at: now,
            })
            .unwrap();
        let proj2 = state
            .store
            .upsert_project(&nb_core::Project {
                id: new_id("proj"),
                title: "Sandbox Two".into(),
                workspace_root: "/tmp/nb-sandbox-api-2".into(),
                ..proj1.clone()
            })
            .unwrap();
        let thread = state.store.create_thread(&proj1.id, ThreadKind::Task, "Sandbox Chat".into(), None, None, None, None).unwrap();

        let app = router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let port = nb_providers::shell_policy::own_port();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<crate::access::Peer>()).await;
        });

        let base = format!("http://{addr}");
        let cli = crate::access::own_client();

        // 1. GET /api/sandbox/status and GET /api/status expose sandbox status.
        let r = cli.get(format!("{base}/api/sandbox/status")).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        let body: Value = r.json().await.unwrap();
        assert!(body.is_object(), "sandbox status should be a JSON object: {body}");

        let r = cli.get(format!("{base}/api/status")).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        let status_body: Value = r.json().await.unwrap();
        assert!(status_body.get("sandbox").is_some_and(Value::is_object), "status should include sandbox field: {status_body}");

        // 2. PATCH /api/projects/:id updates sandbox_mode for humans and refuses AgentBrowser.
        let r = cli
            .patch(format!("{base}/api/projects/{}", proj1.id))
            .json(&json!({
                "default_provider": "fleet-local",
                "default_model": "local-coder",
                "default_effort": "high",
                "autonomy_policy": "propose",
                "sandbox_mode": "workspace_write_offline"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        assert_eq!(state.store.get_project(&proj1.id).unwrap().unwrap().sandbox_mode, SandboxMode::WorkspaceWriteOffline);

        let r = cli
            .patch(format!("{base}/api/projects/{}", proj1.id))
            .header(nb_providers::AGENT_BROWSER_MARK, &port)
            .json(&json!({
                "default_provider": "fleet-local",
                "default_model": "local-coder",
                "default_effort": "high",
                "autonomy_policy": "propose",
                "sandbox_mode": "off"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);
        assert_eq!(state.store.get_project(&proj1.id).unwrap().unwrap().sandbox_mode, SandboxMode::WorkspaceWriteOffline);

        // 3. PATCH /api/threads/:id sets override, rejects invalid with 400, refuses AgentBrowser with 403, and clears with "".
        let r = cli.patch(format!("{base}/api/threads/{}", thread.id)).json(&json!({ "sandbox_mode": "off" })).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        let t_body: Value = r.json().await.unwrap();
        assert_eq!(t_body["thread"]["sandbox_mode"], "off");
        assert_eq!(state.store.get_thread(&thread.id).unwrap().unwrap().sandbox_mode, Some(SandboxMode::Off));

        let r = cli
            .patch(format!("{base}/api/threads/{}", thread.id))
            .json(&json!({ "sandbox_mode": "not_a_real_mode" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::BAD_REQUEST);
        assert_eq!(state.store.get_thread(&thread.id).unwrap().unwrap().sandbox_mode, Some(SandboxMode::Off));

        let r = cli
            .patch(format!("{base}/api/threads/{}", thread.id))
            .header(nb_providers::AGENT_BROWSER_MARK, &port)
            .json(&json!({ "sandbox_mode": "workspace_write" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);
        assert_eq!(state.store.get_thread(&thread.id).unwrap().unwrap().sandbox_mode, Some(SandboxMode::Off));

        let r = cli.patch(format!("{base}/api/threads/{}", thread.id)).json(&json!({ "sandbox_mode": "" })).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        let cleared_body: Value = r.json().await.unwrap();
        assert!(cleared_body["thread"].get("sandbox_mode").is_none());
        assert_eq!(state.store.get_thread(&thread.id).unwrap().unwrap().sandbox_mode, None);

        // 4. POST /api/projects/apply-sandbox refuses AgentBrowser / MCP and updates all projects for humans.
        let r = cli
            .post(format!("{base}/api/projects/apply-sandbox"))
            .header(nb_providers::AGENT_BROWSER_MARK, &port)
            .json(&json!({ "mode": "off" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);

        let r = cli
            .post(format!("{base}/api/projects/apply-sandbox"))
            .header(crate::nb_mcp::ASKER_HEADER, &thread.id)
            .json(&json!({ "mode": "off" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);

        let r = cli.post(format!("{base}/api/projects/apply-sandbox")).json(&json!({ "mode": "off" })).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        let apply_body: Value = r.json().await.unwrap();
        assert_eq!(apply_body["ok"], true);
        assert_eq!(apply_body["mode"], "off");
        assert_eq!(apply_body["updated"], 2);
        assert_eq!(state.store.get_project(&proj1.id).unwrap().unwrap().sandbox_mode, SandboxMode::Off);
        assert_eq!(state.store.get_project(&proj2.id).unwrap().unwrap().sandbox_mode, SandboxMode::Off);

        server.abort();
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn a_reply_asks_also_when_its_choices_come_last() {
        assert!(asks_the_user("Two ways work. Which database should we use? (Postgres / SQLite)"));
        assert!(asks_the_user("Done.\n\n**Which one do you prefer?**"));
        assert!(!asks_the_user("I renamed the file (it had a typo)."));
        assert!(!asks_the_user("Why did it fail? The port was taken."));
    }

    #[test]
    fn a_new_provider_gets_an_id_of_its_own() {
        let taken = ["custom-openrouter", "custom-openrouter-2"];
        let id = |name: &str| new_provider_id(name, |id| taken.contains(&id));
        assert_eq!(id("OpenRouter"), "custom-openrouter-3");
        assert_eq!(id("My API"), "custom-my-api");
        assert_eq!(id("模型"), "custom-provider");
    }
}
