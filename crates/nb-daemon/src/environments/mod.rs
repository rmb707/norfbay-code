//! Where a chat's agent works: in the project folder, in a copy of its own, in a container, on one of the person's own
//! computers, or on a rented one. A chat can work anywhere but in the project folder only with a copy of its own.

pub mod container;
pub mod devcontainer;
pub mod history;
mod left_here;
mod shared_folders;
pub mod ssh;
#[cfg(all(test, unix))]
pub(crate) mod testing {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::LazyLock;

    /// Has what stands in for `ssh` and `docker`, and the computers and containers they reach.
    pub fn folder() -> PathBuf {
        static FOLDER: LazyLock<PathBuf> = LazyLock::new(|| {
            let folder = nb_core::nb_home_dir().join(format!("elsewhere-{}", std::process::id()));
            std::fs::create_dir_all(folder.join("bin")).unwrap();
            let claude = include_str!("../away/testing/claude.py");
            let programs = [("ssh", include_str!("testing/ssh.py")), ("docker", include_str!("testing/docker.py"))];
            for (name, script) in [("claude", claude), ("bin/claude", claude)].into_iter().chain(programs) {
                std::fs::write(folder.join(name), script).unwrap();
                std::fs::set_permissions(folder.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            folder
        });
        FOLDER.clone()
    }
}

use crate::access::ByAgent;
use crate::api::fail;
use crate::away;
use crate::new_threads::Opener;
use crate::orchestrator::{AppState, ThreadHold};
use crate::processes::Shown;
use crate::turn_failure::TurnFailure;
use anyhow::{Context, Result, bail};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use devcontainer::{Devcontainer, Unagreed};
use futures::future::maybe_done;
use history::{Exchange, Repository};
use left_here::{Ended, LeftHere, Refused};
use nb_core::{Project, ProviderInstanceConfig, Thread};
use nb_providers::away::{Away, AwayKind, Lost};
use portable_pty::CommandBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::OwnedMutexGuard;

pub const IN_CONTAINER: &str = "container";
pub const ON_SSH: &str = "ssh";
/// Why chats can only work in this computer's own folders, if that is so. On Windows a link in a chat's copy could still lead
/// NB Code out of it (see `nb_core::inside`), and `ssh` can't share a connection.
const NOT_HERE: Option<&str> = if cfg!(windows) {
    Some("Containers and SSH don't work in NB Code on Windows yet. New threads work in this computer's folders.")
} else {
    None
};
const HELPERS_WORK: &str =
    "Helpers of this chat are at work on this computer. Wait until they are done, or stop them, before the chat moves into a container.";
/// Written down with the place of a chat that moves into a container, until nothing runs for it on this computer any more. When
/// NB Code ends before that, somebody has to look again before the container starts.
const UNFINISHED: &str = "unfinished";
const FINISH_IT: &str = "This chat's move into its container was cut off. Send it a message first, which finishes that.";
const BETWEEN_LOOKS: Duration = Duration::from_secs(5 * 60);
/// How long closing NB Code waits for commits in containers. They are fetched next time otherwise.
const LAST_COMMITS: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Environment {
    #[default]
    Local,
    Worktree,
    Container {
        /// Instead of what the project's `devcontainer.json` says.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image: Option<String>,
        /// Without a network.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        offline: bool,
    },
    Ssh(ssh::Way),
    Boat,
}

impl Environment {
    pub fn of(thread: &Thread) -> Self {
        let chosen = thread.execution_env.as_deref().and_then(|text| serde_json::from_str::<Self>(text).ok());
        // An older version only changes `runs_on`.
        match chosen.filter(|chosen| chosen.runs_on() == thread.runs_on) {
            Some(chosen) => chosen,
            None if away::is_on_boat(thread) => Self::Boat,
            // It never goes on outside of its container because of that.
            None if thread.runs_on == IN_CONTAINER => Self::Container { image: None, offline: false },
            // Nor on this computer when it works in a way that only a newer version knows. This one goes nowhere.
            None if !thread.runs_on.is_empty() => Self::Ssh(ssh::Way::default()),
            None if thread.worktree_path.is_some() => Self::Worktree,
            None => Self::Local,
        }
    }

    /// What `Thread::runs_on` says for it.
    pub fn runs_on(&self) -> &'static str {
        match self {
            Self::Local | Self::Worktree => "",
            Self::Container { .. } => IN_CONTAINER,
            Self::Ssh(_) => ON_SSH,
            Self::Boat => away::ON_BOAT,
        }
    }

    pub fn is_elsewhere(&self) -> bool {
        !self.runs_on().is_empty()
    }

    pub fn check(&self) -> Result<()> {
        if let Some(why) = NOT_HERE.filter(|_| self.is_elsewhere()) {
            bail!("{why}");
        }
        match self {
            Self::Ssh(way) => way.check(),
            Self::Boat if !away::machines::is_set_up() => bail!("Boat is not set up on this computer."),
            Self::Container { image: Some(image), .. } => is_image(image),
            _ => Ok(()),
        }
    }

    pub fn is_container(&self) -> bool {
        matches!(self, Self::Container { .. })
    }

    /// Has a thread work here from now on.
    pub fn save(&self, state: &AppState, thread: &str) -> Result<Thread> {
        state.store.set_thread_execution_env(thread, self.runs_on(), self.details().as_deref())?.context("this chat is gone")
    }

    /// The same for a container that must not start yet.
    fn save_unfinished(&self, state: &AppState, thread: &str) -> Result<Thread> {
        let mut details = json!(self);
        details[UNFINISHED] = json!(true);
        state.store.set_thread_execution_env(thread, self.runs_on(), Some(&details.to_string()))?.context("this chat is gone")
    }

    /// What `Thread::execution_env` says for it.
    pub fn details(&self) -> Option<String> {
        self.is_elsewhere().then(|| json!(self).to_string())
    }
}

/// Whether a chat is said to work in a container, and nobody knows yet whether what ran for it here has ended.
fn is_unfinished(thread: &Thread) -> bool {
    let said = thread.execution_env.as_deref().and_then(|text| serde_json::from_str::<Value>(text).ok());
    Environment::of(thread).is_container() && said.is_some_and(|said| said[UNFINISHED] == true)
}

/// Refuses what works in the container of a chat that hasn't got there yet.
pub fn has_moved(thread: &Thread) -> Result<()> {
    if is_unfinished(thread) {
        bail!("{FINISH_IT}");
    }
    Ok(())
}

/// Docker would take some names for its options.
fn is_image(name: &str) -> Result<()> {
    if name.is_empty() || name.starts_with('-') || name.contains(|c: char| c.is_whitespace() || c.is_control()) {
        bail!("`{name}` is no name of an image.");
    }
    Ok(())
}

/// Where new threads of a project work, if the person chose that.
pub fn default_of(state: &AppState, project: &str) -> Result<Option<Environment>> {
    let chosen = state.store.get_project_default_execution_env(project)?;
    let read = chosen.map(|text| serde_json::from_str(&text)).transpose();
    read.context("Where new chats of this project work can't be read. Choose it again in Settings → Behavior.")
}

/// Refuses to let an agent open a chat where it gets more of the person's computers than the person chose for the project,
/// or than it has itself.
pub fn may_open(state: &AppState, project: &str, opener: &Opener, place: &Environment) -> Result<()> {
    if !opener.is_agent {
        return Ok(());
    }
    let is_here = |place: &Environment| matches!(place, Environment::Local | Environment::Worktree);
    let is_within = |limit: &Environment| match (limit, place) {
        (Environment::Container { image, offline }, Environment::Container { image: other, offline: alone }) => {
            image == other && (*alone || !offline)
        }
        (_, Environment::Container { .. }) => true,
        // Agents could always do that once the person has set Boat up.
        (limit, Environment::Boat) => !limit.is_container(),
        (limit, Environment::Ssh(way)) if crate::computers::is_for_agents(way) => !limit.is_container(),
        (limit, place) => limit == place || (is_here(limit) && is_here(place)),
    };
    let own = opener.chat.as_deref().map(|id| state.store.get_thread(id)).transpose()?.flatten();
    let own = own.map(|thread| Environment::of(&thread)).filter(Environment::is_container);
    let limits = [Some(default_of(state, project)?.unwrap_or_default()), own];
    if !limits.iter().flatten().all(is_within) {
        bail!("Only a person can have a chat work there. Leave out where it works, and it works where the person chose for this project.");
    }
    Ok(())
}

/// Refuses a helper where it would get more of the person's computers than the chat it works for, or than the person chose
/// for the project. Helpers work on this computer.
pub fn may_have_helper(state: &AppState, project: &str, chat: Option<&Thread>, by_agent: bool) -> Result<()> {
    let own = chat.map(Environment::of);
    let is_of_project = chat.is_some_and(|chat| chat.project_id == project);
    let chosen = if by_agent && !is_of_project { default_of(state, project)? } else { None };
    if [own, chosen].iter().flatten().any(Environment::is_container) {
        bail!("Helpers work on this computer, so there are none for a chat in a container. It has to do this work itself.");
    }
    Ok(())
}

/// How it goes with the place of a thread.
#[derive(Debug, Clone, Default, Serialize)]
struct Now {
    /// `off`, `starting`, `running`, `asks` or `error`.
    status: &'static str,
    detail: String,
    asks: Option<Unagreed>,
}

static NOW: LazyLock<Mutex<HashMap<String, Now>>> = LazyLock::new(Mutex::default);

fn note(state: &AppState, thread: &Thread, status: &'static str, detail: impl Into<String>, asks: Option<Unagreed>) {
    let now = Now { status, detail: detail.into(), asks };
    NOW.lock().unwrap_or_else(|e| e.into_inner()).insert(thread.id.clone(), now);
    state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "environment" }));
}

