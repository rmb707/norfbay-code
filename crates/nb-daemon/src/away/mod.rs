//! Chats whose agent works on another computer: a rented machine, or one of the person's own.
//!
//! The chat keeps its own copy of the project here, and the other computer has the same one. Before a reply that one gets
//! what is new here. While the agent works and once more at the end, what it did comes back.

pub mod machines;
pub(crate) mod mirror;
#[cfg(all(test, unix))]
pub(crate) mod tests;

use crate::api::CutOffBy;
use crate::checkpoints::{git, git_line};
use crate::environments::{Environment, ssh};
use crate::orchestrator::{AppState, PendingResumeThread};
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
pub use mirror::has_terminal;
use mirror::{Mirror, Session, Taken};
use nb_core::outside::FROM_BOAT;
use nb_core::{Project, ProviderDriverKind, ProviderInstanceConfig, Thread};
use nb_providers::away::{Away, AwayKind, Courier, claude_home};
use serde_json::json;
use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{OwnedMutexGuard, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;

pub const ON_BOAT: &str = "boat";
/// What the names of the person's own computers start with, so that nobody takes one for a rented machine.
pub(crate) const OWN: &str = "ssh:";
/// How often changes are fetched while the agent works. A big project takes long to look through, and the agent needs that
/// machine too, so there it is less often.
const PAUSE: Duration = Duration::from_secs(30);
const LONGEST_PAUSE: Duration = Duration::from_secs(5 * 60);
/// How long something else that needs a chat's files waits for the last changes.
const PATIENCE: Duration = Duration::from_secs(90);
/// How often a computer that can't be reached is tried again, and for how long.
const TRY_AGAIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 20 });
const GIVE_UP: Duration = Duration::from_secs(60 * 60);
/// A connection that is lost again this soon doesn't come back by waiting.
const TOO_SOON: Duration = Duration::from_secs(120);
/// Instructions and attachments that are bigger stay here.
const LARGEST_FILE: u64 = 50 * 1024 * 1024;

#[derive(Default)]
pub struct Aways {
    pub machines: machines::Machines,
    /// A chat was put away, and what it had elsewhere can go.
    pub put_away: tokio::sync::Notify,
    /// Held as long as a chat's files are on their way.
    chats: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// When chats last went on by themselves after a lost connection.
    went_on: Mutex<HashMap<String, Instant>>,
}

pub fn is_on_boat(thread: &Thread) -> bool {
    thread.runs_on == ON_BOAT
}

fn is_remote(thread: &Thread) -> bool {
    matches!(Environment::of(thread), Environment::Ssh(_) | Environment::Boat)
}

/// The computer a chat works on, when that isn't this one.
enum Computer {
    Rented,
    Own(ssh::Way),
}

impl Computer {
    fn of(thread: &Thread) -> Self {
        match Environment::of(thread) {
            Environment::Ssh(way) => Self::Own(way),
            _ => Self::Rented,
        }
    }

    fn label(&self) -> &str {
        match self {
            Self::Rented => machines::LABEL,
            Self::Own(way) => &way.host,
        }
    }

    /// Whether it can still be used. Only a rented machine is ever taken away.
    async fn is_there(&self, state: &AppState, away: &Away) -> bool {
        match self {
            Self::Rented => state.away.machines.is_there(&away.name).await,
            Self::Own(_) => true,
        }
    }

    /// Looks for the machine anew next time.
    fn forget(&self, state: &AppState, project: &str) {
        if let Self::Rented = self {
            state.away.machines.forget(project);
        }
    }
}

/// Whether the files of a chat can go to another computer, or why not.
pub async fn can_go(thread: &Thread) -> Result<()> {
    let Some(copy) = &thread.worktree_path else {
        bail!("A chat needs a copy of its own to work on another computer. Give it one first.");
    };
    match filter_in_use(Path::new(copy)).await.as_deref() {
        None => Ok(()),
        Some("lfs") => bail!("This project keeps files in Git LFS, which chats on another computer can't use yet."),
        Some(other) => bail!("This project uses the Git filter `{other}`, which chats on another computer can't use yet."),
    }
}

