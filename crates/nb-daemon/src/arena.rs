//! Several models at the same job: what each of them did, side by side, and taking over the best one.

use crate::access::ByAgent;
use crate::api::fail;
use crate::environments::{self, Leaving, container};
use crate::orchestrator::{AppState, ThreadHold};
use crate::plan_mode::only_a_person;
use crate::project_actions::{Place, agree, agreed};
use crate::project_file::{self, Action};
use crate::thread_worktrees::{ThreadWorktreeMergeResult, lands_on, merge_thread_worktree};
use anyhow::{Context, Result};
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use nb_core::arenas::{ArenaCandidateOutcome, ArenaCandidateRecord, ArenaCheckStatus, ArenaStatus, ComparisonArenaRecord};
use nb_core::outside;
use nb_core::prices::{Tokens, price_book};
use nb_core::{Project, SwarmCaller, Thread, inside};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Mutex;

const MAX_DIFF_PREVIEW_BYTES: usize = 64 * 1024;
const MAX_CHECK_OUTPUT_BYTES: usize = 16 * 1024;
const ASSISTANT_SUMMARY_CHARS: usize = 600;

/// One at a time: a second one would merge as well, or delete what the first is merging.
static PICKING: Mutex<()> = Mutex::const_new(());

/// The threads whose copy a check runs in now.
static CHECKING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

struct Checking(String);

impl Checking {
    fn start(thread_id: &str) -> Self {
        CHECKING.lock().unwrap_or_else(|e| e.into_inner()).push(thread_id.into());
        Self(thread_id.into())
    }

    fn runs(thread_id: &str) -> bool {
        CHECKING.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|id| id == thread_id)
    }
}

