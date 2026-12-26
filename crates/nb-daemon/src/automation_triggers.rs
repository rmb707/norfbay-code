//! Notices what automations wait for: files that change, pull requests, issues, failed checks, and other automations
//! that end. `webhooks` hears the rest.
//!
//! The first look only writes down what is there. What someone else wrote reaches the agent as a quote, and what
//! people without access to the repository do starts nothing unless the owner wants that.

use crate::code_host::{Active, Activity, CheckState, MainBranch, QUOTED_NOTE, quoted};
use crate::orchestrator::AppState;
use crate::pull_requests::{self, clipped};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, TimeDelta, Utc};
use nb_core::automation_events::MOST_WAITING;
use nb_core::globs;
use nb_core::{Automation, AutomationEvent, AutomationRun, AutomationThreadMode, News, Schedule, Wanted};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MOST_FILES: usize = 5_000;
/// How far the clock of this computer may be ahead of the one of the host.
const CLOCKS_DIFFER: TimeDelta = TimeDelta::minutes(15);
/// Files named to the agent.
const NAMED_FILES: usize = 50;
/// Of the reply another automation ended with.
const REPLY_CHARS: usize = 8_000;

/// How often GitHub is asked, for each automation that waits for something there.
const HOST_EVERY: Duration = Duration::from_secs(60);
/// After it couldn't be asked.
const HOST_AFTER_PROBLEM: Duration = Duration::from_secs(300);

/// Every watched file with its size and when it changed.
type Files = BTreeMap<PathBuf, (u64, i64)>;

#[derive(Serialize, Deserialize)]
struct SinceThen {
    since: DateTime<Utc>,
}

/// What one look leaves for the next, while NB Code runs.
#[derive(Default)]
pub struct Looks {
    /// Files that looked different the last time. They count once nobody writes to them any more.
    settling: HashMap<String, Files>,
    /// When the files of an automation were looked at last. Before the first time, that is when NB Code started.
    files_at: HashMap<String, DateTime<Utc>>,
    started: Started,
    ask_host_at: HashMap<String, Instant>,
}

struct Started(DateTime<Utc>);

impl Default for Started {
    fn default() -> Self {
        Self(Utc::now())
    }
}

/// Looks for what one automation waits for.
pub async fn look(state: &AppState, looks: &mut Looks, automation: &Automation, going: bool) -> Result<()> {
    match &automation.schedule {
        Schedule::Files { patterns } => {
            let last = looks.files_at.insert(automation.id.clone(), Utc::now()).unwrap_or(looks.started.0);
            let now = files(state, automation, patterns).await?;
            let by_runs = going || runs_changed_files(&state.store.list_automations()?, automation, last);
            look_at_files(state, looks, automation, now, by_runs)
        }
        schedule @ (Schedule::PullRequest { .. } | Schedule::Issue { .. } | Schedule::CheckFailed { .. }) => {
            let just_changed = automation.problem.is_none() && state.store.automation_watch::<serde_json::Value>(&automation.id)?.is_none();
            if !just_changed && looks.ask_host_at.get(&automation.id).is_some_and(|at| *at > Instant::now()) {
                // What the last time ended with still holds.
                return automation.problem.clone().map_or(Ok(()), |problem| Err(anyhow::Error::msg(problem)));
            }
            let looked = look_at_host(state, automation, schedule).await;
            let pause = if looked.is_ok() { host_every() } else { HOST_AFTER_PROBLEM.min(host_every() * 5) };
            looks.ask_host_at.insert(automation.id.clone(), Instant::now() + pause);
            looked
        }
        Schedule::After { automation_id, .. } => {
            let other = state.store.get_automation(automation_id)?;
            other.map(drop).context("The automation it waits for is gone. Choose another.")
        }
        Schedule::Webhook { .. } | Schedule::Interval { .. } | Schedule::Daily { .. } => Ok(()),
    }
}