/// Why nothing works in the place of a thread, in words that already say what to do about it.
#[derive(Debug)]
pub struct Trouble(String);

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Trouble {}

/// A reply whose agent works somewhere else than on this computer.
pub enum Work {
    Remote(away::Work),
    Container(InContainer),
}

pub struct InContainer {
    away: Away,
    /// Until the end of the reply.
    keeper: Option<Keeper>,
}

/// Has what a container did brought here, before anything else happens to the files.
struct Keeper {
    state: Arc<AppState>,
    thread: Thread,
    _on_its_way: OwnedMutexGuard<()>,
}

impl Keeper {
    async fn finish(self) {
        match fetch_commits(&self.state, &self.thread).await {
            Ok(fetched) => fetched.tell(&self.state, &self.thread),
            Err(e) => tracing::warn!("the commits of {} are still in its container: {e:#}", self.thread.id),
        }
    }
}

#[cfg(all(test, unix))]
impl InContainer {
    pub fn for_test(away: Away) -> Self {
        Self { away, keeper: None }
    }
}

/// The reply was stopped, and its agent goes on in there until somebody ends it.
impl Drop for InContainer {
    fn drop(&mut self) {
        let Some(keeper) = self.keeper.take() else { return };
        let away = self.away.clone();
        tokio::spawn(async move {
            away.end_run().await;
            keeper.finish().await;
        });
    }
}

impl Work {
    pub fn away(&self) -> &Away {
        match self {
            Self::Remote(work) => &work.away,
            Self::Container(work) => &work.away,
        }
    }

    /// Why a reply failed, when that has to do with the place.
    pub async fn explain(&self, error: anyhow::Error, by: &ProviderInstanceConfig) -> anyhow::Error {
        let away = self.away();
        if error.is::<Lost>() {
            return error;
        }
        if !away.answers().await {
            return Lost(away.label.clone()).into();
        }
        match by.driver.cli() {
            Some(cli) if TurnFailure::from_error(&by.display_name, None, &error.to_string()).cause == "sign_in" => {
                let what_to_do = match away.kind {
                    AwayKind::Rented => "Pick another model for this chat.".to_string(),
                    _ => format!("Run `{}` in this chat's terminal, then try again.", cli.sign_in),
                };
                Trouble(format!("{} is not signed in on {}. {what_to_do}", cli.name, away.label)).into()
            }
            _ => error,
        }
    }

