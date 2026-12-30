//! The folder a helper works in. One that changes files has a copy of the project for itself, and what it did is added to
//! the rest when the person says so. A named agent that only looks has one too, which is thrown away: there it can build
//! and try things, while the project itself is closed to it.

use crate::copy_setup;
use crate::orchestrator::{AppState, ThreadHold, cancel_subagent_lane_cascade};
use crate::thread_worktrees::{self, GIT_FAST_TIMEOUT_SECS, git_out, nul_separated, top_level};
use anyhow::{Context, Result, bail};
use nb_core::{AgentRole, Project, SubagentLane};
use nb_providers::seal::Seal;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::OwnedMutexGuard;

/// What an install puts into a project and git ignores. A copy that is thrown away gets it from the project, so nobody
/// waits for another install.
const INSTALLED: [&str; 5] = ["node_modules", ".venv", "venv", "vendor", "Pods"];

pub fn writes(lane: &SubagentLane) -> bool {
    lane.agent_role == AgentRole::Builder
}

fn asked_by(state: &AppState, lane: &SubagentLane) -> Option<SubagentLane> {
    lane.parent_lane_id.as_deref().and_then(|id| state.store.get_lane(id).ok().flatten())
}

/// Whether nothing it does may stay: a named agent that changes no files, and whoever helps it.
pub fn only_looks(state: &AppState, lane: &SubagentLane) -> bool {
    !writes(lane)
        && (crate::loops::owns(lane) || lane.crew_id.is_some() || asked_by(state, lane).is_some_and(|asker| only_looks(state, &asker)))
}

/// The folder a helper works for: that of its thread when it works there, else the project's. One that only reads for
/// another helper sees what that one sees.
pub async fn home(state: &Arc<AppState>, project: &Project, lane: &SubagentLane) -> Result<PathBuf> {
    let shared = asked_by(state, lane).filter(|_| !writes(lane) && lane.crew_id.is_none()).and_then(|asker| asker.worktree_path);
    if let Some(copy) = shared {
        return Ok(copy.into());
    }
    // Without its chat nobody can say whose files it works with, and the project's folder is the wrong guess.
    lane.parent_thread_id.as_deref().map(|id| state.store.get_thread(id)).transpose().context("Its chat can't be read")?;
    match crate::crew::works_in(state, lane) {
        Some(mut thread) => crate::api::folder_to_work_in(state, project, &mut thread).await.map(PathBuf::from),
        None => Ok(PathBuf::from(&project.workspace_root)),
    }
}

