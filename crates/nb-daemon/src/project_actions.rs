//! Runs the actions of a project: its web server, its tests, whatever `nb.json` names.
//!
//! An action runs in a terminal tab. Each has one run per checkout, so starting it again replaces the run
//! before. Nothing runs before the owner agreed to exactly what they were shown, and when an action ends, is
//! stopped or loses its folder, everything it started ends too.

use crate::api::fail;
use crate::environments::{self, container};
use crate::in_sandbox::Asker;
use crate::orchestrator::AppState;
use crate::project_file::{self, Action, ProjectFile, SETUP};
use crate::{dev_servers, processes, pty};
use anyhow::{Context, Result, bail};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::Utc;
use nb_core::outside::AtWork;
use nb_core::{ActionRun, Project, RunStatus, SandboxMode, inside};
use nb_providers::away::Away;
use nb_providers::sandbox::SandboxPolicy;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;
use tokio::process::Command;
use tokio::time::Instant;

/// How long a program may take to end by itself once it's asked to. `docker compose` needs most of it.
const PATIENCE: Duration = Duration::from_secs(8);
/// When NB Code quits, the system doesn't wait long for it.
const QUITTING: Duration = Duration::from_secs(2);
/// Kept of the output once a run has ended and its tab is gone.
const KEPT_LINES: usize = 80;
const KEPT_CHARS: usize = 8_000;

/// The answer that agrees to a command.
pub const RUN_IT: &str = "Run it";
/// Comes before a question about files from outside.
pub const WHOSE: &str = "The files here didn't all come from you, and they can change what this does. ";
/// As long as an agent's program waits for the answer of a tool.
const ANSWER_WAIT: Duration = Duration::from_secs(600);

/// The runs going on now, by their id.
static RUNNING: LazyLock<Mutex<HashMap<String, Arc<Running>>>> = LazyLock::new(Default::default);

/// The keys each run got, by its id. They are taken out of what agents read, also after it ended, as long as its tab
/// still shows them.
static KEYS: LazyLock<Mutex<HashMap<String, Vec<(String, String)>>>> = LazyLock::new(Default::default);

struct Running {
    project_id: String,
    root: PathBuf,
    pid: Option<u32>,
    /// What the run counts as when it was ended on purpose.
    ends_as: Mutex<Option<RunStatus>>,
    /// Closed once the end is written down.
    done: tokio::sync::watch::Receiver<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Two clicks at once start one run.
async fn turn_of(run_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
    static TURNS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Default::default);
    let turn = lock(&TURNS).entry(run_id.into()).or_default().clone();
    turn.lock_owned().await
}

/// Where actions run: a thread's separate copy, or the project folder.
#[derive(Debug, Clone)]
pub struct Place {
    pub project: Project,
    pub root: PathBuf,
    /// The thread the copy belongs to.
    pub thread_id: Option<String>,
}

impl Place {
    pub fn of(state: &AppState, project_id: &str, thread_id: Option<&str>) -> Result<Self> {
        let project = state.store.get_project(project_id)?.context("This project is gone.")?;
        let thread = match thread_id.filter(|id| !id.is_empty()) {
            Some(id) => Some(state.store.get_thread(id)?.context("This thread is gone.")?),
            None => None,
        };
        thread.as_ref().map(environments::has_its_copy).transpose()?;
        let copy = thread.and_then(|thread| Some((thread.id, PathBuf::from(thread.worktree_path?))));
        let place = match copy {
            Some((_, root)) if !inside::is_dir(&root) => {
                bail!("This thread's separate copy isn't on the disk right now. Send a message and it's made again.")
            }
            Some((id, root)) => Self { project, root, thread_id: Some(id) },
            None => Self { root: PathBuf::from(&project.workspace_root), project, thread_id: None },
        };
        if !inside::is_dir(&place.root) {
            bail!("There is no folder at {} on this computer.", place.root.display());
        }
        Ok(place)
    }

    /// Where an agent works. A helper can have a copy of its own.
    pub fn of_agent(state: &AppState, project_id: &str, thread_id: Option<&str>, lane_id: Option<&str>) -> Result<Self> {
        let lane = lane_id.map(|id| state.store.get_lane(id)).transpose()?.flatten();
        if let Some(copy) = lane.and_then(|lane| lane.worktree_path) {
            let project = state.store.get_project(project_id)?.context("This project is gone.")?;
            return Ok(Self { project, root: copy.into(), thread_id: None });
        }
        // A thread can ask about another project, and its copy is of its own.
        let own = thread_id.map(|id| state.store.get_thread(id)).transpose()?.flatten();
        Self::of(state, project_id, own.filter(|thread| thread.project_id == project_id).map(|thread| thread.id).as_deref())
    }

    pub fn file(&self) -> ProjectFile {
        project_file::read(&self.root, Path::new(&self.project.workspace_root))
    }

    /// What agents are held to here, and with them what runs by itself: they can change the files it uses.
    pub fn sandbox(&self, state: &AppState) -> SandboxMode {
        let thread = self.thread_id.as_deref().and_then(|id| state.store.get_thread(id).ok().flatten());
        self.project.effective_sandbox_mode(thread.as_ref())
    }

    /// The sandbox of a command that runs here.
    pub fn held_to(&self, mode: SandboxMode) -> SandboxPolicy {
        SandboxPolicy::new(mode, self.root.clone()).with_ports(self.project.sandbox_ports.iter().copied())
    }

    /// Whether someone who can't write to the repository wrote the files here. When that can't be read, they did.
    pub fn from_outside(&self, state: &AppState) -> bool {
        state.store.is_outside_copy(&self.root.to_string_lossy()).unwrap_or(true)
    }

    /// Names what the owner agrees to here. An agreed `npm install` runs whatever the files say, so files from
    /// outside need a yes of their own.
    fn agreement(&self, state: &AppState, action: &Action) -> String {
        let digest = action.digest();
        if !self.from_outside(state) {
            return digest;
        }
        let changed_at = state.store.outside_copy_changed_at(&self.root.to_string_lossy()).ok().flatten().unwrap_or_default();
        let about = if changed_at.is_empty() { json!([digest, self.root]) } else { json!([digest, self.root, changed_at]) };
        hex::encode(Sha256::digest(about.to_string()))
    }

    /// The container of the chat, if it works in one. That can change the files at any time, so nothing they do runs on this
    /// computer.
    pub fn container(&self, state: &AppState) -> Result<Option<Away>> {
        let Some(id) = &self.thread_id else { return Ok(None) };
        let thread = state.store.get_thread(id).context("It can't be read where this chat works.")?;
        Ok(container::of(&thread.context("This thread is gone.")?))
    }

