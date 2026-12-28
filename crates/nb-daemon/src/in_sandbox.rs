//! What an agent in the sandbox sets going outside of its own program: chats, helpers, automations and commands. They are
//! held to the same as the agent, or it could have them do what it can't.

use crate::nb_mcp::{ASKER_HEADER, HELPER_HEADER, SANDBOX_HEADER};
use crate::orchestrator::AppState;
use anyhow::Result;
use axum::Json;
use axum::extract::{FromRequestParts, RawPathParams, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use nb_core::{Project, SandboxMode, Store, Thread};
use nb_providers::sandbox::SandboxPolicy;
use serde_json::{Value, json};
use std::sync::Arc;

/// The sandbox of the agent that asks through NB Code's tools, and the projects it works in: a helper can have another one
/// than its chat. It is off for a person.
#[derive(Clone)]
pub struct Asker(pub SandboxMode, Vec<String>);

type Refused = (StatusCode, Json<Value>);

impl FromRequestParts<Arc<AppState>> for Asker {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        Ok(Self::of(state, &parts.headers))
    }
}

impl Asker {
    /// A person, or NB Code by itself.
    pub const FREE: Self = Self(SandboxMode::Off, Vec::new());

    /// The stricter one of what its agent was started in and what is set now.
    pub fn of(state: &AppState, headers: &HeaderMap) -> Self {
        let named = |header| headers.get(header).and_then(|id| id.to_str().ok());
        let started_in = named(SANDBOX_HEADER).map_or(SandboxMode::Off, SandboxMode::from_str_lossy);
        let Self(now, projects) = Self::who_works_for(state, named(ASKER_HEADER), named(HELPER_HEADER));
        Self(started_in.max(now), projects)
    }

    /// The agent of a chat, or a helper of it.
    pub fn who_works_for(state: &AppState, thread: Option<&str>, lane: Option<&str>) -> Self {
        let lane = lane.and_then(|id| state.store.get_lane(id).ok().flatten());
        let lane_strangers = lane
            .as_ref()
            .and_then(|lane| lane.worktree_path.as_deref())
            .is_some_and(|path| nb_core::outside::is_strangers(std::path::Path::new(path)));
        let thread = lane.as_ref().map_or(thread, |lane| lane.parent_thread_id.as_deref());
        let thread = thread.and_then(|id| state.store.get_thread(id).ok().flatten());
        let projects = [lane.map(|lane| lane.project_id), thread.as_ref().map(|thread| thread.project_id.clone())];
        let projects = Vec::from_iter(projects.into_iter().flatten());
        let project = projects.first().and_then(|id| state.store.get_project(id).ok().flatten());
        let mode = project.map_or(SandboxMode::Off, |project| project.effective_sandbox_mode(thread.as_ref()));
        let mode = if lane_strangers && nb_core::outside::has_sandbox() { mode.max(SandboxMode::WorkspaceWrite) } else { mode };
        Self(mode, projects)
    }

    /// Whoever has work done later on, in a sandbox that was noted for it.
    pub fn held_to(mode: Option<SandboxMode>) -> Self {
        Self(mode.unwrap_or(SandboxMode::Off), Vec::new())
    }

    /// What to note for that.
    pub fn sandbox(&self) -> Option<SandboxMode> {
        Some(self.0).filter(SandboxMode::is_active)
    }

    /// The other projects are no business of an agent in the sandbox, neither what was said there nor the work.
    pub fn stays_in(&self, project: &str) -> Result<(), Refused> {
        if !self.0.is_active() || self.1.iter().any(|own| own == project) {
            return Ok(());
        }
        let error = "You work in a sandbox, and this is in another project. Only the person can do it there.";
        Err((StatusCode::FORBIDDEN, Json(json!({ "error": error }))))
    }

    /// Whether it may give work to a chat, or open another one that is like it.
    pub fn may_direct(&self, state: &AppState, thread: &str) -> Result<(), Refused> {
        let project = state.store.get_thread(thread).ok().flatten().map(|thread| thread.project_id);
        project.map_or(Ok(()), |project| self.may_use(state, &project, Some(thread)))
    }