impl Drop for Checking {
    fn drop(&mut self) {
        let mut running = CHECKING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = running.iter().position(|id| *id == self.0) {
            running.swap_remove(at);
        }
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/arenas/{arena_id}", get(get_arena_matrix_api))
        .route("/api/arenas/{arena_id}/run-check", post(run_arena_check_api))
        .route("/api/arenas/{arena_id}/pick", post(pick_arena_winner_api))
}

pub(crate) fn emit_arena_updated(state: &AppState, project_id: &str, arena_id: &str) {
    let event = json!({
        "type": "arena_updated",
        "arena_id": arena_id,
        "project_id": project_id,
    });
    let _ = state.events_tx.send(Arc::new(json!({
        "project_id": project_id,
        "event": event,
    })));
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArenaCandidateCheckView {
    pub status: ArenaCheckStatus,
    pub exit_code: Option<i32>,
    pub output: String,
    pub duration_ms: Option<i64>,
    /// Why it doesn't run: the person hasn't agreed to this yet, and the files came from outside.
    pub asks: Option<CheckQuestion>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckQuestion {
    pub command: String,
    pub folder: String,
    pub runs: Option<String>,
    pub digest: String,
}

/// What the person has to agree to before a check runs in this copy. The command is their own, but it runs the files that
/// are there, so those of a stranger need a yes of their own, as for a project's actions. In a container it runs in there.
fn needs_a_yes(state: &AppState, place: &Place, thread: &Thread, verify_cmd: &str) -> Option<Action> {
    if container::of(thread).is_some() || !outside::is_strangers(&place.root) {
        return None;
    }
    Some(project_file::typed(&place.root, "comparison check", verify_cmd)).filter(|check| !agreed(state, place, check))
}

fn asks_first(state: &AppState, arena: &ComparisonArenaRecord, thread: &Thread) -> Option<CheckQuestion> {
    let verify_cmd = arena.verify_cmd.as_deref().map(str::trim).filter(|it| !it.is_empty() && arena.status != ArenaStatus::Picked)?;
    let place = Place::of(state, &arena.project_id, Some(&thread.id)).ok()?;
    let check = needs_a_yes(state, &place, thread, verify_cmd)?;
    Some(CheckQuestion { digest: check.digest(), command: check.command, folder: check.folder, runs: check.runs })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArenaCandidateMatrix {
    pub thread_id: String,
    pub provider_id: String,
    pub model: String,
    pub effort: String,
    pub position: usize,
    pub outcome: ArenaCandidateOutcome,
    pub live_status: String,
    pub elapsed_ms: i64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub cached_tokens: i64,
    pub estimated_cost_usd: Option<f64>,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    pub worktree_exists: bool,
    pub files_changed: Vec<String>,
    pub lines_added: usize,
    pub lines_deleted: usize,
    pub diff_preview: String,
    pub diff_truncated: bool,
    pub assistant_summary: String,
    pub check: ArenaCandidateCheckView,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArenaMatrixResponse {
    pub id: String,
    pub project_id: String,
    pub source_thread_id: Option<String>,
    pub prompt: String,
    pub base_branch: String,
    pub base_sha: String,
    pub verify_cmd: Option<String>,
    pub winner_thread_id: Option<String>,
    pub status: ArenaStatus,
    pub merged_commit: Option<String>,
    pub candidates: Vec<ArenaCandidateMatrix>,
    /// What merging one brings along, when not all of it is the person's.
    pub outside: Option<OutsideMerge>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutsideMerge {
    pub into: String,
    /// It goes into the copy of the chat they were compared in, not into the project's own folder.
    pub into_chat: bool,
    pub pull_request: Option<u64>,
    pub by: Option<String>,
}

/// Where a winner is merged.
struct Target {
    root: PathBuf,
    branch: String,
    /// The chat they were compared in, when it still has a copy of its own. Then it goes there.
    chat: Option<Thread>,
}

impl Target {
    async fn of(state: &AppState, arena: &ComparisonArenaRecord, project: &Project, winner: &Thread) -> Self {
        let source = arena.source_thread_id.as_deref().and_then(|id| state.store.get_thread(id).ok().flatten());
        let copy = |thread: &Thread| thread.worktree_path.as_deref().map(PathBuf::from).filter(|path| inside::exists(path));
        let first_named = |branch: Option<&str>| {
            [branch.unwrap_or_default(), &arena.base_branch]
                .map(str::trim)
                .into_iter()
                .find(|it| !it.is_empty())
                .unwrap_or("HEAD")
                .to_string()
        };
        match source.and_then(|chat| Some((copy(&chat)?, chat))) {
            Some((root, chat)) => Self { root, branch: first_named(chat.branch.as_deref()), chat: Some(chat) },
            None => {
                let root = PathBuf::from(&project.workspace_root);
                let base = first_named(winner.worktree_base_branch.as_deref());
                Self { branch: lands_on(&root, &base).await.unwrap_or(base), root, chat: None }
            }
        }
    }
}

async fn outside_merge(state: &AppState, arena: &ComparisonArenaRecord) -> Option<OutsideMerge> {
    if arena.status == ArenaStatus::Picked {
        return None;
    }
    let threads = arena.candidates.iter().filter_map(|it| state.store.get_thread(&it.thread_id).ok().flatten());
    let (thread, copy) = threads
        .filter_map(|thread| thread.worktree_path.clone().map(|copy| (thread, copy)))
        .find(|(_, copy)| outside::is_strangers(Path::new(copy)))?;
    let project = state.store.get_project(&arena.project_id).ok().flatten()?;
    let target = Target::of(state, arena, &project, &thread).await;
    let fork = match &arena.source_thread_id {
        Some(source) => crate::pull_requests::fork_in(state, source, &copy).await,
        None => None,
    };
    Some(OutsideMerge {
        into: target.branch,
        into_chat: target.chat.is_some(),
        pull_request: fork.as_ref().map(|link| link.number),
        by: fork.and_then(|link| link.fork_by),
    })
}

async fn get_arena_matrix_api(State(state): State<Arc<AppState>>, AxumPath(arena_id): AxumPath<String>) -> Response {
    let arena = match state.store.get_arena(&arena_id) {
        Ok(Some(arena)) => arena,
        Ok(None) => return fail(StatusCode::NOT_FOUND, "comparison arena not found"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    match build_arena_matrix(&state, &arena).await {
        Ok(matrix) => Json(matrix).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

/// Builds the live comparison matrix for an arena, including git diff previews, token/cost
/// estimates, live run status, and latest verification check results.
pub async fn build_arena_matrix(state: &Arc<AppState>, arena: &ComparisonArenaRecord) -> Result<ArenaMatrixResponse> {
    let candidates = futures::future::join_all(arena.candidates.iter().map(|it| build_candidate_matrix(state, arena, it))).await;

    Ok(ArenaMatrixResponse {
        id: arena.id.clone(),
        project_id: arena.project_id.clone(),
        source_thread_id: arena.source_thread_id.clone(),
        prompt: arena.prompt.clone(),
        base_branch: arena.base_branch.clone(),
        base_sha: arena.base_sha.clone(),
        verify_cmd: arena.verify_cmd.clone(),
        winner_thread_id: arena.winner_thread_id.clone(),
        status: arena.status,
        merged_commit: arena.merged_commit.clone(),
        candidates,
        outside: outside_merge(state, arena).await,
        created_at: arena.created_at,
        updated_at: arena.updated_at,
    })
}

fn summarize_assistant(text: &str) -> String {
    let trimmed = text.trim();
    let mut out: String = trimmed.chars().take(ASSISTANT_SUMMARY_CHARS).collect();
    if trimmed.chars().count() > ASSISTANT_SUMMARY_CHARS {
        out.push('…');
    }
    out
}

fn truncate_utf8(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_string(), false);
    }
    let cut = text.floor_char_boundary(max_bytes);
    (text[..cut].to_string(), true)
}

async fn estimate_candidate_cost(
    state: &AppState,
    provider_id: &str,
    model: &str,
    tokens_in: i64,
    tokens_out: i64,
    cached_tokens: i64,
) -> Option<f64> {
    let provider = state.find_provider(provider_id)?;
    if provider.provider_tier == "local" {
        return Some(0.0);
    }
    let tokens = Tokens { read: tokens_in, cached: cached_tokens, cache_writes: 0, written: tokens_out };
    let asked = provider.clone();
    let address = tokio::task::spawn_blocking(move || nb_providers::cli_bridges::server_address(&asked)).await.ok()?;
    price_book().price(&provider, &address, model, tokens_in, Some(Utc::now())).map(|(price, _)| price.of(tokens))
}

/// What changed in a candidate's worktree since the start, committed or not.
async fn changes_since(worktree: &Path, base_tree: &str) -> Result<(HashMap<String, (usize, usize, bool)>, String)> {
    anyhow::ensure!(!base_tree.is_empty(), "nobody knows what it started with");
    let now = crate::checkpoints::quick_tree(worktree, false).await?;
    let with = |option: &'static [&'static str]| [&crate::git_diff::DIFF[..], option, &[base_tree, &now]].concat();
    let (counts, patch) = (with(&["--numstat", "-z"]), with(&[]));
    let (counts, patch) = tokio::try_join!(crate::git_diff::git_read(worktree, &counts), crate::git_diff::git_read(worktree, &patch))?;
    Ok((crate::git_diff::stats_by_file(&counts), patch))
}

fn live_status(state: &AppState, thread_id: &str) -> Option<String> {
    state.live_threads.read().ok()?.get(thread_id).map(|(status, _)| status.clone())
}

async fn build_candidate_matrix(
    state: &Arc<AppState>,
    arena: &ComparisonArenaRecord,
    candidate: &ArenaCandidateRecord,
) -> ArenaCandidateMatrix {
    let thread = state.store.get_thread(&candidate.thread_id).ok().flatten();
    let active_run = state.get_active_run(&candidate.thread_id);
    let live_thread_status = live_status(state, &candidate.thread_id);
    let mut timeline = state.store.list_thread_timeline(&candidate.thread_id, 50).unwrap_or_default();
    // What was said before they were compared is in every one of them.
    timeline.retain(|item| item.created_at >= candidate.started_at);

    let live_status = if let Some(ref run) = active_run {
        if run.pending_input.is_some() {
            "input".to_string()
        } else if run.error.is_some() {
            "error".to_string()
        } else if matches!(live_thread_status.as_deref(), Some("approval" | "input")) {
            live_thread_status.unwrap_or_else(|| "working".to_string())
        } else {
            "working".to_string()
        }
    } else if let Some(ref st) = live_thread_status
        && matches!(st.as_str(), "working" | "input" | "approval" | "error" | "done")
    {
        st.clone()
    } else if let Some(last) = timeline.last() {
        let last_is_error = last.role == "error" || (last.role == "system" && last.content.to_ascii_lowercase().contains("error"));
        if last_is_error {
            "error".to_string()
        } else if candidate.finished_at.is_some() || timeline.iter().any(|item| item.role == "assistant") {
            "done".to_string()
        } else {
            "idle".to_string()
        }
    } else if candidate.finished_at.is_some() {
        "done".to_string()
    } else {
        "idle".to_string()
    };

    // One that was stopped never finished: then its last line is the end.
    let ended = candidate.finished_at.or_else(|| timeline.last().map(|item| item.created_at)).filter(|_| active_run.is_none());
    let elapsed_ms = (ended.unwrap_or_else(Utc::now) - candidate.started_at).num_milliseconds().max(0);
    let (_turns, tokens_in, tokens_out, cached_tokens) =
        state.store.thread_usage_since(&candidate.thread_id, candidate.started_at).unwrap_or((0, 0, 0, 0));
    let estimated_cost_usd =
        estimate_candidate_cost(state, &candidate.provider_id, &candidate.model, tokens_in, tokens_out, cached_tokens).await;

    let assistant_summary = timeline
        .iter()
        .rev()
        .find(|item| matches!(item.role.as_str(), "assistant" | "error"))
        .map(|item| summarize_assistant(&item.told()))
        .or_else(|| active_run.as_ref().map(|run| summarize_assistant(run.last_words())))
        .unwrap_or_default();

    let branch = thread.as_ref().and_then(|t| t.branch.clone());
    let worktree_path = thread.as_ref().and_then(|t| t.worktree_path.clone());
    let worktree_exists = worktree_path.as_deref().is_some_and(|p| inside::exists(Path::new(p)));

    let mut files_changed = Vec::new();
    let mut lines_added = 0usize;
    let mut lines_deleted = 0usize;
    let mut diff_preview = String::new();
    let mut diff_truncated = false;

    if worktree_exists && let Some(folder) = worktree_path.as_deref() {
        match changes_since(Path::new(folder), &arena.base_tree).await {
            Ok((counts, patch)) => {
                lines_added = counts.values().map(|(added, _, _)| added).sum();
                lines_deleted = counts.values().map(|(_, deleted, _)| deleted).sum();
                files_changed = counts.into_keys().collect();
                files_changed.sort();
                (diff_preview, diff_truncated) = truncate_utf8(&patch, MAX_DIFF_PREVIEW_BYTES);
            }
            Err(e) => tracing::warn!("could not compare the files of candidate {}: {e:#}", candidate.thread_id),
        }
    }

    ArenaCandidateMatrix {
        thread_id: candidate.thread_id.clone(),
        provider_id: candidate.provider_id.clone(),
        model: candidate.model.clone(),
        effort: candidate.effort.clone(),
        position: candidate.position,
        outcome: candidate.outcome,
        live_status,
        elapsed_ms,
        tokens_in,
        tokens_out,
        cached_tokens,
        estimated_cost_usd,
        branch,
        worktree_path,
        worktree_exists,
        files_changed,
        lines_added,
        lines_deleted,
        diff_preview,
        diff_truncated,
        assistant_summary,
        check: ArenaCandidateCheckView {
            // One that NB Code was closed during never ends.
            status: match candidate.check_status {
                ArenaCheckStatus::Running if !Checking::runs(&candidate.thread_id) => ArenaCheckStatus::None,
                status => status,
            },
            exit_code: candidate.check_exit_code,
            output: candidate.check_output.clone(),
            duration_ms: candidate.check_duration_ms,
            asks: thread.as_ref().filter(|_| active_run.is_none()).and_then(|thread| asks_first(state, arena, thread)),
        },
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RunArenaCheckReq {
    #[serde(default)]
    pub verify_cmd: Option<String>,
    #[serde(default)]
    pub thread_id: Option<String>,
    /// The person agrees to what this names, in the copy of `thread_id`.
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArenaCandidateCheckResult {
    pub thread_id: String,
    pub status: ArenaCheckStatus,
    pub exit_code: Option<i32>,
    pub output: String,
    pub duration_ms: i64,
}

async fn run_arena_check_api(
    State(state): State<Arc<AppState>>,
    AxumPath(arena_id): AxumPath<String>,
    by: ByAgent,
    Json(req): Json<RunArenaCheckReq>,
) -> Response {
    if let Err(refused) = only_a_person(by) {
        return refused.into_response();
    }
    match run_arena_checks(&state, &arena_id, req).await {
        Ok(results) => Json(json!({ "ok": true, "results": results })).into_response(),
        Err((status, msg)) => fail(status, msg),
    }
}

/// Runs a verification shell command inside one or all candidate worktrees and records pass/fail.
pub async fn run_arena_checks(
    state: &Arc<AppState>,
    arena_id: &str,
    req: RunArenaCheckReq,
) -> std::result::Result<Vec<ArenaCandidateCheckResult>, (StatusCode, String)> {
    let arena = state
        .store
        .get_arena(arena_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?
        .ok_or_else(|| (StatusCode::NOT_FOUND, "comparison arena not found".to_string()))?;
    if arena.status == ArenaStatus::Picked {
        return Err((StatusCode::CONFLICT, "One of them is chosen already.".into()));
    }

    let verify_cmd = if let Some(cmd) = req.verify_cmd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        state.store.update_arena_verify_cmd(arena_id, Some(cmd)).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
        cmd.to_string()
    } else if let Some(cmd) = arena.verify_cmd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.to_string()
    } else {
        return Err((StatusCode::BAD_REQUEST, "provide a verification command to run".to_string()));
    };

    let targets: Vec<String> = if let Some(tid) = req.thread_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if !arena.candidates.iter().any(|c| c.thread_id == tid) {
            return Err((StatusCode::NOT_FOUND, "candidate thread not found in this arena".to_string()));
        }
        if let Some(digest) = &req.digest {
            let place = Place::of(state, &arena.project_id, Some(tid)).map_err(|e| (StatusCode::CONFLICT, format!("{e:#}")))?;
            let thread = state.store.get_thread(tid).ok().flatten();
            let check = thread.and_then(|thread| needs_a_yes(state, &place, &thread, &verify_cmd));
            if let Some(check) = check.filter(|check| check.digest() == *digest) {
                agree(state, &place, &check).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
            }
        }
        vec![tid.to_string()]
    } else {
        arena.candidates.iter().map(|c| c.thread_id.clone()).collect()
    };

    let mut futs = Vec::with_capacity(targets.len());
    for tid in targets {
        let st = state.clone();
        let aid = arena.id.clone();
        let cmd = verify_cmd.clone();
        futs.push(async move { run_candidate_check(&st, &aid, &tid, &cmd).await });
    }

    let raw_results = futures::future::join_all(futs).await;
    let mut results = Vec::with_capacity(raw_results.len());
    for res in raw_results {
        results.push(res.map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?);
    }

    emit_arena_updated(state, &arena.project_id, &arena.id);
    Ok(results)
}

pub async fn run_candidate_check(
    state: &Arc<AppState>,
    arena_id: &str,
    thread_id: &str,
    verify_cmd: &str,
) -> Result<ArenaCandidateCheckResult> {
    let picking = PICKING.lock().await;
    if state.store.get_arena(arena_id)?.is_none_or(|arena| arena.status == ArenaStatus::Picked) {
        anyhow::bail!("One of them is chosen already.");
    }
    let _checking = Checking::start(thread_id);
    drop(picking);

    let thread = state.store.get_thread(thread_id)?;
    let wt_path = thread.as_ref().and_then(|t| t.worktree_path.clone()).filter(|p| inside::exists(Path::new(p)));

    let (Some(thread), Some(wt_path)) = (thread, wt_path) else {
        let msg = "Candidate worktree directory does not exist.";
        state.store.update_candidate_check(arena_id, thread_id, ArenaCheckStatus::Failed, None, msg, Some(0))?;
        return Ok(ArenaCandidateCheckResult {
            thread_id: thread_id.to_string(),
            status: ArenaCheckStatus::Failed,
            exit_code: None,
            output: msg.to_string(),
            duration_ms: 0,
        });
    };

    let place = Place::of(state, &thread.project_id, Some(thread_id))?;
    if needs_a_yes(state, &place, &thread, verify_cmd).is_some() {
        // Nobody may be there to answer. The comparison shows the question, and nothing waits for it.
        state.store.update_candidate_check(arena_id, thread_id, ArenaCheckStatus::None, None, "", None)?;
        return Ok(ArenaCandidateCheckResult {
            thread_id: thread_id.to_string(),
            status: ArenaCheckStatus::None,
            exit_code: None,
            output: String::new(),
            duration_ms: 0,
        });
    }

    state.store.update_candidate_check(arena_id, thread_id, ArenaCheckStatus::Running, None, "", None)?;

    let started = Instant::now();
    let (folder, limit) = (Path::new(&wt_path), crate::helper_work::CHECK_TIMEOUT);
    // Files that come in meanwhile are no part of what the user allowed.
    let _at_work = container::of(&thread).is_none().then(|| outside::AtWork::running_files(folder));
    // It runs what the agent wrote there: in its container, or in the sandbox.
    let ran = match container::of_running(&thread).await {
        Ok(Some(there)) => there.check(verify_cmd, folder, limit).await,
        Ok(None) => {
            let sandbox = place.held_to(place.sandbox(state));
            nb_providers::shell::run(verify_cmd, folder, limit, false, &sandbox, None).await.map_err(Into::into)
        }
        Err(e) => Err(e),
    };
    let duration_ms = started.elapsed().as_millis() as i64;

    let (status, exit_code, said) = match ran {
        Ok(ran) => {
            // A server it started for itself would be in the way of the next check.
            ran.end_background();
            let status = if ran.ok() { ArenaCheckStatus::Passed } else { ArenaCheckStatus::Failed };
            let said = if ran.timed_out { format!("{}\nStopped, because it took too long.", ran.output()) } else { ran.output() };
            (status, ran.code, said)
        }
        Err(e) => (ArenaCheckStatus::Failed, None, format!("could not start: {e:#}")),
    };
    // Compilers and test runners say what is wrong last.
    let said = said.trim();
    let output = &said[said.ceil_char_boundary(said.len().saturating_sub(MAX_CHECK_OUTPUT_BYTES))..];
    state.store.update_candidate_check(arena_id, thread_id, status, exit_code, output, Some(duration_ms))?;

    Ok(ArenaCandidateCheckResult { thread_id: thread_id.to_string(), status, exit_code, output: output.into(), duration_ms })
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct PickArenaWinnerReq {
    pub winner_thread_id: String,
    #[serde(default = "default_true")]
    pub merge_into_source: bool,
    #[serde(default = "default_true")]
    pub cleanup_losers: bool,
    /// A yes to losing what only the container of the winner has.
    #[serde(default)]
    pub anyway: bool,
    /// The branch that the person agreed to merge files from outside into. Without it, only their own are merged.
    #[serde(default)]
    pub outside_into: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PickWinnerOutcome {
    pub ok: bool,
    pub arena: ComparisonArenaRecord,
    pub merge_result: Option<ThreadWorktreeMergeResult>,
    pub cleaned_losers: Vec<String>,
    /// Copies that could not be deleted, and why.
    pub left_over: Vec<String>,
    /// The threads as they were with their copies, which is what bringing one back takes.
    pub discarded: Vec<Thread>,
}

#[derive(Debug, Clone)]
pub struct PickWinnerError {
    pub status: StatusCode,
    pub error: String,
    pub conflicts: Vec<String>,
    pub losers_untouched: bool,
}

async fn pick_arena_winner_api(
    State(state): State<Arc<AppState>>,
    AxumPath(arena_id): AxumPath<String>,
    by: ByAgent,
    Json(req): Json<PickArenaWinnerReq>,
) -> Response {
    if let Err(refused) = only_a_person(by) {
        return refused.into_response();
    }
    match pick_winner(&state, &arena_id, req).await {
        Ok(outcome) => (
            StatusCode::OK,
            Json(json!({
                "ok": outcome.ok,
                "arena": outcome.arena,
                "merge_result": outcome.merge_result,
                "cleaned_losers": outcome.cleaned_losers,
                "left_over": outcome.left_over,
                "discarded": outcome.discarded,
            })),
        )
            .into_response(),
        Err(err) => (
            err.status,
            Json(json!({
                "ok": false,
                "error": err.error,
                "conflicts": err.conflicts,
                "losers_untouched": err.losers_untouched,
            })),
        )
            .into_response(),
    }
}

/// Picks a winning candidate with conflict-safe atomic ordering: when `merge_into_source` is true,
/// the merge must succeed completely before any losing thread or worktree is archived/deleted or
/// the arena is marked picked.
pub async fn pick_winner(
    state: &Arc<AppState>,
    arena_id: &str,
    req: PickArenaWinnerReq,
) -> std::result::Result<PickWinnerOutcome, PickWinnerError> {
    let err =
        |status: StatusCode, error: String, conflicts: Vec<String>| PickWinnerError { status, error, conflicts, losers_untouched: true };

    let _picking = PICKING.lock().await;
    let arena = state
        .store
        .get_arena(arena_id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"), Vec::new()))?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "comparison arena not found".to_string(), Vec::new()))?;

    if !arena.candidates.iter().any(|c| c.thread_id == req.winner_thread_id) {
        return Err(err(StatusCode::BAD_REQUEST, "winner thread is not a candidate in this arena".to_string(), Vec::new()));
    }

    // NB Code can have been closed before it was through with the others. Then only they are left to do.
    let again = arena.status == ArenaStatus::Picked;
    if again && arena.winner_thread_id.as_deref() != Some(req.winner_thread_id.as_str()) {
        return Err(err(StatusCode::CONFLICT, "this arena already picked a different winner".to_string(), Vec::new()));
    }
    if again && arena.candidates.iter().all(|c| c.outcome != ArenaCandidateOutcome::Pending) {
        return Ok(PickWinnerOutcome {
            ok: true,
            arena,
            merge_result: None,
            cleaned_losers: Vec::new(),
            left_over: Vec::new(),
            discarded: Vec::new(),
        });
    }

    if arena.candidates.iter().any(|c| Checking::runs(&c.thread_id)) {
        return Err(err(StatusCode::CONFLICT, "Wait for the checks to finish first.".into(), Vec::new()));
    }
    if live_status(state, &req.winner_thread_id).as_deref() == Some("approval") {
        return Err(err(StatusCode::CONFLICT, "It isn't done: it waits for your approval.".into(), Vec::new()));
    }

    let project = state
        .store
        .get_project(&arena.project_id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"), Vec::new()))?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "project not found".to_string(), Vec::new()))?;

    let winner_thread = state
        .store
        .get_thread(&req.winner_thread_id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"), Vec::new()))?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "winner thread not found".to_string(), Vec::new()))?;

    let leaving = Leaving::of(&winner_thread);
    let mut merge_result: Option<ThreadWorktreeMergeResult> = None;

    // Step 1: Attempt the winner merge BEFORE mutating any losing candidate or arena state.
    if req.merge_into_source && !again {
        let target = Target::of(state, &arena, &project, &winner_thread).await;
        let is_strangers = winner_thread.worktree_path.as_deref().is_some_and(|copy| outside::is_strangers(Path::new(copy)));
        if is_strangers && req.outside_into.as_deref() != Some(target.branch.as_str()) {
            let why = format!(
                "Nothing was merged. The files here didn't all come from you, so merging them into {} needs a yes of its own.",
                target.branch
            );
            return Err(err(StatusCode::CONFLICT, why, Vec::new()));
        }

        let Some(_hold) = ThreadHold::take(state, &winner_thread.id) else {
            return Err(err(
                StatusCode::CONFLICT,
                "Wait for its current reply to finish, or stop it, before merging.".to_string(),
                Vec::new(),
            ));
        };

        environments::may_go(state, &winner_thread, req.anyway).await.map_err(|(status, why)| err(status, why, Vec::new()))?;
        environments::close_terminals(&winner_thread).await;
        crate::away::settle(state, &winner_thread).await.map_err(|e| err(StatusCode::CONFLICT, format!("{e:#}"), Vec::new()))?;

        let (Some(wt_path), Some(branch)) = (winner_thread.worktree_path.as_deref(), winner_thread.branch.as_deref()) else {
            let why = "This one has no branch that could be merged. Turn off merging to choose it. Its files stay where they are.";
            return Err(err(StatusCode::CONFLICT, why.into(), Vec::new()));
        };

        // Its agent must not change files while others are merged into them.
        let _source_hold = match &target.chat {
            Some(source) => Some(ThreadHold::take(state, &source.id).ok_or_else(|| {
                let busy = format!("Wait for the reply in \u{201c}{}\u{201d} to finish, or stop it, before merging.", source.title);
                err(StatusCode::CONFLICT, busy, Vec::new())
            })?),
            None => None,
        };

        let commit_msg = winner_thread.title.clone();
        // This runs once it is merged and before its copy is deleted. Saved any later, a crash in between would leave a
        // comparison where another one could be merged on top.
        let tidy_up = async {
            if let Err(e) = state.store.update_arena_pick(arena_id, &req.winner_thread_id, None) {
                tracing::warn!("could not save the pick of arena {arena_id}: {e:#}");
            }
            crate::copy_setup::tidy_up(state, &project, Some(&winner_thread.id), wt_path).await;
        };
        let merge_fut = Box::pin(merge_thread_worktree(
            &target.root,
            Path::new(wt_path),
            branch,
            &target.branch,
            false,
            Some(&commit_msg),
            Some(tidy_up),
        ));
        // Hooks can be among the files that nobody has looked at, also in what came back from Boat.
        let from_outside = state.store.is_outside_copy(wt_path).unwrap_or(true);
        let merged = if from_outside { nb_core::git::without_hooks(merge_fut).await } else { merge_fut.await };

        match merged {
            Ok(res) if res.ok => {
                merge_result = Some(res);
            }
            Ok(res) => {
                return Err(err(StatusCode::CONFLICT, res.summary, res.conflicts));
            }
            Err(e) => {
                return Err(err(StatusCode::CONFLICT, format!("{e:#}"), Vec::new()));
            }
        }
    }

    // Step 2: Merge succeeded (or was skipped). Commit winner/loser outcomes and clean up losers.
    let copy_is_gone = again && winner_thread.worktree_path.as_deref().is_some_and(|copy| !inside::exists(Path::new(copy)));
    if copy_is_gone || merge_result.as_ref().is_some_and(|r| r.cleaned_up) {
        leaving.go(state).await;
        let _ = state.store.set_thread_worktree(&winner_thread.id, None, None, None);
    }

    let merged_commit = merge_result.as_ref().and_then(|r| r.merged_commit.as_deref());
    if !again {
        state
            .store
            .update_arena_pick(arena_id, &req.winner_thread_id, merged_commit)
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"), Vec::new()))?;
    }
    let _ = state.store.update_candidate_outcome(arena_id, &req.winner_thread_id, ArenaCandidateOutcome::Winner);

    let (mut cleaned_losers, mut left_over, mut discarded) = (Vec::new(), Vec::new(), Vec::new());
    let undecided = |c: &&ArenaCandidateRecord| c.thread_id != req.winner_thread_id && c.outcome == ArenaCandidateOutcome::Pending;
    for candidate in arena.candidates.iter().filter(undecided) {
        let id = &candidate.thread_id;
        // It may still be at work, or have left something running.
        if Box::pin(crate::api::stop_thread(state, id, crate::api::StoppedBy::Person)).await == Some(true) {
            crate::leading::changed(state, id);
        }
        let _ = state.store.update_thread(id, None, Some("archived"), None, None, None, None);
        let loser = state.store.get_thread(id).ok().flatten().filter(|_| req.cleanup_losers);
        let Some(loser) = loser else {
            let _ = state.store.update_candidate_outcome(arena_id, id, ArenaCandidateOutcome::Loser);
            continue;
        };
        let outcome = match ThreadHold::take(state, id) {
            Some(_hold) => match environments::only_there(state, &loser).await {
                None => Box::pin(crate::api::discard_worktree(state, &project, &loser)).await.map_err(|(_, why)| why),
                Some(left) => Err(left),
            },
            None => Err("its last reply is still being saved".into()),
        };
        match outcome {
            Ok(()) => {
                cleaned_losers.push(id.clone());
                discarded.push(loser);
            }
            Err(why) => left_over.push(format!("{}: {why}", loser.title)),
        }
        let _ = state.store.update_candidate_outcome(arena_id, id, ArenaCandidateOutcome::Loser);
    }

    if let Some(ref res) = merge_result {
        let by = SwarmCaller { thread_id: Some(winner_thread.id.clone()), lane_id: None };
        state.record_merge(&project.id, &by, &winner_thread.title, res, false);
    }

    let updated = state
        .store
        .get_arena(arena_id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"), Vec::new()))?
        .context("arena disappeared after pick")
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"), Vec::new()))?;

    emit_arena_updated(state, &project.id, arena_id);
    state.emit_ws_event(&winner_thread.id, &project.id, json!({ "type": "resync" }));

    Ok(PickWinnerOutcome { ok: true, arena: updated, merge_result, cleaned_losers, left_over, discarded })
}

/// A reply ended. When it was one of several at the same job, that is written down and the check runs.
pub async fn candidate_finished(state: Arc<AppState>, thread_id: String) {
    let Ok(Some(arena)) = state.store.find_arena_by_candidate_thread(&thread_id) else {
        return;
    };
    if arena.status == ArenaStatus::Picked {
        return;
    }

    let _ = state.store.mark_candidate_finished(&arena.id, &thread_id);

    if let Some(cmd) = arena.verify_cmd.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && let Err(e) = run_candidate_check(&state, &arena.id, &thread_id, cmd).await
    {
        tracing::warn!("arena verification command failed for candidate `{thread_id}`: {e:#}");
    }

    if let Ok(Some(fresh)) = state.store.get_arena(&arena.id)
        && fresh.status == ArenaStatus::Running
    {
        let all_done = fresh.candidates.iter().all(|c| c.finished_at.is_some() && !state.is_busy(&c.thread_id));
        if all_done {
            let _ = state.store.update_arena_status(&fresh.id, ArenaStatus::Ready);
        }
    }

    emit_arena_updated(&state, &arena.project_id, &arena.id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread_worktrees::{branch_exists, create_thread_worktree, has_in_progress_git_op, with_test_worktrees_root};
    use nb_core::{AutonomyPolicy, Project, ThreadKind, new_id};

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(new_id(&format!("nb-arena-{label}")));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=NB Test", "-c", "user.email=nb-test@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_repo(repo: &Path) -> String {
        std::fs::create_dir_all(repo).unwrap();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "core.autocrlf", "false"]);
        git(repo, &["config", "user.name", "NB Test"]);
        git(repo, &["config", "user.email", "nb-test@example.com"]);
        std::fs::write(repo.join("shared.txt"), "line 1\nline 2\nline 3\n").unwrap();
        git(repo, &["add", "."]);
        git(repo, &["commit", "-qm", "initial"]);
        git(repo, &["rev-parse", "HEAD"])
    }

    async fn setup_arena_with_two_worktrees(
        state: &Arc<AppState>,
        repo: &Path,
        base_sha: &str,
        verify_cmd: Option<&str>,
    ) -> (Project, ComparisonArenaRecord, (String, PathBuf, String), (String, PathBuf, String)) {
        let now = Utc::now();
        let project = state
            .store
            .upsert_project(&Project {
                id: new_id("proj"),
                title: "Arena Repo".into(),
                workspace_root: repo.to_string_lossy().into_owned(),
                default_provider: "fleet-local".into(),
                default_model: "local-coder".into(),
                default_effort: "high".into(),
                autonomy_policy: AutonomyPolicy::Propose,
                sandbox_mode: nb_core::SandboxMode::Off,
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

        let source = state.store.create_thread(&project.id, ThreadKind::Task, "Source".into(), None, None, None, None).unwrap();
        let cand_a = state
            .store
            .create_thread(&project.id, ThreadKind::Task, "Model A".into(), Some("fleet-local".into()), Some("model-a".into()), None, None)
            .unwrap();
        let cand_b = state
            .store
            .create_thread(&project.id, ThreadKind::Task, "Model B".into(), Some("fleet-local".into()), Some("model-b".into()), None, None)
            .unwrap();

        let wt_a = create_thread_worktree(repo, &cand_a.id, &cand_a.title, Some("main")).await.unwrap();
        let wt_b = create_thread_worktree(repo, &cand_b.id, &cand_b.title, Some("main")).await.unwrap();
        state.store.set_thread_worktree(&cand_a.id, Some(&wt_a.worktree_path), Some(&wt_a.branch), Some(&wt_a.base_branch)).unwrap();
        state.store.set_thread_worktree(&cand_b.id, Some(&wt_b.worktree_path), Some(&wt_b.branch), Some(&wt_b.base_branch)).unwrap();

        let arena_id = new_id("arena");
        let arena = ComparisonArenaRecord {
            id: arena_id.clone(),
            project_id: project.id.clone(),
            source_thread_id: Some(source.id),
            prompt: "Update shared file".into(),
            base_branch: "main".into(),
            base_sha: base_sha.into(),
            base_tree: git(repo, &["rev-parse", "HEAD^{tree}"]),
            verify_cmd: verify_cmd.map(String::from),
            winner_thread_id: None,
            status: ArenaStatus::Ready,
            merged_commit: None,
            candidates: vec![
                ArenaCandidateRecord {
                    arena_id: arena_id.clone(),
                    thread_id: cand_a.id.clone(),
                    provider_id: "fleet-local".into(),
                    model: "model-a".into(),
                    effort: "high".into(),
                    position: 0,
                    check_status: ArenaCheckStatus::None,
                    check_exit_code: None,
                    check_output: String::new(),
                    check_duration_ms: None,
                    started_at: now,
                    finished_at: Some(now),
                    outcome: ArenaCandidateOutcome::Pending,
                },
                ArenaCandidateRecord {
                    arena_id,
                    thread_id: cand_b.id.clone(),
                    provider_id: "fleet-local".into(),
                    model: "model-b".into(),
                    effort: "high".into(),
                    position: 1,
                    check_status: ArenaCheckStatus::None,
                    check_exit_code: None,
                    check_output: String::new(),
                    check_duration_ms: None,
                    started_at: now,
                    finished_at: Some(now),
                    outcome: ArenaCandidateOutcome::Pending,
                },
            ],
            created_at: now,
            updated_at: now,
        };
        state.store.create_arena(&arena).unwrap();

        (
            project,
            arena,
            (cand_a.id, PathBuf::from(wt_a.worktree_path), wt_a.branch),
            (cand_b.id, PathBuf::from(wt_b.worktree_path), wt_b.branch),
        )
    }

    #[tokio::test]
    async fn arena_pick_merges_winner_and_cleans_up_losers() {
        let scratch = TempDirGuard::new("pick-ok");
        let repo = scratch.0.join("repo");
        let base_sha = init_repo(&repo);
        let (state, _, _) = crate::orchestrator::tests::make_test_state();

        with_test_worktrees_root(scratch.0.join("worktrees"), async {
            let (_project, arena, (win_id, win_wt, win_branch), (lose_id, lose_wt, lose_branch)) =
                setup_arena_with_two_worktrees(&state, &repo, &base_sha, None).await;

            std::fs::write(win_wt.join("winner.txt"), "winner change\n").unwrap();
            std::fs::write(lose_wt.join("loser.txt"), "loser change\n").unwrap();

            let outcome = pick_winner(&state, &arena.id, pick(&win_id)).await.unwrap();

            assert!(outcome.ok);
            assert_eq!(outcome.arena.status, ArenaStatus::Picked);
            assert_eq!(outcome.arena.winner_thread_id.as_deref(), Some(win_id.as_str()));
            assert!(outcome.merge_result.as_ref().is_some_and(|m| m.ok && m.merged_commit.is_some()));
            assert_eq!((&outcome.cleaned_losers, &outcome.left_over), (&vec![lose_id.clone()], &vec![]));

            // Winner file landed in main repo; loser worktree, branch, and thread were cleaned up & archived.
            assert_eq!(std::fs::read_to_string(repo.join("winner.txt")).unwrap(), "winner change\n");
            assert!(!repo.join("loser.txt").exists());
            assert!(!win_wt.exists());
            assert!(!branch_exists(&repo, &win_branch).await);
            assert!(!lose_wt.exists());
            assert!(!branch_exists(&repo, &lose_branch).await);

            let loser_thread = state.store.get_thread(&lose_id).unwrap().unwrap();
            assert_eq!(loser_thread.status, "archived");
            assert!(loser_thread.worktree_path.is_none());
            assert!(loser_thread.branch.is_none());

            let win_cand = outcome.arena.candidates.iter().find(|c| c.thread_id == win_id).unwrap();
            let lose_cand = outcome.arena.candidates.iter().find(|c| c.thread_id == lose_id).unwrap();
            assert_eq!(win_cand.outcome, ArenaCandidateOutcome::Winner);
            assert_eq!(lose_cand.outcome, ArenaCandidateOutcome::Loser);
        })
        .await;
    }

    #[tokio::test]
    async fn arena_pick_with_merge_conflict_refuses_cleanly_without_deleting_losers() {
        let scratch = TempDirGuard::new("pick-conflict");
        let repo = scratch.0.join("repo");
        let base_sha = init_repo(&repo);
        let (state, _, _) = crate::orchestrator::tests::make_test_state();

        with_test_worktrees_root(scratch.0.join("worktrees"), async {
            let (_project, arena, (win_id, win_wt, _win_branch), (lose_id, lose_wt, lose_branch)) =
                setup_arena_with_two_worktrees(&state, &repo, &base_sha, None).await;

            // Main repo commits a conflicting edit to shared.txt after the arena forked.
            std::fs::write(repo.join("shared.txt"), "main branch line 1\nline 2\nline 3\n").unwrap();
            git(&repo, &["add", "shared.txt"]);
            git(&repo, &["commit", "-qm", "main edit on shared.txt"]);

            // Winner edits the same lines in shared.txt; loser makes its own change.
            std::fs::write(win_wt.join("shared.txt"), "winner conflicting line 1\nline 2\nline 3\n").unwrap();
            std::fs::write(lose_wt.join("loser_work.txt"), "precious alternative\n").unwrap();

            let err = pick_winner(&state, &arena.id, pick(&win_id)).await.unwrap_err();

            assert_eq!(err.status, StatusCode::CONFLICT);
            assert!(err.losers_untouched);
            assert!(err.conflicts.iter().any(|c| c == "shared.txt"), "expected shared.txt conflict, got {:?}", err.conflicts);

            // Main repo must be clean with no in-progress merge or conflict markers.
            assert!(has_in_progress_git_op(&repo).await.unwrap().is_none());
            let main_shared = std::fs::read_to_string(repo.join("shared.txt")).unwrap();
            assert!(!main_shared.contains("<<<<<<<"));
            assert_eq!(main_shared, "main branch line 1\nline 2\nline 3\n");

            // Loser worktree, branch, and thread must be completely untouched.
            assert!(lose_wt.is_dir(), "loser worktree must still exist after failed merge");
            assert_eq!(std::fs::read_to_string(lose_wt.join("loser_work.txt")).unwrap(), "precious alternative\n");
            assert!(branch_exists(&repo, &lose_branch).await, "loser branch must still exist after failed merge");
            let loser_thread = state.store.get_thread(&lose_id).unwrap().unwrap();
            assert_eq!(loser_thread.status, "active");
            assert!(loser_thread.worktree_path.is_some());

            // Arena must NOT be marked picked.
            let stored = state.store.get_arena(&arena.id).unwrap().unwrap();
            assert_ne!(stored.status, ArenaStatus::Picked);
            assert!(stored.winner_thread_id.is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn arena_run_check_records_pass_and_fail_per_candidate() {
        let scratch = TempDirGuard::new("run-check");
        let repo = scratch.0.join("repo");
        let base_sha = init_repo(&repo);
        let (state, _, _) = crate::orchestrator::tests::make_test_state();

        with_test_worktrees_root(scratch.0.join("worktrees"), async {
            let (_project, arena, (cand_a_id, wt_a, _), (cand_b_id, wt_b, _)) =
                setup_arena_with_two_worktrees(&state, &repo, &base_sha, None).await;

            // Candidate A satisfies the check; candidate B does not.
            std::fs::write(wt_a.join("pass.flag"), "ok\n").unwrap();
            std::fs::write(wt_a.join("shared.txt"), "line 1\nline 2 from A\nline 3\n").unwrap();
            std::fs::write(wt_b.join("shared.txt"), "line 1\nline 2 from B\nline 3\n").unwrap();

            let results = run_arena_checks(
                &state,
                &arena.id,
                RunArenaCheckReq {
                    verify_cmd: Some("test -f pass.flag && echo passed-ok || (echo missing-flag >&2; exit 2)".into()),
                    thread_id: None,
                    digest: None,
                },
            )
            .await
            .unwrap();

            assert_eq!(results.len(), 2);
            let res_a = results.iter().find(|r| r.thread_id == cand_a_id).unwrap();
            let res_b = results.iter().find(|r| r.thread_id == cand_b_id).unwrap();
            assert_eq!(res_a.status, ArenaCheckStatus::Passed);
            assert_eq!(res_a.exit_code, Some(0));
            assert!(res_a.output.contains("passed-ok"));
            assert_eq!(res_b.status, ArenaCheckStatus::Failed);
            assert_eq!(res_b.exit_code, Some(2));
            assert!(res_b.output.contains("missing-flag"));

            // Matrix payload reflects stored check results, changed files, and unified diff preview.
            let stored = state.store.get_arena(&arena.id).unwrap().unwrap();
            let matrix = build_arena_matrix(&state, &stored).await.unwrap();
            assert_eq!(matrix.candidates.len(), 2);
            let mat_a = matrix.candidates.iter().find(|c| c.thread_id == cand_a_id).unwrap();
            let mat_b = matrix.candidates.iter().find(|c| c.thread_id == cand_b_id).unwrap();
            assert_eq!(mat_a.check.status, ArenaCheckStatus::Passed);
            assert_eq!(mat_a.check.exit_code, Some(0));
            assert!(mat_a.diff_preview.contains("line 2 from A"));
            assert_eq!(mat_a.files_changed, ["pass.flag", "shared.txt"], "new files count, too");
            assert_eq!((mat_a.lines_added, mat_a.lines_deleted), (2, 1));
            assert_eq!(mat_b.check.status, ArenaCheckStatus::Failed);
            assert_eq!(mat_b.check.exit_code, Some(2));
            assert!(mat_b.diff_preview.contains("line 2 from B"));
        })
        .await;
    }

    /// The check runs what the models wrote.
    #[tokio::test]
    async fn a_check_is_held_to_the_sandbox_of_its_chat() {
        let scratch = TempDirGuard::new("run-check-held");
        let (repo, outside) = (scratch.0.join("repo"), scratch.0.join("outside"));
        let base_sha = init_repo(&repo);
        let (state, _, _) = crate::orchestrator::tests::make_test_state();
        with_test_worktrees_root(scratch.0.join("worktrees"), async {
            let (project, arena, (candidate, copy, _), _) = setup_arena_with_two_worktrees(&state, &repo, &base_sha, None).await;
            let command = format!("touch here '{}'", outside.display());
            for (mode, gets_out) in [(nb_core::SandboxMode::WorkspaceWrite, false), (nb_core::SandboxMode::Off, true)] {
                state.store.set_project_sandbox_mode(&project.id, mode).unwrap();
                run_candidate_check(&state, &arena.id, &candidate, &command).await.unwrap();
                // Where there is no sandbox, as on Windows, a check that needs one doesn't run at all.
                let runs = gets_out || nb_providers::sandbox::sandbox_status().available;
                assert_eq!(copy.join("here").exists(), runs, "{mode}");
                assert_eq!(outside.exists(), gets_out, "{mode}");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn a_check_runs_files_from_outside_only_after_a_yes_for_that_copy() {
        let scratch = TempDirGuard::new("outside-check");
        let repo = scratch.0.join("repo");
        let base_sha = init_repo(&repo);
        let (state, _, _) = crate::orchestrator::tests::make_test_state();

        with_test_worktrees_root(scratch.0.join("worktrees"), async {
            let (project, arena, (theirs, their_copy, _), (own, own_copy, _)) =
                setup_arena_with_two_worktrees(&state, &repo, &base_sha, Some("sh check.sh")).await;
            for copy in [&their_copy, &own_copy] {
                std::fs::write(copy.join("check.sh"), "echo ran >> ran.txt\n").unwrap();
            }
            state.store.mark_outside_copy(&project.id, &their_copy.to_string_lossy()).unwrap();
            state.store.mark_outside_copy_of(&project.id, &own_copy.to_string_lossy(), outside::FROM_BOAT).unwrap();
            let times = |copy: &Path| std::fs::read_to_string(copy.join("ran.txt")).unwrap_or_default().lines().count();
            let check = async |digest: Option<String>| {
                let thread_id = digest.is_some().then(|| theirs.clone());
                run_arena_checks(&state, &arena.id, RunArenaCheckReq { verify_cmd: None, thread_id, digest }).await.unwrap();
            };
            let shown = async |id: &str| {
                let arena = state.store.get_arena(&arena.id).unwrap().unwrap();
                build_arena_matrix(&state, &arena).await.unwrap().candidates.into_iter().find(|it| it.thread_id == id).unwrap().check
            };

            // The end of a reply, and running them again.
            candidate_finished(state.clone(), theirs.clone()).await;
            candidate_finished(state.clone(), own.clone()).await;
            assert_eq!((times(&their_copy), times(&own_copy)), (0, 1));
            check(None).await;
            assert_eq!((times(&their_copy), times(&own_copy)), (0, 2));
            assert!(shown(&own).await.asks.is_none());
            let waiting = shown(&theirs).await;
            assert_eq!(waiting.status, ArenaCheckStatus::None);
            let question = waiting.asks.unwrap();
            assert_eq!(question.command, "sh check.sh");

            // A yes is to what was shown.
            std::fs::write(their_copy.join("check.sh"), "echo other >> ran.txt\n").unwrap();
            check(Some(question.digest)).await;
            assert_eq!(times(&their_copy), 0);
            let is_running = async {
                while !outside::are_running(&their_copy) {
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
            };
            let digest = shown(&theirs).await.asks.unwrap().digest;
            let both = async { tokio::join!(check(Some(digest)), is_running) };
            tokio::time::timeout(std::time::Duration::from_secs(20), both).await.expect("the check counts as running");
            assert!(!outside::are_running(&their_copy));
            assert_eq!((times(&their_copy), times(&own_copy)), (1, 2));
            assert!(shown(&theirs).await.asks.is_none());
            candidate_finished(state.clone(), theirs.clone()).await;
            assert_eq!(times(&their_copy), 2);

            // New commits came in.
            state.store.outside_copy_has_changed(&their_copy.to_string_lossy()).unwrap();
            candidate_finished(state.clone(), theirs.clone()).await;
            assert_eq!(times(&their_copy), 2);
            let again = shown(&theirs).await;
            assert!(again.status == ArenaCheckStatus::None && again.asks.is_some());
        })
        .await;
    }

    #[tokio::test]
    async fn files_from_outside_are_merged_only_with_a_yes_to_that_branch() {
        let scratch = TempDirGuard::new("outside-merge");
        let repo = scratch.0.join("repo");
        let base_sha = init_repo(&repo);
        let (state, _, _) = crate::orchestrator::tests::make_test_state();

        with_test_worktrees_root(scratch.0.join("worktrees"), async {
            let (project, arena, (theirs, copy, _), (other, other_copy, _)) =
                setup_arena_with_two_worktrees(&state, &repo, &base_sha, None).await;
            let shown = async || build_arena_matrix(&state, &state.store.get_arena(&arena.id).unwrap().unwrap()).await.unwrap().outside;
            assert!(shown().await.is_none());
            std::fs::write(copy.join("theirs.txt"), "theirs\n").unwrap();
            // It was on Boat in between.
            for whose in ["pull request #42 by mona", outside::FROM_BOAT] {
                state.store.mark_outside_copy_of(&project.id, &copy.to_string_lossy(), whose).unwrap();
            }
            let outside = shown().await.unwrap();
            assert_eq!((outside.into.as_str(), outside.into_chat, outside.by), ("main", false, None));

            // Neither what the box said by itself, nor a yes to another branch.
            for yes in [None, Some("elsewhere".to_string())] {
                let refused = pick_winner(&state, &arena.id, PickArenaWinnerReq { outside_into: yes, ..pick(&theirs) }).await.unwrap_err();
                assert!(refused.status == StatusCode::CONFLICT && refused.error.contains("into main"), "{}", refused.error);
                assert!(!repo.join("theirs.txt").exists() && copy.exists() && other_copy.exists());
                assert_eq!(state.store.get_arena(&arena.id).unwrap().unwrap().status, ArenaStatus::Ready);
            }

            let picked = pick_winner(&state, &arena.id, PickArenaWinnerReq { outside_into: Some("main".into()), ..pick(&theirs) }).await;
            assert_eq!(picked.unwrap().cleaned_losers, [other]);
            assert!(repo.join("theirs.txt").exists() && shown().await.is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn work_that_came_back_from_boat_is_merged_without_a_question() {
        let scratch = TempDirGuard::new("boat-merge");
        let repo = scratch.0.join("repo");
        let base_sha = init_repo(&repo);
        let (state, _, _) = crate::orchestrator::tests::make_test_state();

        with_test_worktrees_root(scratch.0.join("worktrees"), async {
            let (project, arena, (own, copy, _), _) = setup_arena_with_two_worktrees(&state, &repo, &base_sha, None).await;
            std::fs::write(copy.join("own.txt"), "own\n").unwrap();
            state.store.mark_outside_copy_of(&project.id, &copy.to_string_lossy(), outside::FROM_BOAT).unwrap();
            assert!(build_arena_matrix(&state, &arena).await.unwrap().outside.is_none());
            pick_winner(&state, &arena.id, pick(&own)).await.unwrap();
            assert!(repo.join("own.txt").exists());
        })
        .await;
    }

    fn pick(winner: &str) -> PickArenaWinnerReq {
        PickArenaWinnerReq {
            winner_thread_id: winner.into(),
            merge_into_source: true,
            cleanup_losers: true,
            outside_into: None,
            anyway: false,
        }
    }

    #[tokio::test]
    async fn two_picks_at_once_merge_only_one() {
        let scratch = TempDirGuard::new("pick-twice");
        let repo = scratch.0.join("repo");
        let base_sha = init_repo(&repo);
        let (state, _, _) = crate::orchestrator::tests::make_test_state();

        with_test_worktrees_root(scratch.0.join("worktrees"), async {
            let (_, arena, (a, wt_a, _), (b, wt_b, _)) = setup_arena_with_two_worktrees(&state, &repo, &base_sha, None).await;
            std::fs::write(wt_a.join("a.txt"), "a\n").unwrap();
            std::fs::write(wt_b.join("b.txt"), "b\n").unwrap();

            let (first, second) = tokio::join!(pick_winner(&state, &arena.id, pick(&a)), pick_winner(&state, &arena.id, pick(&b)));
            assert!(first.is_ok(), "{first:?}");
            assert_eq!(second.unwrap_err().status, StatusCode::CONFLICT);
            assert!(repo.join("a.txt").exists() && !repo.join("b.txt").exists());
        })
        .await;
    }

    #[tokio::test]
    async fn one_that_still_works_cannot_win_and_is_stopped_when_it_loses() {
        let scratch = TempDirGuard::new("pick-busy");
        let repo = scratch.0.join("repo");
        let base_sha = init_repo(&repo);
        let (state, _, _) = crate::orchestrator::tests::make_test_state();

        with_test_worktrees_root(scratch.0.join("worktrees"), async {
            let (_, arena, (done, wt_done, _), (busy, wt_busy, _)) = setup_arena_with_two_worktrees(&state, &repo, &base_sha, None).await;
            std::fs::write(wt_done.join("done.txt"), "done\n").unwrap();
            state.begin_run(&busy, "fleet-local", "model-b").unwrap();

            let refused = pick_winner(&state, &arena.id, pick(&busy)).await.unwrap_err();
            assert_eq!(refused.status, StatusCode::CONFLICT);
            assert!(wt_done.is_dir() && wt_busy.is_dir() && state.is_busy(&busy));

            let picked = pick_winner(&state, &arena.id, pick(&done)).await.unwrap();
            assert_eq!(picked.cleaned_losers, vec![busy.clone()], "{:?}", picked.left_over);
            assert!(!state.is_busy(&busy) && !wt_busy.exists() && repo.join("done.txt").exists());
        })
        .await;
    }

    #[tokio::test]
    async fn nothing_is_picked_while_a_check_runs_or_the_winner_waits_for_approval() {
        let scratch = TempDirGuard::new("pick-waits");
        let repo = scratch.0.join("repo");
        let base_sha = init_repo(&repo);
        let (state, _, _) = crate::orchestrator::tests::make_test_state();

        with_test_worktrees_root(scratch.0.join("worktrees"), async {
            let (_, arena, (a, wt_a, _), (b, wt_b, branch_b)) = setup_arena_with_two_worktrees(&state, &repo, &base_sha, None).await;
            std::fs::write(wt_a.join("a.txt"), "a\n").unwrap();

            let checking = Checking::start(&b);
            assert_eq!(pick_winner(&state, &arena.id, pick(&a)).await.unwrap_err().status, StatusCode::CONFLICT);
            drop(checking);
            state.live_threads.write().unwrap().insert(a.clone(), ("approval".into(), String::new()));
            assert_eq!(pick_winner(&state, &arena.id, pick(&a)).await.unwrap_err().status, StatusCode::CONFLICT);
            assert!(wt_a.is_dir() && wt_b.is_dir() && !repo.join("a.txt").exists());

            state.live_threads.write().unwrap().remove(&a);
            let picked = pick_winner(&state, &arena.id, pick(&a)).await.unwrap();
            let [lost] = &picked.discarded[..] else { panic!("{:?}", picked.discarded) };
            assert_eq!((lost.worktree_path.as_deref(), lost.branch.as_deref()), (wt_b.to_str(), Some(branch_b.as_str())));
            assert!(run_candidate_check(&state, &arena.id, &a, "true").await.is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn what_was_said_before_counts_for_nobody() {
        let scratch = TempDirGuard::new("usage");
        let repo = scratch.0.join("repo");
        let base_sha = init_repo(&repo);
        let (state, _, _) = crate::orchestrator::tests::make_test_state();

        with_test_worktrees_root(scratch.0.join("worktrees"), async {
            let (project, arena, (a, _, _), _) = setup_arena_with_two_worktrees(&state, &repo, &base_sha, None).await;
            let epoch = state.store.get_active_epoch(&project.id).unwrap();
            for (minutes, tokens) in [(-5, 9000), (5, 40)] {
                let item = nb_core::TimelineItem {
                    id: new_id("msg"),
                    project_id: project.id.clone(),
                    epoch_id: epoch.id.clone(),
                    thread_id: Some(a.clone()),
                    lane_id: None,
                    role: "assistant".into(),
                    content: format!("{tokens}"),
                    metadata_json: "{}".into(),
                    tokens_in: tokens,
                    tokens_out: 0,
                    cached_tokens: 0,
                    provider_id: None,
                    model: None,
                    node: None,
                    latency_ms: None,
                    created_at: arena.created_at + chrono::Duration::minutes(minutes),
                };
                state.store.append_timeline(&item).unwrap();
            }
            let matrix = build_arena_matrix(&state, &arena).await.unwrap();
            assert_eq!((matrix.candidates[0].tokens_in, matrix.candidates[0].assistant_summary.as_str()), (40, "40"));
        })
        .await;
    }

    #[tokio::test]
    async fn a_copy_without_a_branch_keeps_its_files_and_its_thread_knows_where() {
        let scratch = TempDirGuard::new("no-branch");
        let repo = scratch.0.join("repo");
        let base_sha = init_repo(&repo);
        let (state, _, _) = crate::orchestrator::tests::make_test_state();

        with_test_worktrees_root(scratch.0.join("worktrees"), async {
            let (_, arena, (a, wt_a, _), (b, wt_b, _)) = setup_arena_with_two_worktrees(&state, &repo, &base_sha, None).await;
            std::fs::write(wt_a.join("a.txt"), "a\n").unwrap();
            std::fs::write(wt_b.join("b.txt"), "b\n").unwrap();
            state.store.set_thread_worktree(&b, wt_b.to_str(), None, None).unwrap();

            let refused = pick_winner(&state, &arena.id, pick(&b)).await.unwrap_err();
            assert!(refused.status == StatusCode::CONFLICT && refused.error.contains("no branch"), "{}", refused.error);

            let picked = pick_winner(&state, &arena.id, pick(&a)).await.unwrap();
            assert!(picked.cleaned_losers.is_empty() && picked.discarded.is_empty() && picked.left_over.len() == 1);
            let loser = state.store.get_thread(&b).unwrap().unwrap();
            assert_eq!((loser.status.as_str(), loser.worktree_path.as_deref()), ("archived", wt_b.to_str()));
            assert!(wt_b.join("b.txt").exists());
        })
        .await;
    }

    #[tokio::test]
    async fn choosing_the_same_one_again_finishes_what_a_crash_cut_off() {
        let scratch = TempDirGuard::new("pick-crash");
        let repo = scratch.0.join("repo");
        let base_sha = init_repo(&repo);
        let (state, _, _) = crate::orchestrator::tests::make_test_state();

        with_test_worktrees_root(scratch.0.join("worktrees"), async {
            let (_, arena, (a, wt_a, _), (b, wt_b, _)) = setup_arena_with_two_worktrees(&state, &repo, &base_sha, None).await;
            std::fs::write(wt_b.join("b.txt"), "b\n").unwrap();
            // Merged and saved, the winner's copy is gone, and nothing more.
            state.store.update_arena_pick(&arena.id, &a, None).unwrap();
            std::fs::remove_dir_all(&wt_a).unwrap();

            assert_eq!(pick_winner(&state, &arena.id, pick(&b)).await.unwrap_err().status, StatusCode::CONFLICT);
            assert!(wt_b.join("b.txt").exists() && !repo.join("b.txt").exists());

            let picked = pick_winner(&state, &arena.id, pick(&a)).await.unwrap();
            assert_eq!(picked.cleaned_losers, vec![b.clone()], "{:?}", picked.left_over);
            assert!(!wt_b.exists() && state.store.get_thread(&a).unwrap().unwrap().worktree_path.is_none());
            assert!(pick_winner(&state, &arena.id, pick(&a)).await.unwrap().cleaned_losers.is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn an_agent_sets_no_command_that_runs_by_itself() {
        let (state, _, thread) = crate::orchestrator::tests::make_test_state();
        let ask = async |by_agent: bool, verify_cmd: Option<&str>| {
            let req = json!({ "content": "", "targets": [], "verify_cmd": verify_cmd });
            let path = AxumPath(thread.id.clone());
            crate::branching::compare_api(
                State(state.clone()),
                path,
                crate::new_threads::Opener::PERSON,
                ByAgent(by_agent),
                Json(serde_json::from_value(req).unwrap()),
            )
            .await
            .status()
        };
        assert_eq!(ask(true, Some("touch x")).await, StatusCode::FORBIDDEN);
        // Those two only have nothing to compare.
        assert_eq!(ask(true, None).await, StatusCode::BAD_REQUEST);
        assert_eq!(ask(false, Some("touch x")).await, StatusCode::BAD_REQUEST);
    }
}