/// A program that changes files on their way into a commit and back, such as LFS. The other computer doesn't have it, so
/// the wrong thing would be committed there.
async fn filter_in_use(copy: &Path) -> Option<String> {
    let top = PathBuf::from(git_line(copy, &["rev-parse", "--show-toplevel"]).await);
    let rules = git(&top, &["ls-files", "-z", "--", ":(glob)**/.gitattributes"], None, None).await.ok()?;
    let files = rules.split(|byte| *byte == 0).filter(|name| !name.is_empty()).map(|name| top.join(&*String::from_utf8_lossy(name)));
    files.filter_map(|file| std::fs::read_to_string(file).ok()).find_map(|text| {
        let mut words = text.lines().filter(|line| !line.trim_start().starts_with('#')).flat_map(str::split_whitespace);
        words.find_map(|word| word.strip_prefix("filter=")).map(String::from)
    })
}

/// What to say when a chat's folder there is gone and may have had more. Ask before what is known about it is put away.
fn lost(chat: &str, on: &Computer) -> String {
    let what = match on {
        Computer::Rented => "Its machine on Boat was stopped".to_string(),
        Computer::Own(way) => format!("Its folder on {} is gone", way.host),
    };
    let Some(at) = mirror::seen_at(chat) else {
        return format!("{what} before the last changes could be fetched, so they are lost.");
    };
    let at = at.with_timezone(&chrono::Local).format("%-I:%M:%S %p");
    format!("{what}. Everything up to {at} is here. Changes after that are lost.")
}

pub(crate) fn lock_of(state: &AppState, thread: &str) -> Arc<tokio::sync::Mutex<()>> {
    state.away.chats.lock().expect("chats lock").entry(thread.into()).or_default().clone()
}

/// A reply whose agent works on another computer.
pub struct Work {
    pub away: Away,
    ended: oneshot::Sender<()>,
    fetched: JoinHandle<()>,
}

impl Work {
    /// Waits until everything the agent did is here.
    pub async fn end(self) {
        let _ = self.ended.send(());
        let _ = self.fetched.await;
    }
}

/// Gets the computer and the files there ready for a reply.
pub async fn begin(state: &Arc<AppState>, thread: &Thread, project: &Project, by: &ProviderInstanceConfig, message: &str) -> Result<Work> {
    let on = Computer::of(thread);
    Environment::of(thread).check()?;
    can_go(thread).await?;
    let on_its_way = lock_of(state, &thread.id).lock_owned().await;
    // Looking for the machine forgets what was on one that is gone.
    let had_more = mirror::is_open(&thread.id).then(|| lost(&thread.id, &on));
    from_outside(state, thread, project)?;
    let mut tries = 0;
    let (mut away, taken) = loop {
        let away = get_ready(state, &on, thread, project).await?;
        state.set_thread_activity(&thread.id, "working", format!("Copying your changes to {}…", on.label()));
        match mirror(state, &thread.id, project, Some(by), &away, message)?.sync().await {
            Ok(taken) => break (away, taken),
            // It may have been stopped since the last reply.
            Err(_) if tries == 0 => {
                tries += 1;
                on.forget(state, &project.id);
            }
            Err(e) => return Err(e.context(format!("The files could not be copied to {}", on.label()))),
        }
    };
    // Not before that, because only now it is sure that the machine is still there.
    if let Some(cli) = by.driver.cli() {
        away.check_cli(cli.command).await?;
    }
    if let Some(line) = had_more.filter(|_| taken.missing) {
        say(state, &thread.id, &line, true);
    }
    tell(state, &thread.id, &taken, on.label());
    let (ended, end) = oneshot::channel();
    let keeper = Arc::new(Keeper {
        state: state.clone(),
        thread: thread.id.clone(),
        project: project.clone(),
        by: by.clone(),
        away: away.clone(),
        on,
        carrying: tokio::sync::Mutex::default(),
    });
    if by.driver.runs_in_nb_code() {
        let carrier = keeper.clone();
        away.courier = Some(Arc::new(Courier {
            carry: Box::new(move || Box::pin(carrier.clone().carry())),
            one_at_a_time: tokio::sync::Mutex::default(),
        }));
    }
    let fetched = tokio::spawn(async move {
        keeper.work_until(end).await;
        drop(on_its_way);
    });
    Ok(Work { away, ended, fetched })
}