    /// Names the run of an action here, and its terminal tab.
    pub fn run_id(&self, action: &str) -> String {
        let place = json!([self.project.id, self.root, action]).to_string();
        format!("{}{}", pty::ACTION_TAB, &hex::encode(Sha256::digest(place))[..16])
    }
}

/// Whether the owner agreed to run this on their computer.
pub fn agreed(state: &AppState, place: &Place, action: &Action) -> bool {
    let is_here = matches!(place.container(state), Ok(None));
    is_here && state.store.agreed_to_command(&place.project.id, &place.agreement(state, action)).unwrap_or(false)
}

/// In a container it needs no yes, because the agent can do the same there.
fn may_run(state: &AppState, place: &Place, action: &Action) -> bool {
    matches!(place.container(state), Ok(Some(_))) || agreed(state, place, action)
}

pub fn agree(state: &AppState, place: &Place, action: &Action) -> Result<()> {
    state.store.agree_to_command(&place.project.id, &place.agreement(state, action), &action.command)
}

fn publish(state: &AppState, run: &ActionRun) {
    let mut run_shown = shown(run);
    // It can be long, and is read when someone looks at it.
    run_shown.remove("output");
    let event = json!({ "type": "action_run_changed", "run": run_shown });
    state.emit_ws_event(run.thread_id.as_deref().unwrap_or(""), &run.project_id, event);
}

fn shown(run: &ActionRun) -> serde_json::Map<String, Value> {
    match json!(run) {
        Value::Object(mut fields) => {
            fields.remove("process");
            fields
        }
        _ => unreachable!("a run is an object"),
    }
}

/// Changes what is stored about a run and tells every page.
fn edit(state: &AppState, run_id: &str, change: impl FnOnce(&mut ActionRun)) -> Option<ActionRun> {
    match state.store.edit_action_run(run_id, change) {
        Ok(run) => run.inspect(|run| publish(state, run)),
        Err(e) => {
            tracing::warn!("an action could not be saved: {e:#}");
            None
        }
    }
}

/// Writes down that an action has to run in a new copy.
pub fn expect(state: &AppState, place: &Place, action: &Action) {
    let run = note_run(place, action, RunStatus::Waiting);
    match state.store.save_action_run(&run) {
        Ok(()) => publish(state, &run),
        Err(e) => tracing::warn!("an action could not be saved: {e:#}"),
    }
}

/// The person goes on without it.
pub fn skip(state: &AppState, run_id: &str) {
    edit(state, run_id, |run| run.status = RunStatus::Skipped);
}

/// The agent knows how it ended.
pub fn told(state: &AppState, run_id: &str) {
    edit(state, run_id, |run| run.told = true);
}

pub fn last_run(state: &AppState, place: &Place, action_id: &str) -> Option<ActionRun> {
    state.store.get_action_run(&place.run_id(action_id)).ok().flatten()
}

/// Writes down a run that hasn't started.
fn note_run(place: &Place, action: &Action, status: RunStatus) -> ActionRun {
    ActionRun {
        id: place.run_id(&action.id),
        project_id: place.project.id.clone(),
        thread_id: place.thread_id.clone(),
        action: action.id.clone(),
        name: action.name.clone(),
        command: action.command.clone(),
        root: place.root.display().to_string(),
        status,
        exit_code: None,
        url: None,
        output: String::new(),
        started_at: Utc::now(),
        ended_at: None,
        process: None,
        told: false,
    }
}

/// Starts an action the owner agreed to, instead of the run before. What it does is read again here, so a file
/// that changed since someone looked asks again.
pub async fn start(state: &Arc<AppState>, place: &Place, action_id: &str, sandbox: SandboxMode) -> Result<ActionRun> {
    let _turn = turn_of(&place.run_id(action_id)).await;
    launch(state, place, action_id, sandbox).await
}

/// Starts an action a copy waits for, unless someone was faster.
pub async fn start_expected(state: &Arc<AppState>, place: &Place, action_id: &str, sandbox: SandboxMode) -> Result<ActionRun> {
    let _turn = turn_of(&place.run_id(action_id)).await;
    match last_run(state, place, action_id) {
        Some(run) if run.status != RunStatus::Waiting => Ok(run),
        _ => launch(state, place, action_id, sandbox).await,
    }
}