    /// Waits until everything the agent did is here.
    pub async fn end(self) {
        match self {
            Self::Remote(work) => work.end().await,
            // On its own, so that it is finished when somebody stops the reply just now.
            Self::Container(mut work) => {
                if let Some(keeper) = work.keeper.take() {
                    let _ = tokio::spawn(keeper.finish()).await;
                }
            }
        }
    }
}

/// How it went with the commits of a container.
#[derive(Default)]
struct Fetched {
    /// Why they didn't come.
    failed: Option<String>,
    /// What only the container has.
    left: Option<String>,
}

impl Fetched {
    fn tell(&self, state: &AppState, thread: &Thread) {
        if let Some(why) = &self.failed {
            away::say(
                state,
                &thread.id,
                &format!("The files of this chat are all here, but commits made in its container are not: {why}"),
                true,
            );
        }
    }
}

/// Brings the commits of a chat's container here. Its files are here anyway, so when only that fails the chat goes on.
async fn fetch_commits(state: &Arc<AppState>, thread: &Thread) -> Result<Fetched> {
    let Some(copy) = thread.worktree_path.as_deref() else { return Ok(Fetched::default()) };
    if let Some(left) = history::left_at_rest(&thread.id) {
        return Ok(Fetched { failed: None, left });
    }
    let (program, name) = (container::program(), container::name_of(&thread.id));
    if let Some(why) = container::look_for_docker(&program).await.error {
        bail!("The last commits of this chat are still in its container. {why}");
    }
    let Some(runs) = container::is_running(&program, &name).await? else {
        history::forget(&thread.id);
        return Ok(Fetched::default());
    };
    let taken = async {
        if !runs {
            set_open(state, thread, true);
            container::start(&program, &name).await?;
        }
        let top = away::top_of(copy)?;
        #[cfg(target_os = "linux")]
        container::hand_over(&program, &name, top).await;
        let repository = Repository::of(top).await?;
        Exchange { program: &program, container: &name, chat: &thread.id, repository: &repository }.take().await
    };
    let taken = taken.await;
    if !runs {
        container::stop(&program, &name).await?;
        set_open(state, thread, false);
    }
    Ok(match taken {
        Ok(taken) => {
            taken.told.iter().for_each(|line| away::say(state, &thread.id, line, true));
            Fetched { failed: None, left: taken.left }
        }
        Err(e) => {
            let why = format!("{e:#}");
            Fetched {
                left: Some(format!("Commits made in this chat's container are not here: {}.", why.trim_end_matches('.'))),
                failed: Some(why),
            }
        }
    })
}

/// What only the container of a thread has, which would be gone with it. Ask before the container goes for good. When
/// that is nothing, the container has stopped, so it doesn't get more meanwhile.
pub async fn only_there(state: &Arc<AppState>, thread: &Thread) -> Option<String> {
    if !Environment::of(thread).is_container() {
        return None;
    }
    let looked = async {
        let _on_its_way = away::arrived(state, &thread.id).await?;
        let fetched = fetch_commits(state, thread).await?;
        // One that is at rest needs no Docker to say so.
        let is_done = fetched.left.is_some() || history::left_at_rest(&thread.id).is_some();
        if is_done { Ok(fetched) } else { put_to_rest(state, thread).await }
    };
    looked.await.map_or_else(|e| Some(format!("{e:#}")), |fetched| fetched.left)
}

/// Refuses to let go of what only a container has, unless the person already said yes to that. The page asks for the yes
/// when it gets this status.
pub async fn may_go(state: &Arc<AppState>, thread: &Thread, anyway: bool) -> Result<(), (StatusCode, String)> {
    match only_there(state, thread).await.filter(|_| !anyway) {
        Some(left) => Err((StatusCode::PRECONDITION_REQUIRED, format!("{left} This would be gone with the container."))),
        None => Ok(()),
    }
}

/// Stops a chat's container, with everything of it here.
async fn rest(state: &Arc<AppState>, thread: &Thread) -> Result<()> {
    let _on_its_way = away::arrived(state, &thread.id).await?;
    put_to_rest(state, thread).await.map(|fetched| fetched.tell(state, thread))
}

async fn put_to_rest(state: &Arc<AppState>, thread: &Thread) -> Result<Fetched> {
    let (program, name) = (container::program(), container::name_of(&thread.id));
    // First, so that nothing can commit any more after its commits were fetched. That starts it again for a moment, with
    // nothing at work in it.
    if container::is_running(&program, &name).await? == Some(true) {
        container::stop(&program, &name).await?;
    }
    let fetched = fetch_commits(state, thread).await?;
    container::remove_half_made(&program, &thread.id).await?;
    set_open(state, thread, false);
    if fetched.failed.is_none() {
        history::set_at_rest(&thread.id, true)?;
    }
    Ok(fetched)
}

/// `away::settle` for a chat in a container. An error says that Docker has to run first.
pub async fn settle(state: &Arc<AppState>, thread: &Thread) -> Result<()> {
    fetch_commits(state, thread).await.map(|fetched| fetched.tell(state, thread))
}

