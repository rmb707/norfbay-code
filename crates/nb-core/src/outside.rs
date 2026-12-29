//! Copies of a project with files from outside: someone's pull request, or what an agent made on another computer.
//!
//! What the user allowed for the project was about their own files. In such a copy it holds only once they allowed it
//! there, and no longer when more came from outside.
//!
//! The same goes for a project where an agent works in the sandbox, only that its files can change at any time.

use crate::{SandboxMode, files, git};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError, RwLock};
use std::time::SystemTime;

/// Instead of whose files they are: an agent made them on another computer. Nobody has looked at them yet, but no stranger wrote
/// them either.
pub const FROM_BOAT: &str = "Boat";

#[derive(Default)]
struct Copies {
    /// The top folder of every whole copy, as it is written down and with links followed, and where it really is. That is found
    /// out once: whoever works in a copy can later replace any folder in it by a link, but never its top folder.
    tops: BTreeMap<PathBuf, PathBuf>,
    /// By where a copy really is.
    known: BTreeMap<PathBuf, Copy>,
}

struct Copy {
    /// Whose files they are. That is empty where nobody noted it, which counts as a stranger.
    whose: String,
    /// Keeps what is allowed in it for the next start.
    database: Option<PathBuf>,
    /// No agent and no command runs here (such as a temporary clone made only to inspect a skill).
    runs_nothing: bool,
}

static COPIES: LazyLock<RwLock<Copies>> = LazyLock::new(RwLock::default);

/// Those that something outside of this computer's rules, such as a container, can still change. With what had come in last when
/// the user let agents that are signed in there work on them, if they did.
static OPEN: RwLock<BTreeMap<PathBuf, Option<String>>> = RwLock::new(BTreeMap::new());

/// The folder of the project that each copy is of, as the user opened it.
static PROJECTS: RwLock<BTreeMap<PathBuf, PathBuf>> = RwLock::new(BTreeMap::new());

/// From now on their files count as from outside, until NB Code ends.
pub fn remember<'a>(database: Option<&Path>, copies: impl IntoIterator<Item = (&'a str, &'a str)>) {
    remember_inner(database, copies, false);
}

/// Like `remember`, for a temporary folder where NB Code runs no agent and no command (only its own guarded Git).
pub fn remember_without_agents(copy: &Path) {
    let text = copy.to_string_lossy();
    remember_inner(None, [(&*text, "")], true);
}

fn remember_inner<'a>(database: Option<&Path>, copies: impl IntoIterator<Item = (&'a str, &'a str)>, runs_nothing: bool) {
    let mut all = COPIES.write().unwrap_or_else(|e| e.into_inner());
    let mut copies: Vec<_> = copies.into_iter().map(|(copy, whose)| (whole(Path::new(copy)), whose)).collect();
    // A copy comes before the folders in it, which then say nothing new about where it is.
    copies.sort();
    for (copy, whose) in copies {
        let real = match largest(&all.tops, &copy) {
            Some(top) => all.tops[top].clone(),
            None => {
                let real = really(&copy);
                all.tops.extend([(real.clone(), real.clone()), (copy, real.clone())]);
                // A part of it that was known before is decided with it.
                let parts: Vec<_> = all.known.extract_if(real.clone().., |part, _| part.starts_with(&real)).collect();
                parts.into_iter().for_each(|(_, part)| all.note(&real, &part.whose, part.database.as_deref(), part.runs_nothing));
                real
            }
        };
        all.note(&real, whose, database, runs_nothing);
    }
}

impl Copies {
    /// What a stranger wrote stays theirs, also after work on it.
    fn note(&mut self, copy: &Path, whose: &str, database: Option<&Path>, runs_nothing: bool) {
        let known =
            self.known.entry(copy.into()).or_insert_with(|| Copy { whose: whose.into(), database: database.map(Into::into), runs_nothing });
        if known.whose == FROM_BOAT || known.whose.is_empty() && whose != FROM_BOAT {
            known.whose = whose.into();
        }
        // Or a yes in this copy would be forgotten at the next start.
        if known.database.is_none() {
            known.database = database.map(Into::into);
        }
        // Once anything can run here, it is no longer inert.
        known.runs_nothing &= runs_nothing;
    }
}

/// `copy` is one that `remember` knows.
pub(crate) fn belongs_to(copy: &Path, project: &Path) {
    let Some(copy) = copy_of(copy) else { return };
    PROJECTS.write().unwrap_or_else(|e| e.into_inner()).insert(copy, project.into());
}

/// `copy` is a real top folder, as `copy_of` names it.
pub(crate) fn project_of(copy: &Path) -> Option<PathBuf> {
    PROJECTS.read().unwrap_or_else(|e| e.into_inner()).get(copy).cloned()
}

/// Notes whose files are in a copy where nobody knew.
pub(crate) fn learn(copy: &str, whose: &str) {
    let Some(copy) = copy_of(Path::new(copy)) else { return };
    let mut all = COPIES.write().unwrap_or_else(|e| e.into_inner());
    all.known.get_mut(&copy).filter(|known| known.whose.is_empty()).into_iter().for_each(|known| known.whose = whose.into());
}