/// The checks make it shorter.
fn host_every() -> Duration {
    std::env::var("NB_AUTOMATION_HOST_MS").ok().and_then(|ms| ms.parse().ok()).map_or(HOST_EVERY, Duration::from_millis)
}

pub async fn files(state: &AppState, automation: &Automation, patterns: &[String]) -> Result<Files> {
    let project = state.store.get_project(&automation.project_id)?.context("This project is gone.")?;
    let (root, patterns) = (PathBuf::from(project.workspace_root), patterns.to_vec());
    tokio::task::spawn_blocking(move || {
        if !root.is_dir() {
            bail!("There is no folder at {} on this computer.", root.display());
        }
        let mut found = Files::new();
        for pattern in &patterns {
            for file in globs::files(&root, pattern)? {
                let Ok(meta) = root.join(&file).symlink_metadata() else { continue };
                let changed = meta.modified().map(|at| DateTime::<Utc>::from(at).timestamp_micros()).unwrap_or(0);
                found.insert(file, (meta.len(), changed));
            }
        }
        if found.len() > MOST_FILES {
            bail!("The patterns name more than {MOST_FILES} files. Name fewer.");
        }
        Ok(found)
    })
    .await?
}

/// Whether files can have changed since `last` because of a run that mustn't start this automation: one of its own, or
/// one that itself began with changed files. Two that write what the other waits for would go on for ever.
fn runs_changed_files(all: &[Automation], automation: &Automation, last: DateTime<Utc>) -> bool {
    fn begins_with_files(all: &[Automation], it: &Automation, depth: usize) -> bool {
        match &it.schedule {
            Schedule::Files { .. } => true,
            Schedule::After { automation_id, .. } if depth < all.len() => {
                all.iter().find(|other| other.id == *automation_id).is_some_and(|other| begins_with_files(all, other, depth + 1))
            }
            _ => false,
        }
    }
    all.iter()
        .filter(|it| {
            it.id == automation.id
                || (it.project_id == automation.project_id && it.thread_mode != AutomationThreadMode::Copy && begins_with_files(all, it, 0))
        })
        .flat_map(|it| &it.runs)
        .any(|run| run.status == "running" || run.ended_at.is_some_and(|at| at >= last))
}

/// What changed `by_runs` is only taken note of.
fn look_at_files(state: &AppState, looks: &mut Looks, automation: &Automation, now: Files, by_runs: bool) -> Result<()> {
    let id = &automation.id;
    let before = state.store.automation_watch::<Files>(id)?.filter(|_| !by_runs);
    let settling = looks.settling.remove(id);
    let Some(before) = before else {
        state.store.hear(id, &News::default(), Some(&now))?;
        return Ok(());
    };
    if now == before {
        return Ok(());
    }
    if settling.as_ref() != Some(&now) {
        looks.settling.insert(id.clone(), now);
        return Ok(());
    }
    let events = vec![files_changed(&before, &now)];
    state.store.hear(id, &News { events, known: vec![] }, Some(&now))?;
    Ok(())
}

fn files_changed(before: &Files, now: &Files) -> AutomationEvent {
    let state = |file: &PathBuf| match (before.get(file), now.get(file)) {
        (None, _) => Some("added"),
        (_, None) => Some("removed"),
        (then, now) => (then != now).then_some("changed"),
    };
    let all: std::collections::BTreeSet<&PathBuf> = before.keys().chain(now.keys()).collect();
    let changed: Vec<(&PathBuf, &str)> = all.into_iter().filter_map(|file| Some((file, state(file)?))).collect();
    file_event(&changed, Utc::now())
}

pub fn file_event(changed: &[(&PathBuf, &str)], at: DateTime<Utc>) -> AutomationEvent {
    let (first, how) = changed.first().map_or((String::new(), "changed"), |(file, how)| (file.display().to_string(), *how));
    let why = match changed.len() - 1 {
        0 => format!("{first} was {how}"),
        more => format!("{first} and {more} more {} changed", if more == 1 { "file" } else { "files" }),
    };
    let mut lines: Vec<String> = changed.iter().take(NAMED_FILES).map(|(file, how)| format!("{how}: {}", file.display())).collect();
    if changed.len() > NAMED_FILES {
        lines.push(format!("and {} more", changed.len() - NAMED_FILES));
    }
    AutomationEvent {
        key: format!("files:{}", at.timestamp_micros()),
        at,
        why,
        text: format!("Files of this project changed:\n{}", quoted("names of files", &lines.join("\n"))),
        pull_request: None,
    }
}