/// Gets the place of a thread ready for a reply. `None` when its agent works on this computer.
pub async fn begin(
    state: &Arc<AppState>,
    thread: &Thread,
    project: &Project,
    by: &ProviderInstanceConfig,
    message: &str,
) -> Result<Option<Work>> {
    let place = Environment::of(thread);
    if !place.is_elsewhere() {
        // It may have worked on another computer before.
        away::bring_back(state, thread).await;
        return Ok(None);
    }
    if by.driver == nb_core::ProviderDriverKind::AcpAgent {
        bail!("{} only works on this computer. Pick another model, or move this chat back here.", by.display_name);
    }
    if let Some(why) = NOT_HERE {
        bail!("{why}");
    }
    note(state, thread, "starting", "", None);
    let ready = async {
        if let Environment::Container { image, offline } = &place {
            let now = state.store.get_thread(&thread.id)?.context("this chat is gone")?;
            if is_unfinished(&now) {
                finish(state, &now, &[]).await.map_err(|refused| {
                    let anyway = " To move it anyway, click “Container” above the chat and choose it again.";
                    anyhow::anyhow!("{}{}", refused.why, if refused.shown.is_empty() { "" } else { anyway })
                })?;
            }
            let choice = container::Choice { image: image.clone(), offline: *offline };
            return in_container(state, thread, project, by, message, &choice).await.map(Work::Container);
        }
        away::begin(state, thread, project, by, message).await.map(Work::Remote)
    };
    match ready.await {
        Ok(work) => {
            let ports = match &work {
                Work::Container(work) => ports(&work.away.name).await,
                Work::Remote(_) => String::new(),
            };
            note(state, thread, "running", ports, None);
            Ok(Some(work))
        }
        Err(e) => {
            let asks = e.downcast_ref::<Unagreed>().cloned();
            note(state, thread, if asks.is_some() { "asks" } else { "error" }, format!("{e:#}"), asks);
            Err(Trouble(format!("{e:#}")).into())
        }
    }
}

/// Where a person finds what listens in a container.
async fn ports(name: &str) -> String {
    let all = container::ports(&container::program(), name).await;
    all.iter().map(|(inner, outer)| format!("Port {inner} is at localhost:{outer}")).collect::<Vec<_>>().join(", ")
}

/// What runs in there can change the files of the chat until its container has stopped, so nothing the owner allowed for
/// them on this computer holds before that.
fn set_open(state: &AppState, thread: &Thread, is_open: bool) {
    let Some(root) = thread.worktree_path.as_deref() else { return };
    // Nothing in there changed them since it was closed, and what the owner is asked just now has to stay the same.
    if !is_open && !nb_core::outside::is_open(Path::new(root)) {
        return;
    }
    for folder in [Some(Path::new(root)), away::top_of(root).ok()].into_iter().flatten() {
        nb_core::outside::set_open(folder, is_open);
        state.lsp.end_in(folder);
        if let Err(e) = state.store.outside_copy_has_changed(&folder.to_string_lossy()) {
            tracing::warn!("{} may count as allowed: {e:#}", folder.display());
        }
    }
}

async fn in_container(
    state: &Arc<AppState>,
    thread: &Thread,
    project: &Project,
    by: &ProviderInstanceConfig,
    message: &str,
    choice: &container::Choice,
) -> Result<InContainer> {
    let program = container::program();
    let on_its_way = away::arrived(state, &thread.id).await?;
    let fetched = fetch_commits(state, thread).await?;
    fetched.tell(state, thread);
    let say = |what: &str| state.set_thread_activity(&thread.id, "working", what.to_string());
    let open = |is_open: bool| {
        if is_open {
            // From here on it can have commits that aren't here, also when something goes wrong.
            history::set_at_rest(&thread.id, false)?;
            away::from_outside(state, thread, project)?;
        }
        set_open(state, thread, is_open);
        Ok(())
    };
    // It worked on until it is stopped now, to make room for another one.
    let only_there = async || put_to_rest(state, thread).await.map(|fetched| fetched.left);
    let ready = container::ready(&program, &whose(state), &state.store, thread, project, choice, only_there, open, say).await;
    if ready.is_err() {
        let still_runs = async {
            container::remove_half_made(&program, &thread.id).await?;
            container::is_running(&program, &container::name_of(&thread.id)).await
        };
        // Without Docker nobody knows, and the person hears about that and not about this.
        if matches!(still_runs.await, Ok(None | Some(false))) {
            set_open(state, thread, false);
        }
    }
    let away = ready?;
    let copy = away::top_of(thread.worktree_path.as_deref().unwrap_or_default())?.to_path_buf();
    if fetched.failed.is_none() {
        let repository = Repository::of(&copy).await?;
        let exchange = Exchange { program: &program, container: &away.name, chat: &thread.id, repository: &repository };
        // Such as a lock of a Git that was stopped. The agent can clear that up, and nobody else can.
        if let Err(e) = exchange.give().await {
            away::say(state, &thread.id, &format!("The container doesn't have the latest commits of this chat: {e:#}"), true);
        }
    }
    if let Some(cli) = by.driver.cli() {
        away.check_cli(cli.command).await?;
    }
    container::bring(&program, &away.name, away::attachments(message)).await?;
    let keeper = Keeper { state: state.clone(), thread: thread.clone(), _on_its_way: on_its_way };
    Ok(InContainer { away, keeper: Some(keeper) })
}

/// Stops what runs for a thread, and fetches what it did. Its next message starts it again.
pub async fn stop(state: &Arc<AppState>, thread: &Thread) -> Result<()> {
    match Environment::of(thread) {
        Environment::Local | Environment::Worktree | Environment::Boat => return Ok(()),
        Environment::Container { .. } => rest(state, thread).await?,
        Environment::Ssh(way) => {
            away::settle(state, thread).await?;
            way.disconnect(&thread.id).await;
        }
    }
    note(state, thread, "off", "", None);
    Ok(())
}

/// Ends what agents left at work in the container of a chat that the person stopped. What the person started there goes on.
/// On another computer everything an agent waits for ends with its reply.
pub async fn end_what_agents_left(state: &AppState, thread: &Thread) {
    if !Environment::of(thread).is_container() {
        return;
    }
    let mut turn = Box::pin(maybe_done(away::lock_of(state, &thread.id).lock_owned()));
    // In line before the next reply, which would be ended as well otherwise.
    let _ = futures::poll!(&mut turn);
    let thread = thread.clone();
    tokio::spawn(async move {
        turn.as_mut().await;
        let _turn = turn.as_mut().take_output();
        // Nothing is at work in one that doesn't run.
        if let Ok(Some(away)) = container::of_running(&thread).await {
            away.end_agents().await;
        }
    });
}

