//! Coding agents people add themselves: which ones there are, installing one, signing in, and removing it.
//!
//! Installing and signing in take minutes, so they run on their own and the page asks how far they are.
//! There is one such job per agent at a time.

use crate::access::SOCKET_PROTOCOL;
use crate::api::{fail, new_provider_id};
use crate::orchestrator::{AppState, discover_all_providers};
use crate::pty;
use crate::web_pairing::{Guest, access_ended};
use anyhow::{Context, Result, bail};
use axum::extract::{Path, Query, State, WebSocketUpgrade};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use nb_core::agent_registry::{self as registry, BUILT_IN, ListedAgent};
use nb_core::agents::{AddedAgent, AgentModel, added_agent, added_agents, check_variable, edit_agent, edit_agents, remove_agent};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig};
use nb_providers::acp_agents;
use nb_providers::acp_install::{self, Needs, Progress};
use portable_pty::CommandBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::task::AbortHandle;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/coding-agents", get(list).post(add))
        .route("/api/coding-agents/refresh", post(refresh))
        .route("/api/coding-agents/signed-in", get(signed_in))
        .route("/api/coding-agents/{id}", put(edit).delete(remove))
        .route("/api/coding-agents/{id}/commands", get(commands))
        .route("/api/coding-agents/{id}/logo", get(logo))
        .route("/api/coding-agents/{id}/install", post(install))
        .route("/api/coding-agents/{id}/check", post(check))
        .route("/api/coding-agents/{id}/sign-in", post(sign_in))
        .route("/api/coding-agents/{id}/sign-out", post(sign_out))
        .route("/api/coding-agents/{id}/set-up", post(set_up))
        .route("/api/coding-agents/{id}/job", get(job).delete(stop))
        .route("/api/coding-agents/{id}/terminal/ws", get(terminal))
}

