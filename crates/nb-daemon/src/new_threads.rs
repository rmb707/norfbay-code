//! Opens threads. Each way to get a new one goes through here, so all of them work where the person chose.

use crate::access::ByAgent;
use crate::environments::{self, Environment};
use crate::in_sandbox::Asker;
use crate::orchestrator::AppState;
use crate::thread_worktrees::{CreatedThreadWorktree, create_thread_worktree};
use anyhow::{Context, Result};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use nb_core::store::WorksIn;
use nb_core::{Project, Thread, ThreadKind};
use std::path::Path;
use std::sync::Arc;

/// Who asks for a thread.
pub struct Opener {
    pub is_agent: bool,
    /// The chat of the agent.
    pub chat: Option<String>,
    pub asker: Asker,
}

impl Opener {
    pub const PERSON: Self = Self { is_agent: false, chat: None, asker: Asker::FREE };
}

impl FromRequestParts<Arc<AppState>> for Opener {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        let ByAgent(is_agent) = ByAgent::from_request_parts(parts, state).await?;
        let chat = parts.headers.get(crate::nb_mcp::ASKER_HEADER).and_then(|id| id.to_str().ok()).map(String::from);
        Ok(Self { is_agent, chat, asker: Asker::of(state, &parts.headers) })
    }
}

#[derive(Default)]
pub struct NewThread {
    pub kind: ThreadKind,
    pub title: String,
    pub leader: Option<String>,
    pub task_id: Option<String>,
    pub calling_lane: Option<String>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub host: Option<String>,
    /// Without one it works where the person chose for the project.
    pub place: Option<Environment>,
    /// What its own copy of the project starts from.
    pub start: Option<String>,
    /// That copy, when it is made already.
    pub copy: Option<CreatedThreadWorktree>,
    /// Somebody other than the owner asked for it.
    pub asked_from_outside: bool,
}

pub async fn open(state: &Arc<AppState>, project: &Project, opener: &Opener, new: NewThread) -> Result<Thread> {
    anyhow::ensure!(new.task_id.is_none() || new.leader.is_some(), "Mission work needs a leader.");
    let slot = if opener.is_agent || new.leader.is_some() {
        state
            .store
            .mission_slot(
                &project.id,
                new.calling_lane.as_deref().or(opener.chat.as_deref()).or(new.leader.as_deref()),
                new.task_id.as_deref().unwrap_or(&new.title),
            )
            .await?
    } else {
        None
    };
    anyhow::ensure!(new.task_id.is_none() || slot.is_some(), "No active mission for this task.");
    let mut place = match new.place {
        Some(place) => place,
        None => environments::default_of(state, &project.id)?.unwrap_or_default(),
    };
    environments::may_open(state, &project.id, opener, &place)?;
    crate::computers::settle(state, &mut place, opener.is_agent, new.provider_id.as_deref()).await?;
    // The copy comes first, so a failure leaves no thread behind that would work in the project folder.
    let copy = match new.copy {
        None if place != Environment::Local => {
            let root = Path::new(&project.workspace_root);
            let made = create_thread_worktree(root, &nb_core::new_id("thr"), &new.title, new.start.as_deref()).await;
            Some(made.context("Could not make a worktree for the new thread")?)
        }
        copy => copy,
    };
    let store = &state.store;
    let works_in = WorksIn {
        worktree_path: copy.as_ref().map(|copy| copy.worktree_path.clone()),
        branch: copy.as_ref().map(|copy| copy.branch.clone()),
        worktree_base_branch: copy.as_ref().map(|copy| copy.base_branch.clone()),
        runs_on: place.runs_on().into(),
        execution_env: place.details(),
        asked_from_outside: new.asked_from_outside,
        at_least: opener.asker.sandbox(),
    };
    let create = || {
        if let Some(copy) = &copy {
            note_whose(state, &project.id, copy)?;
            if new.asked_from_outside {
                store.mark_outside_copy(&project.id, &copy.worktree_path)?;
            }
        }
        store.create_thread_in(&project.id, new.kind, new.title, new.provider_id, new.model, new.effort, new.host, works_in)
    };
    let created = create();
    if let (Ok(thread), Some(slot)) = (&created, slot) {
        slot.bind(&thread.id)?;
        state.board_changed(&project.id);
    }
    match (&created, copy) {
        // Somebody else gets an answer without the owner's yes to a setup.
        (Ok(_), _) if new.asked_from_outside => {}
        (Ok(thread), Some(_)) => crate::copy_setup::prepare(state, thread).await,
        (Err(_), Some(copy)) => {
            let (root, made) = (Path::new(&project.workspace_root), Path::new(&copy.worktree_path));
            if let Err(left) = crate::thread_worktrees::discard_thread_worktree(root, made, &copy.branch).await {
                tracing::warn!("{} is left over: {left:#}", copy.worktree_path);
            }
        }
        _ => {}
    }
    created.context("The new thread could not be saved")
}

/// A copy that starts from the branch of a stranger's pull request has the stranger's files, also after that copy or chat is gone.
pub fn note_whose(state: &AppState, project_id: &str, made: &CreatedThreadWorktree) -> Result<()> {
    let base = made
        .base_branch
        .strip_prefix("refs/heads/")
        .or_else(|| made.base_branch.strip_prefix("refs/nb/discarded/"))
        .unwrap_or(&made.base_branch);
    let chats = state.store.list_threads(project_id, true).context("NB Code can't tell whose files are in it")?;
    let mut from: Vec<String> =
        chats.into_iter().filter(|chat| chat.branch.as_deref() == Some(base)).filter_map(|chat| chat.worktree_path).collect();
    from.extend(state.store.outside_copies_of_branch(project_id, base).context("NB Code can't tell whose files are in it")?);
    from.sort();
    from.dedup();
    let noted = from.into_iter().try_for_each(|from| state.store.mark_copy_of(project_id, &from, &made.worktree_path));
    noted.context("NB Code could not note whose files are in it")
}