/// What an agent writes elsewhere was not under anybody's eyes, so the project's own commands ask before they run it here. It is
/// still the owner's work and no stranger's, unless one wrote the files before.
pub fn from_outside(state: &AppState, thread: &Thread, project: &Project) -> Result<()> {
    let Some(copy) = &thread.worktree_path else { return Ok(()) };
    [top_of(copy)?, Path::new(copy)]
        .iter()
        .try_for_each(|folder| state.store.mark_outside_copy_of(&project.id, &folder.to_string_lossy(), FROM_BOAT))
}

/// Renting goes on when the person stops the reply, so nothing is left half made.
async fn get_ready(state: &Arc<AppState>, on: &Computer, thread: &Thread, project: &Project) -> Result<Away> {
    if let Computer::Own(way) = on {
        state.set_thread_activity(&thread.id, "working", format!("Connecting to {}…", way.host));
        return way.connect(&thread.id).await;
    }
    let (all, of, chat) = (state.clone(), project.clone(), thread.id.clone());
    let mut getting = tokio::spawn(async move { all.away.machines.ready(&of, &chat).await });
    loop {
        tokio::select! {
            away = &mut getting => return away.context("NB Code hit an internal error")?,
            () = tokio::time::sleep(Duration::from_millis(500)) => {
                if let Some(note) = state.away.machines.of(&project.id).and_then(|machine| machine.note) {
                    state.set_thread_activity(&thread.id, "working", format!("Boat: {note}"));
                }
            }
        }
    }
}

/// The whole copy of a chat. A project can be a folder in a larger repository, and Git works with all of that. Only once
/// `.git` tells which folder that is: whoever works there can put one in any other folder.
pub(crate) fn top_of(copy: &str) -> Result<&Path> {
    let copy = Path::new(copy);
    let is_top = |folder: &&Path| folder.join(".git").exists();
    let top = nb_core::outside::top_of(copy).map_or_else(|| copy.ancestors().find(is_top), |top| Some(top).filter(is_top));
    top.context("its copy is no Git folder")
}

/// `by` is the one who works there. Files also come back without it.
pub(crate) fn mirror(
    state: &Arc<AppState>,
    thread: &str,
    project: &Project,
    by: Option<&ProviderInstanceConfig>,
    away: &Away,
    message: &str,
) -> Result<Mirror> {
    // Read again, because the agent names its conversation while it works.
    let thread = state.store.get_thread(thread)?.context("this chat is gone")?;
    let copy = thread.worktree_path.clone().context("this chat has no copy of its own")?;
    let folder = top_of(&copy)?.to_path_buf();
    let (mut session, mut files) = (None, Vec::new());
    // On the person's own computer it has its own instructions, and its conversations stay there.
    if let Some(by) = by.filter(|p| p.driver == ProviderDriverKind::ClaudeCli && away.kind == AwayKind::Rented) {
        let home = claude_home(by).context("there is no home folder")?;
        files = instructions(&home.join("CLAUDE.md"));
        // The other computer names it, and a file is found by it.
        let id = crate::api::resumable_session(&thread, by).filter(|id| nb_providers::is_session_name(id));
        session = id.map(|id| Session { home, id });
    }
    files.extend(attachments(message));
    let (all, outside) = (state.clone(), [copy, folder.to_string_lossy().into_owned()]);
    // What the person agreed to run in this copy was about other files.
    let before_new = Arc::new(move || {
        outside.iter().try_for_each(|folder| {
            all.store.outside_copy_has_changed(folder)?;
            all.lsp.end_in(Path::new(folder));
            Ok(())
        })
    });
    let (branch, base) = (thread.branch, thread.worktree_base_branch);
    Ok(Mirror { away: away.clone(), project: project.id.clone(), folder, branch, base, session, files, before_new })
}