/// Which NB Code containers belong to. Several can share one Docker.
#[cfg_attr(not(test), allow(unused_variables))]
fn whose(state: &Arc<AppState>) -> String {
    let home = nb_core::nb_home_dir();
    #[cfg(test)]
    let home = home.join(format!("{:p}", Arc::as_ptr(state)));
    container::short_digest(&home.to_string_lossy())
}

/// Stops all containers of this NB Code when it is closed. Nobody could end what runs in them otherwise.
pub async fn stop_all(state: &Arc<AppState>) {
    let program = container::program();
    let all = container::all(&program, &whose(state), true).await;
    let threads = all.iter().filter_map(|(_, thread)| state.store.get_thread(thread).ok().flatten());
    let resting = futures::future::join_all(threads.map(async |thread| rest(state, &thread).await));
    let _ = tokio::time::timeout(LAST_COMMITS, resting).await;
    // Those as well whose commits have to wait for the next start.
    futures::future::join_all(all.iter().map(|(name, _)| container::stop(&program, name))).await;
}

/// Stops the containers that still run from last time, when NB Code couldn't do that. After that it takes those away that no
/// chat needs any more.
pub fn watch(state: Arc<AppState>) {
    let unsure = history::not_at_rest().into_iter().filter_map(|chat| state.store.get_thread(&chat).ok().flatten());
    let unsure: Vec<Thread> = unsure.filter(|thread| Environment::of(thread).is_container()).collect();
    // Until Docker says that they don't run.
    unsure.iter().for_each(|thread| set_open(&state, thread, true));
    tokio::spawn(async move {
        let running = container::all(&container::program(), &whose(&state), true).await;
        for (container, thread) in &running {
            // Its next message waits meanwhile, and can have come just now.
            let Some(_hold) = ThreadHold::take(&state, thread) else { continue };
            let done = match state.store.get_thread(thread) {
                Ok(Some(thread)) => rest(&state, &thread).await,
                _ => container::stop(&container::program(), container).await,
            };
            if let Err(e) = done {
                tracing::warn!("{container} still runs from last time: {e:#}");
            }
        }
        for thread in unsure.iter().filter(|thread| running.iter().all(|(_, chat)| *chat != thread.id)) {
            let Some(_hold) = ThreadHold::take(&state, &thread.id) else { continue };
            if matches!(container::is_running(&container::program(), &container::name_of(&thread.id)).await, Ok(None | Some(false))) {
                set_open(&state, thread, false);
            }
        }
        container::remove_old_images(&container::program(), &whose(&state), |thread| is_needed(&state, thread)).await;
        loop {
            take_away_what_nobody_needs(&state).await;
            let _ = tokio::time::timeout(BETWEEN_LOOKS, state.away.put_away.notified()).await;
        }
    });
}

fn is_needed(state: &AppState, thread: &str) -> bool {
    match state.store.get_thread(thread) {
        Ok(Some(thread)) => thread.status == "active" && Environment::of(&thread).is_container(),
        Ok(None) => false,
        Err(_) => true,
    }
}

async fn take_away_what_nobody_needs(state: &Arc<AppState>) {
    let (program, whose) = (container::program(), whose(state));
    for (_, thread) in container::all(&program, &whose, false).await {
        if is_needed(state, &thread) {
            continue;
        }
        // Its next message waits meanwhile, and can have come just now.
        let Some(_hold) = ThreadHold::take(state, &thread) else { continue };
        if is_needed(state, &thread) {
            continue;
        }
        if let Err(e) = put_away(state, &program, &whose, &thread).await {
            tracing::warn!("{e:#}");
        }
        NOW.lock().unwrap_or_else(|e| e.into_inner()).remove(&thread);
    }
}

/// Chats that were told why their container stays.
static TOLD: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

async fn put_away(state: &Arc<AppState>, program: &str, whose: &str, thread: &str) -> Result<()> {
    let _on_its_way = away::arrived(state, thread).await?;
    if let Some(thread) = state.store.get_thread(thread)?
        && let Some(left) = put_to_rest(state, &thread).await?.left
    {
        // It says so once, and not at every look.
        if TOLD.lock().unwrap_or_else(|e| e.into_inner()).insert(thread.id.clone()) {
            away::say(state, &thread.id, &format!("{left} So the container stays until this chat is deleted."), false);
        }
        return Ok(());
    }
    container::remove(program, whose, thread).await?;
    if let Some(thread) = state.store.get_thread(thread)? {
        set_open(state, &thread, false);
    }
    Ok(())
}

/// Ends the terminals of a chat on another computer or in a container. Call this before it leaves there, because what is
/// typed after its last changes were fetched would be lost.
pub async fn close_terminals(thread: &Thread) {
    let is_there = matches!(Environment::of(thread), Environment::Ssh(_) | Environment::Container { .. }) && !is_unfinished(thread);
    if let Some(folder) = thread.worktree_path.as_deref().filter(|_| is_there) {
        crate::pty::close_shells_in(Path::new(folder)).await;
    }
}

/// Whether a chat still works where it did a moment ago. What was made ready for one place must not start in another.
pub fn is_still_there(state: &AppState, before: &Thread) -> Result<()> {
    let now = state.store.get_thread(&before.id)?.context("this chat is gone")?;
    if Environment::of(&now) != Environment::of(before) {
        bail!("This chat works somewhere else now. Open the terminal again.");
    }
    Ok(())
}

fn conflict(e: anyhow::Error) -> Refused {
    (StatusCode::CONFLICT, format!("{e:#}")).into()
}