/// The copy that `path` is in, if NB Code made it: those lie next to each other in one folder.
fn made_here(path: &Path) -> Option<&Path> {
    let all = crate::nb_home_dir().join("worktrees");
    path.ancestors().find(|folder| folder.parent() == Some(&*all))
}

/// The copy itself or, when the project is only a part of its repository, everything around it that came along.
fn whole(copy: &Path) -> PathBuf {
    let around = || copy.ancestors().find(|folder| folder.join(".git").symlink_metadata().is_ok()).filter(|top| top.join(".git").is_file());
    made_here(copy).or_else(around).unwrap_or(copy).into()
}

/// Also for a copy that was deleted and can come back.
fn really(copy: &Path) -> PathBuf {
    let beside = || Some(copy.parent()?.canonicalize().ok()?.join(copy.file_name()?));
    copy.canonicalize().ok().or_else(beside).unwrap_or_else(|| copy.into())
}

fn largest<'a>(tops: &BTreeMap<PathBuf, PathBuf>, path: &'a Path) -> Option<&'a Path> {
    path.ancestors().filter(|folder| tops.contains_key(*folder)).last()
}

/// The top folder of the copy that `path` is in, as `path` has it. No link is followed.
pub fn top_of(path: &Path) -> Option<&Path> {
    made_here(path).or_else(|| largest(&COPIES.read().unwrap_or_else(|e| e.into_inner()).tops, path))
}

/// The top folder in `all` that `path` is in, where it really is, and the way from there to `path`, which can have links in
/// it. The path is taken as it is written.
fn split(all: &BTreeMap<PathBuf, PathBuf>, path: &Path) -> Option<(PathBuf, PathBuf)> {
    let top = largest(all, path)?;
    Some((all[top].clone(), path.strip_prefix(top).ok()?.to_path_buf()))
}

fn split_copies(path: &Path) -> Option<(PathBuf, PathBuf)> {
    split(&COPIES.read().unwrap_or_else(|e| e.into_inner()).tops, path)
}

fn split_shut_in(path: &Path) -> Option<(PathBuf, PathBuf)> {
    split_copies(path).or_else(|| split(&WRITTEN_TO.read().unwrap_or_else(|e| e.into_inner()), path))
}

/// What `split_any` says, also when a link of the owner leads there. As it is written comes first: folders in there can be
/// links by now that lead out of it.
fn within(split_any: fn(&Path) -> Option<(PathBuf, PathBuf)>, path: &Path) -> Option<(PathBuf, PathBuf)> {
    if let Some(found) = split_any(path) {
        return Some(found);
    }
    // Only where one can be: Windows signs in at another computer as soon as anyone looks there.
    let where_is = crate::inside::far(path);
    let can_be_in = |tops: &BTreeMap<PathBuf, PathBuf>| match &where_is {
        Some(_) => tops.keys().any(|top| crate::inside::far(top) == where_is),
        None => !tops.is_empty(),
    };
    let in_a_copy = can_be_in(&COPIES.read().unwrap_or_else(|e| e.into_inner()).tops);
    let in_a_project = can_be_in(&WRITTEN_TO.read().unwrap_or_else(|e| e.into_inner()));
    if !in_a_copy && !in_a_project {
        return None;
    }
    let around: Vec<&Path> = path.ancestors().collect();
    // An agent can name any path, also one on a disk or a server that takes its time.
    crate::aside::aside(|| {
        around.into_iter().rev().find_map(|folder| {
            let (top, inside) = split_any(&folder.canonicalize().ok()?)?;
            Some((top, inside.join(path.strip_prefix(folder).ok()?)))
        })
    })
}

/// The folder that `path` is in when somebody else can put links there: a copy from outside, or what an agent in the
/// sandbox writes to. And the way from there to `path`.
pub(crate) fn shut_in(path: &Path) -> Option<(PathBuf, PathBuf)> {
    within(split_shut_in, path)
}

/// Whether a program that belongs to the owner and not to the project has to start in an empty folder. In `dir` somebody else
/// decides which program that is, such as with a `node_modules` for `npx`.
pub fn is_apart(dir: &Path) -> bool {
    shut_in(dir).is_some()
}

/// The same for a path without links.
pub(crate) fn is_written_to(path: &Path) -> bool {
    split_shut_in(path).is_some()
}

/// The whole copy that `dir` is in, if its files came from outside.
pub fn copy_of(dir: &Path) -> Option<PathBuf> {
    within(split_copies, dir).map(|(top, _)| top)
}

/// Says whether files of a copy can change at any time from now on. Until that is over, nothing the user allowed holds there.
pub fn set_open(copy: &Path, is_open: bool) {
    let Some(copy) = copy_of(copy) else { return };
    let mut open = OPEN.write().unwrap_or_else(|e| e.into_inner());
    if is_open {
        open.entry(copy).or_default();
    } else {
        open.remove(&copy);
    }
}

pub fn is_open(copy: &Path) -> bool {
    copy_of(copy).is_some_and(|copy| OPEN.read().unwrap_or_else(|e| e.into_inner()).contains_key(&copy))
}