async fn look_at_host(state: &AppState, automation: &Automation, schedule: &Schedule) -> Result<()> {
    let project = state.store.get_project(&automation.project_id)?.context("This project is gone.")?;
    let (host, repo) = pull_requests::site_of(state, &project).await.map_err(|problem| anyhow::anyhow!("{problem}"))?;
    let activity = host.activity(&repo).await.map_err(|problem| anyhow::anyhow!("{problem}"))?;
    let known = state.store.known_events(&automation.id)?;
    let Some(watch) = state.store.automation_watch::<SinceThen>(&automation.id)? else {
        let known = there_before(&activity);
        state.store.hear(&automation.id, &News { events: vec![], known }, Some(&SinceThen { since: Utc::now() - CLOCKS_DIFFER }))?;
        return Ok(());
    };
    let (happened, mut known) = news(schedule, &activity, &known, watch.since);
    let mut events = Vec::new();
    let pushed = if happened.is_empty() { HashSet::new() } else { commits_of_runs(state, automation, &project).await };
    let room = MOST_WAITING.saturating_sub(state.store.waiting_events(&automation.id)?);
    // The host names what changed last first.
    for happening in happened.into_iter().rev() {
        // It would start itself again and again with what it pushes. A check that fails on that is news, though.
        if matches!(happening.about, About::Pull(pull) if happening.key == commit(pull) && pushed.contains(&pull.head)) {
            known.push(happening.key);
        } else if events.len() < room {
            events.push(happening.event(state).await);
        }
    }
    if !events.is_empty() || !known.is_empty() {
        state.store.hear(&automation.id, &News { events, known }, None::<&()>)?;
    }
    Ok(())
}

/// The commits made by runs that mustn't start this automation: its own, and those of others that start with new commits
/// too, which would answer each other for ever. Git writes down when each was checked out in a folder, and the person can
/// work in the same one before and after.
async fn commits_of_runs(state: &AppState, automation: &Automation, project: &nb_core::Project) -> HashSet<String> {
    let mut all = state.store.list_automations().unwrap_or_default();
    all.retain(|it| {
        it.id == automation.id || (it.project_id == project.id && matches!(it.schedule, Schedule::PullRequest { new_commits: true, .. }))
    });
    let mut went_on: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
    for run in all.iter().flat_map(|it| &it.runs) {
        let Some(Ok(Some(thread))) = run.thread_id.as_ref().map(|id| state.store.get_thread(id)) else { continue };
        let folder = thread.worktree_path.unwrap_or_else(|| project.workspace_root.clone());
        went_on.entry(folder).or_default().push((run.at.timestamp(), run.ended_at.unwrap_or_else(Utc::now).timestamp()));
    }
    let mut commits = HashSet::new();
    for (folder, times) in went_on {
        let log =
            crate::code_host::git(Path::new(&folder), &["log", "-g", "--date=unix", "--format=%H %gd", "HEAD"]).await.unwrap_or_default();
        commits.extend(log.lines().filter_map(|line| {
            let (commit, at) = line.split_once(" HEAD@{")?;
            let at: i64 = at.trim_end_matches('}').parse().ok()?;
            times.iter().any(|(from, to)| (*from..=*to).contains(&at)).then(|| commit.to_string())
        }));
    }
    commits
}

/// Something that happened to a pull request, an issue or the main branch.
pub struct Happening<'a> {
    pub key: String,
    pub why: String,
    pub about: About<'a>,
}

