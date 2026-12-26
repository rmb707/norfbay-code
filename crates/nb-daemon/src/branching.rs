//! Forking a thread, and running one prompt on several models side by side.

use crate::access::ByAgent;
use crate::api::{MasterMessageReq, fail, spawn_thread_turn};
use crate::checkpoints::{capture_workspace_snapshot, current_tree, restore_workspace_snapshot};
use crate::environments::Environment;
use crate::new_threads::Opener;
use crate::orchestrator::AppState;
use crate::thread_worktrees::{GIT_FAST_TIMEOUT_SECS, create_thread_worktree, git_try};
use anyhow::{Context, Result};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use nb_core::arenas::{ArenaCandidateOutcome, ArenaCandidateRecord, ArenaCheckStatus, ArenaStatus, ComparisonArenaRecord};
use nb_core::{Thread, new_id};
use serde::Deserialize;
use serde_json::json;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

const MAX_TARGETS: usize = 4;

#[derive(Deserialize)]
pub struct ForkThreadReq {
    up_to_item_id: Option<String>,
    title: Option<String>,
}

pub async fn fork_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    opener: Opener,
    Json(req): Json<ForkThreadReq>,
) -> Response {
    if let Err(refused) = opener.asker.may_direct(&state, &thread_id) {
        return refused.into_response();
    }
    match fork(&state, &opener, &thread_id, req.up_to_item_id.as_deref(), req.title, false).await {
        Ok((thread, cloned_items)) => Json(json!({ "ok": true, "thread": thread, "cloned_items": cloned_items })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct Target {
    provider_id: String,
    model: String,
    effort: Option<String>,
}

#[derive(Deserialize)]
pub struct CompareReq {
    content: String,
    targets: Vec<Target>,
    #[serde(default)]
    verify_cmd: Option<String>,
}

/// Forks the thread once per target, each in its own worktree with the same files, and starts all
/// of them on the same prompt.
pub async fn compare_api(
    State(state): State<Arc<AppState>>,
    Path(thread_id): Path<String>,
    opener: Opener,
    by: ByAgent,
    Json(req): Json<CompareReq>,
) -> Response {
    if let Err(refused) = opener.asker.may_direct(&state, &thread_id) {
        return refused.into_response();
    }
    // NB Code runs it by itself, without asking.
    if req.verify_cmd.is_some()
        && let Err(refused) = crate::plan_mode::only_a_person(by)
    {
        return refused.into_response();
    }
    let content = req.content.trim();
    if content.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "write a prompt to compare");
    }
    if !(1..=MAX_TARGETS).contains(&req.targets.len()) {
        return fail(StatusCode::BAD_REQUEST, format!("choose 1 to {MAX_TARGETS} models"));
    }

    let source = state.store.get_thread(&thread_id).ok().flatten();
    let project = source.as_ref().and_then(|s| state.store.get_project(&s.project_id).ok().flatten());
    let own_folder = source.as_ref().and_then(own_folder);
    let from_commit = own_folder.is_none() && state.store.is_from_outside(&thread_id);
    let source_folder = own_folder.or_else(|| project.as_ref().map(|p| PathBuf::from(&p.workspace_root)).filter(|p| p.is_dir()));

    let base_tree = match &source_folder {
        Some(folder) if from_commit => {
            git_try(folder, &["rev-parse", "HEAD^{tree}"], GIT_FAST_TIMEOUT_SECS).await.unwrap_or_default().trim().to_string()
        }
        // Later on it says what each model changed, so it has to stay.
        Some(folder) => current_tree(folder, true).await.unwrap_or_default(),
        None => String::new(),
    };
    let (base_branch, base_sha) = if let Some(ref folder) = source_folder {
        let branch = git_try(folder, &["branch", "--show-current"], GIT_FAST_TIMEOUT_SECS)
            .await
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| source.as_ref().and_then(|s| s.branch.clone()))
            .unwrap_or_default();
        let sha = git_try(folder, &["rev-parse", "HEAD"], GIT_FAST_TIMEOUT_SECS).await.map(|s| s.trim().to_string()).unwrap_or_default();
        (branch, sha)
    } else {
        (source.as_ref().and_then(|s| s.branch.clone()).unwrap_or_default(), String::new())
    };

    let now = Utc::now();
    let arena_id = new_id("arena");
    let title: String = content.lines().next().unwrap_or("Compare").chars().take(40).collect();
    let mut threads = Vec::new();
    let mut candidates = Vec::new();
    // One at a time: git locks the repository while it adds a worktree.
    for (position, target) in req.targets.iter().enumerate() {
        let (id, error) = match start_target(&state, &opener, &thread_id, target, &title, content).await {
            Ok(id) => {
                candidates.push(ArenaCandidateRecord {
                    arena_id: arena_id.clone(),
                    thread_id: id.clone(),
                    provider_id: target.provider_id.clone(),
                    model: target.model.clone(),
                    effort: target.effort.clone().unwrap_or_default(),
                    position,
                    check_status: ArenaCheckStatus::None,
                    check_exit_code: None,
                    check_output: String::new(),
                    check_duration_ms: None,
                    started_at: now,
                    finished_at: None,
                    outcome: ArenaCandidateOutcome::Pending,
                });
                (Some(id), None)
            }
            Err(e) => (None, Some(format!("{e:#}"))),
        };
        threads.push(json!({
            "thread_id": id, "provider_id": target.provider_id, "model": target.model, "error": error,
        }));
    }

    let verify_cmd = req.verify_cmd.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    let arena = if !candidates.is_empty()
        && let Some(project) = project
    {
        let record = ComparisonArenaRecord {
            id: arena_id.clone(),
            project_id: project.id.clone(),
            source_thread_id: Some(thread_id.clone()),
            prompt: content.to_string(),
            base_branch,
            base_sha,
            base_tree,
            verify_cmd,
            winner_thread_id: None,
            status: ArenaStatus::Running,
            merged_commit: None,
            candidates,
            created_at: now,
            updated_at: now,
        };
        match state.store.create_arena(&record) {
            Ok(()) => {
                crate::arena::emit_arena_updated(&state, &project.id, &record.id);
                // One that was quicker than this found no arena to report to.
                for candidate in record.candidates.iter().filter(|candidate| !state.is_busy(&candidate.thread_id)) {
                    tokio::spawn(crate::arena::candidate_finished(state.clone(), candidate.thread_id.clone()));
                }
                Some(record)
            }
            Err(e) => {
                tracing::warn!("could not persist comparison arena {}: {e:#}", record.id);
                None
            }
        }
    } else {
        None
    };

    Json(json!({ "arena_id": arena.map(|arena| arena.id), "threads": threads })).into_response()
}