/// Gets the folder ready that a helper works in. A copy starts with everything that isn't committed yet, and is found
/// again when the helper runs another time. Nothing is copied without git, or before the first commit.
pub async fn prepare(state: &Arc<AppState>, project: &Project, lane: &mut SubagentLane) -> Result<()> {
    let home = home(state, project, lane).await?;
    if !writes(lane) && lane.crew_id.is_none() && !crate::loops::owns(lane) {
        return Ok(());
    }
    let _git_permit = crate::governor::acquire_git_op().await;
    if let (Some(path), Some(branch)) = (&lane.worktree_path, &lane.branch)
        && thread_worktrees::has_branch(&home, branch).await?
    {
        thread_worktrees::restore_worktree(&home, Path::new(path), branch).await?;
        // The person may have allowed commands there since.
        return state.store.mark_copy_of(&project.id, &home.to_string_lossy(), path);
    }
    (lane.worktree_path, lane.branch, lane.start_commit, lane.start_tree) = (None, None, None, None);
    if !thread_worktrees::has_commits(&home).await? {
        if crate::loops::owns(lane) && writes(lane) {
            anyhow::bail!("A build task needs a Git project with a commit for its isolated copy.");
        }
        return if writes(lane) { nobody_else_writes_in(state, project, lane, &home).await } else { Ok(()) };
    }
    let copy = async {
        let start = crate::uncommitted::as_commit(&home).await?;
        let made = thread_worktrees::create_thread_worktree(&home, &lane.id, &lane.title, start.as_deref()).await?;
        let began = git_out(Path::new(&made.worktree_path), &["rev-parse", "HEAD"], GIT_FAST_TIMEOUT_SECS).await?;
        anyhow::Ok((made, start, began.trim().to_string()))
    };
    let thread = lane.parent_thread_id.as_deref().and_then(|id| state.store.get_thread(id).ok().flatten());
    // Git starts a hook for a new copy, and an agent in the sandbox can have written that.
    let is_held = project.effective_sandbox_mode(thread.as_ref()).is_active();
    let copied = if is_held { nb_core::git::without_hooks(copy).await } else { copy.await };
    let (made, start, began) = copied.context("Could not make a separate copy of the project for this helper")?;
    // Files that someone outside wrote stay theirs in every copy of them.
    state.store.mark_copy_of(&project.id, &home.to_string_lossy(), &made.worktree_path)?;
    if !writes(lane) {
        let (from, to) = (top_level(&home).await, top_level(Path::new(&made.worktree_path)).await);
        bring_installed(from, to).await;
    }
    (lane.worktree_path, lane.branch) = (Some(made.worktree_path), Some(made.branch));
    (lane.start_commit, lane.start_tree) = (start, Some(began));
    Ok(())
}

const NO_COPY: &str = "There is no Git here that could give it a copy of the files";

/// Without git there are no copies, so two would write over each other.
async fn nobody_else_writes_in(state: &Arc<AppState>, project: &Project, lane: &SubagentLane, folder: &Path) -> Result<()> {
    // One that is at work here itself keeps the thread waiting.
    let goes_on = state.running_lanes.read().expect("running_lanes lock").contains_key(&lane.id);
    if crate::crew::works_in(state, lane).is_some_and(|thread| state.is_busy(&thread.id)) && !goes_on {
        bail!("{NO_COPY}, and the agent of this chat is at work in them. Wait until it is done.");
    }
    for other in state.store.list_lanes(&project.id)? {
        let at_work = matches!(other.status.as_str(), "running" | "queued" | "awaiting_approval");
        if at_work
            && other.id != lane.id
            && writes(&other)
            && other.worktree_path.is_none()
            && home(state, project, &other).await? == folder
        {
            bail!("{NO_COPY}, and another agent is changing them. Wait until it is done.");
        }
    }
    Ok(())
}