pub enum About<'a> {
    Pull(&'a Active),
    FailedPull(&'a Active),
    Issue(&'a Active),
    Main(&'a MainBranch),
}

fn opened(it: &Active) -> String {
    format!("opened:{}", it.url)
}

fn commit(it: &Active) -> String {
    format!("commit:{}:{}", it.url, it.head)
}

fn draft(it: &Active) -> String {
    format!("draft:{}", it.url)
}

fn failed(head: &str) -> String {
    format!("failed:{head}")
}

/// Changes with the title, the labels and each edit of the text. Comments leave it alone.
fn contents(it: &Active) -> String {
    let mut labels = it.labels.clone();
    labels.sort();
    let told = serde_json::json!([it.title, labels, it.edited_at]).to_string();
    let digest = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(told));
    format!("contents:{}:{}", it.url, &digest[..16])
}

/// What starts nothing, because it was there when the automation was turned on.
fn there_before(activity: &Activity) -> Vec<String> {
    let mut known = Vec::new();
    for pull in &activity.pulls {
        known.push(if pull.draft { draft(pull) } else { opened(pull) });
        known.push(commit(pull));
        known.extend((pull.checks == Some(CheckState::Failed)).then(|| failed(&pull.head)));
    }
    known.extend(activity.issues.iter().flat_map(|issue| [opened(issue), contents(issue)]));
    known.extend(activity.main.iter().filter(|main| main.checks == Some(CheckState::Failed)).map(|main| failed(&main.head)));
    known
}

/// What is new since the automation was turned on, and the keys of what is only noticed now but is older.
pub fn news<'a>(
    schedule: &Schedule,
    activity: &'a Activity,
    known: &HashSet<String>,
    since: DateTime<Utc>,
) -> (Vec<Happening<'a>>, Vec<String>) {
    let (mut happened, mut only_known) = (Vec::new(), Vec::new());
    let mut tell = |key: String, starts: bool, why: String, about: About<'a>| {
        if known.contains(&key) {
            return false;
        }
        if starts {
            happened.push(Happening { key, why, about });
        } else {
            only_known.push(key);
        }
        starts
    };
    match schedule {
        Schedule::PullRequest { opened: on_open, new_commits, everyone } => {
            for pull in &activity.pulls {
                // A draft counts once it's ready.
                if pull.draft {
                    tell(draft(pull), false, String::new(), About::Pull(pull));
                    continue;
                }
                let allowed = pull.trusted || *everyone;
                let seen = known.contains(&opened(pull));
                let is_new = !seen && (pull.created_at > since || known.contains(&draft(pull)));
                let told = tell(opened(pull), is_new && *on_open && allowed, format!("#{} was opened", pull.number), About::Pull(pull));
                // The commits it was opened with aren't news of their own.
                let pushed = seen || (!is_new && pull.committed_at.is_some_and(|at| at > since));
                let starts = pushed && !told && *new_commits && allowed;
                tell(commit(pull), starts, format!("#{} got new commits", pull.number), About::Pull(pull));
            }
        }
        Schedule::Issue { opened: on_open, changed, everyone } => {
            for issue in &activity.issues {
                let allowed = issue.trusted || *everyone;
                let seen = known.contains(&opened(issue));
                let is_new = !seen && issue.created_at > since;
                tell(opened(issue), is_new && *on_open && allowed, format!("Issue #{} was opened", issue.number), About::Issue(issue));
                let edited = seen || (!is_new && issue.edited_at.is_some_and(|at| at > since));
                let starts = edited && *changed && allowed;
                tell(contents(issue), starts, format!("Issue #{} was changed", issue.number), About::Issue(issue));
            }
        }
        Schedule::CheckFailed { pull_requests, main_branch, everyone } => {
            let failing = |checks: Option<CheckState>| checks == Some(CheckState::Failed);
            for pull in activity.pulls.iter().filter(|pull| failing(pull.checks)) {
                let starts = *pull_requests && (pull.trusted || *everyone);
                tell(failed(&pull.head), starts, format!("Checks of #{} failed", pull.number), About::FailedPull(pull));
            }
            if let Some(main) = activity.main.as_ref().filter(|main| failing(main.checks)) {
                tell(failed(&main.head), *main_branch, format!("Checks of {} failed", main.name), About::Main(main));
            }
        }
        _ => {}
    }
    (happened, only_known)
}