/// Like `allow_commands`, for the container that has this copy open, and only as long as it does.
pub fn allow_in_container(copy: &Path, last: Option<String>) {
    let Some(copy) = copy_of(copy) else { return };
    OPEN.write().unwrap_or_else(|e| e.into_inner()).entry(copy).and_modify(|allowed| *allowed = last);
}

/// The copy that `dir` is in, as long as nobody said that agents may work on a stranger's files in its container.
pub fn unallowed_in_container(dir: &Path) -> Option<PathBuf> {
    let copy = strangers_copy(dir)?;
    let until = OPEN.read().unwrap_or_else(|e| e.into_inner()).get(&copy).cloned().flatten();
    if until.is_some() && until == came_last(&copy) { None } else { Some(copy) }
}

/// Whether there is any such copy.
pub fn are_there() -> bool {
    !COPIES.read().unwrap_or_else(|e| e.into_inner()).tops.is_empty()
}

/// What an agent may do that works in the sandbox, for the programs of its project that Git starts.
#[derive(Debug, Clone, Default)]
pub struct Sandbox {
    /// Where it writes.
    pub folder: PathBuf,
    pub mode: SandboxMode,
    pub ports: Vec<u16>,
}

/// Whether this computer can enforce the OS sandbox. When it can, copies of someone else's code run in it by themselves.
static HAS_SANDBOX: AtomicBool = AtomicBool::new(false);

pub fn set_has_sandbox(available: bool) {
    HAS_SANDBOX.store(available, Ordering::Relaxed);
}

pub fn has_sandbox() -> bool {
    HAS_SANDBOX.load(Ordering::Relaxed)
}

/// The projects where an agent works in the sandbox, as they are written down and with links followed.
static SANDBOXED: RwLock<BTreeMap<PathBuf, Sandbox>> = RwLock::new(BTreeMap::new());

/// The folders that those agents write to, copies too, and where each really is.
static WRITTEN_TO: RwLock<BTreeMap<PathBuf, PathBuf>> = RwLock::new(BTreeMap::new());

/// Takes in how agents work in each project, and the copies that its chats and helpers have.
pub(crate) fn sandboxed(projects: impl IntoIterator<Item = (Sandbox, Vec<PathBuf>)>) -> anyhow::Result<()> {
    let projects = Vec::from_iter(projects);
    let known = was_on();
    // Before the lock: this asks Git, and that looks here.
    for (sandbox, _) in projects.iter().filter(|(sandbox, _)| sandbox.mode.is_active() && !known.contains_key(&sandbox.folder)) {
        if let Err(problem) = git::own_repository::allow_usual_ways(&sandbox.folder) {
            eprintln!("could not note where {} is pushed to: {problem:#}", sandbox.folder.display());
        }
    }
    let mut all = SANDBOXED.write().unwrap_or_else(|e| e.into_inner());
    let mut written_to = WRITTEN_TO.write().unwrap_or_else(|e| e.into_inner());
    let mut known = was_on();
    for (sandbox, copies) in projects {
        let folder = sandbox.folder.clone();
        for folder in copies.iter().map(|copy| made_here(copy).unwrap_or(copy)).chain([&*folder]) {
            let real = really(folder);
            if sandbox.mode.is_active() {
                if !written_to.contains_key(folder) || !known.contains_key(folder) {
                    let time = crate::new_id("time");
                    known.insert(real.clone(), time.clone());
                    known.insert(folder.into(), time);
                }
                written_to.insert(real.clone(), real.clone());
                written_to.insert(folder.into(), real);
            } else {
                written_to.remove(&real);
                written_to.remove(folder);
            }
        }
        if sandbox.mode.is_active() {
            for folder in [folder.canonicalize().unwrap_or(folder.clone()), folder] {
                all.insert(folder, sandbox.clone());
            }
        } else if all.contains_key(&folder) {
            all.remove(&folder.canonicalize().unwrap_or(folder.clone()));
            all.remove(&folder);
        }
    }
    // What agents wrote there stays when the sandbox is switched off. A copy that was deleted is made from the project again.
    known.retain(|folder, _| made_here(folder).is_none_or(Path::exists));
    if known == was_on() {
        Ok(())
    } else {
        let res = files::write(&was_on_file(), &known);
        invalidate_was_on_cache();
        res
    }
}

/// The strictest sandbox of the agents that can change files of the repository at `top`. `original` is the project that it is
/// a copy of, or `top` too.
pub(crate) fn sandbox_of(top: &Path, original: &Path) -> Option<Sandbox> {
    let all = SANDBOXED.read().unwrap_or_else(|e| e.into_inner());
    let found = all.iter().filter_map(|(project, sandbox)| {
        let inside = part_of(project, top).or_else(|| part_of(project, original))?;
        let folder = Some(top.join(inside)).filter(|folder| folder.is_dir()).unwrap_or_else(|| top.into());
        Some(Sandbox { folder, ..sandbox.clone() })
    });
    let strictest = found.max_by_key(|sandbox| sandbox.mode);
    if has_sandbox() && is_strangers(top) && !runs_nothing_in(top) && strictest.as_ref().is_none_or(|sandbox| !sandbox.mode.is_active()) {
        return Some(Sandbox {
            folder: top.into(),
            mode: SandboxMode::WorkspaceWrite,
            ports: strictest.map(|sandbox| sandbox.ports).unwrap_or_default(),
        });
    }
    strictest
}