/// The person's own instructions, with the files they name.
fn instructions(first: &Path) -> Vec<PathBuf> {
    let mut found = vec![first.to_path_buf()];
    let mut at = 0;
    while let Some(file) = found.get(at).cloned() {
        at += 1;
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        for name in text.lines().filter_map(|line| line.trim().strip_prefix('@')).filter(|name| !name.contains(' ')) {
            let path = match (name.strip_prefix("~/"), std::env::home_dir()) {
                (Some(inside), Some(home)) => home.join(inside),
                _ => file.parent().unwrap_or(Path::new("/")).join(name),
            };
            if path.extension().is_some_and(|it| it == "md") && found.len() < 20 && !found.contains(&path) {
                found.push(path);
            }
        }
    }
    found
}

/// Files that were added to the message. NB Code keeps those in its own folder.
pub(crate) fn attachments(message: &str) -> BTreeSet<PathBuf> {
    let folder = nb_core::nb_home_dir().join("attachments");
    let start = folder.to_string_lossy();
    let ends = |c: char| c.is_whitespace() || matches!(c, ')' | '"' | '\'' | '`' | '>' | ']');
    let named = message.match_indices(&*start).filter_map(|(at, _)| message[at..].split(ends).next()).map(PathBuf::from);
    let is_sent = |path: &PathBuf| std::fs::metadata(path).is_ok_and(|about| about.is_file() && about.len() <= LARGEST_FILE);
    named.filter(|path| !path.components().any(|step| step == Component::ParentDir)).filter(is_sent).collect()
}

/// Says what became of changes that didn't fit together. The agent hears it with the next message.
fn tell(state: &AppState, thread: &str, taken: &Taken, place: &str) {
    let list = |names: &[String]| names.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ");
    let mut lines = Vec::new();
    if !taken.conflicts.is_empty() {
        lines.push(format!(
            "Changed here and on {place} at the same time: {}. Both versions are in the file now, with markers around them.",
            list(&taken.conflicts)
        ));
    }
    for (name, own) in &taken.beside {
        lines.push(format!("Changed here and on {place} at the same time: `{name}`. The version from {place} is `{own}`."));
    }
    if !taken.kept.is_empty() {
        lines.push(format!("Changed on one side and deleted on the other: {}. The changed version is kept.", list(&taken.kept)));
    }
    if !taken.apart.is_empty() {
        lines.push(format!(
            "Only on {place}: {}. A file of yours that isn't part of the project has that name here, so yours was left as it is.",
            list(&taken.apart)
        ));
    }
    if !taken.private.is_empty() {
        lines.push(format!(
            "Git no longer ignores {}, because a `.gitignore` was changed on {place}. NB Code still doesn't send that to {place}.",
            list(&taken.private)
        ));
    }
    for (branch, own) in &taken.renamed {
        lines.push(format!("The branch `{branch}` can't have the commits from {place} here. They are on the branch `{own}`."));
    }
    match taken.stashes {
        0 => {}
        1 => lines.push("What the agent put away with `git stash` came along.".into()),
        many => lines.push(format!("What the agent put away with `git stash` came along, {many} entries.")),
    }
    for line in lines {
        say(state, thread, &line, true);
    }
}

pub fn say(state: &AppState, thread: &str, line: &str, is_for_the_agent: bool) {
    state.say(thread, line, json!({ "kind": "boat" }));
    if is_for_the_agent {
        state.tell_later(thread, format!("[NB Code: {}]", harmless(line)));
    }
}