/// Keeps the agent of a thread waiting while someone else changes its files.
pub async fn hold(state: &Arc<AppState>, thread_id: &str) -> Result<ThreadHold> {
    // An earlier task of the same helper takes a moment to end.
    for _ in 0..20 {
        if let Some(hold) = ThreadHold::take(state, thread_id) {
            if let Some(thread) = state.store.get_thread(thread_id)? {
                crate::away::settle(state, &thread).await?;
            }
            return Ok(hold);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("{NO_COPY}, and the agent of this chat is at work in them.")
}

/// Puts what is installed in `from` into `to`. A disk that can copy without taking space does that, and otherwise a link
/// has to do, which the seal keeps from being written through.
async fn bring_installed(from: PathBuf, to: PathBuf) {
    let list = ["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"];
    let Ok(ignored) = git_out(&from, &list, GIT_FAST_TIMEOUT_SECS).await else { return };
    let is_installed = |folder: &&str| folder.trim_end_matches('/').rsplit('/').next().is_some_and(|name| INSTALLED.contains(&name));
    let folders: Vec<String> = nul_separated(&ignored).filter(is_installed).map(|folder| folder.trim_end_matches('/').into()).collect();
    let bring = move || {
        for folder in folders {
            let (old, new) = (from.join(&folder), to.join(&folder));
            if nb_core::inside::real(&old).is_err() {
                continue;
            }
            let is_missing = new.parent().is_some_and(Path::is_dir) && !new.exists();
            if is_missing && !clone_folder(&old, &new) && nb_providers::seal::can_seal() {
                #[cfg(unix)]
                let _ = std::os::unix::fs::symlink(old, new);
                #[cfg(windows)]
                let _ = std::os::windows::fs::symlink_dir(old, new);
            }
        }
    };
    let _ = tokio::task::spawn_blocking(bring).await;
}

#[cfg(target_os = "macos")]
fn clone_folder(from: &Path, to: &Path) -> bool {
    use nb_core::inside::place_of_link;
    // With a link in its place the system would copy what that leads to.
    place_of_link(from).and_then(|old| old.clone_folder_to(&place_of_link(to)?)).is_ok()
}

#[cfg(not(target_os = "macos"))]
fn clone_folder(_: &Path, _: &Path) -> bool {
    false
}

/// What a helper can't write to, whatever it may run.
pub async fn seal(state: &Arc<AppState>, project: &Project, lane: &SubagentLane) -> Option<Seal> {
    if only_looks(state, lane) { Some(seal_reader(state, project, lane).await) } else { None }
}

/// The same for whoever reads the work of a helper that may write.
pub async fn seal_reader(state: &Arc<AppState>, project: &Project, lane: &SubagentLane) -> Seal {
    let own = lane.worktree_path.clone().or_else(|| asked_by(state, lane)?.worktree_path).map(PathBuf::from);
    let thread = crate::crew::folder_of_thread(state, lane).or_else(|| crate::crew::folder_of_thread(state, &asked_by(state, lane)?));
    let mut closed: Vec<PathBuf> = Vec::new();
    for folder in std::iter::once(PathBuf::from(&project.workspace_root)).chain(thread) {
        let git = git_out(&folder, &["rev-parse", "--path-format=absolute", "--git-common-dir"], GIT_FAST_TIMEOUT_SECS).await;
        closed.extend(git.ok().map(|git| PathBuf::from(git.trim())));
        closed.push(top_level(&folder).await);
    }
    closed.dedup();
    let open = match own {
        Some(own) => vec![top_level(&own).await],
        None => Vec::new(),
    };
    Seal { closed, open, only_looks: true }
}

/// Waits until nobody else adds something to the files in `folder`.
pub async fn alone_in(folder: &Path) -> OwnedMutexGuard<()> {
    static FOLDERS: LazyLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Default::default);
    let folder = top_level(folder).await;
    let lock = {
        let mut folders = FOLDERS.lock().expect("folder locks");
        folders.retain(|_, lock| Arc::strong_count(lock) > 1);
        folders.entry(folder).or_default().clone()
    };
    lock.lock_owned().await
}

/// Waits until the task of a helper has let go of its files, and keeps the next one from them. One that is stopped first
/// brings back what it had put aside to try something.
pub async fn files_of(lane_id: &str) -> OwnedMutexGuard<()> {
    static HELPERS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Default::default);
    let lock = {
        let mut helpers = HELPERS.lock().expect("helper locks");
        helpers.retain(|_, lock| Arc::strong_count(lock) > 1);
        helpers.entry(lane_id.into()).or_default().clone()
    };
    lock.lock_owned().await
}