async fn start_target(
    state: &Arc<AppState>,
    opener: &Opener,
    thread_id: &str,
    target: &Target,
    title: &str,
    content: &str,
) -> Result<String> {
    let (thread, _) = fork(state, opener, thread_id, None, Some(format!("{} · {title}", target.model)), true).await?;
    let request = MasterMessageReq {
        content: content.to_string(),
        provider_id: Some(target.provider_id.clone()),
        model: Some(target.model.clone()),
        effort: target.effort.clone(),
        ..Default::default()
    };
    match spawn_thread_turn(state.clone(), thread.id.clone(), request, None).await {
        Ok(_) => Ok(thread.id),
        Err((_, Json(body))) => {
            drop_fork(state, &thread);
            anyhow::bail!("{}", body["error"].as_str().unwrap_or("the run did not start"))
        }
    }
}

/// The copy of the project that the thread works in, while it is there.
fn own_folder(thread: &Thread) -> Option<PathBuf> {
    thread.worktree_path.as_deref().map(PathBuf::from).filter(|path| nb_core::inside::exists(path))
}

/// Copies a thread. A copy of a thread that works in its own worktree gets one too, holding the
/// same files, uncommitted edits included. `isolate` asks for a worktree in any case.
pub async fn fork(
    state: &Arc<AppState>,
    opener: &Opener,
    thread_id: &str,
    up_to: Option<&str>,
    title: Option<String>,
    isolate: bool,
) -> Result<(Thread, usize)> {
    let source = state.store.get_thread(thread_id)?.context("thread not found")?;
    let project = state.store.get_project(&source.project_id)?.context("project not found")?;
    crate::environments::may_open(state, &project.id, opener, &Environment::of(&source))?;
    let (thread, cloned) = state.store.fork_thread(thread_id, up_to, title)?;
    if project.id == nb_core::organize::NO_PROJECT {
        return Ok((crate::no_project::copy_files(state, &source, &thread)?, cloned));
    }
    let own_folder = own_folder(&source);
    if own_folder.is_none() && !isolate {
        return Ok((thread, cloned));
    }
    let repo = PathBuf::from(&project.workspace_root);
    let folder = own_folder.as_deref().unwrap_or(&repo);
    // What the person has not committed yet is not for somebody else's work, so without a copy that starts from the commit.
    let changes_of = (own_folder.is_some() || !state.store.is_from_outside(thread_id)).then_some(folder);
    let base = own_folder.is_some().then_some(source.branch.as_deref()).flatten();
    match copy_folder(&repo, changes_of, &thread, base).await {
        Ok((path, branch, created_from)) => {
            state.store.mark_copy_of(&project.id, &folder.to_string_lossy(), &path)?;
            // A copy of a worktree thread merges back to where the original does.
            let merges_into = base.and(source.worktree_base_branch.as_deref()).unwrap_or(&created_from);
            let thread = state
                .store
                .set_thread_worktree(&thread.id, Some(&path), Some(&branch), Some(merges_into))?
                .context("the new thread disappeared")?;
            crate::copy_setup::prepare(state, &thread).await;
            Ok((thread, cloned))
        }
        Err(e) => {
            drop_fork(state, &thread);
            Err(e.context("could not make a separate copy of the files"))
        }
    }
}