/// What is being done with an agent right now, or why that failed.
#[derive(Clone, Serialize)]
struct Job {
    doing: Doing,
    progress: Option<Progress>,
    /// The page to sign in on, in case none opened by itself.
    link: Option<String>,
    /// The agent asks in a terminal.
    terminal: bool,
    error: Option<String>,
    #[serde(skip)]
    task: Option<AbortHandle>,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Doing {
    Installing,
    Checking,
    SigningIn,
    SigningOut,
}

fn jobs() -> MutexGuard<'static, HashMap<String, Job>> {
    static JOBS: LazyLock<Mutex<HashMap<String, Job>>> = LazyLock::new(Default::default);
    JOBS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What has to be stopped when NB Code quits.
pub fn running() -> Vec<AbortHandle> {
    jobs().values().filter_map(|job| job.task.clone()).collect()
}

/// Changes what the page is told about a job.
fn note(id: &str, change: impl FnOnce(&mut Job)) {
    if let Some(job) = jobs().get_mut(id) {
        change(job);
    }
}

fn begin(state: &Arc<AppState>, id: &str, doing: Doing, work: impl Future<Output = Result<()>> + Send + 'static) -> Response {
    let mut jobs_now = jobs();
    if jobs_now.get(id).is_some_and(|job| job.error.is_none()) {
        return fail(StatusCode::CONFLICT, "This agent is busy. Wait until it is done, or stop it first.");
    }
    let (state, key) = (state.clone(), id.to_string());
    let task = tokio::spawn(async move {
        let done = work.await;
        reload(&state).await;
        let mut jobs = jobs();
        match done {
            Ok(()) => _ = jobs.remove(&key),
            Err(error) => {
                if let Some(job) = jobs.get_mut(&key) {
                    *job = Job {
                        doing: job.doing,
                        progress: None,
                        link: None,
                        terminal: false,
                        error: Some(format!("{error:#}")),
                        task: None,
                    };
                }
            }
        }
    });
    jobs_now.insert(id.into(), Job { doing, progress: None, link: None, terminal: false, error: None, task: Some(task.abort_handle()) });
    Json(json!({ "id": id })).into_response()
}

/// Has the rest of NB Code see what changed.
async fn reload(state: &AppState) {
    if let Ok(providers) = tokio::task::spawn_blocking(discover_all_providers).await {
        *state.providers.write().expect("providers lock") = providers;
        state.list_changed();
    }
}

/// Starts an agent once to see what it can do. When it can't be used yet, the agent itself says why.
async fn look(id: &str) -> Result<()> {
    let agent = added_agent(id).context("This agent was removed.")?;
    let _ = acp_agents::check_agent(&agent).await;
    Ok(())
}

#[derive(Serialize)]
struct View {
    id: String,
    name: String,
    description: String,
    homepage: Option<String>,
    license: String,
    version: String,
    logo: bool,
    /// The provider of an agent NB Code runs without any setup, with whether it is on this computer.
    built_in: Option<BuiltIn>,
    /// Where its program is, when it is on this computer already.
    found: Option<String>,
    install: Option<InstallView>,
    added: Option<Added>,
    job: Option<Job>,
}

#[derive(Serialize)]
struct BuiltIn {
    provider_id: &'static str,
    installed: bool,
    /// What to type in a terminal.
    install: Option<&'static str>,
    sign_in: Option<&'static str>,
}

#[derive(Serialize)]
struct InstallView {
    command: String,
    needs: Option<Needs>,
    /// A newer version than the one NB Code installed.
    update: bool,
}

#[derive(Serialize)]
struct Added {
    command: String,
    #[serde(flatten)]
    agent: AddedAgent,
}

impl From<AddedAgent> for Added {
    fn from(agent: AddedAgent) -> Self {
        Self { command: typed(&agent), agent }
    }
}

fn listed_view(state: &AppState, mut listed: ListedAgent, added: Option<AddedAgent>) -> View {
    let built_in = BUILT_IN.iter().find(|(id, ..)| *id == listed.id).map(|(_, provider_id, driver, about)| {
        let cli = driver.cli();
        if let Some(cli) = &cli {
            (listed.name, listed.description) = (cli.name.into(), about.to_string());
        }
        BuiltIn {
            provider_id,
            installed: state.find_provider(provider_id).is_some(),
            install: cli.as_ref().and_then(|cli| cli.install),
            sign_in: crate::setup::sign_in_command(provider_id).or(cli.map(|cli| cli.sign_in)),
        }
    });
    let known = built_in.is_some() || added.is_some();
    let installed = added.as_ref().map(|agent| agent.installed.as_str()).unwrap_or_default();
    let install = listed.install.as_ref().filter(|_| built_in.is_none()).map(|install| InstallView {
        command: acp_install::command(install),
        needs: acp_install::missing(install),
        update: !installed.is_empty() && nb_core::is_version_newer(&listed.version, installed),
    });
    View {
        logo: registry::icon(&listed.id).is_some(),
        found: if known { None } else { nb_core::find_cli(&listed.command()).map(|path| path.display().to_string()) },
        job: None,
        built_in,
        install,
        added: added.map(Added::from),
        id: listed.id,
        name: listed.name,
        description: listed.description,
        homepage: listed.homepage,
        license: listed.license,
        version: listed.version,
    }
}

/// An agent that is not, or no longer, on the public list.
fn own_view(agent: AddedAgent) -> View {
    View {
        id: agent.id.clone(),
        name: agent.name.clone(),
        description: String::new(),
        homepage: None,
        license: String::new(),
        version: String::new(),
        logo: registry::icon(&agent.id).is_some(),
        built_in: None,
        found: None,
        install: None,
        job: None,
        added: Some(agent.into()),
    }
}

fn everything(state: &AppState) -> Vec<View> {
    // Before the agents: a job that ends in between would leave its page with what was true before it.
    let jobs = jobs().clone();
    let mut added = added_agents();
    let mut take = |id: &str| added.iter().position(|agent| agent.id == id).map(|at| added.remove(at));
    let mut agents: Vec<View> = registry::listed_agents()
        .into_iter()
        .map(|listed| {
            let known = take(&listed.id);
            listed_view(state, listed, known)
        })
        .collect();
    agents.extend(added.into_iter().map(own_view));
    for agent in &mut agents {
        agent.job = jobs.get(&agent.id).cloned();
    }
    agents.sort_by_key(|agent| agent.name.to_lowercase());
    agents
}

/// Agents that are on this computer and could be added, by id and name.
pub fn found(providers: &[ProviderInstanceConfig]) -> Vec<(String, String)> {
    let known =
        |agent: &ListedAgent| BUILT_IN.iter().any(|(id, ..)| *id == agent.id) || providers.iter().any(|provider| provider.id == agent.id);
    let here = registry::listed_agents().into_iter().filter(|agent| !known(agent) && nb_core::find_cli(&agent.command()).is_some());
    here.map(|agent| (agent.id, agent.name)).collect()
}

/// When a newer list was last asked for, and whether that failed: `None` until there is an answer.
static LAST_TRY: Mutex<Option<(Instant, Option<bool>)>> = Mutex::new(None);
const TRY_AGAIN: Duration = Duration::from_secs(10 * 60);

fn last_try() -> MutexGuard<'static, Option<(Instant, Option<bool>)>> {
    LAST_TRY.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

async fn refresh_list() -> Result<()> {
    let done = registry::refresh().await;
    *last_try() = Some((Instant::now(), Some(done.is_err())));
    done
}

async fn list(State(state): State<Arc<AppState>>) -> Response {
    // The list here is good enough to start with. The page asks again while a newer one is on its way.
    let out_of_reach = {
        let mut last = last_try();
        if last.is_none_or(|(at, _)| at.elapsed() > TRY_AGAIN) && registry::is_out_of_date() {
            *last = Some((Instant::now(), None));
            tokio::spawn(refresh_list());
        }
        last.map_or(Some(false), |(_, failed)| failed)
    };
    let agents = tokio::task::spawn_blocking(move || everything(&state)).await;
    match agents {
        Ok(agents) => Json(json!({ "agents": agents, "out_of_reach": out_of_reach })).into_response(),
        Err(error) => fail(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn refresh() -> Response {
    match refresh_list().await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(error) => fail(StatusCode::BAD_GATEWAY, format!("{error:#}")),
    }
}

async fn logo(Path(id): Path<String>) -> Response {
    match registry::icon(&id) {
        // Someone else drew it, so nothing in it may run or load anything.
        Some(svg) => (
            [
                (header::CONTENT_TYPE, "image/svg+xml"),
                (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'; sandbox"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CACHE_CONTROL, "max-age=86400"),
            ],
            svg,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// What the page sends to add an agent or to change one. What it leaves out stays as it is.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Edit {
    name: Option<String>,
    /// The program and its arguments, as in a terminal.
    command: Option<String>,
    /// All of them: one that is missing is removed.
    variables: Option<Vec<Variable>>,
    choices: Option<BTreeMap<String, Value>>,
    default_model: Option<String>,
}

#[derive(Deserialize)]
struct Variable {
    name: String,
    /// `None` keeps the value it has, because the page never sees a secret one.
    value: Option<String>,
    #[serde(default)]
    secret: bool,
}

impl Edit {
    fn apply(self, agent: &mut AddedAgent) -> Result<()> {
        if let Some(name) = self.name {
            agent.name = Some(name.trim()).filter(|name| !name.is_empty()).context("Enter a name for the agent.")?.into();
        }
        if let Some(command) = self.command {
            let words = shell_words::split(&command).map_err(|_| anyhow::anyhow!("A quotation mark in the command is never closed."))?;
            let mut words = words.into_iter();
            agent.program = words.next().context("Enter the command that starts the agent, for example my-agent acp.")?;
            agent.args = words.collect();
            let program = agent.find_program().map_err(|_| {
                anyhow::anyhow!("There is no program “{}” on this computer. Check the spelling, or enter its full path.", agent.program)
            })?;
            if !program.starts_with(registry::agents_dir().join(&agent.id)) {
                // Someone else's to update from now on. An update here would bring the other one back.
                agent.installed.clear();
            }
        }
        if let Some(variables) = self.variables {
            // Secrets are written and deleted at once, so nothing may be wrong with the rest by then.
            variables.iter().try_for_each(|variable| check_variable(variable.name.trim()))?;
            let known: Vec<String> = agent.env.keys().chain(&agent.secrets).cloned().collect();
            for name in known.iter().filter(|name| !variables.iter().any(|variable| variable.name.trim() == *name)) {
                agent.set_variable(name, "", false)?;
            }
            for variable in &variables {
                if let Some(value) = &variable.value {
                    agent.set_variable(variable.name.trim(), value, variable.secret)?;
                }
            }
        }
        if let Some(choices) = self.choices {
            agent.choices = choices;
        }
        if let Some(model) = self.default_model {
            agent.default_model = model;
        }
        Ok(())
    }
}

/// The command of an agent the way someone would type it, with quotes only where they are needed.
fn typed(agent: &AddedAgent) -> String {
    let word = |word: &String| {
        if shell_words::split(word).is_ok_and(|read| read == [word.as_str()]) {
            word.clone()
        } else {
            shell_words::quote(word).into_owned()
        }
    };
    [&agent.program].into_iter().chain(&agent.args).map(word).collect::<Vec<_>>().join(" ")
}

#[derive(Deserialize)]
struct NewAgent {
    /// The id of one from the public list that is on this computer already.
    listed: Option<String>,
    #[serde(flatten)]
    edit: Edit,
}

fn listed(id: &str) -> Option<ListedAgent> {
    let built_in = BUILT_IN.iter().any(|(listed, ..)| *listed == id);
    registry::listed_agents().into_iter().find(|agent| agent.id == id && !built_in)
}

/// An agent from the list as it is before anyone changed something about it.
fn from_list(listed: &ListedAgent) -> AddedAgent {
    let install = listed.install.as_ref();
    AddedAgent {
        id: listed.id.clone(),
        name: listed.name.clone(),
        program: listed.command(),
        args: install.map(|install| install.args.clone()).unwrap_or_default(),
        env: install.map(|install| install.env.clone()).unwrap_or_default(),
        listed: true,
        ..Default::default()
    }
}

async fn add(State(state): State<Arc<AppState>>, Json(req): Json<NewAgent>) -> Response {
    let agent = match &req.listed {
        Some(id) => match listed(id) {
            Some(listed) => from_list(&listed),
            None => return fail(StatusCode::NOT_FOUND, "This agent is not on the list any more."),
        },
        None => {
            if req.edit.command.is_none() {
                return fail(StatusCode::BAD_REQUEST, "Enter the command that starts the agent, for example my-agent acp.");
            }
            let taken = |id: &str| state.find_provider(id).is_some() || added_agent(id).is_some();
            AddedAgent { id: new_provider_id(req.edit.name.as_deref().unwrap_or(""), taken), ..Default::default() }
        }
    };
    if added_agent(&agent.id).is_some() || state.find_provider(&agent.id).is_some() {
        return fail(StatusCode::CONFLICT, "This agent was added already.");
    }
    let mut agent = agent;
    if let Err(error) = req.edit.apply(&mut agent).and_then(|()| agent.find_program()) {
        return fail(StatusCode::BAD_REQUEST, error);
    }
    let id = agent.id.clone();
    if let Err(error) = edit_agents(|agents| agents.push(agent)) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, error);
    }
    reload(&state).await;
    checking(&state, &id)
}

fn checking(state: &Arc<AppState>, id: &str) -> Response {
    let key = id.to_string();
    begin(state, id, Doing::Checking, async move { look(&key).await })
}

async fn check(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    checking(&state, &id)
}

async fn edit(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<Edit>) -> Response {
    let Some(mut agent) = added_agent(&id) else { return fail(StatusCode::NOT_FOUND, "This agent was removed.") };
    let starts_differently = req.command.as_ref().is_some_and(|command| *command != typed(&agent)) || req.variables.is_some();
    if let Err(error) = req.apply(&mut agent) {
        return fail(StatusCode::BAD_REQUEST, error);
    }
    // Only what a person can change here: the agent may have said something new in the meantime.
    let saved = edit_agent(&id, |known| *known = AddedAgent { said: known.said.clone(), sign_in: known.sign_in.clone(), ..agent });
    if let Err(error) = saved {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, error);
    }
    reload(&state).await;
    if starts_differently { checking(&state, &id) } else { Json(json!({ "id": id })).into_response() }
}

pub async fn remove(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    end_job(&id);
    match remove_agent(&id) {
        Ok(Some(_)) => {}
        Ok(None) => return fail(StatusCode::NOT_FOUND, "This agent was removed already."),
        Err(error) => return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{error:#}")),
    }
    acp_install::uninstall(&id);
    reload(&state).await;
    Json(json!({ "ok": true, "removed": true })).into_response()
}

async fn install(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let Some(listed) = listed(&id) else { return fail(StatusCode::NOT_FOUND, "This agent is not on the list any more.") };
    let key = id.clone();
    begin(&state, &id, Doing::Installing, async move {
        let in_use = added_agent(&key).map(|agent| agent.program).unwrap_or_default();
        let program = acp_install::install(&listed, &in_use, |progress| note(&key, |job| job.progress = Some(progress))).await?;
        let fresh = AddedAgent { program: program.display().to_string(), installed: listed.version.clone(), ..from_list(&listed) };
        edit_agents(|agents| match agents.iter_mut().find(|agent| agent.id == key) {
            Some(agent) => {
                (agent.program, agent.args, agent.installed) = (fresh.program, fresh.args, fresh.installed);
                for (name, value) in fresh.env {
                    agent.env.entry(name).or_insert(value);
                }
            }
            None => agents.push(fresh),
        })?;
        note(&key, |job| (job.doing, job.progress) = (Doing::Checking, None));
        look(&key).await
    })
}

#[derive(Deserialize)]
struct SignInReq {
    method: String,
    /// What the user entered, by variable.
    #[serde(default)]
    values: BTreeMap<String, String>,
}

/// The terminal in which an agent asks how to sign in.
fn terminal_key(id: &str) -> (String, String) {
    ("coding-agent".into(), id.into())
}

/// The terminal goes away with its program, so the last thing it said has to be in the message.
fn why_it_stopped(printed: &[u8]) -> String {
    let printed = crate::project_actions::plain(printed);
    match printed.lines().map(str::trim).rfind(|line| !line.is_empty()) {
        Some(last) => {
            format!("It stopped before it was done. It said: “{}” You can start it again.", last.chars().take(200).collect::<String>())
        }
        None => "It stopped before it was done. You can start it again.".into(),
    }
}

/// Lets the user sign in in a terminal on the page, until the program is done.
async fn in_terminal(id: &str, cmd: CommandBuilder) -> Result<()> {
    let ended = pty::run_program(&terminal_key(id), cmd, &std::env::home_dir().unwrap_or_else(|| "/".into()))?;
    note(id, |job| job.terminal = true);
    let (code, printed) = ended.await;
    if code != 0 {
        bail!(why_it_stopped(&printed));
    }
    note(id, |job| job.terminal = false);
    Ok(())
}

async fn sign_in(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<SignInReq>) -> Response {
    if let Some((_, provider_id, driver, _)) = BUILT_IN.iter().find(|(listed, ..)| *listed == id) {
        let Some(provider) = state.find_provider(provider_id) else {
            return fail(StatusCode::NOT_FOUND, "This agent is not on this computer any more.");
        };
        let typed = crate::setup::sign_in_command(provider_id).or(driver.cli().map(|cli| cli.sign_in)).unwrap_or_default();
        let args: Vec<String> = typed.split_whitespace().skip(1).map(String::from).collect();
        return begin(&state, &id.clone(), Doing::SigningIn, async move {
            let program = provider.find_program().map_err(anyhow::Error::msg)?;
            let res = in_terminal(
                &id,
                CommandBuilder::from_argv([program.into_os_string()].into_iter().chain(args.into_iter().map(Into::into)).collect()),
            )
            .await;
            nb_providers::acp::drain_provider(provider_id);
            res?;
            crate::setup::forget_signed_in().await;
            Ok(())
        });
    }
    let agent = added_agent(&id);
    let Some((mut agent, method)) = agent.and_then(|agent| {
        let method = agent.said.sign_ins.iter().find(|way| way.id == req.method).cloned();
        Some((agent, method?))
    }) else {
        return fail(StatusCode::NOT_FOUND, "This agent doesn't offer that any more. Check it again.");
    };
    let missing = method.keys.iter().find(|key| !key.optional && req.values.get(&key.name).is_none_or(|value| value.trim().is_empty()));
    if let Some(key) = missing {
        return fail(StatusCode::BAD_REQUEST, format!("Enter the {}.", key.label));
    }
    let key = id.clone();
    begin(&state, &id, Doing::SigningIn, async move {
        match method.kind.as_str() {
            "agent" => {
                acp_agents::sign_in(&agent, &method, |link| note(&key, |job| job.link = Some(link))).await?;
                return Ok(());
            }
            "terminal" => {
                let (program, args, envs) = acp_agents::terminal_sign_in(&agent, &method).await?;
                let mut cmd = CommandBuilder::new(program);
                cmd.args(args);
                for (name, value) in envs {
                    cmd.env(name, value);
                }
                let res = in_terminal(&key, cmd).await;
                nb_providers::acp::drain_provider(&key);
                res?;
                note(&key, |job| job.doing = Doing::Checking);
                edit_agent(&key, |agent| agent.sign_in.clear())?;
            }
            _ => {
                let secret = |name: &str| method.keys.iter().any(|key| key.name == name && key.secret);
                for (name, value) in req.values.iter().filter(|(name, _)| method.keys.iter().any(|key| key.name == **name)) {
                    agent.set_variable(name, value.trim(), secret(name))?;
                }
                edit_agent(&key, |known| (known.env, known.secrets, known.sign_in) = (agent.env, agent.secrets, method.id))?;
                nb_providers::acp::drain_provider(&key);
            }
        }
        look(&key).await
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SetUpStep {
    Install,
    SignIn,
}

#[derive(Deserialize)]
struct SetUpReq {
    step: SetUpStep,
}

/// Runs the maker's own command to install an agent or to sign in to it, in a terminal on the page. The id is that of
/// the provider, which can also be a second account.
async fn set_up(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<SetUpReq>) -> Response {
    let (doing, cmd) = match req.step {
        SetUpStep::Install => {
            let Some(command) = crate::setup::install_command(&id) else {
                return fail(StatusCode::NOT_FOUND, "NB Code doesn't know how to install this agent.");
            };
            #[cfg(unix)]
            let cmd = {
                let mut cmd = CommandBuilder::new("/bin/bash");
                // Without pipefail, a download that failed would look like an installation.
                cmd.args(["-o", "pipefail", "-c", command]);
                cmd
            };
            #[cfg(windows)]
            let cmd = {
                let mut cmd = CommandBuilder::new("powershell.exe");
                cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &format!("$ErrorActionPreference = 'Stop'; {command}")]);
                cmd
            };
            (Doing::Installing, cmd)
        }
        SetUpStep::SignIn => {
            let Some(provider) = state.find_provider(&id) else {
                return fail(StatusCode::NOT_FOUND, "This agent is not on this computer.");
            };
            let program = match provider.find_program() {
                Ok(program) => program,
                Err(e) => return fail(StatusCode::CONFLICT, e),
            };
            let claude = provider.driver == ProviderDriverKind::ClaudeCli;
            let own = if claude { crate::setup::sign_in_command("claude-code") } else { None };
            let Some(typed) = own.or(provider.driver.cli().map(|cli| cli.sign_in)) else {
                return fail(StatusCode::CONFLICT, "This one has nothing to sign in to.");
            };
            let mut cmd = CommandBuilder::new(program);
            cmd.args(typed.split_whitespace().skip(1));
            if let Some(home) = &provider.home_path {
                cmd.env(if claude { "CLAUDE_CONFIG_DIR" } else { "CODEX_HOME" }, home);
            }
            (Doing::SigningIn, cmd)
        }
    };
    let is_sign_in = matches!(req.step, SetUpStep::SignIn);
    let key = id.clone();
    begin(&state, &id, doing, async move {
        let res = in_terminal(&key, cmd).await;
        if is_sign_in {
            nb_providers::acp::drain_provider(&key);
        }
        res?;
        crate::setup::forget_signed_in().await;
        Ok(())
    })
}

async fn job(Path(id): Path<String>) -> Json<Value> {
    Json(json!({ "job": jobs().get(&id) }))
}

async fn sign_out(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let Some(mut agent) = added_agent(&id) else { return fail(StatusCode::NOT_FOUND, "This agent was removed.") };
    let key = id.clone();
    begin(&state, &id, Doing::SigningOut, async move {
        // A key that was entered here is all there is to forget. Any other login is the agent's own.
        let keys: Vec<String> = agent
            .said
            .sign_ins
            .iter()
            .flat_map(|way| &way.keys)
            .map(|key| key.name.clone())
            .filter(|name| agent.secrets.contains(name))
            .collect();
        if keys.is_empty() {
            acp_agents::sign_out(&agent).await?;
        }
        for name in &keys {
            agent.set_variable(name, "", true)?;
        }
        edit_agent(&key, |known| (known.env, known.secrets, known.sign_in) = (agent.env, agent.secrets, String::new()))?;
        nb_providers::acp::drain_provider(&key);
        look(&key).await
    })
}

/// Stops what is being done with an agent, or puts away why it failed.
async fn stop(Path(id): Path<String>) -> Response {
    end_job(&id);
    Json(json!({ "ok": true })).into_response()
}

fn end_job(id: &str) {
    if let Some(task) = jobs().remove(id).and_then(|job| job.task) {
        task.abort();
    }
    let (group, name) = terminal_key(id);
    pty::close_shell(&group, &name);
}

#[derive(Deserialize)]
struct TerminalQuery {
    cols: u16,
    rows: u16,
}

async fn terminal(Path(id): Path<String>, Query(size): Query<TerminalQuery>, guest: Guest, ws: WebSocketUpgrade) -> Response {
    let ended = access_ended(guest);
    let work = move |socket| pty::watch_program(socket, terminal_key(&id), pty::size(size.cols, size.rows), ended);
    ws.protocols([SOCKET_PROTOCOL]).on_upgrade(work)
}

/// What can be typed after `/` for this agent.
async fn commands(Path(id): Path<String>) -> Json<Value> {
    Json(json!({ "commands": added_agent(&id).map(|agent| agent.said.commands).unwrap_or_default() }))
}

/// Whether an added agent has said that it has a command of this name itself.
pub fn has_command(id: &str, name: &str) -> bool {
    added_agent(id).is_some_and(|agent| agent.said.commands.iter().any(|command| command.name.eq_ignore_ascii_case(name)))
}

/// Which agents are signed in, as far as they say so without being used.
async fn signed_in(State(state): State<Arc<AppState>>) -> Json<Value> {
    let providers = state.providers.read().expect("providers lock").clone();
    let mut known = crate::setup::signed_in_agents(&providers).await;
    known.extend(added_agents().into_iter().map(|agent| (agent.id, agent.said.signed_in)));
    Json(json!({ "signed_in": known }))
}

/// The models of an added agent as the model picker wants them. Until it has said which ones it has,
/// there is the one it uses by itself. It is asked about `describe` if it has not told what that one can do.
pub async fn models(id: &str, describe: Option<&str>) -> Vec<Value> {
    let known = |agent: &AddedAgent, model: &str| agent.said.models.iter().any(|known| known.id == model && known.can.is_some());
    if let (Some(agent), Some(model)) = (added_agent(id), describe)
        && agent.said.signed_in == Some(true)
        && !known(&agent, model)
        && let Err(error) = acp_agents::describe_model(&agent, model).await
    {
        tracing::info!("{} did not describe {model}: {error}", agent.name);
    }
    let mut said = added_agent(id).map(|agent| agent.said).unwrap_or_default();
    if said.models.is_empty() {
        said.models = vec![AgentModel { can: Some(Default::default()), ..AgentModel::unnamed() }];
    }
    acp_agents::models_of(&said).iter().map(|model| json!(model)).collect()
}

/// What added agents call their models, by id: replies are signed with the id.
pub fn model_names() -> BTreeMap<String, String> {
    let models = added_agents().into_iter().flat_map(|agent| agent.said.models);
    models.filter(|model| model.name != model.id).map(|model| (model.id, model.name)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_that_stopped_leaves_its_last_words() {
        let said = why_it_stopped(b"Installing...\r\n\x1b[31mcurl: (6) Could not resolve host: example.com\x1b[0m\r\n\r\n");
        assert_eq!(said, "It stopped before it was done. It said: “curl: (6) Could not resolve host: example.com” You can start it again.");
        assert_eq!(why_it_stopped(b"\r\n"), "It stopped before it was done. You can start it again.");
    }

    #[test]
    fn an_edit_keeps_what_it_does_not_mention() {
        let mut agent = AddedAgent { id: "edit-test".into(), name: "Tool".into(), program: "git".into(), ..Default::default() };
        let edit = |json: Value| serde_json::from_value::<Edit>(json).unwrap();
        edit(json!({ "variables": [{ "name": "PLACE", "value": "here" }, { "name": "TOOL_TOKEN", "value": "hush" }] }))
            .apply(&mut agent)
            .unwrap();
        assert_eq!((agent.env.len(), agent.secrets.as_slice()), (1, &["TOOL_TOKEN".to_string()][..]));
        // The page doesn't know the secret, and one it leaves out is gone.
        edit(json!({ "name": " Mine ", "variables": [{ "name": "TOOL_TOKEN", "value": null, "secret": true }] }))
            .apply(&mut agent)
            .unwrap();
        assert_eq!((agent.name.as_str(), agent.program.as_str(), agent.env.len()), ("Mine", "git", 0));
        assert_eq!(agent.environment().unwrap(), [("TOOL_TOKEN".to_string(), "hush".to_string())]);
        let error = edit(json!({ "command": "no-such-program acp" })).apply(&mut agent).unwrap_err().to_string();
        assert!(error.contains("“no-such-program”"), "{error}");
        edit(json!({ "command": "git -c 'echo \"a b\"' --mode=acp" })).apply(&mut agent).unwrap();
        assert_eq!(
            (agent.args.as_slice(), typed(&agent).as_str()),
            (&["-c", "echo \"a b\"", "--mode=acp"].map(String::from)[..], "git -c 'echo \"a b\"' --mode=acp")
        );
        #[cfg(unix)]
        {
            let ours = registry::agents_dir().join("edit-test/1.0/tool");
            std::fs::create_dir_all(ours.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink("/bin/sh", &ours).unwrap();
            agent.installed = "1.0".into();
            edit(json!({ "command": format!("{} --verbose", ours.display()) })).apply(&mut agent).unwrap();
            assert_eq!(agent.installed, "1.0");
            edit(json!({ "command": "sh acp" })).apply(&mut agent).unwrap();
            assert_eq!(agent.installed, "", "NB Code doesn't update what it did not install");
            acp_install::uninstall("edit-test");
        }
        assert!(edit(json!({ "name": " " })).apply(&mut agent).is_err());
        assert!(edit(json!({ "variables": [{ "name": "NOT A NAME", "value": "x" }] })).apply(&mut agent.clone()).is_err());
        assert_eq!(agent.environment().unwrap(), [("TOOL_TOKEN".to_string(), "hush".to_string())], "an edit that fails takes nothing away");
        edit(json!({ "variables": [] })).apply(&mut agent).unwrap();
    }
}