/// Lets the container of a chat start that is said to work in one by now, when nothing runs for it on this computer any more.
async fn finish(state: &Arc<AppState>, thread: &Thread, agreed: &[Shown]) -> Result<Thread, Refused> {
    go_in(state, thread, agreed).await?;
    Environment::of(thread).save(state, &thread.id).map_err(conflict)
}

/// Ends what ran on this computer for a chat that is said to work in a container by now, and says so in the chat. An error
/// means that something still runs, so the chat must not go there.
async fn go_in(state: &Arc<AppState>, thread: &Thread, agreed: &[Shown]) -> Result<(), Refused> {
    // Its helpers are read again: one can have started right before that was written down.
    let Some(left) = LeftHere::of(state, thread).map_err(conflict)? else { return Ok(()) };
    let (ended, done) = match left.has_helper_at_work(state) {
        Ok(false) => left.end(state, agreed).await,
        Ok(true) => (Ended::default(), Err((StatusCode::CONFLICT, HELPERS_WORK.to_string()).into())),
        Err(e) => (Ended::default(), Err(conflict(e))),
    };
    let moved = if done.is_ok() { "moved into a container" } else { "was about to move into a container" };
    let what = (!ended.names.is_empty())
        .then(|| format!("This chat {moved}, so what ran for it on this computer has ended: {}.", ended.names.join(", ")));
    let rest = ended.goes_on.map(|names| format!("This still runs on this computer and works with the chat's folder: {names}."));
    let line: Vec<String> = what.into_iter().chain(rest).collect();
    if !line.is_empty() {
        away::say(state, &thread.id, &line.join(" "), true);
    }
    done
}

/// Fetches what a thread did elsewhere before it is deleted. On the person's own computer it stays when that can't be
/// reached, so a computer that is gone doesn't keep the thread.
pub async fn before_delete(state: &Arc<AppState>, thread: &Thread) -> Result<()> {
    close_terminals(thread).await;
    match away::settle(state, thread).await {
        // The files of a container are here.
        Err(e) if matches!(Environment::of(thread), Environment::Ssh(_) | Environment::Container { .. }) => {
            tracing::warn!("{e:#}");
            Ok(())
        }
        done => done,
    }
}

/// What a thread has in the place it works in. Ask before its copy is gone, and let it go when the thread doesn't work
/// there any more.
pub struct Leaving {
    place: Environment,
    thread: Thread,
    top: Option<PathBuf>,
}

impl Leaving {
    pub fn of(thread: &Thread) -> Self {
        let top = thread.worktree_path.as_deref().and_then(|copy| away::top_of(copy).ok()).map(Path::to_path_buf);
        Self { place: Environment::of(thread), thread: thread.clone(), top }
    }

    pub async fn go(self, state: &Arc<AppState>) {
        let (id, project) = (&self.thread.id, &self.thread.project_id);
        let left = match &self.place {
            Environment::Local | Environment::Worktree | Environment::Boat => return,
            Environment::Container { .. } => {
                let gone = container::remove(&container::program(), &whose(state), id).await;
                set_open(state, &self.thread, gone.is_err());
                gone
            }
            Environment::Ssh(way) => {
                let left = match self.top {
                    Some(top) => away::leave(state, id, project, top, way).await,
                    None => Ok(()),
                };
                way.disconnect(id).await;
                left
            }
        };
        if let Err(e) = left {
            tracing::warn!("something of {id} is still where it worked: {e:#}");
        }
        NOW.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    }
}

/// Takes away what is left of the last place of a thread whose copy is gone.
pub async fn forget_last(state: &Arc<AppState>, thread: &Thread) -> Result<()> {
    // A container that could not be removed still sees the folder of that copy.
    if history::is_known(&thread.id) {
        container::remove(&container::program(), &whose(state), &thread.id).await?;
    }
    // The conversation of its agent was in there, or belongs to the folder on the other computer.
    if matches!(Environment::of(thread), Environment::Container { .. } | Environment::Ssh(_)) {
        state.store.clear_thread_provider_session(&thread.id)?;
    }
    Ok(())
}

/// Gives a thread without a copy of the project a new one. One that works somewhere else needs that after its last copy was
/// merged or discarded: its agent would work in the project folder otherwise.
pub async fn new_copy(state: &Arc<AppState>, project: &Project, thread: &mut Thread) -> Result<()> {
    // The chat and a helper of it can both ask.
    static MAKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _making = MAKING.lock().await;
    let gone = "this chat is gone";
    let mut now = state.store.get_thread(&thread.id)?.context(gone)?;
    if now.worktree_path.is_none() {
        forget_last(state, &now).await?;
        let root = Path::new(&project.workspace_root);
        let made = crate::thread_worktrees::create_thread_worktree(root, &now.id, &now.title, None).await?;
        let saved = state.store.set_thread_worktree(&now.id, Some(&made.worktree_path), Some(&made.branch), Some(&made.base_branch));
        now = saved?.context(gone)?;
    }
    *thread = now;
    Ok(())
}

/// Refuses to do something in the project folder for a chat that doesn't work there. It has no copy after a merge, until it
/// goes on.
pub fn has_its_copy(thread: &Thread) -> Result<()> {
    if thread.worktree_path.is_none() && Environment::of(thread).is_elsewhere() {
        bail!("This chat doesn't work in the project folder. It gets a new copy of its own with your next message.");
    }
    Ok(())
}

/// What the person said yes to. Each is a question of its own.
#[derive(Default, Deserialize)]
pub struct Yes {
    /// What `may_go` asks.
    #[serde(default)]
    anyway: bool,
    /// What may go on with the chat's folder on this computer, as `Refused` has shown it.
    #[serde(default)]
    goes_on: Vec<Shown>,
}