fn runs_nothing_in(dir: &Path) -> bool {
    let Some(copy) = copy_of(dir) else { return false };
    COPIES.read().unwrap_or_else(|e| e.into_inner()).known.get(&copy).is_some_and(|known| known.runs_nothing)
}

/// Which part of the repository at `top` is in the project. It can be a folder of the repository, or lie around it.
fn part_of<'a>(project: &'a Path, top: &Path) -> Option<&'a Path> {
    if top.starts_with(project) { Some(Path::new("")) } else { project.strip_prefix(top).ok() }
}

pub(crate) fn has_active_sandboxes() -> bool {
    !SANDBOXED.read().unwrap_or_else(|e| e.into_inner()).is_empty()
}

struct WasOnCache {
    path: PathBuf,
    stamp: Option<(Option<SystemTime>, u64, u64)>,
    map: BTreeMap<PathBuf, String>,
}

static WAS_ON_CACHE: LazyLock<RwLock<Option<WasOnCache>>> = LazyLock::new(RwLock::default);

fn file_stamp(path: &Path) -> Option<(Option<SystemTime>, u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let ino = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let ino = 0u64;
    Some((meta.modified().ok(), meta.len(), ino))
}

fn was_on_file() -> PathBuf {
    crate::nb_home_dir().join("sandbox-was-on.json")
}

/// The folders that agents in the sandbox ever wrote to, each with a name for the last time that they could.
fn was_on() -> BTreeMap<PathBuf, String> {
    let path = was_on_file();
    let stamp = file_stamp(&path);
    if let Some(cached) = WAS_ON_CACHE.read().unwrap_or_else(PoisonError::into_inner).as_ref()
        && cached.path == path
        && cached.stamp == stamp
    {
        return cached.map.clone();
    }
    let map: BTreeMap<PathBuf, String> = files::read(&path);
    *WAS_ON_CACHE.write().unwrap_or_else(PoisonError::into_inner) = Some(WasOnCache { path, stamp, map: map.clone() });
    map
}

fn invalidate_was_on_cache() {
    *WAS_ON_CACHE.write().unwrap_or_else(PoisonError::into_inner) = None;
}

/// Whether an agent ever worked in the sandbox at `top`, and names for the last times. That never ends: what it wrote can
/// also come from another copy of the project later.
pub(crate) fn was_sandboxed(top: &Path, original: &Path) -> Option<String> {
    let known = was_on();
    let named = |top: &Path| known.iter().filter(|(folder, _)| part_of(folder, top).is_some()).map(|(_, time)| &**time).collect::<Vec<_>>();
    let times = |top: &Path| Some(named(top)).filter(|times| !times.is_empty()).map(|times| times.join(" "));
    times(top).or_else(|| times(original))
}

/// The same once the sandbox is off. A yes from before is no longer enough then, because in the sandbox agents could also
/// change what isn't compared, such as the files in `node_modules`.
pub(crate) fn since(top: &Path, original: &Path) -> Option<String> {
    was_sandboxed(top, original).filter(|_| sandbox_of(top, original).is_none())
}

/// The folders where agents in the sandbox could change files of the repository at `top`, or of a copy of it. It can also name
/// copies of other projects.
pub(crate) fn written_at(top: &Path, original: &Path) -> Vec<PathBuf> {
    let is_part = |folder: &PathBuf| part_of(folder, top).or_else(|| part_of(folder, original)).is_some() || made_here(folder).is_some();
    was_on().into_keys().filter(is_part).collect()
}

/// Whether any agent ever worked in the sandbox.
pub(crate) fn was_ever_on() -> bool {
    !was_on().is_empty()
}

/// Whether an agent in the sandbox can have changed the files in `dir`, now or earlier. Waits for Git. Without an answer it
/// can.
pub fn an_agent_was_here(dir: &Path) -> bool {
    let Ok(dir) = dir.canonicalize() else { return false };
    was_ever_on() && git::original_folder(&dir).map_or(true, |original| was_sandboxed(&dir, &original).is_some())
}

pub fn is_copy(dir: &Path) -> bool {
    copy_of(dir).is_some()
}

/// Call this when more came from outside: what the user allowed there was about other files. Who may write to the project may
/// do so anyway.
pub fn has_changed(copy: &Path) -> anyhow::Result<()> {
    let Some(copy) = copy_of(copy) else { return Ok(()) };
    // Here first, so that it also holds when the database can't be written.
    let ended = {
        let mut all = ALLOWED.write().unwrap_or_else(|e| e.into_inner());
        all.get(&copy).is_some_and(|allowed| *allowed != Allowed::Always).then(|| all.remove(&copy))
    };
    if ended.is_some() {
        let forget = "DELETE FROM outside_commands_allowed WHERE root = ?1";
        keep_for(&copy, |conn| conn.execute(forget, [copy.to_string_lossy()]))?;
    }
    crate::git::allow_no_longer(&copy)?;
    crate::agent_settings::allow_no_longer(&copy)
}

