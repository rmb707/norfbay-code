//! Threads without a project: a quick question that needs no folder of its own choice. Each one works in an empty
//! folder that NB Code keeps, and can become a project later, with the files that were made in it.

use crate::api::{fail, local_router_answers};
use crate::orchestrator::AppState;
use anyhow::{Context, Result, bail};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::Utc;
use nb_core::organize::{NO_PROJECT, Organize};
use nb_core::{Project, Thread};
use serde::Deserialize;
use serde_json::json;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/threads/{id}/into-project", post(into_project_api))
}

/// Makes the place for threads without a project when the first one is started.
pub async fn ensure(state: &AppState) -> Result<()> {
    if state.store.get_project(NO_PROJECT)?.is_some() {
        return Ok(());
    }
    let local_answers = local_router_answers(state).await;
    let latest = state.store.latest_thread_route().unwrap_or_default();
    let (default_provider, default_model) =
        crate::project_setup::starting_model(&state.providers.read().expect("providers lock"), None, local_answers, latest);
    let settings = nb_core::load_user_settings().harness;
    let folder = state.store.scratch_root();
    std::fs::create_dir_all(&folder).with_context(|| format!("could not create {}", folder.display()))?;
    let now = Utc::now();
    state.store.upsert_project(&Project {
        id: NO_PROJECT.into(),
        title: "No project".into(),
        workspace_root: folder.to_string_lossy().into_owned(),
        default_provider,
        default_model,
        default_effort: settings.default_effort.clone(),
        autonomy_policy: settings.default_autonomy_policy(),
        sandbox_mode: nb_providers::sandbox::sandbox_status().usual(settings.default_sandbox_mode),
        sandbox_ports: Vec::new(),
        master_enabled: false,
        pinned: false,
        group_name: None,
        profile_id: None,
        icon_path: None,
        obsidian_note: None,
        sweep_interval_secs: 900,
        imported_from_t3: false,
        active_epoch_id: None,
        created_at: now,
        updated_at: now,
    })?;
    Ok(())
}

/// The folder a thread without a project works in. It is made with its first message, or again when it was removed.
pub fn folder_of(state: &AppState, thread: &Thread) -> Result<String> {
    if let Some(folder) = &thread.worktree_path {
        std::fs::create_dir_all(folder).with_context(|| format!("could not create {folder}"))?;
        return Ok(folder.clone());
    }
    let folder = state.store.new_scratch_folder()?;
    state.store.set_thread_worktree(&thread.id, Some(&folder), None, None)?;
    Ok(folder)
}

/// A copy of a thread starts with a copy of its files.
pub fn copy_files(state: &AppState, from: &Thread, to: &Thread) -> Result<Thread> {
    let folder = folder_of(state, to)?;
    if let Some(source) = from.worktree_path.as_deref().filter(|path| FsPath::new(path).is_dir()) {
        copy(FsPath::new(source), FsPath::new(&folder))?;
    }
    state.store.get_thread(&to.id)?.context("the new thread disappeared")
}

/// Copies a file or a whole folder. A link stays a link: what it leads to is not part of the thread's files.
fn copy(from: &FsPath, to: &FsPath) -> Result<()> {
    let kind = from.symlink_metadata()?.file_type();
    if kind.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if kind.is_symlink() {
        #[cfg(unix)]
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
    } else {
        std::fs::copy(from, to).with_context(|| format!("could not copy {}", from.display()))?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct IntoProjectReq {
    project_id: String,
}

/// Moves the files of a thread without a project into the folder of its new project. What is there already stays.
/// Returns how many entries came along and the names of those that did not.
fn move_files(folder: &FsPath, project: &Project) -> Result<(usize, Vec<String>)> {
    let root = PathBuf::from(&project.workspace_root);
    let (mut moved, mut left) = (0, Vec::new());
    for entry in std::fs::read_dir(folder)? {
        let (name, source) = entry.map(|entry| (entry.file_name(), entry.path()))?;
        let target = root.join(&name);
        // A new project begins with a readme that holds its name and nothing else.
        let placeholder = std::fs::read_to_string(&target).is_ok_and(|text| text == format!("# {}\n", project.title));
        if target.symlink_metadata().is_ok() && !placeholder {
            left.push(name.to_string_lossy().into_owned());
            continue;
        }
        if std::fs::rename(&source, &target).is_err() {
            // The project is on another disk.
            copy(&source, &target)?;
            if source.symlink_metadata()?.is_dir() {
                std::fs::remove_dir_all(&source)?;
            } else {
                std::fs::remove_file(&source)?;
            }
        }
        moved += 1;
    }
    // It goes once nothing is left in it.
    let _ = std::fs::remove_dir(folder);
    Ok((moved, left))
}

fn into_project(state: &AppState, thread_id: &str, project_id: &str) -> Result<(usize, Vec<String>)> {
    let thread = state.store.get_thread(thread_id)?.context("This thread no longer exists.")?;
    if thread.project_id != NO_PROJECT {
        bail!("This thread already has a project.");
    }
    let project = state.store.get_project(project_id)?.context("This project no longer exists.")?;
    if !FsPath::new(&project.workspace_root).is_dir() {
        bail!("The folder of {} is not on this computer.", project.title);
    }
    crate::organize::organize(state, thread_id, &Organize::Move { project_id: project.id.clone() })?;
    match thread.worktree_path.as_deref().map(FsPath::new).filter(|folder| folder.is_dir()) {
        Some(folder) => move_files(folder, &project).with_context(|| {
            format!("The thread is in {}, but not all of its files could be moved. The others are in {}", project.title, folder.display())
        }),
        None => Ok((0, Vec::new())),
    }
}

async fn into_project_api(State(state): State<Arc<AppState>>, Path(thread_id): Path<String>, Json(req): Json<IntoProjectReq>) -> Response {
    let work = move || into_project(&state, &thread_id, &req.project_id);
    match tokio::task::spawn_blocking(work).await.map_err(anyhow::Error::from).and_then(|done| done) {
        Ok((moved, left)) => Json(json!({ "moved": moved, "left": left })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// Removes the folder of a deleted thread, unless there is something in it. Returns the one that stays.
pub fn remove_folder(thread: &Thread) -> Option<String> {
    let folder = thread.worktree_path.clone()?;
    if thread.project_id == NO_PROJECT && std::fs::remove_dir(&folder).is_ok() {
        return None;
    }
    Some(folder)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_copied_link_stays_a_link() {
        let dir = std::env::temp_dir().join(nb_core::new_id("nb-copy"));
        let (from, to, elsewhere) = (dir.join("from"), dir.join("to"), dir.join("elsewhere"));
        std::fs::create_dir_all(from.join("inner")).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("private.txt"), "not part of it").unwrap();
        std::fs::write(from.join("inner/a.txt"), "a").unwrap();
        std::os::unix::fs::symlink(&elsewhere, from.join("link")).unwrap();
        copy(&from, &to).unwrap();
        assert_eq!(std::fs::read_to_string(to.join("inner/a.txt")).unwrap(), "a");
        assert_eq!(std::fs::read_link(to.join("link")).unwrap(), elsewhere);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
