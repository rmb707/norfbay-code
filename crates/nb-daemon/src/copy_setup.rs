//! Gets a new separate copy of a project ready before an agent works in it, and tidies up before it goes.
//!
//! What has to happen is written down when the copy is made, so a restart in between doesn't skip it. A copy
//! from before a project had a setup has nothing written down, and nobody waits for it.

use crate::code_host::quoted;
use crate::environments::Environment;
use crate::orchestrator::AppState;
use crate::project_actions::{self, Place, RUN_IT, WHOSE};
use crate::project_file::{self, Action, CLEANUP, ProjectFile, SETUP};
use anyhow::{Result, bail};
use nb_core::{ActionRun, Project, RunStatus, Thread};
use nb_core::{globs, inside};
use serde_json::json;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

const MOST_FILES: usize = 5_000;
const MOST_BYTES: u64 = 500 * 1024 * 1024;
/// As long as an agent's own question waits for an answer.
const ANSWER_WAIT: Duration = Duration::from_secs(30 * 60);
/// A cleanup that hangs must not keep its copy forever.
const CLEANUP_LIMIT: Duration = Duration::from_secs(10 * 60);
const NO: &str = "Go on without it";
/// Output shown to an agent.
const TOLD_LINES: usize = 40;

/// Several helpers often start at once, and each has a copy to set up.
static HELPERS: Semaphore = Semaphore::const_new(3);

/// Call this once a thread has a new copy: brings along the files it needs and starts the setup if the owner
/// agreed to it before. `ready` waits for the rest.
pub async fn prepare(state: &Arc<AppState>, thread: &Thread) {
    let place = match Place::of(state, &thread.project_id, Some(&thread.id)) {
        Ok(place) if place.thread_id.is_some() => place,
        Ok(_) => return,
        Err(e) => return tracing::warn!("a copy could not be set up: {e:#}"),
    };
    // Where its agent works somewhere else, the agent does that, or the project's own file for its container.
    if Environment::of(thread).is_elsewhere() {
        return;
    }
    let file = place.file();
    let brought = bring_files(&place, &wanted_in(state, &place, &file, Some(&thread.id))).await;
    for id in [SETUP, CLEANUP] {
        if let Some(action) = file.automatic(id) {
            project_actions::expect(state, &place, action);
        }
    }
    let setup = file.automatic(SETUP);
    if setup.is_none() && brought.is_empty() && file.problem.is_none() {
        return;
    }
    let text = match (&file.problem, setup) {
        (Some(problem), _) => format!("This copy was not set up. {problem}"),
        (None, Some(setup)) => format!("Setup of this copy: {}", setup.command),
        (None, None) => "Files were brought along to this copy".into(),
    };
    let details = json!({
        "kind": "action_run",
        "run": setup.map(|setup| place.run_id(&setup.id)),
        "copied": brought.copied,
        "left_out": brought.left_out,
        "problem": file.problem,
    });
    state.say(&thread.id, &text, details);
    if setup.is_some_and(|setup| project_actions::agreed(state, &place, setup)) {
        let state = state.clone();
        tokio::spawn(async move { project_actions::start_expected(&state, &place, SETUP, place.sandbox(&state)).await });
    }
}

/// Waits until the copy a thread works in is ready, and asks the person first when they haven't agreed to its
/// setup yet. Returns what the agent has to know about it, once.
pub async fn ready(state: &Arc<AppState>, thread: &Thread) -> Result<Option<String>> {
    let Ok(place) = Place::of(state, &thread.project_id, Some(&thread.id)) else { return Ok(None) };
    if place.thread_id.is_none() {
        return Ok(None);
    }
    loop {
        let open = questions(state, &place);
        if !open.is_empty() {
            ask(state, &place, &open).await?;
            continue;
        }
        let Some(run) = project_actions::last_run(state, &place, SETUP) else { return Ok(None) };
        match run.status {
            RunStatus::Waiting if place.file().automatic(SETUP).is_none() => {
                project_actions::skip(state, &run.id);
            }
            RunStatus::Waiting => {
                project_actions::start_expected(state, &place, SETUP, place.sandbox(state)).await?;
            }
            RunStatus::Running => {
                state.set_thread_activity(&thread.id, "working", "Setting up this copy…");
                state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "thread_updated" }));
                project_actions::finished(state, &run.id).await;
            }
            _ if run.told => return Ok(None),
            _ => {
                project_actions::told(state, &run.id);
                return Ok(Some(report(&run)));
            }
        }
    }
}

/// The setup and the cleanup of a copy that the owner still has to decide about.
fn questions(state: &AppState, place: &Place) -> Vec<Action> {
    let waits = |id: &&str| project_actions::last_run(state, place, id).is_some_and(|run| run.status == RunStatus::Waiting);
    let file = place.file();
    let waiting = [SETUP, CLEANUP].into_iter().filter(waits).filter_map(|id| file.automatic(id));
    waiting.filter(|action| !project_actions::agreed(state, place, action)).cloned().collect()
}