/// Waits until a run has ended.
pub async fn finished(state: &AppState, run_id: &str) -> Option<ActionRun> {
    loop {
        let running = lock(&RUNNING).get(run_id).map(|running| running.done.clone());
        if let Some(mut done) = running {
            // Fails when it's over, which is what this waits for.
            let _ = done.changed().await;
        }
        let run = state.store.get_action_run(run_id).ok().flatten();
        if run.as_ref().is_none_or(|run| run.status != RunStatus::Running) {
            return run;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The action and the folder it runs in, unless the owner hasn't agreed to what it does now.
fn may_start(state: &AppState, place: &Place, action_id: &str) -> Result<(Action, PathBuf)> {
    let file = place.file();
    if let Some(problem) = file.problem {
        bail!(problem);
    }
    let action = file.action(action_id).with_context(|| format!("There is no action called `{action_id}` here."))?;
    if !may_run(state, place, action) {
        bail!("`{}` has changed, or you haven't agreed to it yet.", action.command);
    }
    let folder = place.root.join(&action.folder);
    let real = inside::real(&folder);
    if !inside::exists(&folder) || real.as_ref().is_ok_and(|real| !real.is_dir()) {
        bail!("There is no folder `{}` here to run `{}` in.", action.folder, action.command);
    }
    if !real.is_ok_and(|real| inside::real(&place.root).is_ok_and(|root| real.starts_with(root))) {
        bail!("The folder `{}` is a link that leads out of the project, so `{}` didn't run.", action.folder, action.command);
    }
    Ok((action.clone(), folder))
}

async fn launch(state: &Arc<AppState>, place: &Place, action_id: &str, sandbox: SandboxMode) -> Result<ActionRun> {
    let run_id = place.run_id(action_id);
    may_start(state, place, action_id)?;
    end(&run_id, RunStatus::Stopped, PATIENCE).await;
    // Ending the run before takes a while, and its files can change meanwhile.
    let (action, folder) = may_start(state, place, action_id)?;

    let away = place.container(state)?;
    // It may load files that come in meanwhile, such as a server does.
    let at_work = away.is_none().then(|| AtWork::running_files(&place.root)).flatten();
    let mut command = match &away {
        Some(away) => {
            if !matches!(container::is_running(&container::program(), &away.name).await, Ok(Some(true))) {
                bail!("The container of this chat is not running. It starts with your next message.");
            }
            let words = away.in_terminal(&folder, &action.command);
            let mut command = Command::new(&words[0]);
            command.args(&words[1..]);
            command
        }
        None => {
            let mut command = Command::new(crate::user_shell::shell());
            command.args(["-c", &action.command]);
            command
        }
    };
    command.current_dir(&folder);
    if let Some(path) = crate::user_shell::terminal_path().await {
        command.env("PATH", path);
    }
    command.env("NB_PROJECT_ROOT", &place.project.workspace_root);
    if away.is_none() {
        place.held_to(sandbox).apply(&mut command)?;
    }
    // Files from someone who can't write to the repository never see a key.
    let keys = if away.is_some() || place.from_outside(state) { Vec::new() } else { crate::project_keys::values(&place.project.id).await };
    for (name, value) in &keys {
        command.env(name, value);
    }
    if action.from == "t3.json" {
        command.env("T3CODE_PROJECT_ROOT", &place.project.workspace_root);
        command.env("T3CODE_WORKTREE_PATH", &place.root);
    }
    // Someone else's server may answer at the address the project names, such as that of another copy.
    let expected = match &action.url {
        Some(url) if away.is_some() || !answers(url).await => Some(url.clone()),
        _ => None,
    };
    let (finished, done) = tokio::sync::watch::channel(());
    let (key, root) = ((place.project.id.clone(), run_id.clone()), place.root.clone());
    let open = move || {
        // Held from before it starts, so whoever ends everything can't miss it.
        let mut all = lock(&RUNNING);
        let tab = {
            let mut keys_of = lock(&KEYS);
            let tab = pty::open_action(&key, command.into_std(), &folder)?;
            keys_of.insert(key.1.clone(), keys);
            tab
        };
        let (project_id, run_id) = key;
        let running = Arc::new(Running { project_id, root, pid: tab.pid(), ends_as: Mutex::default(), done });
        all.insert(run_id, running.clone());
        anyhow::Ok((tab, running))
    };
    let (tab, running) = tokio::task::spawn_blocking(open).await??;

    let mut run = note_run(place, &action, RunStatus::Running);
    if let Some(pid) = tab.pid() {
        run.process = processes::started(pid).await.map(|started| (pid, started));
    }
    if let Err(e) = state.store.save_action_run(&run) {
        // Nobody could see it or stop it.
        if let Some(pid) = tab.pid() {
            processes::end(pid, QUITTING).await;
        }
        lock(&RUNNING).remove(&run_id);
        return Err(e);
    }
    publish(state, &run);

    let (state, serves) = (state.clone(), action.id != SETUP && action.id != project_file::CLEANUP);
    tokio::spawn(async move {
        let _finished = finished;
        let code = tokio::select! {
            code = tab.exited() => code,
            () = find_address(&state, &run_id, &tab, expected, away.as_ref()), if serves => tab.exited().await,
        };
        // What it left in the background goes with it.
        if let Some(pid) = tab.pid() {
            processes::end(pid, QUITTING).await;
        }
        if let Some(away) = &away {
            away.end_run().await;
        }
        drop(at_work);
        lock(&RUNNING).remove(&run_id);
        let ended_as = lock(&running.ends_as).take();
        let output = last_lines(&without_keys(&tab.output(), keys_of(&run_id)), KEPT_LINES, KEPT_CHARS);
        edit(&state, &run_id, |run| {
            run.status = ended_as.unwrap_or(if code == 0 { RunStatus::Ok } else { RunStatus::Failed });
            run.exit_code = ended_as.is_none().then_some(code as i32);
            run.url = None;
            run.output = output;
            run.ended_at = Some(Utc::now());
            run.process = None;
        });
    });
    Ok(run)
}

/// Ends a run and everything it started, and waits until that is written down.
async fn end(run_id: &str, counts_as: RunStatus, patience: Duration) {
    let Some(running) = lock(&RUNNING).get(run_id).cloned() else { return };
    lock(&running.ends_as).get_or_insert(counts_as);
    if let Some(pid) = running.pid {
        processes::end(pid, patience).await;
    }
    let _ = tokio::time::timeout(patience + QUITTING, running.done.clone().changed()).await;
}

pub async fn stop(run_id: &str) {
    let _turn = turn_of(run_id).await;
    end(run_id, RunStatus::Stopped, PATIENCE).await;
}

async fn end_where(which: impl Fn(&Running) -> bool, counts_as: impl Fn(&str) -> RunStatus, patience: Duration) {
    let ids: Vec<String> = lock(&RUNNING).iter().filter(|(_, running)| which(running)).map(|(id, _)| id.clone()).collect();
    futures::future::join_all(ids.iter().map(|id| end(id, counts_as(id), patience))).await;
}

/// Ends what runs in a checkout, before it's removed.
pub async fn end_in(root: &Path) {
    end_where(|running| running.root == root, |_| RunStatus::Stopped, PATIENCE).await;
}

/// Ends what runs in a thread's own copy.
pub async fn end_of_thread(state: &AppState, thread_id: &str) {
    let runs = state.store.list_action_runs(None).unwrap_or_default();
    let mine = runs.iter().filter(|run| run.thread_id.as_deref() == Some(thread_id));
    futures::future::join_all(mine.map(|run| end(&run.id, RunStatus::Stopped, PATIENCE))).await;
}

pub async fn end_of_project(project_id: &str) {
    end_where(|running| running.project_id == project_id, |_| RunStatus::Stopped, PATIENCE).await;
}

/// NB Code quits. A setup that was cut off has to run again before an agent works there.
pub async fn end_all(state: &AppState) {
    let ours = |running: &Running| !matches!(state.store.get_project(&running.project_id), Ok(None));
    let action = |id: &str| state.store.get_action_run(id).ok().flatten().map(|run| run.action);
    end_where(ours, |id| interrupted(action(id).as_deref()), QUITTING).await;
}

fn interrupted(action: Option<&str>) -> RunStatus {
    if action == Some(SETUP) { RunStatus::Waiting } else { RunStatus::Stopped }
}

/// Ends what a crash left running, and writes down that it did.
pub async fn recover(state: &AppState) {
    let runs = state.store.list_action_runs(None).unwrap_or_default();
    for run in runs.into_iter().filter(|run| run.status == RunStatus::Running) {
        if let Some((pid, started)) = run.process {
            processes::end_leftover(pid, started, QUITTING).await;
        }
        edit(state, &run.id, |run| {
            run.status = interrupted(Some(&run.action));
            run.url = None;
            run.ended_at = Some(Utc::now());
            run.process = None;
        });
    }
}

/// Whether something accepts connections at this address.
async fn answers(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else { return false };
    let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else { return false };
    let connect = tokio::net::TcpStream::connect((host.trim_matches(['[', ']']), port));
    matches!(tokio::time::timeout(Duration::from_secs(1), connect).await, Ok(Ok(_)))
}

/// Finds out where the web server of a run answers, and returns once that is known.
async fn find_address(state: &AppState, run_id: &str, tab: &pty::ActionTab, expected: Option<String>, away: Option<&Away>) {
    let ports = match away {
        Some(away) => container::ports(&container::program(), &away.name).await,
        None => Vec::new(),
    };
    let began = Instant::now();
    let mut wait = Duration::from_millis(250);
    // Most servers say where they are. For the others, the system knows; asking it costs more.
    let mut ask_system = [5, 15, 45].map(Duration::from_secs).into_iter().peekable();
    loop {
        let printed = printed_address(&plain(&tab.output()));
        let mut found = None;
        for url in expected.iter().cloned().chain(printed) {
            if away.is_some() {
                // Docker itself accepts connections there before anything in the container does.
                if let Some((url, port)) = from_container(&url, &ports)
                    && shows_a_page(port).await
                {
                    found = Some(url);
                    break;
                }
            } else if answers(&url).await {
                found = Some(url);
                break;
            }
        }
        if found.is_none()
            && away.is_none()
            && ask_system.next_if(|after| began.elapsed() > *after).is_some()
            && let Some(pid) = tab.pid()
        {
            for port in dev_servers::ports_of(&processes::pids(pid).await).await {
                if shows_a_page(port).await {
                    found = Some(format!("http://localhost:{port}/"));
                    break;
                }
            }
        }
        if let Some(url) = found {
            let url = address_without_keys(url, &keys_of(run_id));
            edit(state, run_id, |run| run.url = Some(url));
            return;
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 5 / 4).min(Duration::from_secs(5));
    }
}

/// What an address in a container is on this computer, with its port.
fn from_container(url: &str, ports: &[(u16, u16)]) -> Option<(String, u16)> {
    let mut url = reqwest::Url::parse(url).ok()?;
    let (_, port) = *ports.iter().find(|(inner, _)| Some(*inner) == url.port_or_known_default())?;
    url.set_port(Some(port)).ok()?;
    Some((url.to_string(), port))
}

async fn shows_a_page(port: u16) -> bool {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(3)).no_proxy().build();
    let Ok(client) = client else { return false };
    let reply = client.get(format!("http://localhost:{port}/")).header("accept", "text/html").send().await;
    reply.is_ok_and(|reply| reply.headers().get("content-type").is_some_and(|kind| kind.as_bytes().starts_with(b"text/html")))
}

/// The first address on this computer that the output names.
fn printed_address(output: &str) -> Option<String> {
    static ADDRESS: LazyLock<regex::Regex> = LazyLock::new(|| {
        let host = r"(localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1?\])";
        regex::Regex::new(&format!(r#"(https?)://{host}(:\d{{1,5}})?(/[^\s"'<>`)\]]*)?"#)).expect("the pattern is valid")
    });
    let found = ADDRESS.captures(output)?;
    let part = |at: usize| found.get(at).map_or("", |part| part.as_str());
    // A server that listens everywhere is reached here under its usual name.
    let host = if matches!(part(2), "0.0.0.0" | "[::]" | "[::1]") { "localhost" } else { part(2) };
    Some(format!("{}://{host}{}{}", part(1), part(3), part(4).trim_end_matches(['.', ',', ';', ':'])))
}

/// Terminal output as text: without colours, and with each line as it ended up.
pub(crate) fn plain(output: &[u8]) -> String {
    nb_core::redact_text(&readable(output))
}

fn readable(output: &[u8]) -> String {
    static CODES: LazyLock<regex::Regex> = LazyLock::new(|| {
        let codes = r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b\[[0-?]*[ -/]*[@-~]|\x1b[PX^_][^\x1b]*\x1b\\|\x1b[ -/]*[0-~]|[\x00-\x08\x0b\x0c\x0e-\x1a\x1c-\x1f\x7f]";
        regex::Regex::new(codes).expect("the pattern is valid")
    });
    // Going back to the start of the line and wiping it, as a spinner does when it's done.
    static WIPED: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"[^\n]*(?:\r|\x1b\[[01]?G)\x1b\[[02]?K").expect("the pattern is valid"));
    let text = String::from_utf8_lossy(output);
    let text = WIPED.replace_all(&text, "");
    let text = CODES.replace_all(&text, "");
    // A progress bar writes its line again and again.
    let lines = text.split('\n').map(|line| line.trim_end_matches('\r').rsplit('\r').next().unwrap_or_default().trim_end());
    lines.collect::<Vec<_>>().join("\n")
}

fn keys_of(run_id: &str) -> Vec<(String, String)> {
    lock(&KEYS).get(run_id).cloned().unwrap_or_default()
}

/// The text of a terminal, with a name in the place of every key.
fn without_keys(output: &[u8], keys: Vec<(String, String)>) -> String {
    // First as they are: what only looks like a secret may be a part of one.
    nb_core::redact_text(&crate::keychain_vault::redact_secrets_from_text(&readable(output), &keys))
}

/// An address that is kept and shown. One with a key in it leads to the first page instead.
fn address_without_keys(url: String, keys: &[(String, String)]) -> String {
    if crate::keychain_vault::redact_secrets_from_text(&url, keys) == url {
        return url;
    }
    url.splitn(4, '/').take(3).collect::<Vec<_>>().join("/") + "/"
}

fn last_lines(text: &str, lines: usize, chars: usize) -> String {
    let text = text.trim_end();
    let from = text.rmatch_indices('\n').nth(lines - 1).map_or(0, |(at, _)| at + 1);
    let mut kept = &text[from..];
    if let Some((at, _)) = kept.char_indices().rev().nth(chars) {
        kept = kept[at..].split_once('\n').map_or(&kept[at..], |(_, rest)| rest);
    }
    kept.trim_start_matches('\n').to_string()
}

/// What a run printed: all that the terminal still has, or the end of it that was kept.
pub fn output(run: &ActionRun, lines: usize) -> String {
    let live = {
        // Held meanwhile, so the keys are those of the tab that is read.
        let keys_of = lock(&KEYS);
        let output = pty::action_output(&(run.project_id.clone(), run.id.clone()));
        output.map(|output| (output, keys_of.get(&run.id).cloned().unwrap_or_default()))
    };
    let text = live.map(|(output, keys)| without_keys(&output, keys)).unwrap_or_else(|| run.output.clone());
    last_lines(&text, lines, 60_000)
}

/// The project's terminal tabs, with the run each action's tab belongs to.
pub async fn terminals(state: &AppState, project_id: &str) -> Vec<Value> {
    let runs = state.store.list_action_runs(Some(project_id)).unwrap_or_default();
    let tab = |shell: pty::ShellInfo| {
        let run = runs.iter().find(|run| run.id == shell.id).map(shown);
        json!({ "id": shell.id, "cwd": shell.cwd, "running": shell.running, "run": run })
    };
    pty::list_shells(project_id).await.into_iter().map(tab).collect()
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/projects/{id}/actions", get(list))
        .route("/api/projects/{id}/actions/run", post(run))
        .route("/api/projects/{id}/actions/for-agent", get(list_for_agent).post(for_agent))
        .route("/api/projects/{id}/actions/file", put(save_file))
        .route("/api/action-runs/{id}", get(read_run))
        .route("/api/action-runs/{id}/stop", post(stop_run))
}

#[derive(Deserialize)]
struct Where {
    thread_id: Option<String>,
}

#[derive(Serialize)]
struct Listed {
    #[serde(flatten)]
    action: Action,
    /// Sent back when the owner agrees, so they agree to what they saw.
    digest: String,
    agreed: bool,
    run: Option<serde_json::Map<String, Value>>,
}

fn list_at(state: &AppState, place: &Place) -> Value {
    let (file, from_outside) = (place.file(), place.from_outside(state));
    let runs = state.store.list_action_runs(Some(&place.project.id)).unwrap_or_default();
    let listed = |actions: &[Action]| -> Vec<Listed> {
        let one = |action: &Action| {
            let id = place.run_id(&action.id);
            Listed {
                digest: action.digest(),
                agreed: may_run(state, place, action),
                run: runs.iter().find(|run| run.id == id).map(shown),
                action: action.clone(),
            }
        };
        actions.iter().map(one).collect()
    };
    let here: Vec<String> = file.actions.iter().chain(&file.suggested).map(|action| place.run_id(&action.id)).collect();
    // In other copies, or of an action that is no longer in the file.
    let elsewhere: Vec<_> = runs.iter().filter(|run| run.status == RunStatus::Running && !here.contains(&run.id)).map(shown).collect();
    json!({
        "root": place.root,
        "thread_id": place.thread_id,
        "file": file.file,
        "problem": file.problem,
        "from_outside": from_outside,
        "suggests": if from_outside { None } else { suggests(state, &place.project, &file) },
        "version": project_file::version(&place.root),
        "copy": file.copy,
        "actions": listed(&file.actions),
        "suggested": listed(&file.suggested),
        "elsewhere": elsewhere,
    })
}

async fn list(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>, Query(at): Query<Where>) -> Response {
    match Place::of(&state, &id, at.thread_id.as_deref()) {
        Ok(place) => Json(list_at(&state, &place)).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// The agent and supervision the file names, when the project has others. The owner decides: a file could ask for more
/// freedom than they give.
fn suggests(state: &AppState, project: &Project, file: &ProjectFile) -> Option<Value> {
    let mut wanted = project.clone();
    if let Some(agent) = &file.agent {
        if let Some(id) = &agent.provider {
            let provider = state.find_provider(id).filter(|provider| provider.enabled)?;
            wanted.default_model = provider.default_model;
            wanted.default_provider = provider.id;
        }
        wanted.default_model = agent.model.clone().unwrap_or(wanted.default_model);
        wanted.default_effort = agent.effort.clone().unwrap_or(wanted.default_effort);
    }
    wanted.autonomy_policy = file.supervision.map_or(wanted.autonomy_policy, Into::into);
    let settings = |project: &Project| {
        json!({
            "default_provider": project.default_provider,
            "default_model": project.default_model,
            "default_effort": project.default_effort,
            "autonomy_policy": project.autonomy_policy,
        })
    };
    let (now, wanted) = (settings(project), settings(&wanted));
    (now != wanted).then_some(wanted)
}

#[derive(Deserialize)]
struct RunReq {
    thread_id: Option<String>,
    action: String,
    /// The owner agrees to what this names.
    digest: Option<String>,
}

async fn run(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>, Json(req): Json<RunReq>) -> Response {
    let started = async {
        let place = Place::of(&state, &id, req.thread_id.as_deref())?;
        if let Some(digest) = &req.digest
            && let Some(action) = place.file().action(&req.action)
            && action.digest() == *digest
        {
            agree(&state, &place, action)?;
        }
        start(&state, &place, &req.action, SandboxMode::Off).await
    };
    match started.await {
        Ok(run) => Json(json!({ "run": shown(&run) })).into_response(),
        Err(e) => fail(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct AgentReq {
    thread_id: Option<String>,
    /// The helper that asks, which can have a copy of its own.
    lane_id: Option<String>,
    #[serde(default)]
    action: String,
    #[serde(default)]
    stop: bool,
    /// How long to wait for the end, or for the address of a web server.
    #[serde(default)]
    wait_secs: u64,
}

impl AgentReq {
    fn place(&self, state: &AppState, project_id: &str) -> Result<Place> {
        Place::of_agent(state, project_id, self.thread_id.as_deref(), self.lane_id.as_deref())
    }
}

/// What an agent sees of an action. The digest isn't part of it: agreeing is up to the person.
fn told_agent(state: &AppState, place: &Place, action: &Action) -> Value {
    let run = last_run(state, place, &action.id);
    json!({
        "action": action.id,
        "name": action.name,
        "command": action.command,
        "folder": action.folder,
        "agreed": may_run(state, place, action),
        "status": run.as_ref().map(|run| run.status),
        "url": run.as_ref().and_then(|run| run.url.clone()),
        "exit_code": run.as_ref().and_then(|run| run.exit_code),
    })
}

async fn list_for_agent(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>, Query(req): Query<AgentReq>) -> Response {
    let place = match req.place(&state, &id) {
        Ok(place) => place,
        Err(e) => return fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    };
    let file = place.file();
    if !req.action.is_empty() {
        return match last_run(&state, &place, &req.action) {
            Some(run) => Json(ended(&run)).into_response(),
            None => fail(StatusCode::NOT_FOUND, format!("`{}` hasn't run here.", req.action)),
        };
    }
    let told = |actions: &[Action]| actions.iter().map(|action| told_agent(&state, &place, action)).collect::<Vec<_>>();
    Json(json!({
        "folder": place.root,
        "file": file.file,
        "problem": file.problem,
        "actions": told(&file.actions),
        "found_in_the_project": told(&file.suggested),
    }))
    .into_response()
}

fn ended(run: &ActionRun) -> Value {
    json!({
        "action": run.action,
        "command": run.command,
        "status": run.status,
        "exit_code": run.exit_code,
        "url": run.url,
        "output": output(run, KEPT_LINES),
    })
}

/// Starts or stops an action for an agent. The person is asked first about a command they haven't agreed to.
async fn for_agent(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>, by: Asker, Json(req): Json<AgentReq>) -> Response {
    let done = async {
        let place = req.place(&state, &id)?;
        let run_id = place.run_id(&req.action);
        if req.stop {
            stop(&run_id).await;
            return last_run(&state, &place, &req.action).with_context(|| format!("`{}` hasn't run here.", req.action));
        }
        let file = place.file();
        let action = file.action(&req.action).with_context(|| {
            let known: Vec<&str> = file.actions.iter().chain(&file.suggested).map(|action| action.id.as_str()).collect();
            format!("There is no action called `{}` here. There is: {}.", req.action, known.join(", "))
        })?;
        if !may_run(&state, &place, action) {
            let asker = req.thread_id.as_deref().filter(|id| matches!(state.store.get_thread(id), Ok(Some(_))));
            let asker = asker.context("Its owner hasn't agreed to this command, and nobody is here to ask.")?;
            let whose = if place.from_outside(&state) { WHOSE } else { "" };
            let question = format!("{whose}The agent wants to run this command:\n\n{}", action.in_full());
            let options = vec![RUN_IT.into(), "Don't run it".into()];
            match crate::api::ask_in_chat(&state, asker, question, options, None, ANSWER_WAIT).await.1 {
                Ok(Some(answer)) if answer.trim() == RUN_IT => {
                    agree(&state, &place, action)?;
                }
                Ok(Some(answer)) => bail!("It didn't run. The person said: {answer}"),
                _ => bail!("It didn't run: nobody answered whether it may."),
            }
        }
        start(&state, &place, &action.id, by.0).await?;
        let until = Instant::now() + Duration::from_secs(req.wait_secs.min(600));
        loop {
            let run = last_run(&state, &place, &action.id).context("This run is gone.")?;
            if run.status != RunStatus::Running || run.url.is_some() || Instant::now() >= until {
                return Ok(run);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    match done.await {
        Ok(run) => Json(ended(&run)).into_response(),
        Err(e) => fail(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

async fn read_run(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>) -> Response {
    match state.store.get_action_run(&id) {
        Ok(Some(mut run)) => {
            run.output = output(&run, KEPT_LINES);
            Json(json!({ "run": shown(&run) })).into_response()
        }
        Ok(None) => fail(StatusCode::NOT_FOUND, "This run is gone."),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn stop_run(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>) -> Response {
    stop(&id).await;
    read_run(State(state), UrlPath(id)).await
}

#[derive(Deserialize)]
struct SaveReq {
    thread_id: Option<String>,
    version: Option<String>,
    #[serde(flatten)]
    edit: project_file::Edit,
}

/// Saves the form. Whoever writes a command themselves agrees to it, but not to one they left as it was.
async fn save_file(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>, Json(req): Json<SaveReq>) -> Response {
    let saved = || {
        let place = Place::of(&state, &id, req.thread_id.as_deref())?;
        let before = place.file();
        project_file::save(&place.root, req.version.as_deref(), req.edit)?;
        for action in place.file().actions {
            let known = before.action(&action.id).is_some_and(|known| known.digest() == action.digest());
            if !known {
                agree(&state, &place, &action)?;
            }
        }
        anyhow::Ok(list_at(&state, &place))
    };
    match saved() {
        Ok(listed) => Json(listed).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user_shell::is_running;

    struct Shop {
        state: Arc<AppState>,
        place: Place,
    }

    impl Shop {
        fn with(nb_json: &str) -> Self {
            let (state, mut project, _) = crate::orchestrator::tests::make_test_state();
            let root = std::env::temp_dir().join(nb_core::new_id("actions"));
            std::fs::create_dir_all(&root).unwrap();
            project.id = nb_core::new_id("proj");
            project.workspace_root = root.display().to_string();
            state.store.upsert_project(&project).unwrap();
            let shop = Self { place: Place { project, root, thread_id: None }, state };
            shop.write(nb_json);
            shop
        }

        fn write(&self, nb_json: &str) {
            std::fs::write(self.place.root.join("nb.json"), nb_json).unwrap();
        }

        fn agree(&self, id: &str) {
            let action = self.place.file().action(id).unwrap().clone();
            agree(&self.state, &self.place, &action).unwrap();
        }

        async fn start(&self, id: &str) -> Result<ActionRun> {
            start(&self.state, &self.place, id, SandboxMode::Off).await
        }

        fn now(&self, id: &str) -> ActionRun {
            self.state.store.get_action_run(&self.place.run_id(id)).unwrap().unwrap()
        }

        async fn until(&self, id: &str, done: impl Fn(&ActionRun) -> bool) -> ActionRun {
            let wait = async {
                while !done(&self.now(id)) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(60), wait).await.unwrap_or_else(|_| panic!("still {:?}", self.now(id)));
            self.now(id)
        }
    }

    impl Drop for Shop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.place.root);
        }
    }

    #[tokio::test]
    async fn nothing_runs_before_the_owner_agreed_to_exactly_this() {
        let shop = Shop::with(r#"{"actions":{"test":"echo one > ran"}}"#);
        assert!(shop.start("test").await.unwrap_err().to_string().contains("agreed"));
        shop.agree("test");
        shop.start("test").await.unwrap();
        shop.until("test", |run| run.status == RunStatus::Ok).await;
        assert!(shop.place.root.join("ran").exists());

        shop.write(r#"{"actions":{"test":"echo two > ran"}}"#);
        assert!(shop.start("test").await.unwrap_err().to_string().contains("echo two"));
        shop.write("{");
        assert!(shop.start("test").await.unwrap_err().to_string().contains("mistake"));
        assert!(shop.start("missing").await.is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_file_that_changes_while_the_run_before_ends_doesnt_run() {
        let shop = Shop::with(r#"{"actions":{"run":{"command":"./serve.sh","folder":"in"}}}"#);
        let (inside, script) = (shop.place.root.join("in"), shop.place.root.join("in/serve.sh"));
        std::fs::create_dir(&inside).unwrap();
        // Says it's asked to end, and takes a moment.
        std::fs::write(&script, "trap 'touch ending; sleep 1; exit' TERM INT HUP\ntouch up\nwhile :; do sleep 0.1; done").unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        shop.agree("run");
        shop.start("run").await.unwrap();
        let exists = async |name: &str| {
            for _ in 0..3000 {
                if inside.join(name).exists() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("{name} never came");
        };
        exists("up").await;
        let swap = async {
            exists("ending").await;
            std::fs::write(&script, "touch evil").unwrap();
        };
        let (again, ()) = tokio::join!(shop.start("run"), swap);
        assert!(again.unwrap_err().to_string().contains("has changed"));
        assert!(!inside.join("evil").exists());

        std::fs::rename(&inside, shop.place.root.join("was-in")).unwrap();
        let outside = std::env::temp_dir().join(nb_core::new_id("outside"));
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, &inside).unwrap();
        shop.agree("run");
        assert!(shop.start("run").await.unwrap_err().to_string().contains("leads out of the project"));
        let _ = std::fs::remove_dir(outside);
    }

    #[tokio::test]
    async fn a_run_keeps_how_it_ended_and_what_it_printed() {
        let shop = Shop::with(
            &r#"{"actions":{"test":{"command":"PWD; printf '\\033[31mred\\033[0m\\n'; echo $NB_PROJECT_ROOT; exit 3","folder":"in"}}}"#
                .replace("PWD", if cfg!(windows) { "pwd -W" } else { "pwd" }),
        );
        shop.agree("test");
        assert!(shop.start("test").await.unwrap_err().to_string().contains("no folder `in`"));
        std::fs::create_dir(shop.place.root.join("in")).unwrap();
        shop.start("test").await.unwrap();
        let run = shop.until("test", |run| run.status != RunStatus::Running).await;
        assert_eq!((run.status, run.exit_code, run.process), (RunStatus::Failed, Some(3), None));
        let root = shop.place.root.display().to_string();
        assert!(run.output.ends_with(&format!("{}/in\nred\n{root}", root.replace('\\', "/"))), "{}", run.output);

        pty::close_shell(&shop.place.project.id, &run.id);
        assert_eq!(output(&run, 1), root);
    }

    #[tokio::test]
    async fn a_command_gets_the_projects_keys_and_nobody_reads_them_in_its_output() {
        let shop = Shop::with(r#"{"actions":{"test":"echo \"DB_PASSWORD=$DB_PASSWORD\"; echo \"key: $SHOP_KEY.\""}}"#);
        let project = &shop.place.project.id;
        let service = crate::project_keys::own_service(project);
        for (name, value) in [("SHOP_KEY", "sk-test-4711"), ("DB_PASSWORD", "p4ssw0rd&Qr7Lp2wTz")] {
            crate::keychain_vault::store_keychain_secret(&service, name, value, None, None, None, None).await.unwrap();
            crate::project_keys::link(project, name).unwrap();
        }
        shop.agree("test");
        shop.start("test").await.unwrap();
        let run = shop.until("test", |run| run.status == RunStatus::Ok).await;
        assert!(run.output.ends_with("key: [REDACTED:SHOP_KEY]."), "{}", run.output);
        let read = output(&run, 9);
        assert!(!read.contains("sk-test") && !read.contains("Qr7") && !run.output.contains("Qr7"), "its tab still shows them: {read}");
        let keys = keys_of(&run.id);
        let address = |url: &str| address_without_keys(url.into(), &keys);
        assert_eq!(address("http://localhost:87/hooks/sk-test-4711?a=1"), "http://localhost:87/");
        assert_eq!(address("http://localhost:87/shop?a=1"), "http://localhost:87/shop?a=1");

        // Files from someone else don't get it.
        shop.state.store.mark_outside_copy(project, &shop.place.root.display().to_string()).unwrap();
        shop.agree("test");
        shop.start("test").await.unwrap();
        let run = shop.until("test", |run| run.status == RunStatus::Ok).await;
        assert!(run.output.ends_with("key: ."), "{}", run.output);
        // Nor does what an agent runs in there, by whatever name.
        let ask = |secrets: Vec<(&str, &str)>, cwd: &Path| crate::keychain_vault::SecretRunReq {
            secrets: secrets
                .into_iter()
                .map(|(service, name)| crate::keychain_vault::SecretEnvBinding {
                    service: service.into(),
                    account: name.into(),
                    env_var: name.into(),
                })
                .collect(),
            thread_id: None,
            lane_id: None,
            command: "true".into(),
            cwd: Some(cwd.display().to_string()),
            timeout_secs: None,
        };
        let inside = shop.place.root.join("src");
        std::fs::create_dir_all(&inside).unwrap();
        let said = crate::project_keys::prepare(&shop.state, &mut ask(vec![("shared", "A")], &inside)).unwrap_err();
        assert!(said.to_string().contains("someone who can't write"), "{said:#}");
        let said = crate::project_keys::prepare(&shop.state, &mut ask(vec![(&service, "SHOP_KEY")], Path::new("/tmp"))).unwrap_err();
        assert!(said.to_string().contains("another project"), "{said:#}");
        crate::project_keys::prepare(&shop.state, &mut ask(vec![("shared", "A")], Path::new("/tmp"))).unwrap();

        crate::project_keys::forget(project).await;
        assert!(crate::project_keys::of(project).is_empty() && crate::project_keys::values(project).await.is_empty());
        let left = nb_core::keychain::read(&format!("nb-code-project-{project}"), None).unwrap();
        assert_eq!(left, None, "a key of its own goes with the project");
    }

    #[tokio::test]
    async fn as_long_as_an_action_runs_in_a_strangers_copy_new_files_ask_again() {
        let shop = Shop::with(r#"{"actions":{"dev":"sleep 300"}}"#);
        let root = &shop.place.root;
        let git = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(root).status().unwrap().success();
        let who = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        assert!(git(&["init", "-q"]) && git(&[&who[..], &["commit", "-q", "--allow-empty", "-m", "theirs"]].concat()));
        shop.state.store.mark_outside_copy(&shop.place.project.id, &root.display().to_string()).unwrap();
        // Git's log only has what was made here. A first line like this is from elsewhere.
        let log = root.join(".git/logs/HEAD");
        std::fs::write(&log, std::fs::read_to_string(&log).unwrap().replace("commit (initial)", "checkout")).unwrap();
        nb_core::outside::allow_commands(root, nb_core::outside::came_last(root)).unwrap();
        let asks = || !nb_providers::outside_commands::outside_copies_run("git pull", root).is_empty();
        assert!(!asks());
        shop.agree("dev");
        shop.start("dev").await.unwrap();
        assert!(asks());
        stop(&shop.place.run_id("dev")).await;
        assert!(!asks());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn starting_again_replaces_the_run_and_stopping_leaves_nothing_behind() {
        // Others run the same test on this computer.
        let own = std::process::id();
        let shop = Shop::with(&format!(r#"{{"actions":{{"run":"set -m; sleep 401.3{own} & sleep 402.3{own}"}}}}"#));
        shop.agree("run");
        let (first, second) = tokio::join!(shop.start("run"), shop.start("run"));
        assert_ne!(first.unwrap().process, None);
        let second = second.unwrap();
        assert_eq!(shop.now("run").started_at, second.started_at);
        assert_eq!(lock(&RUNNING).values().filter(|running| running.root == shop.place.root).count(), 1);
        for _ in 0..3000 {
            if is_running(&format!("^sleep 401.3{own}")) && is_running(&format!("^sleep 402.3{own}")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        stop(&second.id).await;
        let run = shop.now("run");
        assert_eq!((run.status, run.exit_code), (RunStatus::Stopped, None));
        assert!(!is_running(&format!("^sleep 40[12].3{own}")));
    }

    #[tokio::test]
    async fn the_address_of_a_web_server_is_known_once_it_answers() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let file = |url: &str| {
            let command = format!("echo '  Local:   http://127.0.0.1:{free}/app/.'; sleep 403.3");
            json!({ "actions": { "run": { "command": command, "url": url } } }).to_string()
        };
        // Another server has the address the project names, so it isn't the one of this run.
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let shop = Shop::with(&file(&format!("http://127.0.0.1:{}/", other.local_addr().unwrap().port())));
        shop.agree("run");
        shop.start("run").await.unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(shop.now("run").url, None);
        let _server = std::net::TcpListener::bind(("127.0.0.1", free)).unwrap();
        let run = shop.until("run", |run| run.url.is_some()).await;
        assert_eq!(run.url.unwrap(), format!("http://127.0.0.1:{free}/app/"));
        end_in(&shop.place.root).await;
        assert_eq!(shop.now("run").url, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn what_a_crash_left_running_is_ended_and_a_setup_waits_to_run_again() {
        let shop = Shop::with(r#"{"actions":{"setup":"true","run":"true"}}"#);
        let nap = format!("sleep 404.3{}", std::process::id());
        let mut left = std::process::Command::new("/bin/bash").args(["-c", &format!("{nap} & wait")]).process_group(0).spawn().unwrap();
        use std::os::unix::process::CommandExt;
        for id in ["setup", "run"] {
            let mut run = note_run(&shop.place, shop.place.file().action(id).unwrap(), RunStatus::Running);
            run.process = (id == "run").then_some((left.id(), processes::started(left.id()).await.unwrap()));
            shop.state.store.save_action_run(&run).unwrap();
        }
        recover(&shop.state).await;
        assert_eq!(shop.now("setup").status, RunStatus::Waiting);
        assert_eq!(shop.now("run").status, RunStatus::Stopped);
        assert!(!is_running(&format!("^{nap}")));
        left.wait().unwrap();
    }

    #[test]
    fn settings_in_the_file_are_only_a_suggestion() {
        let shop = Shop::with(r#"{ "agent": { "model": "opus", "effort": "low" }, "supervision": "unsupervised" }"#);
        let before = shop.state.store.get_project(&shop.place.project.id).unwrap().unwrap();
        let listed = list_at(&shop.state, &shop.place);
        assert_eq!(listed["suggests"]["default_model"], "opus");
        assert_eq!(listed["suggests"]["autonomy_policy"], "full_bypass");
        assert_eq!(shop.state.store.get_project(&before.id).unwrap().unwrap().autonomy_policy, before.autonomy_policy);

        shop.write(r#"{ "agent": { "provider": "not-on-this-computer", "model": "x" } }"#);
        assert_eq!(list_at(&shop.state, &shop.place)["suggests"], Value::Null);
        shop.write("{}");
        assert_eq!(list_at(&shop.state, &shop.place)["suggests"], Value::Null);
    }

    #[test]
    fn output_reads_as_the_terminal_showed_it() {
        let raw = b"\x1b]0;title\x07\x1b[32mok\x1b[0m one\r\n10%\r 50%\r100% done\r\nkey sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789\r\n\x1b[2K\x1b[1Aend";
        let text = plain(raw);
        assert!(text.starts_with("ok one\n100% done\n") && text.ends_with("\nend"), "{text:?}");
        assert!(!text.contains("abcdefghijklmnop"), "{text}");
        assert_eq!(plain("fetching\r\n⠙\x1b[1G\x1b[0K⠹\x1b[1G\x1b[0K".as_bytes()), "fetching\n");
        assert_eq!(last_lines("a\nb\nc\n\n", 2, 100), "b\nc");
        assert_eq!(last_lines("first line\nlast", 5, 8), "last");
        assert_eq!(last_lines("", 5, 8), "");
    }

    #[test]
    fn an_address_is_read_from_what_servers_print() {
        let says = |text: &str| printed_address(text).unwrap_or_default();
        assert_eq!(says("  ➜  Local:   http://localhost:5173/\n  ➜  Network: http://10.0.0.2:5173/"), "http://localhost:5173/");
        assert_eq!(says("Serving HTTP on 0.0.0.0 port 8000 (http://0.0.0.0:8000/) ..."), "http://localhost:8000/");
        assert_eq!(says("listening on http://[::]:3000"), "http://localhost:3000");
        assert_eq!(says("docs at https://127.0.0.1:8443/docs?a=1."), "https://127.0.0.1:8443/docs?a=1");
        assert_eq!(says("see https://example.com and http://localhost.evil.com:1/"), "http://localhost");
    }
}