/// What was noted about whose files are in this folder. `None` when it isn't in such a copy.
pub(crate) fn noted(dir: &Path) -> Option<String> {
    let copy = copy_of(dir)?;
    COPIES.read().unwrap_or_else(|e| e.into_inner()).known.get(&copy).map(|known| known.whose.clone())
}

/// Whose files are in this folder, such as `pull request #42 by mona`.
pub fn whose(dir: &Path) -> Option<String> {
    noted(dir).filter(|whose| !whose.is_empty() && whose != FROM_BOAT)
}

/// The copy that `dir` is in, if someone else than the user or their agents wrote its files, or nobody knows who.
fn others_copy(dir: &Path) -> Option<PathBuf> {
    noted(dir).filter(|whose| whose != FROM_BOAT).and_then(|_| copy_of(dir))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Does {
    /// The user wasn't asked about these files, so no yes counts for the copy meanwhile: what is let through now may run later than
    /// they arrive.
    BringsFiles,
    /// It may run files that come in meanwhile.
    RunsFiles,
}

/// How many commands do this in each copy right now.
static AT_WORK: Mutex<BTreeMap<(PathBuf, Does), usize>> = Mutex::new(BTreeMap::new());

/// A command at work in a copy with a stranger's files, as long as this is there.
#[derive(Debug)]
pub struct AtWork((PathBuf, Does));

impl AtWork {
    /// `None` where the files are no stranger's.
    fn new(dir: &Path, does: Does) -> Option<Self> {
        let what = (strangers_copy(dir)?, does);
        *AT_WORK.lock().unwrap_or_else(|e| e.into_inner()).entry(what.clone()).or_default() += 1;
        Some(Self(what))
    }

    pub fn bringing_files(dir: &Path) -> Option<Self> {
        Self::new(dir, Does::BringsFiles)
    }

    pub fn running_files(dir: &Path) -> Option<Self> {
        Self::new(dir, Does::RunsFiles)
    }

    pub fn brings_files(&self) -> bool {
        self.0.1 == Does::BringsFiles
    }
}

impl Drop for AtWork {
    fn drop(&mut self) {
        let mut all = AT_WORK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = all.get_mut(&self.0) {
            *count -= 1;
        }
        all.retain(|_, count| *count > 0);
    }
}

fn is_at_work(copy: &Path, does: Does) -> bool {
    AT_WORK.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&(copy.to_path_buf(), does))
}

fn are_coming(copy: &Path) -> bool {
    is_at_work(copy, Does::BringsFiles) || is_open(copy)
}

/// Whether a command still runs that may run the files of this copy, and so the next ones too.
pub fn are_running(copy: &Path) -> bool {
    copy_of(copy).is_some_and(|copy| is_at_work(&copy, Does::RunsFiles))
}

/// Until when commands may run the files of a copy.
#[derive(Clone, PartialEq)]
enum Allowed {
    /// Their author may write to the project anyway.
    Always,
    /// Until something else than this came in last.
    Until(String),
}

/// What is allowed in each copy, by its folder. Each request needs it, so nobody holds it while the database is busy.
static ALLOWED: RwLock<BTreeMap<PathBuf, Allowed>> = RwLock::new(BTreeMap::new());

/// Reads what was allowed before this start.
pub(crate) fn allowed_before(conn: &Connection) -> rusqlite::Result<()> {
    let mut statement = conn.prepare("SELECT root, until FROM outside_commands_allowed")?;
    let rows = statement.query_map([], |row| {
        let until = row.get::<_, Option<String>>(1)?.map_or(Allowed::Always, Allowed::Until);
        Ok((PathBuf::from(row.get::<_, String>(0)?), until))
    })?;
    let before: Vec<_> = rows.collect::<rusqlite::Result<_>>()?;
    ALLOWED.write().unwrap_or_else(|e| e.into_inner()).extend(before);
    Ok(())
}

fn allowed_in(copy: &Path) -> Option<Allowed> {
    ALLOWED.read().unwrap_or_else(|e| e.into_inner()).get(copy).cloned()
}

fn allow(copy: PathBuf, until: Allowed) -> anyhow::Result<()> {
    let last = match &until {
        Allowed::Always => None,
        Allowed::Until(last) => Some(last),
    };
    let keep = "INSERT INTO outside_commands_allowed (root, until) VALUES (?1, ?2) ON CONFLICT(root) DO UPDATE SET until = excluded.until";
    keep_for(&copy, |conn| conn.execute(keep, params![copy.to_string_lossy(), last]))?;
    ALLOWED.write().unwrap_or_else(|e| e.into_inner()).insert(copy, until);
    Ok(())
}

/// Changes what the next start knows of this copy.
fn keep_for(copy: &Path, change: impl FnOnce(&Connection) -> rusqlite::Result<usize>) -> anyhow::Result<()> {
    let database = COPIES.read().unwrap_or_else(|e| e.into_inner()).known.get(copy).and_then(|known| known.database.clone());
    let Some(database) = database else { return Ok(()) };
    let conn = Connection::open(database)?;
    conn.busy_timeout(crate::store::BUSY_TIMEOUT)?;
    change(&conn)?;
    Ok(())
}