async fn ask(state: &Arc<AppState>, place: &Place, open: &[Action]) -> Result<()> {
    let thread_id = place.thread_id.as_deref().unwrap_or_default();
    let ids: Vec<String> = open.iter().map(|action| place.run_id(&action.id)).collect();
    // The same question is answered by running it from the note or the list of actions.
    let settled = async {
        while questions(state, place) == open {
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    };
    let options = vec![RUN_IT.into(), NO.into()];
    let answer = tokio::select! {
        (_, answer) = crate::api::ask_in_chat(state, thread_id, question(open, place.from_outside(state)), options, None, ANSWER_WAIT) => answer,
        () = settled => return Ok(()),
    };
    match answer {
        Ok(Some(answer)) if answer.trim() == RUN_IT => {
            for action in open {
                project_actions::agree(state, place, action)?;
            }
        }
        Ok(Some(_)) => ids.iter().for_each(|id| project_actions::skip(state, id)),
        _ => bail!(
            "This copy of the project isn't set up yet, and nobody answered whether to run `{}`. Send your message again to be asked again.",
            open[0].command
        ),
    }
    Ok(())
}

/// The message box shows what comes after "run this command:" as a command.
fn question(open: &[Action], from_outside: bool) -> String {
    let whose = if from_outside { WHOSE } else { "" };
    let when = if open[0].id == CLEANUP { "Before this separate copy is removed" } else { "To set up this separate copy of the project" };
    let commands: Vec<String> = open.iter().map(Action::in_full).collect();
    format!("{whose}{when}, may NB Code run this command:\n\n{}", commands.join("\n\nand before the copy is removed\n"))
}

fn report(run: &ActionRun) -> String {
    let command = &run.command;
    let ended = match run.status {
        RunStatus::Ok => {
            return format!("[This separate copy of the project was set up with `{command}`, which finished without a problem.]");
        }
        RunStatus::Skipped => {
            return format!(
                "[The person chose not to run `{command}`, which sets up this separate copy of the project. What it installs may be missing.]"
            );
        }
        RunStatus::Stopped => "was stopped before it finished".to_string(),
        _ => format!("failed with code {}", run.exit_code.unwrap_or(-1)),
    };
    let output = quoted(&format!("the output of {command}"), &project_actions::output(run, TOLD_LINES));
    format!(
        "[`{command}` sets up this separate copy of the project. It {ended}, so something may be missing. Fix that first if the task needs it. The end of its output:]\n{output}"
    )
}

/// Which files come along to a copy. Someone outside doesn't choose which secrets come to their files, and none come
/// where somebody else says what the agent does.
fn wanted_in(state: &AppState, place: &Place, file: &ProjectFile, thread_id: Option<&str>) -> Vec<String> {
    if thread_id.is_some_and(|id| state.store.is_from_outside(id)) {
        return Vec::new();
    }
    let project_root = Path::new(&place.project.workspace_root);
    if place.from_outside(state) { project_file::read(project_root, project_root).copy } else { file.copy.clone() }
}

/// The same for a helper of a thread, which has a copy of its own and nobody to ask. Returns what it has to know. A copy
/// that is thrown away has what is installed already, and nobody waits until it `sets_up`.
pub async fn ready_for_helper(
    state: &Arc<AppState>,
    project: &Project,
    thread_id: Option<&str>,
    copy: &str,
    sets_up: bool,
) -> Option<String> {
    let place = Place { project: project.clone(), root: PathBuf::from(copy), thread_id: None };
    let file = place.file();
    if project_actions::last_run(state, &place, SETUP).is_some() {
        return None;
    }
    bring_files(&place, &wanted_in(state, &place, &file, thread_id)).await;
    let setup = file.automatic(SETUP).filter(|_| sets_up)?;
    if !project_actions::agreed(state, &place, setup) {
        return Some(format!(
            "[This separate copy of the project is not set up: its owner hasn't agreed to `{}` yet. What it installs may be missing.]",
            setup.command
        ));
    }
    let _place_in_line = HELPERS.acquire().await;
    project_actions::expect(state, &place, setup);
    match project_actions::start_expected(state, &place, SETUP, place.sandbox(state)).await {
        Ok(run) => project_actions::finished(state, &run.id).await.map(|run| report(&run)),
        Err(e) => Some(format!("[This separate copy of the project could not be set up: {e:#}]")),
    }
}

/// Call this before a copy is removed: ends what still runs in it and runs the cleanup, if the owner agreed to
/// it. Whatever happens, the copy can go.
pub async fn tidy_up(state: &Arc<AppState>, project: &Project, thread_id: Option<&str>, copy: &str) {
    let place = Place { project: project.clone(), root: PathBuf::from(copy), thread_id: thread_id.map(String::from) };
    project_actions::end_in(&place.root).await;
    // What a container needs to clean up goes with it.
    if !matches!(place.container(state), Ok(None)) {
        return;
    }
    let file = place.file();
    let Some(cleanup) = file.automatic(CLEANUP).filter(|_| inside::is_dir(&place.root)) else { return };
    let say = |text: &str, details| {
        if let Some(thread_id) = thread_id {
            state.say(thread_id, text, details);
        }
    };
    if !project_actions::agreed(state, &place, cleanup) {
        let declined = project_actions::last_run(state, &place, CLEANUP).is_some_and(|run| run.status == RunStatus::Skipped);
        if !declined {
            say(&format!("The cleanup of this copy didn't run, because you haven't agreed to {}", cleanup.command), json!({}));
        }
        return;
    }
    let run = match project_actions::start(state, &place, CLEANUP, place.sandbox(state)).await {
        Ok(run) => run,
        Err(e) => return say(&format!("The cleanup of this copy didn't run: {e:#}"), json!({})),
    };
    say(&format!("Cleanup of this copy: {}", cleanup.command), json!({ "kind": "action_run", "run": run.id }));
    if tokio::time::timeout(CLEANUP_LIMIT, project_actions::finished(state, &run.id)).await.is_err() {
        project_actions::stop(&run.id).await;
    }
}

#[derive(Debug, Default)]
struct Brought {
    copied: Vec<String>,
    /// What wasn't, and why.
    left_out: Vec<(String, String)>,
}

impl Brought {
    fn is_empty(&self) -> bool {
        self.copied.is_empty() && self.left_out.is_empty()
    }
}

/// Copies the files a pattern names from the project folder, when the copy doesn't have them and Git ignores
/// them. Others would end up in the thread's next commit.
async fn bring_files(place: &Place, patterns: &[String]) -> Brought {
    let (from, to) = (PathBuf::from(&place.project.workspace_root), place.root.clone());
    let mut brought = Brought::default();
    let mut wanted: Vec<PathBuf> = Vec::new();
    for pattern in patterns {
        match globs::files(&from, pattern) {
            Ok(files) if files.is_empty() && !pattern.contains(['*', '?', '{']) => {
                brought.left_out.push((pattern.clone(), "It isn't in the project folder.".into()));
            }
            Ok(files) => wanted.extend(files.into_iter().filter(|file| to.join(file).symlink_metadata().is_err())),
            Err(e) => brought.left_out.push((pattern.clone(), format!("{e:#}"))),
        }
    }
    wanted.sort();
    wanted.dedup();
    let size: u64 = wanted.iter().filter_map(|file| from.join(file).metadata().ok()).map(|meta| meta.len()).sum();
    if wanted.len() > MOST_FILES || size > MOST_BYTES {
        let many = format!("{} files, {} MB", wanted.len(), size / 1024 / 1024);
        brought.left_out.push((many, "That is too much to copy each time. Install it in the setup instead.".into()));
        return brought;
    }
    let ignored = ignored(&to, &wanted).await;
    let copy = move || {
        for file in wanted {
            let name = file.display().to_string();
            if !ignored.contains(&name) {
                brought.left_out.push((name, "Git doesn't ignore it, so it would end up in a commit.".into()));
            } else if let Err(e) = copy_file(&from, &to, &file) {
                brought.left_out.push((name, format!("{e:#}")));
            } else {
                brought.copied.push(name);
            }
        }
        brought
    };
    tokio::task::spawn_blocking(copy).await.unwrap_or_default()
}

/// Tells which files of a copy were brought along and never changed. A copy that comes back gets them again.
pub fn comes_again(project: &Project, copy: &str) -> impl Fn(&Path) -> bool + use<> {
    let from = PathBuf::from(&project.workspace_root);
    let place = Place { project: project.clone(), root: PathBuf::from(copy), thread_id: None };
    let brought: HashSet<PathBuf> = place.file().copy.iter().flat_map(|pattern| globs::files(&from, pattern).unwrap_or_default()).collect();
    let copy = inside::real(&place.root).unwrap_or(place.root);
    move |file| {
        let Some(name) = inside::real(file).ok().and_then(|file| file.strip_prefix(&copy).ok().map(PathBuf::from)) else { return false };
        brought.contains(&name) && is_same(&from.join(&name), file).unwrap_or(false)
    }
}

fn is_same(one: &Path, other: &Path) -> std::io::Result<bool> {
    let (a, b) = (one.symlink_metadata()?, other.symlink_metadata()?);
    Ok(a.is_file() && b.is_file() && a.len() == b.len() && std::fs::read(one)? == std::fs::read(other)?)
}

pub(crate) fn copy_file(from: &Path, to: &Path, file: &Path) -> Result<()> {
    if !globs::without_links(to, file) {
        bail!("A link in the copy leads somewhere else.");
    }
    Ok(inside::place(&from.join(file))?.copy_to(&inside::place_to_write(&to.join(file))?)?)
}

/// Which of these files Git ignores in this folder.
async fn ignored(folder: &Path, files: &[PathBuf]) -> Vec<String> {
    let mut found = Vec::new();
    // Windows takes no more than 32,767 characters as arguments.
    for some in files.chunks(100) {
        let names: Vec<String> = some.iter().map(|file| file.display().to_string()).collect();
        let mut args = vec!["-c", "core.quotePath=false", "check-ignore", "--"];
        args.extend(names.iter().map(String::as_str));
        let said = crate::code_host::git(folder, &args).await.unwrap_or_default();
        found.extend(said.lines().map(String::from));
    }
    found
}