/// Files there can have any name. In a message, one that looks like a link to a file of this computer would bring that along.
fn harmless(line: &str) -> String {
    let line: String = line.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let mut line = line.replace("file://", "file:/ /");
    for start in ["(/", "(</", "(`/"] {
        line = line.replace(start, &start.replace('(', "( "));
    }
    line
}

/// Waits until nothing of a chat is on its way from another computer any more.
pub async fn arrived(state: &AppState, thread: &str) -> Result<OwnedMutexGuard<()>> {
    let late = "The last changes of this chat are still on their way. Try again in a moment.";
    tokio::time::timeout(PATIENCE, lock_of(state, thread).lock_owned()).await.context(late)
}

/// Does that, and fetches changes that nobody could fetch at the end of a reply. Call this before anything else happens to
/// the files of a chat, but not while its reply runs. An error says that there are more
/// on the other computer.
pub async fn settle(state: &Arc<AppState>, thread: &Thread) -> Result<()> {
    let _on_its_way = arrived(state, &thread.id).await?;
    if matches!(Environment::of(thread), Environment::Container { .. }) {
        return crate::environments::settle(state, thread).await;
    }
    // A copy that was deleted needs nothing any more.
    if !(mirror::is_open(&thread.id) || mirror::had_terminal(&thread.id))
        || !thread.worktree_path.as_ref().is_some_and(|folder| Path::new(folder).exists())
    {
        return Ok(());
    }
    let on = Computer::of(thread);
    let line = lost(&thread.id, &on);
    let fetch = async {
        let project = state.store.get_project(&thread.project_id)?.context("its project is gone")?;
        let by = state.find_provider(&thread.provider_id);
        let found = match &on {
            Computer::Rented => state.away.machines.find(&project, &thread.id).await?,
            Computer::Own(way) => Some(way.connect(&thread.id).await?),
        };
        match found {
            Some(away) => mirror(state, &thread.id, &project, by.as_ref(), &away, "")?.take(true).await,
            None => mirror(state, &thread.id, &project, by.as_ref(), &machines::gone(&thread.id), "")?.give_up().await,
        }
    };
    let fetched = tokio::time::timeout(PATIENCE, fetch).await.unwrap_or_else(|_| Err(anyhow!("It takes too long.")));
    let taken = fetched.with_context(|| format!("The last changes of this chat are still on {} and can't be fetched now", on.label()))?;
    if taken.missing {
        say(state, &thread.id, &line, true);
    }
    tell(state, &thread.id, &taken, on.label());
    if !thread.worktree_path.as_ref().is_some_and(|folder| crate::pty::has_shell_in(Path::new(folder))) {
        mirror::terminal_is_closed(&thread.id);
    }
    Ok(())
}

/// Takes what a chat had on the person's own computer away. `top` is its whole copy here.
pub async fn leave(state: &AppState, chat: &str, project: &str, top: PathBuf, way: &ssh::Way) -> Result<()> {
    let _on_its_way = arrived(state, chat).await?;
    if top.exists() && (mirror::is_open(chat) || mirror::had_terminal(chat)) {
        bail!("it has changes that are not here yet");
    }
    if !mirror::notes_file(chat).exists() {
        return Ok(());
    }
    mirror::leave(&way.connect(chat).await?, project, &top).await
}

/// Fetches what an agent did there when nobody could at the end of its reply, such as when NB Code was closed. The machine
/// is stopped soon if nobody uses it.
pub fn watch(state: Arc<AppState>) {
    tokio::spawn(async move {
        tokio::time::sleep(PAUSE).await;
        loop {
            fetch_what_is_left(&state).await;
            tokio::time::sleep(LONGEST_PAUSE).await;
        }
    });
}