impl Happening<'_> {
    /// With what the agent needs to know about it. Without a connection that is its address.
    pub async fn event(self, state: &AppState) -> AutomationEvent {
        let mut pull_request = None;
        let text = match self.about {
            About::Pull(pull) | About::FailedPull(pull) => {
                pull_request = Some(pull.url.clone());
                match pull_requests::read(state, &pull.url, Duration::ZERO).await {
                    Ok(read) if matches!(self.about, About::FailedPull(_)) => {
                        format!("{}\n\n{}", pull_requests::overview_text(&read), pull_requests::checks_text(state, &read).await)
                    }
                    Ok(read) => pull_requests::overview_text(&read),
                    Err(_) => quoted(&format!("the title of #{} by {}", pull.number, pull.author), &pull.title),
                }
            }
            About::Issue(issue) => match pull_requests::issue(state, &issue.url).await {
                Ok(read) => format!("{}\n\n{}", issue.url, pull_requests::issue_text(&read)),
                Err(_) => format!("{}\n\n{}", issue.url, quoted(&format!("the title by {}", issue.author), &issue.title)),
            },
            About::Main(main) => format!("Checks failed for commit {} on the branch `{}`.", main.head, main.name),
        };
        AutomationEvent { key: self.key, at: Utc::now(), why: self.why, text, pull_request }
    }
}

/// Tells the automations that wait for this one how it ended.
pub fn tell_followers(state: &AppState, ended: &Automation, run: &AutomationRun, reply: &str) -> Result<()> {
    for follower in state.store.list_automations()? {
        let Schedule::After { automation_id, result } = &follower.schedule else { continue };
        if follower.enabled && *automation_id == ended.id && wanted(*result, &run.status) {
            let event = after_event(&ended.title, run, reply);
            let left_out = state.store.hear(&follower.id, &News { events: vec![event], known: vec![] }, None::<&()>)?;
            if left_out > 0 {
                tracing::warn!("automation {}: too many wait already, so the end of {} doesn't start it", follower.id, ended.id);
            }
        }
    }
    Ok(())
}

pub fn wanted(result: Wanted, status: &str) -> bool {
    match result {
        Wanted::Ok => status == "ok",
        Wanted::Failed => status == "failed",
        Wanted::Any => matches!(status, "ok" | "failed"),
    }
}

pub fn after_event(title: &str, run: &AutomationRun, reply: &str) -> AutomationEvent {
    let how = if run.status == "ok" { "finished" } else { "failed" };
    let mut text = format!("The automation “{title}” {how}.");
    if let Some(error) = &run.error {
        text += &format!("\n{}", quoted("why it failed", error));
    }
    if !reply.trim().is_empty() {
        text += &format!("\nIts last reply:\n{}", quoted(&format!("the automation {title}"), &clipped(reply, REPLY_CHARS)));
    }
    AutomationEvent {
        // A failed run that is done again and then goes well counts too.
        key: format!("after:{}:{}", run.at.timestamp_micros(), run.status),
        at: Utc::now(),
        why: format!("“{title}” {how}"),
        text,
        pull_request: None,
    }
}

/// What the agent gets: the prompt, and what happened.
pub fn message(prompt: &str, event: Option<&AutomationEvent>) -> String {
    let Some(event) = event else { return prompt.to_string() };
    let why = quoted("what happened", &event.why);
    format!("{prompt}\n\n[An automation sent this. Why now:]\n{why}\n\n{}\n\n{QUOTED_NOTE}", event.text)
}

/// Whether a path is one the patterns name.
pub fn names(patterns: &[String], path: &Path) -> Result<bool> {
    for pattern in patterns {
        if globs::compile(pattern)?.is_match(&path.display().to_string()) {
            return Ok(true);
        }
    }
    Ok(false)
}