    /// Whether it may have something done in `project`, for the chat `thread` if there is one.
    pub fn may_use(&self, state: &AppState, project: &str, thread: Option<&str>) -> Result<(), Refused> {
        self.stays_in(project)?;
        let project = state.store.get_project(project).ok().flatten();
        let thread = thread.and_then(|id| state.store.get_thread(id).ok().flatten());
        if project.is_none_or(|project| project.effective_sandbox_mode(thread.as_ref()) >= self.0) {
            return Ok(());
        }
        let error = "You work in a sandbox, and this would run without it. Only the person can start it, or turn on the sandbox there.";
        Err((StatusCode::FORBIDDEN, Json(json!({ "error": error }))))
    }
}

/// A new chat, which gets the sandbox of the agent that opened it when its project has a weaker one.
pub fn pass_on(state: &AppState, by: &Asker, project: &Project, thread: Thread) -> Result<Thread> {
    if project.effective_sandbox_mode(Some(&thread)) >= by.0 {
        return Ok(thread);
    }
    Ok(state.store.set_thread_sandbox_mode(&thread.id, Some(by.0))?.unwrap_or(thread))
}

/// What a program is held to that NB Code itself starts on the files of a project. An agent in the sandbox may have changed
/// them, also when only its chat has one.
pub fn of_project(store: &Store, project: &Project) -> SandboxPolicy {
    let mode = store.strictest_sandbox(&project.id).unwrap_or(SandboxMode::WorkspaceWrite);
    SandboxPolicy::new(mode, project.workspace_root.clone().into()).with_ports(project.sandbox_ports.clone())
}

/// Refuses what an agent in the sandbox asks about a chat, a helper or an automation of another project.
pub async fn stays_in_its_project(State(state): State<Arc<AppState>>, named: RawPathParams, request: Request, next: Next) -> Response {
    let asker = Asker::of(&state, request.headers());
    if request.uri().path().starts_with("/api/browser/sessions/") {
        let chat = request.headers().get(ASKER_HEADER);
        let controlled = request.extensions().get::<crate::access::AgentBrowser>().is_some();
        if chat.is_some() || controlled || asker.0.is_active() {
            let id = named.iter().find_map(|(key, value)| (key == "id").then_some(value)).unwrap_or_default();
            let agent = crate::nb_mcp::page_owner(request.headers()).unwrap_or_default();
            let closing = request.method() == axum::http::Method::DELETE;
            let refusal = if controlled { Some(nb_providers::not_open(id)) } else { state.browser.agent_refusal(id, &agent, closing) };
            if let Some(refusal) = refusal {
                return crate::api::fail(StatusCode::FORBIDDEN, refusal).into_response();
            }
        }
    }
    if asker.0.is_active() {
        let store = &state.store;
        let project_of = |id: &str| {
            let thread = store.get_thread(id).ok().flatten().map(|thread| thread.project_id);
            let lane = || store.get_lane(id).ok().flatten().map(|lane| lane.project_id);
            let automation = || store.get_automation(id).ok().flatten().map(|automation| automation.project_id);
            let project = || store.get_project(id).ok().flatten().map(|project| project.id);
            thread.or_else(lane).or_else(automation).or_else(project)
        };
        if let Err(refused) = named.iter().filter_map(|(_, id)| project_of(id)).try_for_each(|project| asker.stays_in(&project)) {
            return refused.into_response();
        }
    }
    next.run(request).await
}

/// Git starts no hook of the project for an agent in the sandbox: that can be a file it has just changed.
pub async fn without_hooks(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    match Asker::of(&state, request.headers()) {
        Asker(SandboxMode::Off, _) => next.run(request).await,
        _ => nb_core::git::without_hooks(next.run(request)).await,
    }
}

/// Git may start the programs that the person allowed, unless an agent in the sandbox asks for this.
pub async fn done_by_the_person(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    match Asker::of(&state, request.headers()) {
        Asker(SandboxMode::Off, _) => nb_core::git::for_the_user(next.run(request)).await,
        _ => next.run(request).await,
    }
}