/// With what isn't committed in `changes_of`. Returns `(worktree path, its branch, the branch it was made from)`.
async fn copy_folder(repo: &FsPath, changes_of: Option<&FsPath>, thread: &Thread, base: Option<&str>) -> Result<(String, String, String)> {
    let snapshot = match changes_of {
        Some(folder) => capture_workspace_snapshot(folder).await?,
        None => None,
    };
    let made = create_thread_worktree(repo, &thread.id, &thread.title, base).await?;
    if let Some(snapshot) = snapshot.filter(|s| s.dirty_files > 0) {
        restore_workspace_snapshot(FsPath::new(&made.worktree_path), &snapshot.tree_sha).await?;
    }
    Ok((made.worktree_path, made.branch, made.base_branch))
}

/// Puts away a copy that never got to run. Its worktree, if any, stays reachable from the archive.
fn drop_fork(state: &AppState, thread: &Thread) {
    if let Err(e) = state.store.update_thread(&thread.id, None, Some("archived"), None, None, None, None) {
        tracing::warn!("could not archive unused fork {}: {e}", thread.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread_worktrees::with_test_worktrees_root;

    fn git(folder: &FsPath, args: &[&str]) {
        let out = std::process::Command::new("git")
            .current_dir(folder)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[tokio::test]
    async fn copies_start_from_the_files_as_they_are_now() {
        let scratch = std::env::temp_dir().join(new_id("nb-fork-test"));
        let repo = scratch.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "core.autocrlf", "false"]);
        std::fs::write(repo.join("kept.txt"), "committed\n").unwrap();
        std::fs::write(repo.join("removed.txt"), "gone soon\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "first"]);
        std::fs::write(repo.join("kept.txt"), "edited, not committed\n").unwrap();
        std::fs::write(repo.join("new.txt"), "untracked\n").unwrap();
        std::fs::remove_file(repo.join("removed.txt")).unwrap();

        let (state, _, thread) = crate::orchestrator::tests::make_test_state();
        let (path, branch, base) =
            with_test_worktrees_root(scratch.join("worktrees"), async { copy_folder(&repo, Some(&repo), &thread, None).await.unwrap() })
                .await;
        let copy = PathBuf::from(&path);
        assert_eq!(std::fs::read_to_string(copy.join("kept.txt")).unwrap(), "edited, not committed\n");
        assert_eq!(std::fs::read_to_string(copy.join("new.txt")).unwrap(), "untracked\n");
        assert!(!copy.join("removed.txt").exists());
        assert_eq!(base, "main");
        assert_ne!(branch, "main");
        // The original folder is untouched.
        assert_eq!(std::fs::read_to_string(repo.join("new.txt")).unwrap(), "untracked\n");

        drop(state);
        std::fs::remove_dir_all(scratch).unwrap();
    }
}