pub(crate) async fn fetch_what_is_left(state: &Arc<AppState>) {
    for chat in mirror::open_chats() {
        let Ok(Some(thread)) = state.store.get_thread(&chat) else { continue };
        let is_at_work = state.is_busy(&chat) || crate::going_on::what(state, &chat).is_some() || lock_of(state, &chat).try_lock().is_err();
        if !is_at_work && let Err(e) = settle(state, &thread).await {
            tracing::warn!("the last changes of {chat} are still on another computer: {e:#}");
        }
    }
}

/// Call this before a chat goes on here. What can't be fetched now comes later.
pub async fn bring_back(state: &Arc<AppState>, thread: &Thread) {
    // A reply that is at work there fetches everything itself when it ends.
    let is_at_work = is_remote(thread) && state.turn_runs(&thread.id);
    if !is_at_work && let Err(e) = settle(state, thread).await {
        say(state, &thread.id, &format!("{e:#}"), true);
    }
}

/// What the line is called that tells the person that the work waits for the connection.
pub const WAITING: &str = "connection_checkpoint";

/// Goes on with a reply whose connection was lost, once the machine can be reached again. Not if the person does
/// something in the chat before that. `since` is when it began to wait, if NB Code was closed meanwhile.
pub fn go_on_when_back(
    state: Arc<AppState>,
    project: Project,
    cut_off: PendingResumeThread,
    message: String,
    since: Option<DateTime<Utc>>,
) {
    let chat = cut_off.thread_id.clone();
    let Ok(Some(thread)) = state.store.get_thread(&chat) else { return };
    let on = Computer::of(&thread);
    let is_lost = format!("The connection to {} was lost", on.label());
    let lost_at = since.unwrap_or_else(Utc::now).timestamp_millis() - 60_000;
    let went_on = state.away.went_on.lock().expect("went_on lock").get(&chat).copied();
    if went_on.is_some_and(|at| at.elapsed() < TOO_SOON) {
        state.say(&chat, "The connection was lost again right away. Send a message to go on.", json!({ "kind": "boat" }));
        state.set_thread_activity(&chat, "error", is_lost);
        return;
    }
    if since.is_none() {
        let details = json!({ "kind": WAITING, "goes_on": &cut_off, "message": &message });
        state.say(&chat, "The work goes on by itself once the connection is back.", details);
    }
    let so_far = state.store.count_after_message(&chat, &message).unwrap_or_default();
    crate::going_on::start(
        &state.clone(),
        &cut_off.thread_id.clone(),
        format!("Waiting for the connection to {}…", on.label()),
        async move {
            let began = Instant::now();
            loop {
                tokio::time::sleep(TRY_AGAIN).await;
                let is_same = state.store.count_after_message(&chat, &message).is_ok_and(|count| count == so_far);
                let waits =
                    state.store.get_thread(&chat).ok().flatten().is_some_and(|thread| is_remote(&thread) && thread.status == "active");
                if !is_same || !waits || state.is_busy(&chat) {
                    if !state.is_busy(&chat) {
                        state.clear_thread_activity(&chat);
                    }
                    return;
                }
                if began.elapsed() > GIVE_UP {
                    state.say(&chat, "The connection did not come back for an hour. Send a message to go on.", json!({ "kind": "boat" }));
                    state.set_thread_activity(&chat, "error", is_lost);
                    return;
                }
                on.forget(&state, &project.id);
                let back = match &on {
                    Computer::Rented => state.away.machines.ready(&project, &chat).await,
                    Computer::Own(way) => way.connect(&chat).await,
                };
                if back.is_ok() {
                    break;
                }
            }
            state.away.went_on.lock().expect("went_on lock").insert(chat, Instant::now());
            crate::api::resume_chat(&state, cut_off, lost_at, CutOffBy::LostConnection).await;
        },
    );
}

struct Keeper {
    state: Arc<AppState>,
    thread: String,
    project: Project,
    by: ProviderInstanceConfig,
    away: Away,
    on: Computer,
    /// Held while files are on their way. One that was begun is finished, also when nobody waits for it any more.
    carrying: tokio::sync::Mutex<()>,
}