/// What a helper changed. A copy it left untouched is removed once it is `done`.
pub async fn changes(state: &Arc<AppState>, project: &Project, lane: &SubagentLane, done: bool) -> Vec<String> {
    let of_thread = crate::crew::folder_of_thread(state, lane);
    let root = of_thread.as_deref().unwrap_or(Path::new(&project.workspace_root));
    let (Some(copy), Some(branch)) = (lane.worktree_path.as_deref(), lane.branch.as_deref()) else {
        return thread_worktrees::changed_files(root).await.unwrap_or_default();
    };
    // Compared with what it started from, which for a named agent is the thread's branch.
    let start = lane.start_commit.as_deref().unwrap_or("HEAD");
    match thread_worktrees::inspect_thread_worktree(root, Path::new(copy), branch, start).await {
        Ok(status) => {
            let untouched = status.exists && status.ahead == 0 && status.dirty_files == 0;
            if done && untouched {
                copy_setup::tidy_up(state, project, None, copy).await;
                if thread_worktrees::remove_merged_worktree(root, Path::new(copy), branch).await.is_ok() {
                    let _ = state.store.forget_lane_copy(&lane.id);
                }
            }
            status.changed_files
        }
        Err(e) => {
            tracing::warn!("could not read what {} changed: {e:#}", lane.id);
            Vec::new()
        }
    }
}

/// Deletes a helper's copy with everything in it.
pub async fn throw_away(state: &Arc<AppState>, project: &Project, lane: &SubagentLane) -> Result<()> {
    let (Some(copy), Some(branch)) = (lane.worktree_path.as_deref(), lane.branch.as_deref()) else { return Ok(()) };
    copy_setup::tidy_up(state, project, None, copy).await;
    thread_worktrees::discard_thread_worktree(Path::new(&project.workspace_root), Path::new(copy), branch).await?;
    state.store.forget_lane_copy(&lane.id)
}

/// The same for the helpers of a chat or a project that is deleted.
pub async fn throw_all_away(state: &Arc<AppState>, lanes: Vec<SubagentLane>) {
    for lane in lanes {
        let _files = files_of(&lane.id).await;
        if let Ok(Some(project)) = state.store.get_project(&lane.project_id)
            && let Err(e) = throw_away(state, &project, &lane).await
        {
            tracing::warn!("the copy of {} stays on the disk: {e:#}", lane.id);
        }
    }
}

/// Call this when a helper has ended, however it did. The copy of one that only looked has served its purpose.
pub async fn ended(state: &Arc<AppState>, project: &Project, lane_id: &str) {
    let Ok(Some(lane)) = state.store.get_lane(lane_id) else { return };
    let goes_on = |lane: &SubagentLane| matches!(lane.status.as_str(), "running" | "queued" | "awaiting_approval");
    if goes_on(&lane) || !only_looks(state, &lane) || lane.worktree_path.is_none() {
        return;
    }
    // Helpers it didn't wait for look at the same copy.
    for helper in state.store.list_child_lanes(lane_id).unwrap_or_default().iter().filter(|helper| goes_on(helper)) {
        let _ = cancel_subagent_lane_cascade(state, &helper.id);
    }
    if let Err(e) = throw_away(state, project, &lane).await {
        tracing::warn!("the copy of {lane_id} is still there: {e:#}");
    }
}

/// Throws away what copies are left of helpers that only looked when NB Code closed.
pub async fn sweep(state: &Arc<AppState>) {
    for lane in state.store.lanes_with_a_copy(None).unwrap_or_default() {
        if let Ok(Some(project)) = state.store.get_project(&lane.project_id) {
            ended(state, &project, &lane.id).await;
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn what_a_link_leads_to_is_not_copied() {
        let around = std::env::temp_dir().join(nb_core::new_id("nb-clone-links"));
        for folder in ["project/node_modules/a", "copy", "keys"] {
            std::fs::create_dir_all(around.join(folder)).unwrap();
        }
        std::fs::write(around.join("keys/id"), "KEY-7781").unwrap();
        std::os::unix::fs::symlink(around.join("keys"), around.join("project/target")).unwrap();
        crate::orchestrator::tests::sandboxed_agent_in(&around.join("project"));
        let copy = |folder: &str| clone_folder(&around.join("project").join(folder), &around.join("copy").join(folder));
        assert!(copy("node_modules") && around.join("copy/node_modules/a").is_dir());
        assert!(!copy("target") && !around.join("copy/target").exists());
        std::fs::remove_dir_all(around).unwrap();
    }
}