/// Has a thread work somewhere else from its next message on.
pub async fn change(state: &Arc<AppState>, thread: &str, to: Environment, yes: Yes) -> Result<Thread, Refused> {
    let refused = |e: anyhow::Error| Refused::from((StatusCode::BAD_REQUEST, format!("{e:#}")));
    let Some(_hold) = ThreadHold::take(state, thread) else {
        let why = "Wait for the current reply to finish, or stop it, before you change where it works.";
        return Err((StatusCode::CONFLICT, why.to_string()).into());
    };
    let gone = || (StatusCode::NOT_FOUND, "thread not found".to_string());
    let mut thread = state.store.get_thread(thread).ok().flatten().ok_or_else(gone)?;
    let project = state.store.get_project(&thread.project_id).ok().flatten().ok_or_else(gone)?;
    to.check().map_err(refused)?;
    let from = Environment::of(&thread);
    if from == to {
        if is_unfinished(&thread) {
            thread = finish(state, &thread, &yes.goes_on).await?;
            state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "thread_updated" }));
        }
        return Ok(thread);
    }
    if to == Environment::Local && thread.worktree_path.is_some() {
        let why = "This chat has a copy of its own. Merge or discard it, then the chat works in the project folder.";
        return Err((StatusCode::BAD_REQUEST, why.to_string()).into());
    }
    if to != Environment::Local && thread.worktree_path.is_none() {
        if thread.kind == nb_core::ThreadKind::Master {
            return Err((StatusCode::BAD_REQUEST, "The project's master thread works in the project folder.".to_string()).into());
        }
        new_copy(state, &project, &mut thread).await.map_err(refused)?;
    }
    if matches!(to, Environment::Ssh(_) | Environment::Boat) {
        away::can_go(&thread).await.map_err(refused)?;
    }
    may_go(state, &thread, yes.anyway).await?;
    if to.is_container()
        && let Some(left) = LeftHere::of(state, &thread).map_err(conflict)?
    {
        if left.has_helper_at_work(state).map_err(conflict)? {
            return Err((StatusCode::CONFLICT, HELPERS_WORK.to_string()).into());
        }
        left.ask(state, &yes.goes_on, from.is_container()).await?;
    }
    crate::going_on::stop(state, &thread.id, "The chat moved, so its work no longer waits. Send a message to go on.");
    // What it was asked for there doesn't start by itself in another place.
    crate::retries::stop(state, &thread.id);
    close_terminals(&thread).await;
    if let Some(copy) = thread.worktree_path.as_deref().filter(|_| from.is_container() && !is_unfinished(&thread)) {
        crate::project_actions::end_in(Path::new(copy)).await;
    }
    // Boat and this computer know about each other's changes and conversations. Nothing else does.
    let is_usual = |place: &Environment| matches!(place, Environment::Local | Environment::Worktree | Environment::Boat);
    if is_usual(&from) && is_usual(&to) {
        if !to.is_elsewhere() {
            away::bring_back(state, &thread).await;
        }
    } else {
        match away::settle(state, &thread).await {
            // Its files are here, so a Docker that is gone doesn't keep the chat.
            Err(e) if matches!(from, Environment::Container { .. }) => away::say(state, &thread.id, &format!("{e:#}"), true),
            settled => settled.map_err(conflict)?,
        }
        if !is_usual(&from) {
            state.store.clear_thread_provider_session(&thread.id).map_err(conflict)?;
        }
    }
    Leaving::of(&thread).go(state).await;
    // Its agent's conversation is on this computer. The new place must never look for it, also when NB Code ends right now.
    let gives_it_up = is_usual(&from) && !is_usual(&to);
    if gives_it_up {
        state.store.clear_thread_provider_session(&thread.id).map_err(conflict)?;
    }
    let keep_it = || match &thread.provider_session_id {
        Some(id) if gives_it_up => state.store.set_thread_provider_session(&thread.id, id, thread.provider_session_driver.as_deref()),
        _ => Ok(()),
    };
    let saved = if to.is_container() { to.save_unfinished(state, &thread.id) } else { to.save(state, &thread.id) };
    let mut moved = match saved {
        Ok(moved) => moved,
        Err(e) => {
            keep_it().map_err(conflict)?;
            return Err(conflict(e));
        }
    };
    if to.is_container() {
        moved = match finish(state, &moved, &yes.goes_on).await {
            Ok(moved) => moved,
            Err(refused) => {
                // Boat still has its files. Those of any other place are here by now.
                let back = if from == Environment::Boat { &from } else { &Environment::Worktree };
                let stays = back.save(state, &moved.id).map_err(conflict)?;
                keep_it().map_err(conflict)?;
                if from != Environment::Worktree {
                    crate::copy_setup::prepare(state, &stays).await;
                }
                state.emit_ws_event(&stays.id, &stays.project_id, json!({ "type": "thread_updated" }));
                return Err(refused);
            }
        };
    }
    crate::copy_setup::prepare(state, &moved).await;
    state.emit_ws_event(&moved.id, &moved.project_id, json!({ "type": "thread_updated" }));
    Ok(moved)
}

/// A terminal where the thread works, when that isn't this computer. Boat shows its files here.
pub async fn terminal(thread: &Thread) -> Result<Option<CommandBuilder>> {
    if let Err(why) = has_its_copy(thread) {
        return Ok(Some(only_says(&why.to_string())));
    }
    Ok(match Environment::of(thread) {
        Environment::Container { .. } => Some(container::terminal(&container::program(), thread).await),
        Environment::Ssh(way) => {
            away::has_terminal(&thread.id)?;
            Some(way.terminal(thread)?)
        }
        _ => None,
    })
}

/// A terminal that says why there is none.
fn only_says(why: &str) -> CommandBuilder {
    let mut line = CommandBuilder::new("/bin/sh");
    line.args(["-c", "echo \"$1\"; exit 1", "sh", why]);
    line
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/projects/{id}/environments", get(places_of_project))
        .route("/api/projects/{id}/environments/default", put(choose_default))
        .route("/api/projects/{id}/environments/devcontainer/agree", post(agree))
        .route("/api/threads/{id}/environment", get(place_of_thread).put(choose))
        .route("/api/threads/{id}/environment/stop", post(stop_place))
}