/// An empty folder that only the user can open, for programs of theirs that would take a stranger's files for their own: in a copy,
/// `npx prettier` runs what the stranger put in its `node_modules`.
pub fn empty_folder(name: &str) -> std::io::Result<PathBuf> {
    // Not among the temporary files, where others may write into a folder around it.
    let folder = crate::nb_home_dir().join("empty").join(name);
    match std::fs::remove_dir_all(&folder) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => files::private_folder(&folder)?,
    }
    Ok(folder)
}

/// Where Codex finds its settings while it works on a stranger's files.
pub fn settings_for_codex() -> PathBuf {
    crate::nb_home_dir().join("codex-for-strangers")
}

/// Takes away what was only there for programs that ran: the empty folders, and settings for Codex, which can hold keys. Usually
/// they go with the program, but not when NB Code was ended the hard way. Call this before anything starts.
pub fn tidy() {
    let _ = std::fs::remove_dir_all(crate::nb_home_dir().join("empty"));
    for folder in std::fs::read_dir(settings_for_codex()).into_iter().flatten().flatten() {
        let _ = std::fs::remove_file(folder.path().join("config.toml"));
    }
}

/// The copy that `dir` is in, as long as nobody said that commands may run its files.
pub fn unallowed_copy(dir: &Path) -> Option<PathBuf> {
    let copy = others_copy(dir)?;
    match allowed_in(&copy) {
        Some(Allowed::Always) => None,
        _ if are_coming(&copy) => Some(copy),
        Some(Allowed::Until(last)) if Some(&last) == came_last(&copy).as_ref() => None,
        _ => Some(copy),
    }
}

/// The copy that `dir` is in, if someone wrote its files who can't write to the project, also when the user allowed to run them.
pub fn strangers_copy(dir: &Path) -> Option<PathBuf> {
    others_copy(dir).filter(|copy| allowed_in(copy) != Some(Allowed::Always))
}

pub fn is_strangers(dir: &Path) -> bool {
    strangers_copy(dir).is_some()
}

/// Whether there is any copy like that.
pub fn are_strangers_there() -> bool {
    let theirs: Vec<PathBuf> = {
        let copies = COPIES.read().unwrap_or_else(|e| e.into_inner());
        copies.known.iter().filter(|(_, copy)| copy.whose != FROM_BOAT).map(|(folder, _)| folder.clone()).collect()
    };
    theirs.iter().any(|folder| is_strangers(folder))
}

/// Lets commands run the files of this copy until something else than `last` came in last. That is what `came_last` said before
/// the user was asked, because they answer for the files they were asked about.
pub fn allow_commands(copy: &Path, last: Option<String>) -> anyhow::Result<()> {
    // Without knowing when more comes in, a yes can't count for later.
    let (Some(copy), Some(last)) = (others_copy(copy).filter(|copy| !are_coming(copy)), last) else { return Ok(()) };
    allow(copy, Allowed::Until(last))
}

/// The files came from outside, but whoever wrote them can write to the project as well.
pub fn author_may_write(copy: &Path) -> anyhow::Result<()> {
    let Some(copy) = copy_of(copy) else { return Ok(()) };
    allow(copy, Allowed::Always)
}

/// `copy` has the files of `from`, so what the user said about running them holds there too.
pub(crate) fn has_files_of(copy: &Path, from: &Path) -> anyhow::Result<()> {
    let (Some(copy), Some(from)) = (others_copy(copy), others_copy(from)) else { return Ok(()) };
    if unallowed_copy(&from).is_some() {
        return Ok(());
    }
    let until = if is_strangers(&from) { came_last(&copy).map(Allowed::Until) } else { Some(Allowed::Always) };
    let Some(until) = until else { return Ok(()) };
    if allowed_in(&copy).is_some() { Ok(()) } else { allow(copy, until) }
}