impl Keeper {
    /// Makes both folders the same while a model of NB Code works, whose other tools change the files here.
    async fn carry(self: Arc<Self>) -> Result<()> {
        let carried = tokio::spawn(async move {
            let _one_at_a_time = self.carrying.lock().await;
            let taken = self.mirror()?.sync().await.with_context(|| format!("The files could not be copied to {}", self.on.label()))?;
            tell(&self.state, &self.thread, &taken, self.on.label());
            Ok(())
        });
        carried.await.context("NB Code hit an internal error")?
    }

    /// Ends the reply when its machine is being stopped, so that it goes on with another one.
    fn check_machine(&self) {
        if let Computer::Own(_) = self.on {
            return;
        }
        let (state, away) = (self.state.clone(), self.away.clone());
        tokio::spawn(async move {
            if !state.away.machines.is_there(&away.name).await {
                away.gone.notify_one();
            }
        });
    }

    /// Fetches what the agent did now and then, and once more after its reply. That also ends when it is stopped.
    async fn work_until(&self, end: oneshot::Receiver<()>) {
        self.check_machine();
        let finished = tokio::select! {
            finished = end => finished.is_ok(),
            () = self.fetch_now_and_then() => unreachable!("it never ends"),
            () = self.keep_machine() => unreachable!("it never ends"),
        };
        if finished {
            self.state.set_thread_activity(&self.thread, "working", "Bringing the changes here…");
        }
        let _nothing_else = self.carrying.lock().await;
        let line = lost(&self.thread, &self.on);
        let mut fetched = self.fetch(true).await;
        for wait in [2, 10] {
            if fetched.is_ok() || !self.on.is_there(&self.state, &self.away).await {
                break;
            }
            tokio::time::sleep(Duration::from_secs(wait)).await;
            fetched = self.fetch(true).await;
        }
        let trouble = match fetched {
            Ok(taken) => {
                tell(&self.state, &self.thread, &taken, self.on.label());
                taken.missing.then_some(line)
            }
            Err(e) if self.on.is_there(&self.state, &self.away).await => {
                Some(format!("The last changes are still on {} and come with your next message. {e:#}", self.on.label()))
            }
            Err(_) => {
                match self.give_up().await {
                    Ok(taken) => tell(&self.state, &self.thread, &taken, self.on.label()),
                    Err(e) => tracing::warn!("what was seen of a lost folder could not be used: {e:#}"),
                }
                Some(line)
            }
        };
        if let Some(line) = trouble {
            self.on.forget(&self.state, &self.project.id);
            say(&self.state, &self.thread, &line, true);
        }
    }

    async fn fetch_now_and_then(&self) {
        if self.by.driver.runs_in_nb_code() {
            // Its files are fetched after each command.
            return std::future::pending().await;
        }
        let mut pause = PAUSE;
        loop {
            tokio::time::sleep(pause).await;
            let began = Instant::now();
            if let Err(e) = self.fetch(false).await {
                tracing::warn!("changes on another computer could not be fetched: {e:#}");
                self.check_machine();
            }
            pause = (began.elapsed() * 10).clamp(PAUSE, LONGEST_PAUSE);
        }
    }

    async fn keep_machine(&self) {
        if let Computer::Own(_) = self.on {
            return std::future::pending().await;
        }
        let mut ends = None;
        loop {
            tokio::time::sleep(PAUSE).await;
            match self.state.away.machines.keep(&self.project.id, &self.away.name, ends).await {
                Ok(new) => ends = new,
                Err(e) => {
                    tracing::warn!("a machine could not be kept: {e:#}");
                    self.check_machine();
                }
            }
        }
    }

    async fn fetch(&self, last: bool) -> Result<Taken> {
        self.mirror()?.take(last).await
    }

    async fn give_up(&self) -> Result<Taken> {
        self.mirror()?.give_up().await
    }

    fn mirror(&self) -> Result<Mirror> {
        mirror(&self.state, &self.thread, &self.project, Some(&self.by), &self.away, "")
    }
}