/// What a project says about its container, or why that can't be read.
async fn devcontainer_in(state: &AppState, project: &str, root: &Path) -> Value {
    match Devcontainer::find(root, &state.store).await.and_then(|found| found.map(|it| it.about(&state.store, project, root)).transpose()) {
        Ok(found) => json!(found),
        Err(e) => json!({ "error": format!("{e:#}") }),
    }
}

#[derive(Deserialize)]
struct Asked {
    /// The chat whose copy it is about. Otherwise it is the project folder.
    thread_id: Option<String>,
}

/// The folder a question is about, with the thread it belongs to.
fn folder_of(state: &AppState, project: &Project, thread: Option<&str>) -> (PathBuf, Option<Thread>) {
    let thread = thread.and_then(|thread| state.store.get_thread(thread).ok().flatten()).filter(|thread| thread.project_id == project.id);
    let copy = thread.as_ref().and_then(|thread| thread.worktree_path.as_deref());
    (PathBuf::from(copy.unwrap_or(&project.workspace_root)), thread)
}

async fn places_of_project(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>, Query(asked): Query<Asked>) -> Response {
    let Ok(Some(project)) = state.store.get_project(&id) else { return fail(StatusCode::NOT_FOUND, "project not found") };
    let (root, _) = folder_of(&state, &project, asked.thread_id.as_deref());
    let program = container::program();
    let (docker, hosts) = tokio::join!(container::look_for_docker(&program), tokio::task::spawn_blocking(ssh::hosts));
    Json(json!({
        "default": default_of(&state, &id).unwrap_or_default().unwrap_or_default(),
        "not_here": NOT_HERE,
        "docker": docker,
        "default_image": container::DEFAULT_IMAGE,
        "devcontainer": devcontainer_in(&state, &id, &root).await,
        "ssh_hosts": hosts.unwrap_or_default(),
        "boat": away::machines::is_set_up(),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct Chosen {
    environment: Environment,
    #[serde(flatten)]
    yes: Yes,
}

/// Where work happens, and what a project's file may do, is up to the person.
fn only_a_person() -> Response {
    fail(StatusCode::FORBIDDEN, "only a person can do this, in their own window")
}

async fn choose_default(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
    ByAgent(by_agent): ByAgent,
    Json(chosen): Json<Chosen>,
) -> Response {
    if by_agent {
        return only_a_person();
    }
    let Ok(Some(_)) = state.store.get_project(&id) else { return fail(StatusCode::NOT_FOUND, "project not found") };
    if let Err(e) = chosen.environment.check() {
        return fail(StatusCode::BAD_REQUEST, format!("{e:#}"));
    }
    match state.store.set_project_default_execution_env(&id, Some(&json!(chosen.environment).to_string())) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct Agreed {
    digest: String,
    #[serde(flatten)]
    asked: Asked,
}

async fn agree(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
    ByAgent(by_agent): ByAgent,
    Json(agreed): Json<Agreed>,
) -> Response {
    if by_agent {
        return only_a_person();
    }
    let Ok(Some(project)) = state.store.get_project(&id) else { return fail(StatusCode::NOT_FOUND, "project not found") };
    let (root, thread) = folder_of(&state, &project, agreed.asked.thread_id.as_deref());
    let done = Devcontainer::find(&root, &state.store).await.and_then(|found| {
        found.context("This project has no devcontainer.json any more.")?.agree(&state.store, &id, &root, &agreed.digest)
    });
    if let Err(e) = done {
        return fail(StatusCode::CONFLICT, format!("{e:#}"));
    }
    if let Some(thread) = thread {
        note(&state, &thread, "off", "", None);
    }
    Json(json!({ "ok": true })).into_response()
}

async fn place_of_thread(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>) -> Response {
    let Ok(Some(thread)) = state.store.get_thread(&id) else { return fail(StatusCode::NOT_FOUND, "thread not found") };
    let place = Environment::of(&thread);
    let mut now = NOW.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned().unwrap_or_default();
    // It can have been started before NB Code was, or stopped by somebody else.
    if matches!(place, Environment::Container { .. }) && !matches!(now.status, "starting" | "asks" | "error") {
        let (program, name) = (container::program(), container::name_of(&id));
        now = match container::is_running(&program, &name).await {
            Ok(Some(true)) => Now { status: "running", detail: ports(&name).await, asks: None },
            _ => Now::default(),
        };
    }
    if now.status.is_empty() {
        now.status = "off";
    }
    Json(json!({ "environment": place, "status": now.status, "detail": now.detail, "asks": now.asks })).into_response()
}

async fn choose(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
    ByAgent(by_agent): ByAgent,
    Json(chosen): Json<Chosen>,
) -> Response {
    if by_agent {
        return only_a_person();
    }
    match change(&state, &id, chosen.environment, chosen.yes).await {
        Ok(thread) => Json(json!({ "thread": thread })).into_response(),
        Err(refused) => refused.into_response(),
    }
}

async fn stop_place(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>) -> Response {
    let Some(_hold) = ThreadHold::take(&state, &id) else {
        return fail(StatusCode::CONFLICT, "Wait for the current reply to finish, or stop it first.");
    };
    let Ok(Some(thread)) = state.store.get_thread(&id) else { return fail(StatusCode::NOT_FOUND, "thread not found") };
    match stop(&state, &thread).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => fail(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn chats_work_only_in_folders_of_this_computer() {
        let way = ssh::Way { host: "dev".into(), ..Default::default() };
        for place in [Environment::Container { image: None, offline: false }, Environment::Ssh(way), Environment::Boat] {
            assert!(place.check().unwrap_err().to_string().contains("don't work in NB Code on Windows yet"));
        }
        assert!(Environment::Local.check().is_ok() && Environment::Worktree.check().is_ok());
    }
}