/// The last thing Git brought into this copy, by pulling, merging or switching. Commits made here are none. `None` when Git kept
/// no log of that.
pub fn came_last(copy: &Path) -> Option<String> {
    let own = copy.ancestors().map(|folder| folder.join(".git")).find(|own| own.exists())?;
    let named = std::fs::read_to_string(&own).ok();
    let folder = match named.as_deref().and_then(|text| text.strip_prefix("gitdir:")) {
        Some(folder) => own.parent()?.join(folder.trim()),
        None => own,
    };
    let log = std::fs::read(folder.join("logs/HEAD")).ok()?;
    let made_here = |line: &str| {
        let (commits, what) = line.split_once('\t').unwrap_or((line, ""));
        let mut commits = commits.split(' ');
        // Going to a new branch changes no file.
        commits.next() == commits.next() || what.starts_with("commit: ") || what.starts_with("commit (amend): ")
    };
    let line = String::from_utf8_lossy(&log).lines().rfind(|line| !made_here(line))?.to_string();
    // Here already, but not in the log until it is committed.
    let halfway = std::fs::read_to_string(folder.join("MERGE_HEAD")).unwrap_or_default();
    Some(format!("{line}{halfway}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_in_a_copy_is_decided_with_the_whole_copy() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!("nb-outside-{}", std::process::id()));
        let (copy, app) = (root.join("copy"), root.join("copy/pkg/app"));
        std::fs::create_dir_all(&app).unwrap();
        remember(None, [(&*app.to_string_lossy(), "")]);
        assert_eq!((copy_of(&app), copy_of(&copy)), (Some(app.clone()), None));
        remember(None, [(&*copy.to_string_lossy(), "")]);
        assert_eq!((copy_of(&app), copy_of(&copy), copy_of(&root)), (Some(copy.clone()), Some(copy), None));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn running_the_files_of_a_copy_is_allowed_until_more_come_in() {
        let root = crate::repository::for_git(&std::env::temp_dir().canonicalize().unwrap()).join(crate::new_id("nb-outside-yes"));
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let who = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
            let done = std::process::Command::new("git").current_dir(dir).args(who).args(args).output().unwrap();
            assert!(done.status.success(), "{args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        let commit = |dir: &Path, text: &str| git(dir, &["commit", "-q", "--allow-empty", "-m", text]);
        git(&project, &["init", "-q", "-b", "main"]);
        commit(&project, "one");
        let copy_named = |name: &str| {
            let copy = root.join(name);
            git(&project, &["worktree", "add", "-q", "-b", name, &copy.to_string_lossy()]);
            remember(None, [(&*copy.to_string_lossy(), "")]);
            copy
        };
        let (copy, helper) = (copy_named("copy"), copy_named("helper"));
        let inside = copy.join("app");
        std::fs::create_dir(&inside).unwrap();
        let asks = |dir: &Path| unallowed_copy(dir).is_some();
        assert!(asks(&copy) && asks(&inside) && !asks(&project));

        let allow = |copy: &Path| allow_commands(copy, came_last(copy)).unwrap();
        has_files_of(&helper, &copy).unwrap();
        assert!(asks(&helper), "nobody said yes yet");
        allow(&inside);
        assert!(!asks(&copy) && !asks(&inside) && asks(&helper) && is_strangers(&copy));
        has_files_of(&helper, &copy).unwrap();
        assert!(!asks(&helper), "a helper works with the same files");

        commit(&copy, "made here");
        git(&copy, &["-c", "user.name=T", "commit", "-q", "--amend", "--allow-empty", "-m", "made here, too"]);
        assert!(!asks(&copy), "that came from nowhere else");
        commit(&project, "two");
        git(&copy, &["merge", "-q", "-m", "commit: no news", "main"]);
        assert!(asks(&copy) && !asks(&helper));
        git(&helper, &["merge", "-q", "main"]);
        has_files_of(&helper, &copy).unwrap();
        assert!(asks(&helper));

        allow(&copy);
        has_changed(&copy).unwrap();
        assert!(asks(&copy));
        let asked_about = came_last(&copy);
        git(&copy, &["reset", "-q", "--hard", "HEAD~1"]);
        allow_commands(&copy, asked_about).unwrap();
        assert!(asks(&copy), "the yes was about what was there when they were asked");

        allow(&copy);
        let coming = (AtWork::bringing_files(&inside).unwrap(), AtWork::bringing_files(&copy).unwrap());
        assert!(asks(&copy) && asks(&inside) && AtWork::bringing_files(&project).is_none());
        drop(coming.0);
        assert!(asks(&copy), "another one still runs");
        drop(coming.1);
        assert!(!asks(&copy), "nothing came");
        has_changed(&copy).unwrap();
        let coming = AtWork::bringing_files(&copy);
        allow(&copy);
        drop(coming);
        assert!(asks(&copy), "that yes was for one command");

        author_may_write(&copy).unwrap();
        git(&copy, &["reset", "-q", "--hard", "HEAD~1"]);
        assert!(AtWork::bringing_files(&copy).is_none());
        has_changed(&copy).unwrap();
        assert!(!asks(&copy) && !is_strangers(&copy));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_old_file_of_answers_opens_nothing_and_a_yes_outlasts_nb_code() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(crate::new_id("nb-outside-file"));
        std::fs::create_dir_all(root.join("copy/.git/logs")).unwrap();
        let (copy, database) = (root.join("copy"), root.join("nb.sqlite"));
        std::fs::write(copy.join(".git/logs/HEAD"), "0 1 T <t@example.com> 0 +0000\tclone: from there\n").unwrap();
        let store = crate::Store::open(&database).unwrap();
        store.connection().execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        store.mark_outside_copy_of("p", &copy.to_string_lossy(), "pull request #42 by mona").unwrap();

        let always = serde_json::json!({ copy.to_str().unwrap(): "always" });
        crate::files::write(&crate::nb_home_dir().join("outside-commands-allowed.json"), &always).unwrap();
        assert!(unallowed_copy(&copy).is_some() && is_strangers(&copy));

        let kept = || {
            let next = crate::Store::open(&database).unwrap();
            let count = "SELECT count(*) FROM outside_commands_allowed WHERE root = ?1";
            next.connection().query_row(count, [copy.to_string_lossy()], |row| row.get::<_, i64>(0)).unwrap()
        };
        allow_commands(&copy, came_last(&copy)).unwrap();
        assert!(unallowed_copy(&copy).is_none());
        // As after a start.
        ALLOWED.write().unwrap().remove(&copy);
        assert!(unallowed_copy(&copy).is_some());
        assert_eq!(kept(), 1);
        assert!(unallowed_copy(&copy).is_none(), "a yes outlasts NB Code");
        has_changed(&copy).unwrap();
        assert_eq!(kept(), 0);
        assert!(unallowed_copy(&copy).is_some());
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_yes_is_kept_also_when_the_copy_was_known_without_its_database() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(crate::new_id("nb-outside-later"));
        let (copy, database) = (root.join("copy"), root.join("nb.sqlite"));
        std::fs::create_dir_all(copy.join("app")).unwrap();
        let store = crate::Store::open(&database).unwrap();
        for known in [&copy.join("app"), &copy] {
            remember(None, [(&*known.to_string_lossy(), "pull request #42 by mona")]);
        }
        remember(Some(&database), [(&*copy.to_string_lossy(), "pull request #42 by mona")]);
        author_may_write(&copy).unwrap();
        let kept: i64 = store.connection().query_row("SELECT count(*) FROM outside_commands_allowed", [], |row| row.get(0)).unwrap();
        assert_eq!(kept, 1);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_busy_database_holds_up_nobody_who_only_asks() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(crate::new_id("nb-outside-busy"));
        std::fs::create_dir_all(root.join("copy/.git/logs")).unwrap();
        let (copy, database) = (root.join("copy"), root.join("nb.sqlite"));
        std::fs::write(copy.join(".git/logs/HEAD"), "0 1 T <t@example.com> 0 +0000\tclone: from there\n").unwrap();
        let store = crate::Store::open(&database).unwrap();
        store.connection().execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        store.mark_outside_copy_of("p", &copy.to_string_lossy(), "pull request #42 by mona").unwrap();

        let changes: [fn(&Path); 2] = [|copy| allow_commands(copy, came_last(copy)).unwrap(), |copy| has_changed(copy).unwrap()];
        for change in changes {
            let busy = Connection::open(&database).unwrap();
            busy.execute_batch("BEGIN IMMEDIATE").unwrap();
            std::thread::scope(|scope| {
                let changes = scope.spawn(|| change(&copy));
                std::thread::sleep(std::time::Duration::from_millis(200));
                let asked = std::time::Instant::now();
                assert!(is_strangers(&copy));
                let waited = asked.elapsed();
                assert!(!changes.is_finished(), "it waits for the database");
                busy.execute_batch("COMMIT").unwrap();
                assert!(waited < std::time::Duration::from_millis(100), "{waited:?}");
            });
        }
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_project_in_a_part_of_its_repository_is_asked_about_again_too() {
        let root = crate::repository::for_git(&std::env::temp_dir().canonicalize().unwrap()).join(crate::new_id("nb-outside-part"));
        let (project, copy) = (root.join("project"), root.join("copy"));
        let git = |dir: &Path, args: &[&str]| {
            let who = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
            assert!(std::process::Command::new("git").current_dir(dir).args(who).args(args).output().unwrap().status.success(), "{args:?}");
        };
        std::fs::create_dir_all(&project).unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&project, &["worktree", "add", "-q", "-b", "copy", &copy.to_string_lossy()]);
        let part = copy.join("app");
        std::fs::create_dir(&part).unwrap();
        remember(None, [(&*part.to_string_lossy(), "pull request #42 by mona")]);
        let asks = |dir: &Path| unallowed_copy(dir).is_some();
        assert!(asks(&part) && asks(&copy) && !asks(&project), "all of it came along");
        allow_commands(&part, came_last(&part)).unwrap();
        assert!(!asks(&part) && !asks(&copy));
        git(&project, &["commit", "-q", "--allow-empty", "-m", "two"]);
        git(&copy, &["merge", "-q", "main"]);
        assert!(asks(&part));

        std::fs::remove_file(project.join(".git/worktrees/copy/logs/HEAD")).unwrap();
        allow_commands(&part, came_last(&part)).unwrap();
        assert!(asks(&part), "without a log nobody knows when more comes in");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn what_came_back_from_boat_is_no_strangers_unless_it_was_before() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(crate::new_id("nb-outside-boat"));
        std::fs::create_dir_all(&root).unwrap();
        let copy = |name: &str, notes: &[&str]| {
            let copy = root.join(name);
            std::fs::create_dir(&copy).unwrap();
            notes.iter().for_each(|whose| remember(None, [(&*copy.to_string_lossy(), *whose)]));
            copy
        };
        let mona = "pull request #42 by mona";
        let boat = copy("boat", &[FROM_BOAT]);
        assert!(is_copy(&boat) && unallowed_copy(&boat).is_none() && !is_strangers(&boat) && whose(&boat).is_none());
        for (name, notes) in [("mona first", [mona, FROM_BOAT]), ("mona last", [FROM_BOAT, mona])] {
            let copy = copy(name, &notes);
            assert!(unallowed_copy(&copy).is_some());
            assert_eq!(whose(&copy).as_deref(), Some(mona));
        }
        let before = copy("before", &["", FROM_BOAT]);
        assert!(unallowed_copy(&before).is_some(), "it could be anybody's");
        learn(&before.to_string_lossy(), FROM_BOAT);
        assert!(unallowed_copy(&before).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }
}
