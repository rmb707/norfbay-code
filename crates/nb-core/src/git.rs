//! Runs Git without the programs a project names in its own settings.
//!
//! A folder that was unpacked or copied brings its `.git` along, and that can name programs which Git starts
//! even for `git status`: hooks, filters, `core.fsmonitor` and more. NB Code looks into projects by itself,
//! so these stay off until the user allows them for a project. The user's own Git settings always count.
//!
//! Where an agent works in the sandbox, it can also put a link in the place of any file that Git writes, or change what the
//! user allowed. So there Git itself runs in that sandbox, whatever it does, and what the user allowed runs with it for as
//! long as it is what it was. Only `own_repository` reaches other computers and the user's keys, and it uses a Git folder
//! that no agent can write to.

pub mod own_repository;
mod signing;
pub use signing::signed;

use crate::behind::{self, OfGit, TOO_MUCH};
use crate::outside::{self, Sandbox};
use crate::repository::{self, Repository, USUALLY, WHOEVER_OWNS_IT, wait_for};
use crate::{files, git_version, inside, running};
use anyhow::bail;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// Proves that Git reads settings from the environment, which it does since 2.31.
const MARK: &str = "nb.guard";
/// Without these Git goes into a repository inside another one, and runs what its settings name.
const STAY_OUT: [(&str, &str); 6] = [
    ("diff.ignoreSubmodules", "dirty"),
    ("diff.submodule", "short"),
    ("submodule.recurse", "false"),
    ("fetch.recurseSubmodules", "false"),
    ("push.recurseSubmodules", "no"),
    ("status.submoduleSummary", "false"),
];
/// In NB Code's folder, where no agent in the sandbox writes. Git reads them from inside of it.
pub const HOOK_FOLDERS: &str = "sandbox-hooks";

/// In NB Code's folder. Emptied at each start.
pub const TEMPORARY: &str = "git-files";

/// A folder for files that Git needs for a moment. It is in NB Code's own, where nobody else looks, because Git can also get
/// to it from the sandbox of an agent. It goes with this.
pub struct Temporary(PathBuf);

impl Temporary {
    pub fn new() -> Result<Self> {
        let folder = crate::nb_home_dir().join(TEMPORARY).join(crate::new_id("git"));
        std::fs::create_dir_all(&folder).map(|()| Self(folder))
    }

    /// For the copy at `top`, which is moved to `put_aside(top)` before it is deleted.
    pub fn for_removing(top: &Path) -> Result<Self> {
        let folder = put_aside(top).parent().expect("it is in a folder of its own").to_path_buf();
        std::fs::create_dir_all(&folder).map(|()| Self(folder))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Where a copy that is removed goes first. It follows from its name, because a sandbox that was just being built has the
/// copy under this one then, and has to know that it is the same.
pub fn put_aside(top: &Path) -> PathBuf {
    let name = hex::encode(Sha256::digest(top.as_os_str().as_encoded_bytes()));
    let home = crate::nb_home_dir();
    home.canonicalize().unwrap_or(home).join(TEMPORARY).join(name).join("copy")
}

/// For a look at all files of a project, which takes as long as the work after it.
const LOOK_LIMIT: Duration = Duration::from_secs(45);

tokio::task_local! {
    static WITHOUT_HOOKS: ();
    static STARTED_BY: By;
    static CHANGES: Vec<String>;
}

#[derive(Clone, Copy, PartialEq)]
enum By {
    User,
    Agent,
}

/// For something the user does, such as a commit.
pub async fn for_the_user<F: Future>(work: F) -> F::Output {
    STARTED_BY.scope(By::User, work).await
}

/// For a Git that an agent starts. It is in the sandbox like its agent, or neither is.
pub async fn for_an_agent<F: Future>(work: F) -> F::Output {
    STARTED_BY.scope(By::Agent, work).await
}

/// Keeps Git from starting any hook during `work`, also those that are allowed. A hook can be a file of the project that an
/// agent has just changed.
pub async fn without_hooks<F: Future>(work: F) -> F::Output {
    WITHOUT_HOOKS.scope((), work).await
}

/// For a Git that changes `files` by something else than a commit it is told. It is refused before it starts when a filter is
/// left out that has to run on one of them: Git would only find that out halfway.
pub async fn changing<F: Future>(files: &[String], work: F) -> F::Output {
    CHANGES.scope(files.to_vec(), work).await
}

/// `git` with `args`, for use in `dir`. Its folder and arguments can't be changed any more.
pub async fn command(dir: &Path, args: &[&str]) -> Result<tokio::process::Command> {
    let guard = if removes_copy(args) { without_hooks(Guard::of(dir, USUALLY)).await? } else { Guard::of(dir, USUALLY).await? };
    guarded(guard, dir, args).await
}

/// One look at the project for several commands that only read. Each look starts Git twice, so this saves two programs for
/// every command after the first. It is for commands that start right after it, because settings can change.
pub struct Look(Guard);

impl Look {
    pub async fn at(dir: &Path) -> Result<Self> {
        Ok(Self(Guard::of(dir, USUALLY).await?))
    }

    /// The top folder of the repository. Where there is none, the folder that was looked at.
    pub fn top(&self) -> PathBuf {
        repository::for_git(&self.0.top)
    }

    /// `command` in the top folder.
    pub async fn command(&self, args: &[&str]) -> Result<tokio::process::Command> {
        guarded(self.0.clone(), &self.top(), args).await
    }
}

/// Whether it removes what Git knows about a copy. In the sandbox that is closed to all others, because it decides which
/// settings count there. It starts no filter, and `command` keeps the hooks away.
fn removes_copy(args: &[&str]) -> bool {
    matches!(args, ["worktree", "remove", ..])
}

/// Changes settings of the repository at `dir`, or removes a whole section of them.
///
/// Git writes them to `config.lock` first and then gives that the name of the settings. An agent in the sandbox can put
/// something else there meanwhile, so for its project the file itself is changed, which is closed to the agent.
pub async fn change_settings(dir: &Path, changes: &[&[&str]]) -> anyhow::Result<()> {
    let place = Place::of(dir, USUALLY).await?;
    let (Some(repository), Some(_)) = (&place.repository, &place.inside) else {
        for change in changes {
            let done = command(dir, &[&["config"], *change].concat()).await?.output().await?;
            anyhow::ensure!(done.status.success(), "git config failed: {}", String::from_utf8_lossy(&done.stderr).trim());
        }
        return Ok(());
    };
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _lock = ONE_AT_A_TIME.lock().await;
    let beside = Temporary::new()?;
    let (config, copy) = (Path::new("config"), beside.join("config"));
    let mut old = Vec::new();
    inside::open_in(&repository.common, config)?.read_to_end(&mut old)?;
    std::fs::write(&copy, &old)?;
    for change in changes {
        let mut git = Command::new("git");
        git.arg("config").arg("-f").arg(&copy).args(*change).current_dir(beside.path()).env("GIT_DIR", beside.path());
        let done = tokio::process::Command::from(git).stdin(Stdio::null()).output().await?;
        anyhow::ensure!(done.status.success(), "git config failed: {}", String::from_utf8_lossy(&done.stderr).trim());
    }
    let mut new = std::fs::read(&copy)?;
    let length = new.len();
    // Somebody can read it right now, and no end of the old one may be left for them.
    new.resize(length.max(old.len()), b'\n');
    let mut file = inside::place_to_write_in(&repository.common, config)?.open_to_write()?;
    file.write_all(&new)?;
    Ok(file.set_len(length as u64)?)
}

/// Whether Git runs in the sandbox for `dir`, where it can't write to other folders.
pub async fn runs_inside(dir: &Path) -> Result<bool> {
    Ok(Place::of(dir, USUALLY).await?.inside.is_some())
}

/// `command` that also writes to a folder of NB Code, which has to be there.
pub async fn command_writing_to(folder: &Path, dir: &Path, args: &[&str]) -> Result<tokio::process::Command> {
    let mut guard = Guard::of(dir, USUALLY).await?;
    guard.may_write(folder);
    guarded(guard, dir, args).await
}

/// `command` for an index that only NB Code reads, such as that of a checkpoint. It is alone in its folder. Files are taken
/// as they are when a filter is left out that has to run.
pub async fn command_on_own_index(index: &Path, dir: &Path, args: &[&str]) -> Result<tokio::process::Command> {
    let mut guard = Guard::of(dir, USUALLY).await?;
    if guard.instead.is_some() && matches!(args.first(), Some(&("read-tree" | "checkout-index"))) {
        let brings = guard.brings(dir, args, Some(index)).await?;
        guard = guard.for_changes(brings.as_deref()).await?;
    }
    guard.settings.extend(guard.required.drain(..).map(|filter| (format!("{filter}.required"), "false".into())));
    guard.may_write(index.parent().unwrap_or(index));
    let mut git = guarded(guard, dir, args).await?;
    git.env("GIT_INDEX_FILE", index).env_remove("GIT_OPTIONAL_LOCKS");
    Ok(git)
}

async fn guarded(guard: Guard, dir: &Path, args: &[&str]) -> Result<tokio::process::Command> {
    git_version::check().await?;
    let guard = match CHANGES.try_with(Clone::clone) {
        Ok(files) => guard.for_changes(Some(&files)).await?,
        Err(_) if guard.depends_on_files(args) => {
            let brings = guard.brings(dir, args, None).await?;
            guard.for_changes(brings.as_deref()).await?
        }
        Err(_) => guard,
    };
    let still = match args.get(subcommand(args)) {
        Some(&"add") => [guard.still_repositories(dir).await?, guard.ways_out(dir, NEW_AND_CHANGED).await?].concat(),
        // Only this one shows what is in a file. It knows nothing of new ones.
        Some(&"diff") if reads_files(args) => guard.ways_out(dir, CHANGED).await?,
        // Another branch can have files where Git now finds what a link leads to.
        Some(&"checkout") if !args.contains(&"-b") => {
            if let Some(way) = guard.ways_out(dir, NEW_AND_CHANGED).await?.first() {
                return Err(leads_out(way));
            }
            #[cfg(windows)]
            guard.can_switch(dir, args).await?;
            Vec::new()
        }
        // It says what else has changed then, for which it looks into them.
        Some(&"commit") if guard.has_nothing_to_commit(dir, args).await? => {
            let link = guard.ways_out(dir, NEW_AND_CHANGED).await?.first().map(|way| {
                format!(" `{way}` is a link that leads out of this copy of the project, which can't be part of it. Remove the link first.")
            });
            return Err(Error::other(format!("There is nothing to commit.{}", link.unwrap_or_default())));
        }
        _ => Vec::new(),
    };
    guard.command(dir, args, &still)
}

/// Whether this `git diff` is about the files as they are now. What was committed is shown whatever became of its folder.
fn reads_files(args: &[&str]) -> bool {
    let named = args[subcommand(args) + 1..].iter().take_while(|arg| **arg != "--");
    let commits: Vec<_> = named.clone().filter(|arg| !arg.starts_with('-')).collect();
    !named.clone().any(|arg| matches!(*arg, "--cached" | "--no-index"))
        && commits.len() < 2
        && !commits.iter().any(|arg| arg.contains(".."))
}

/// Refuses to stage a repository inside this one, or a folder around it, when there is no new commit in it. Git would only
/// look for changed files in there, which `command` doesn't let it do. The same for a link that leads out of a copy from
/// outside. `top` is the top of the repository.
pub async fn can_stage(top: &Path, paths: &[String]) -> Result<()> {
    git_version::check().await?;
    let guard = Guard::of(top, USUALLY).await?;
    let is_asked_for = |found: &&String| paths.iter().any(|path| Path::new(found).starts_with(path));
    if let Some(way) = guard.ways_out(top, NEW_AND_CHANGED).await?.iter().find(is_asked_for) {
        return Err(leads_out(way));
    }
    match guard.still_repositories(top).await?.iter().find(is_asked_for) {
        Some(still) => Err(Error::other(format!("`{still}` is a Git repository of its own and has no new commit to stage."))),
        None => Ok(()),
    }
}

fn leads_out(way: &str) -> Error {
    Error::other(format!("`{way}` is a link that leads out of this copy of the project, so nothing was changed."))
}

/// Refuses files that Git would only reach through a link that leads out of a copy from outside. Git for Windows takes a
/// junction for a folder.
pub fn stays_in_copy<'a>(top: &Path, files: impl IntoIterator<Item = &'a Path>) -> Result<()> {
    match ways_out(top, files).into_iter().next() {
        Some(way) => Err(leads_out(&way)),
        None => Ok(()),
    }
}

/// The same for files that Git is about to write. In every project it empties the folder that a junction in the place of
/// such a file leads to.
pub fn can_write<'a>(top: &Path, files: impl IntoIterator<Item = &'a Path> + Clone) -> Result<()> {
    stays_in_copy(top, files.clone())?;
    #[cfg(windows)]
    if let Some(link) = inside::junctions(top, files).first() {
        return Err(Error::other(format!(
            "`{}` is a link to a folder now, and Git would empty that folder to write its file. Remove the link first. Nothing was changed.",
            link.display()
        )));
    }
    Ok(())
}

/// The first link on the way to each of these files that leads out of a copy from outside. Git names a repository, which it
/// also sees behind a link, with a slash at the end.
pub fn ways_out<'a>(top: &Path, files: impl IntoIterator<Item = &'a Path>) -> BTreeSet<String> {
    if !cfg!(windows) || outside::copy_of(top).is_none() {
        return BTreeSet::new();
    }
    let folder = |file: &'a Path| if file.as_os_str().as_encoded_bytes().ends_with(b"/") { Some(file) } else { file.parent() };
    let folders: BTreeSet<&Path> = files.into_iter().filter_map(folder).collect();
    let out = folders.into_iter().filter(|folder| inside::leads_elsewhere(&top.join(folder)));
    let first = out.filter_map(|folder| folder.ancestors().filter(|at| inside::leads_elsewhere(&top.join(at))).last());
    first.map(|way| way.to_string_lossy().into_owned()).collect()
}

/// `command` for code that isn't async. Not for `add` and `commit`.
pub fn blocking_command(dir: &Path, args: &[&str]) -> Result<Command> {
    blocking_commands(dir)?(args)
}

/// `blocking_command` for several at once, which looks at the project only once.
pub fn blocking_commands(dir: &Path) -> Result<impl Fn(&[&str]) -> Result<Command>> {
    git_version::check_blocking()?;
    // These run here, because what a caller says about hooks doesn't reach another thread.
    let place = Place::around(dir, wait_for(Repository::of(dir, USUALLY))?);
    let listed = wait_for(repository::output(place.list(dir, USUALLY)?));
    let (guard, dir) = (Guard::new(place, listed)?, dir.to_path_buf());
    Ok(move |args: &[&str]| {
        // Nobody can ask here which files it brings.
        let closed = guard.depends_on_files(args).then(|| guard.clone().for_unknown_changes()).transpose()?;
        Ok(closed.as_ref().unwrap_or(&guard).command(&dir, args, &[])?.into_std())
    })
}

/// Leaves out the same for another program that calls Git in `dir`, such as an agent.
pub async fn guard(command: &mut tokio::process::Command, dir: &Path) -> Result<()> {
    let mut guard = Guard::of(dir, USUALLY).await;
    if guard.as_ref().is_err_and(|e| e.kind() == ErrorKind::PermissionDenied) {
        // Git tells an agent how to have it use the project all the same.
        guard = Guard::of(dir, WHOEVER_OWNS_IT).await;
    }
    match guard {
        // Agents go into other repositories too, so this one isn't named for them.
        Ok(guard) => guard.apply(command.as_std_mut(), None),
        // Git keeps out of this one by itself then, and works in others.
        Err(e) if repository::is_of_plain_files(&e) => set(command.as_std_mut(), &[no_plain_files()]),
        Err(e) if matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::PermissionDenied) => {
            command.env("GIT_DIR", NOWHERE);
        }
        // Without a Git that NB Code can use there is nothing to keep off.
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::Unsupported) => {}
        Err(e) => return Err(e),
    }
    Ok(())
}

/// `guard` for a program of NB Code that calls Git and writes to `folder`. It goes into the sandbox as a whole.
pub async fn guard_inside(mut command: Command, folder: &Path, dir: &Path) -> Result<tokio::process::Command> {
    let mut guard = Guard::of(dir, USUALLY).await?;
    guard.may_write(folder);
    guard.apply(&mut command, None);
    put_inside(command, guard.inside.as_ref())
}

/// Whether agents get no Git in `dir`, because it isn't clear which repository that would use. The changes say why.
pub async fn is_off(dir: &Path) -> bool {
    Repository::of(dir, USUALLY).await.is_err_and(|e| e.kind() == ErrorKind::InvalidData)
}

/// The programs that stay off in this project, for the user to read.
pub async fn left_out(dir: &Path) -> Vec<String> {
    Guard::of(dir, USUALLY).await.map(|guard| guard.left_out).unwrap_or_default()
}

/// What the user is asked before the programs that a project names may run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Question {
    pub programs: Vec<String>,
    /// Those of them that a yes doesn't let run, because an agent works in the sandbox here.
    pub stay_off: Vec<String>,
    /// Whether the others run in the sandbox.
    pub sandboxed: bool,
    /// What they do, or what is different about that since the user allowed them.
    pub text: String,
    pub changed: bool,
    /// Stands for exactly this.
    pub digest: String,
}

pub async fn question(dir: &Path) -> Option<Question> {
    let guard = for_the_user(Guard::of(dir, USUALLY)).await.ok().filter(|guard| !guard.left_out.is_empty())?;
    let OfGit { shown: now, digest, .. } = guard.what_they_run(guard.since.as_deref());
    let mut said = guard.allowed_before.as_ref().map_or_else(|| now.clone(), |before| difference(before, &now));
    if guard.since.is_some() {
        said.insert(0, AFTER_THE_SANDBOX.into());
    } else if said.is_empty() {
        said.push("What changed isn't shown: it is far down in a long file, or can hold keys.".into());
    }
    let text = said.join(if guard.allowed_before.is_some() { "\n" } else { "\n\n" });
    let sandboxed = guard.inside.is_some();
    let stay_off = guard.left_out.iter().filter(|line| sandboxed && is_about_others(line, &guard.top)).cloned().collect();
    Some(Question { programs: guard.left_out, stay_off, sandboxed, text, changed: guard.allowed_before.is_some(), digest })
}

/// Such a program is for other computers or the user's keys, and Git doesn't reach those from the sandbox. What does, never
/// asks the project.
fn is_about_others(line: &str, top: &Path) -> bool {
    let (key, value) = line.split_once(" = ").unwrap_or((line, ""));
    if key == "core.sshcommand" && is_plain_ssh(value, top) {
        return false;
    }
    let of_core = ["core.askpass", "core.gitproxy", "core.sshcommand", "pre-push hook"].contains(&key);
    of_core || ["credential.", "gpg.", "lfs.customtransfer.", "protocol.", "remote."].iter().any(|section| key.starts_with(section))
}

/// The person decides about that too.
const AFTER_THE_SANDBOX: &str =
    "An agent worked in the sandbox here. It could also change files that aren't shown, such as the programs in `node_modules`.";

/// What is new, part by part. A part is a setting or a file, and starts with its name.
fn difference(before: &[String], now: &[String]) -> Vec<String> {
    let name = |part: &str| part.split([',', '=', '\n']).next().unwrap_or_default().trim().to_string();
    let mut said = Vec::new();
    for part in now.iter().filter(|part| !before.contains(part)) {
        let earlier = before.iter().find(|earlier| name(earlier) == name(part) && !now.contains(earlier));
        let (old, new): (Vec<&str>, Vec<&str>) = (earlier.map_or(Vec::new(), |part| part.lines().collect()), part.lines().collect());
        let same = |(old, new): &(&&str, &&str)| old == new;
        // The first line has the name, and how many lines there are.
        let start = 1 + old.iter().zip(&new).skip(1).take_while(same).count();
        let end = old.iter().rev().zip(new.iter().rev()).take_while(same).count().min(old.len().min(new.len()).saturating_sub(start));
        said.push(new[0].to_string());
        said.extend(old.iter().take(old.len() - end).skip(start).map(|line| format!("- {line}")));
        said.extend(new.iter().take(new.len() - end).skip(start).map(|line| format!("+ {line}")));
    }
    let gone = before.iter().filter(|part| !now.iter().any(|still| name(still) == name(part)));
    said.extend(gone.map(|part| format!("{} is gone.", name(part))));
    said
}

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// What the user allowed in a repository, and the text they saw last.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Yes {
    digests: Vec<String>,
    shown: Vec<String>,
}

/// Separate copies can be at different commits, so what was allowed earlier can be right in another one.
const MOST_DIGESTS: usize = 50;

/// Lets Git start the programs that these projects name, now and later. In a copy with files from outside that is about
/// the hooks there too.
pub fn allow<'a>(dirs: impl IntoIterator<Item = &'a Path>) -> anyhow::Result<()> {
    let (allowed, done) = each(dirs, |dir| Allowed::of(dir, None));
    write_down(allowed).and(done)
}

/// The same for what the user was asked. `digest` is that of the question.
pub fn allow_this(dir: &Path, digest: &str) -> anyhow::Result<()> {
    write_down([Allowed::of(dir, Some(digest))?])
}

/// What a yes is about.
struct Allowed {
    /// The copy with files from outside, if it is one.
    copy: Option<PathBuf>,
    /// The repository, and what its programs are now, if that can be told.
    repository: Option<(PathBuf, Option<Yes>)>,
}

impl Allowed {
    fn of(dir: &Path, asked: Option<&str>) -> anyhow::Result<Self> {
        let copy = outside::copy_of(dir);
        let Some(repository) = found(dir)? else { return Ok(Self { copy, repository: None }) };
        let decides = repository.decides().to_path_buf();
        let place = Place::around(dir, Some(repository));
        let listed = place.list(dir, USUALLY).and_then(|list| wait_for(repository::output(list))).and_then(parse);
        let all = match listed {
            Ok(all) => all,
            Err(problem) if asked.is_some() => return Err(problem.into()),
            Err(_) => return Ok(Self { copy, repository: Some((decides, None)) }),
        };
        let guard = Guard { top: place.top.clone(), ..Guard::default() }.keep_off(&all, place.repository.as_ref());
        let OfGit { shown, digest, .. } = guard.what_they_run(place.since().as_deref());
        if asked.is_some_and(|asked| *asked != digest) {
            bail!("These programs have changed again. Look at them once more.");
        }
        if asked.is_some() && digest == TOO_MUCH && outside::was_sandboxed(&place.top, &place.original).is_some() {
            bail!("These programs run more files than NB Code compares, so they stay off where an agent worked in the sandbox.");
        }
        // It also counts once an agent is in the sandbox again, where nothing can come of it.
        let yes = Yes { digests: vec![guard.what_they_run(None).digest, digest], shown };
        Ok(Self { copy, repository: Some((decides, Some(yes))) })
    }
}

fn write_down(all: impl IntoIterator<Item = Allowed>) -> anyhow::Result<()> {
    let _lock = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut allowed: BTreeSet<PathBuf> = files::read(&allowed_file());
    let mut programs: BTreeMap<PathBuf, Yes> = files::read(&programs_file());
    for Allowed { copy, repository } in all {
        allowed.extend(copy);
        let Some((decides, now)) = repository else { continue };
        if let Some(now) = now {
            let yes = programs.entry(decides.clone()).or_default();
            yes.digests.retain(|known| !now.digests.contains(known));
            yes.digests.extend(now.digests);
            yes.digests.dedup();
            yes.digests.drain(..yes.digests.len().saturating_sub(MOST_DIGESTS));
            yes.shown = now.shown;
        }
        allowed.insert(decides);
    }
    files::write(&programs_file(), &programs)?;
    let res = files::write(&allowed_file(), &allowed);
    invalidate_git_caches();
    res
}

/// The same for what agents follow there too. One of the two can be kept without the other.
pub fn allow_all(dirs: &[&Path]) -> anyhow::Result<()> {
    let failed =
        [allow(dirs.iter().copied()), crate::agent_settings::allow(dirs.iter().copied())].into_iter().filter_map(|done| done.err());
    let why: BTreeSet<String> = failed.map(|e| format!("{e:#}")).collect();
    anyhow::ensure!(why.is_empty(), "{}", why.into_iter().collect::<Vec<_>>().join("\n"));
    Ok(())
}

/// What `who` says for each of them, and for which it could not.
pub(crate) fn each<'a, T>(
    dirs: impl IntoIterator<Item = &'a Path>,
    who: impl Fn(&Path) -> anyhow::Result<T>,
) -> (Vec<T>, anyhow::Result<()>) {
    let (mut all, mut failed) = (Vec::new(), Vec::new());
    for dir in dirs {
        match who(dir) {
            Ok(found) => all.push(found),
            Err(e) => failed.push(format!("{}: {e:#}", dir.display())),
        }
    }
    (all, if failed.is_empty() { Ok(()) } else { Err(anyhow::anyhow!(failed.join("\n"))) })
}

pub(crate) fn allow_no_longer(copy: &Path) -> anyhow::Result<()> {
    let _lock = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut allowed: BTreeSet<PathBuf> = files::read(&allowed_file());
    if allowed.remove(copy) {
        let res = files::write(&allowed_file(), &allowed);
        invalidate_git_caches();
        res
    } else {
        Ok(())
    }
}

/// Once, after the update that brought this check: projects from before keep working as they did.
/// Not awaited, because one of them can be on a drive that doesn't answer.
pub fn allow_known_projects(roots: Vec<String>) {
    if !allowed_file().exists() {
        std::thread::spawn(move || {
            if let Err(e) = allow_all(&roots.iter().map(Path::new).collect::<Vec<_>>()) {
                eprintln!("could not keep the hooks and filters of your projects: {e:#}");
            }
        });
    }
}

struct CachedJsonFile<T> {
    path: PathBuf,
    stamp: Option<(Option<SystemTime>, u64)>,
    value: T,
}

fn json_file_stamp(path: &Path) -> Option<(Option<SystemTime>, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok(), meta.len()))
}

static ALLOWED_CACHE: std::sync::LazyLock<std::sync::RwLock<Option<CachedJsonFile<BTreeSet<PathBuf>>>>> =
    std::sync::LazyLock::new(std::sync::RwLock::default);
static PROGRAMS_CACHE: std::sync::LazyLock<std::sync::RwLock<Option<CachedJsonFile<BTreeMap<PathBuf, Yes>>>>> =
    std::sync::LazyLock::new(std::sync::RwLock::default);

fn read_allowed_cached() -> BTreeSet<PathBuf> {
    let path = allowed_file();
    let stamp = json_file_stamp(&path);
    if let Some(cached) = ALLOWED_CACHE.read().unwrap_or_else(|e| e.into_inner()).as_ref()
        && cached.path == path
        && cached.stamp == stamp
    {
        return cached.value.clone();
    }
    let value: BTreeSet<PathBuf> = files::read(&path);
    *ALLOWED_CACHE.write().unwrap_or_else(|e| e.into_inner()) = Some(CachedJsonFile { path, stamp, value: value.clone() });
    value
}

fn read_programs_cached() -> BTreeMap<PathBuf, Yes> {
    let path = programs_file();
    let stamp = json_file_stamp(&path);
    if let Some(cached) = PROGRAMS_CACHE.read().unwrap_or_else(|e| e.into_inner()).as_ref()
        && cached.path == path
        && cached.stamp == stamp
    {
        return cached.value.clone();
    }
    let value: BTreeMap<PathBuf, Yes> = files::read(&path);
    *PROGRAMS_CACHE.write().unwrap_or_else(|e| e.into_inner()) = Some(CachedJsonFile { path, stamp, value: value.clone() });
    value
}

fn invalidate_git_caches() {
    *ALLOWED_CACHE.write().unwrap_or_else(|e| e.into_inner()) = None;
    *PROGRAMS_CACHE.write().unwrap_or_else(|e| e.into_inner()) = None;
}

fn allowed_file() -> PathBuf {
    crate::nb_home_dir().join("git-allowed.json")
}

fn programs_file() -> PathBuf {
    crate::nb_home_dir().join("git-programs.json")
}

/// Git's own folder for the project that `dir` is in. The worktrees of a project share it. Fails where it isn't clear.
pub fn shared_folder(dir: &Path) -> Result<Option<PathBuf>> {
    Ok(wait_for(Repository::of(dir, USUALLY))?.map(|repository| repository.common))
}

/// The repository that Git uses in `dir`. `None` also where it uses none and NB Code runs no Git, for whatever reason, so
/// that nothing there can be allowed. Fails only when nobody can say.
fn found(dir: &Path) -> Result<Option<Repository>> {
    use ErrorKind::{InvalidData, NotADirectory, NotFound, PermissionDenied, Unsupported};
    match wait_for(Repository::of(dir, USUALLY)) {
        Err(e) if matches!(e.kind(), InvalidData | NotADirectory | NotFound | PermissionDenied | Unsupported) => Ok(None),
        found => found,
    }
}

type StillRuns = fn(&Path) -> Result<bool>;
static STILL_RUNS: OnceLock<StillRuns> = OnceLock::new();

/// Tells how to find out whether anything still runs in the sandbox of the project in a folder.
pub fn look_what_runs_with(look: StillRuns) {
    let _ = STILL_RUNS.set(look);
}

/// The folder that stands for `dir` in a list of allowed ones. For a worktree that is the same folder in the
/// project it was made from. `dir` has no links in its path.
pub(crate) fn original_folder(dir: &Path) -> Result<PathBuf> {
    let found = found(dir)?;
    let there = found.as_ref().and_then(|found| Some(found.original()?.join(dir.strip_prefix(&found.top).ok()?)));
    // Without a slash at its end, which joining nothing leaves.
    Ok(there.map_or_else(|| dir.to_path_buf(), |there| there.components().collect()))
}

/// Refuses a folder in a copy from outside that is a link by now. The same when its `.git` leads to another computer: an
/// agent can have written that, and Git looks there at once.
pub(crate) fn stays_here(dir: &Path) -> Result<()> {
    let Some(copy) = outside::copy_of(dir) else { return Ok(()) };
    let dir = inside::real(dir)?;
    for folder in dir.ancestors().take_while(|folder| cfg!(windows) && folder.starts_with(&copy)) {
        let entry = folder.join(".git");
        if inside::leads_to_another_computer(&entry) || names_another_computer(&copy, folder, &inside::read(&entry).unwrap_or_default()) {
            let why = "The Git folder of this copy of the project is on another computer, so Git doesn't start here.";
            return Err(Error::new(ErrorKind::InvalidData, why));
        }
    }
    Ok(())
}

/// Whether the text of a `.git` in `folder` leads Git to another computer than the one that the project itself is on.
fn names_another_computer(copy: &Path, folder: &Path, text: &[u8]) -> bool {
    // Git puts something else in the place of what isn't UTF-8, and what that leads to is anyone's guess.
    let Ok(text) = std::str::from_utf8(text) else { return true };
    let Some(named) = text.strip_prefix("gitdir:").map(str::trim) else { return false };
    let is_beside = |project: &Path| inside::join(project, named).is_ok();
    match inside::join(&repository::for_git(folder), named) {
        // As Windows reads it, which leaves out a dot at the end of a name.
        Ok(to) => std::path::absolute(to).map_or(true, |to| inside::leads_to_another_computer(&to)),
        // A drive can stand for a folder of another computer, and Git names that one.
        Err(_) => !outside::project_of(copy)
            .is_some_and(|project| is_beside(&project) || project.canonicalize().is_ok_and(|project| is_beside(&project))),
    }
}

struct Setting {
    /// From the project rather than from the user or the system.
    own: bool,
    key: String,
    value: Option<String>,
}

/// Where a Git runs.
struct Place {
    repository: Option<Repository>,
    /// The folder with the files.
    top: PathBuf,
    /// That of the project whose Git folder it uses, also when it only claims to belong to it.
    original: PathBuf,
    inside: Option<Inside>,
}

impl Place {
    async fn of(dir: &Path, how: &[&str]) -> Result<Self> {
        Ok(Self::around(dir, Repository::of(dir, how).await?))
    }

    fn around(dir: &Path, repository: Option<Repository>) -> Self {
        let top = repository.as_ref().map_or(dir, |repository| &repository.top).to_path_buf();
        let common = repository.as_ref().map(|repository| &repository.common).filter(|common| common.ends_with(".git"));
        let original = common.and_then(|common| common.parent()).unwrap_or(&top).to_path_buf();
        // The Git of an agent is in the sandbox with it, or neither is.
        let is_for_agent = STARTED_BY.try_with(|by| *by == By::Agent).unwrap_or_default();
        let sandbox = outside::sandbox_of(&top, &original).filter(|_| !is_for_agent);
        // An agent in one folder of a repository commits the others too, and Git brings all of them back.
        let inside = sandbox.map(|sandbox| Inside { sandbox: Sandbox { folder: top.clone(), ..sandbox }, ..Inside::default() });
        Self { repository, top, original, inside }
    }

    /// See `outside::since`.
    fn since(&self) -> Option<String> {
        outside::since(&self.top, &self.original)
    }

    fn list(&self, dir: &Path, how: &[&str]) -> Result<tokio::process::Command> {
        if self.inside.is_none() {
            self.check_links()?;
        }
        let mut git = Command::new("git");
        git.args(how).args(["config", "--list", "--null", "--show-scope", "--includes"]).current_dir(dir);
        repository::NAMES.iter().for_each(|name| _ = git.env_remove(name));
        set(&mut git, &[(MARK.into(), String::new()), no_plain_files()]);
        put_inside(git, self.inside.as_ref())
    }

    /// Git writes through a link in the place of most of its files. An agent in the sandbox can leave one that leads to a file
    /// outside of it, and once the sandbox is off, Git gets there.
    fn check_links(&self) -> Result<()> {
        /// By folder: until when that was, and when to look again because something still ran.
        static KNOWN: Mutex<BTreeMap<PathBuf, (String, Option<Instant>)>> = Mutex::new(BTreeMap::new());
        let Some(common) = self.repository.as_ref().map(|repository| &repository.common) else { return Ok(()) };
        let Some(since) = self.since() else { return Ok(()) };
        let known = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
        if known().get(common).is_some_and(|(at, again)| *at == since && again.is_none_or(|again| Instant::now() < again)) {
            return Ok(());
        }
        // Asked first, so that nothing comes after the look.
        let written_at = outside::written_at(&self.top, &self.original);
        let still_runs = written_at.iter().any(|folder| STILL_RUNS.get().is_some_and(|runs| runs(folder).unwrap_or(true)));
        let inner = |entry: &walkdir::DirEntry| {
            let is_in = |name: &str| entry.path().parent().is_some_and(|folder| folder.ends_with(name));
            // Git writes no hooks. And it writes objects under another name first.
            !(entry.file_name() == "hooks" || is_in("objects") && entry.file_name().len() == 2 && !entry.path_is_symlink())
        };
        for entry in walkdir::WalkDir::new(common).into_iter().filter_entry(inner).flatten().filter(walkdir::DirEntry::path_is_symlink) {
            let leads_to = entry.path().canonicalize();
            if !leads_to.as_ref().is_ok_and(|to| to.starts_with(common) || to.starts_with(&self.top)) {
                let to = leads_to.or_else(|_| entry.path().read_link())?;
                return Err(Error::other(format!(
                    "{} is a link to {}, and Git would write there. An agent worked in the sandbox here and can have made it, so NB Code doesn't use Git in this project. If you don't need the link, remove it in a terminal.",
                    entry.path().display(),
                    to.display()
                )));
            }
        }
        known().insert(common.clone(), (since, still_runs.then(|| Instant::now() + STAYS_LISTED)));
        Ok(())
    }
}

fn no_plain_files() -> (String, String) {
    (repository::NO_PLAIN_FILES.into(), "explicit".into())
}

fn parse(listed: Output) -> Result<Vec<Setting>> {
    let said = String::from_utf8_lossy(&listed.stderr);
    let too_old = || Error::new(ErrorKind::Unsupported, "This Git is too old to be told what to leave out.");
    if !listed.status.success() {
        return Err(if said.contains("unknown option") { too_old() } else { Error::other(said.trim().to_string()) });
    }
    let mut parts = listed.stdout.split(|byte| *byte == 0);
    let mut settings = Vec::new();
    while let (Some(scope), Some(setting)) = (parts.next(), parts.next()) {
        let text = String::from_utf8_lossy(setting);
        let (key, value) = text.split_once('\n').map_or((&*text, None), |(key, value)| (key, Some(value.to_string())));
        // Apple's Git reads a file of its own first and calls that "unknown". What a project sets has a name.
        let own = !matches!(scope, b"system" | b"global" | b"command" | b"unknown");
        // It could not be replaced, because its name here is not its real one.
        if own && key.contains(char::REPLACEMENT_CHARACTER) && replacement(key, value.as_deref()).is_some() {
            return Err(Error::other(format!("This project's Git settings name a program in an unreadable way: {key}")));
        }
        settings.push(Setting { own, key: key.into(), value });
    }
    if settings.iter().any(|setting| setting.key == MARK) { Ok(settings) } else { Err(too_old()) }
}

/// Adds settings that count more than those in any file.
fn set(command: &mut Command, settings: &[(String, String)]) {
    // The user may pass some this way too.
    let first: usize = std::env::var("GIT_CONFIG_COUNT").ok().and_then(|count| count.parse().ok()).unwrap_or(0);
    for (at, (key, value)) in settings.iter().enumerate() {
        command.env(format!("GIT_CONFIG_KEY_{}", first + at), key).env(format!("GIT_CONFIG_VALUE_{}", first + at), value);
    }
    command.env("GIT_CONFIG_COUNT", (first + settings.len()).to_string());
}

/// What Git gets in place of a program the project names, unless the user has one there. `None` for settings
/// that start nothing.
fn replacement(key: &str, value: Option<&str>) -> Option<&'static str> {
    let (section, rest) = key.split_once('.')?;
    let (name, last) = rest.rsplit_once('.').map_or(("", rest), |(name, last)| (name, last));
    let is_switch =
        || value.is_none_or(|value| ["", "true", "false", "yes", "no", "on", "off", "0", "1"].contains(&&*value.to_lowercase()));
    Some(match (section, name, last) {
        ("core", "", "fsmonitor") if !is_switch() => "false",
        ("core", "", "sshcommand") => "ssh",
        ("core", "", "askpass" | "gitproxy") => "",
        ("core", "", "alternaterefscommand") => "true",
        ("credential", _, "helper") => "",
        ("diff", "", "external") | ("diff", _, "command" | "textconv") => "",
        ("filter", _, "clean" | "smudge" | "process") => "",
        ("gc", "", "recentobjectshook") => "0",
        ("gpg", "" | "openpgp", "program") => "gpg",
        ("gpg", "x509", "program") => "gpgsm",
        ("gpg", "ssh", "program") => "ssh-keygen",
        ("gpg", "ssh", "defaultkeycommand") => "",
        ("hook", _, "command") => "false",
        ("lfs", name, "clean" | "smudge") if name.starts_with("extension.") => "",
        ("lfs", name, "path") if name.starts_with("customtransfer.") => "",
        // What Git does with a file that has no driver.
        ("merge", _, "driver") => "git merge-file -q --marker-size=%L %A %O %B",
        ("protocol", "" | "ext", "allow") => "never",
        ("remote", _, "receivepack") => "git-receive-pack",
        ("remote", _, "uploadpack") => "git-upload-pack",
        _ => return None,
    })
}

fn is_on(value: Option<&str>) -> bool {
    value.is_none_or(|value| ["true", "yes", "on", "1"].contains(&&*value.to_lowercase()))
}

/// For `core.hooksPath`: a folder that nobody can put a hook into. On Windows `/dev/null` is one that anybody can make.
pub const NO_HOOKS: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// For `GIT_DIR`: where there never is a repository.
const NOWHERE: &str = NO_HOOKS;

/// Stands in the list of what is left out.
const YOUR_HOOKS: &str = "your own hooks too, because they can start these";

/// Switches off the hooks in every folder, and those that are written down as settings.
fn no_hooks(all: &[Setting]) -> Vec<(String, String)> {
    let named = all.iter().filter(|setting| setting.key.starts_with("hook.")).filter_map(|setting| setting.key.strip_suffix(".command"));
    let off = named.map(|hook| (format!("{hook}.enabled"), "false".into()));
    off.chain([("core.hooksPath".into(), NO_HOOKS.into())]).collect()
}

/// What a person reads when Git refuses a file because of a filter that is left out. Without the filter, Git would store
/// something else than the project means to, such as the text of a file that it encrypts.
const LEFT_OUT: &str = "This project has a filter that has to run on some of these files, and NB Code leaves it out. Look at it under Changes and allow it there, or use Git in a terminal.";

/// What Git said about a command that failed, for a person.
pub fn problem(said: &str) -> &str {
    if said.contains(LEFT_OUT) { LEFT_OUT } else { said.trim() }
}

/// These store the files of the project, or make a new copy of them. Others show the files, or bring back what is stored.
const STORES: [&str; 7] = ["add", "apply", "commit", "hash-object", "stash", "update-index", "worktree"];

/// These start hooks, or filters for a new copy of a file, and those can need the network.
const STARTS_MORE: [&str; 9] = ["checkout", "commit", "hook", "merge", "reset", "restore", "stash", "switch", "worktree"];

/// For a shell.
fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

/// Git LFS as it is installed, and not as a file of the project at `top`.
fn git_lfs(top: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "git-lfs.exe" } else { "git-lfs" };
    let programs = std::env::split_paths(&std::env::var_os("PATH")?).map(|folder| folder.join(name)).collect::<Vec<_>>();
    programs.into_iter().find(|program| {
        let real = program.canonicalize();
        let is_the_projects = program.starts_with(top) || real.is_ok_and(|real| real.starts_with(top)) || leads_into_a_project(program);
        program.is_absolute() && program.is_file() && !is_the_projects
    })
}

/// The same setting with the installed Git LFS, if it is one of those that Git LFS writes itself.
fn of_lfs(key: &str, value: Option<&str>, top: &Path) -> Option<String> {
    let way = key.strip_prefix("filter.")?.rsplit_once('.')?.1;
    let is_own = matches!(
        (way, value?),
        ("clean", "git-lfs clean -- %f") | ("smudge", "git-lfs smudge -- %f") | ("process", "git-lfs filter-process")
    );
    let program = quoted(&is_own.then(|| git_lfs(top))??);
    Some(value?.replacen("git-lfs", &if way == "process" { program } else { program.replace('%', "%%") }, 1))
}

/// Whether a hook does no more than what Git LFS writes in it. A push without it leaves the files of LFS behind.
fn is_hook_of_lfs(file: &std::fs::DirEntry) -> bool {
    let text = std::fs::read_to_string(file.path()).unwrap_or_default();
    let does = text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#'));
    let own = format!("git lfs {} \"$@\"", file.file_name().display());
    does.filter(|line| !line.starts_with("command -v git-lfs >/dev/null 2>&1 || {")).eq([own.as_str()])
}

/// What a Git may do that runs in the sandbox of the agents whose files it reads and writes.
#[derive(Debug, Clone, Default)]
pub struct Inside {
    pub sandbox: Sandbox,
    /// Folders of NB Code that it writes to.
    pub writes: Vec<PathBuf>,
    /// Whether it removes what Git knows about a copy of the project. Then it starts no program.
    pub removes_copy: bool,
    /// Whether it gets to the network, if the agents do. Git doesn't need that, and is much quicker without.
    pub is_online: bool,
}

type PutInside = fn(&mut tokio::process::Command, &Inside) -> Result<()>;
static PUT_INSIDE: OnceLock<PutInside> = OnceLock::new();

/// Tells how to put a Git in a sandbox. Until then none runs where agents have one.
pub fn start_inside_with(put: PutInside) {
    let _ = PUT_INSIDE.set(put);
}

/// Where Git and what it starts are looked for. A folder that an agent writes to doesn't count, and neither does one with a
/// program for Git that is a link to there.
fn of_the_users_path() -> OsString {
    let all = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::env::split_paths(&all).filter(|folder| folder.is_absolute() && is_the_users(folder))).unwrap_or(all)
}

/// What Git starts by its name alone.
const PROGRAMS: [&str; 5] = ["git", "ssh", "gpg", "gh", "sh"];

fn is_the_users(folder: &Path) -> bool {
    /// By folder, with when something in it last changed.
    static KNOWN: Mutex<BTreeMap<PathBuf, (Option<SystemTime>, Vec<PathBuf>)>> = Mutex::new(BTreeMap::new());
    if leads_into_a_project(folder) {
        return false;
    }
    let changed = folder.metadata().and_then(|folder| folder.modified()).ok();
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let (at, links) = known.entry(folder.into()).or_default();
    if *at != changed || changed.is_none() {
        let is_one = |file: &std::fs::DirEntry| PROGRAMS.iter().any(|name| file.file_name().to_string_lossy().starts_with(name));
        let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
        let found = files.filter(|file| is_one(file) && file.file_type().is_ok_and(|kind| kind.is_symlink()));
        (*at, *links) = (changed, found.map(|file| file.path()).collect());
    }
    !links.iter().any(|link| leads_into_a_project(link))
}

/// Whether any step on the way to this file or folder is where an agent writes, with every link that is followed.
fn leads_into_a_project(path: &Path) -> bool {
    let (mut at, mut rest) = (PathBuf::new(), path.to_path_buf());
    // As far as systems follow links.
    let mut links = 0..40;
    loop {
        let mut parts = rest.components();
        let Some(part) = parts.next() else { return false };
        let after = parts.as_path().to_path_buf();
        if part == std::path::Component::ParentDir {
            _ = at.pop()
        } else {
            at.push(part)
        }
        if outside::is_written_to(&at) {
            return true;
        }
        rest = match at.read_link() {
            Ok(to) if links.next().is_some() => {
                at.pop();
                to.join(after)
            }
            Ok(_) => return true,
            Err(_) => after,
        };
    }
}

fn put_inside(mut git: Command, inside: Option<&Inside>) -> Result<tokio::process::Command> {
    if inside.is_some() {
        git.env("PATH", of_the_users_path());
    }
    let mut git = tokio::process::Command::from(git);
    if let Some(inside) = inside {
        // The user's own come along as well.
        let given = |name: &std::ffi::OsStr| name.to_string_lossy().starts_with("GIT_CONFIG_");
        let known: Vec<_> = git.as_std().get_envs().map(|(name, _)| name.to_os_string()).collect();
        git.envs(std::env::vars_os().filter(|(name, _)| given(name) && !known.contains(name)));
        let put = PUT_INSIDE.get().ok_or_else(|| Error::new(ErrorKind::Unsupported, "Nothing here can put Git in the sandbox."))?;
        put(&mut git, inside)?;
    }
    Ok(git)
}

/// One that only chooses a key or a settings file of the person. An agent can't write to those.
fn is_plain_ssh(command: &str, top: &Path) -> bool {
    let mut words = command.split_whitespace();
    let whole = |path: &str| path.strip_prefix("~/").and_then(|inside| Some(std::env::home_dir()?.join(inside))).unwrap_or(path.into());
    let is_outside = |path: &str| whole(path).is_absolute() && !whole(path).starts_with(top);
    let is_simple = |word: &str| word.chars().all(|c| c.is_ascii_alphanumeric() || "/~._-=".contains(c)) && !word.contains("..");
    if words.next() != Some("ssh") {
        return false;
    }
    while let Some(option) = words.next() {
        let fits = match option {
            "-i" | "-F" => words.next().is_some_and(|path| is_simple(path) && is_outside(path)),
            "-p" => words.next().is_some_and(|port| port.parse::<u16>().is_ok()),
            "-o" => words.next() == Some("IdentitiesOnly=yes"),
            _ => option == "-oIdentitiesOnly=yes",
        };
        if !fits {
            return false;
        }
    }
    true
}

/// A folder with these hooks in it, by their names. It stays, because the same ones are needed again and again.
fn folder_of_hooks(hooks: &[(String, String)]) -> Result<PathBuf> {
    let name = hex::encode(Sha256::digest(serde_json::to_vec(hooks)?));
    let folder = crate::nb_home_dir().join(HOOK_FOLDERS).join(&name[..24]);
    if !folder.exists() {
        let draft = folder.with_extension(crate::new_id("draft"));
        std::fs::create_dir_all(&draft)?;
        for (hook, text) in hooks {
            let file = draft.join(hook);
            std::fs::write(&file, format!("#!/bin/sh\n{text}\n"))?;
            #[cfg(unix)]
            std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        }
        // Another Git can have made it meanwhile.
        if std::fs::rename(&draft, &folder).is_err() {
            std::fs::remove_dir_all(&draft)?;
        }
    }
    // They are removed when nothing used them for a while.
    let _ = std::fs::File::open(&folder).and_then(|folder| folder.set_modified(SystemTime::now()));
    Ok(folder)
}

/// The repositories inside this one that Git knows of, each with the commit it wrote down, from a list of its files.
fn repositories(listed: &str) -> impl Iterator<Item = (&str, &str)> {
    // "<mode> <commit> <stage>\t<path>"
    listed
        .split('\0')
        .filter_map(|file| file.strip_prefix("160000 ")?.split_once('\t'))
        .map(|(about, path)| (&about[..about.len() - 2], path))
}

/// Where the command itself is in `args`, after Git's own options.
fn subcommand(args: &[&str]) -> usize {
    let mut at = 0;
    while let Some(option) = args.get(at).filter(|arg| arg.starts_with('-')) {
        at += if matches!(*option, "-c" | "-C") { 2 } else { 1 };
    }
    at
}

/// What Git said about the settings in `dir`, when its own file with them was last changed.
struct Listed {
    dir: PathBuf,
    changed: Option<SystemTime>,
    at: Instant,
    output: Output,
}

/// Only for projects whose Git is in the sandbox, where the worst that an older answer does is to leave something out.
static LATELY: Mutex<Vec<Listed>> = Mutex::new(Vec::new());
const STAYS_LISTED: Duration = Duration::from_secs(2);

/// What `git ls-files` lists for `Guard::ways_out`.
const CHANGED: &[&str] = &["--modified"];
const NEW_AND_CHANGED: &[&str] = &["--others", "--modified", "--exclude-standard"];

#[derive(Clone, Default)]
struct Guard {
    allowed: bool,
    /// Where the files of the project are.
    top: PathBuf,
    /// The repository that all this is about, for Git to use no other one.
    named: Vec<(&'static str, OsString)>,
    /// Those of the user stay on.
    users_hooks: bool,
    left_out: Vec<String>,
    /// The files with the hooks among them, and what else is beside them.
    hooks: Vec<PathBuf>,
    /// See `outside::since`.
    since: Option<String>,
    /// What the user saw when they said yes, when that isn't what runs now.
    allowed_before: Option<Vec<String>>,
    settings: Vec<(String, String)>,
    variables: Vec<(&'static str, PathBuf)>,
    /// Which settings count depends on the branch or the folder, so in a new worktree others could.
    conditional: bool,
    /// The filters among those left out that have to run, as the start of their settings.
    required: Vec<String>,
    /// The hooks that only start Git LFS.
    lfs_hooks: Vec<String>,
    /// Set where an agent works in the sandbox.
    inside: Option<Inside>,
    /// Whether Git has any hook or filter to start.
    has_programs: bool,
    /// Where an agent worked in the sandbox and no longer does: what runs, and the guard for a Git that would change it.
    instead: Option<Box<(OfGit, Guard)>>,
}

impl Guard {
    async fn of(dir: &Path, how: &[&str]) -> Result<Self> {
        let place = Place::of(dir, how).await?;
        let changed = place.repository.as_ref().and_then(|own| own.common.join("config").metadata().ok()?.modified().ok());
        // Several commands often follow each other, and each sandbox takes a moment to start.
        let lately = || LATELY.lock().unwrap_or_else(|e| e.into_inner());
        if place.inside.is_some() {
            lately().retain(|known| known.at.elapsed() < STAYS_LISTED);
            let known = lately().iter().find(|known| known.dir == dir && known.changed == changed).map(|known| known.output.clone());
            if let Some(known) = known {
                return Self::new(place, Ok(known));
            }
        }
        let output = repository::output(place.list(dir, how)?).await?;
        if place.inside.is_some() {
            lately().push(Listed { dir: dir.into(), changed, at: Instant::now(), output: output.clone() });
        }
        Self::new(place, Ok(output))
    }

    fn new(place: Place, listed: Result<Output>) -> Result<Self> {
        let all = parse(listed?)?;
        let since = place.since();
        let was_sandboxed = outside::was_sandboxed(&place.top, &place.original).is_some();
        let Place { repository, top, inside, .. } = place;
        let allowed = read_allowed_cached();
        let copy = outside::copy_of(&top);
        let from_outside = copy.as_ref().is_some_and(|copy| !allowed.contains(copy) || outside::is_open(copy));
        let stays_out = copy.is_some() || inside.is_some();
        let stay_out = STAY_OUT.iter().filter(|_| stays_out).map(|(key, value)| (key.to_string(), value.to_string()));
        let without_hooks = WITHOUT_HOOKS.try_with(|()| ()).is_ok();
        // These come last, because the last one counts.
        let no_hooks = if without_hooks { no_hooks(&all) } else { Vec::new() };
        // Not for another repository that lies inside this one as plain files.
        let first = std::iter::once(no_plain_files()).chain(stay_out);
        // Not named, because the hooks would be told so too, and those can go into other repositories.
        let settings = first.clone().chain(no_hooks.clone()).collect();
        let mut open = Self { allowed: true, top: top.clone(), settings, since: since.clone(), ..Self::default() };
        // What the project's settings run can be one of the files from outside.
        let is_allowed = !from_outside && repository.as_ref().is_some_and(|repository| allowed.contains(repository.decides()));
        if is_allowed && inside.is_none() && !was_sandboxed {
            return Ok(open);
        }
        let mut guard = Self { top: top.clone(), settings: first.collect(), since, ..Self::default() }.keep_off(&all, repository.as_ref());
        if let Some(repository) = repository.filter(|_| is_allowed && !guard.left_out.is_empty()) {
            let yes = read_programs_cached().remove(repository.decides());
            let run = guard.what_they_run(guard.since.as_deref());
            if run.digest != TOO_MUCH && yes.as_ref().is_some_and(|yes| yes.digests.contains(&run.digest)) {
                // Nobody expects a hook of the project when NB Code does something by itself.
                if inside.is_none() {
                    open.instead = Some(Box::new((run, guard)));
                } else if STARTED_BY.try_with(|by| *by) != Ok(By::User) {
                    let is_about_hooks = |key: &str| key == "core.hooksPath" || key.starts_with("hook.");
                    open.settings.extend(guard.settings.into_iter().filter(|(key, _)| is_about_hooks(key)));
                }
                (open.inside, open.has_programs) = (inside, true);
                return Ok(open);
            }
            guard.allowed_before = yes.map(|yes| yes.shown);
        }
        guard.inside = inside;
        guard.has_programs = all.iter().any(|setting| !setting.own && setting.key == "core.hookspath")
            || (all.iter().any(|setting| setting.key.starts_with("filter.lfs.")) && git_lfs(&top).is_some());
        if outside::is_strangers(&top) {
            // The user's own settings can name a file here too, which a stranger wrote. That they let commands run doesn't mean this:
            // Git would also start what it has just brought in.
            guard.settings.extend([("core.fsmonitor", "false"), ("core.hooksPath", NO_HOOKS)].map(|(k, v)| (k.into(), v.into())));
        }
        guard.settings.extend(no_hooks);
        guard.add_hooks(&top)?;
        Ok(guard)
    }

    /// Whether it matters which files a Git with `args` changes.
    fn depends_on_files(&self, args: &[&str]) -> bool {
        let changes = |name: &&str| ["checkout", "merge", "reset", "restore", "switch", "worktree"].contains(name);
        (self.instead.is_some() || !self.required.is_empty()) && args.get(subcommand(args)).is_some_and(changes)
    }

    /// The files that a Git with `args` brings from a commit, or from the `index` of NB Code. `None` where that can't be told.
    async fn brings(&self, dir: &Path, args: &[&str], index: Option<&Path>) -> Result<Option<Vec<String>>> {
        let at = subcommand(args);
        let (before, paths) = args.split_at(args.iter().position(|arg| *arg == "--").unwrap_or(args.len()));
        let (name, options) = (args[at], &before[at + 1..]);
        let has = |any: &[&str]| options.iter().any(|option| any.contains(option));
        let nothing = match name {
            "reset" => !has(&["--hard", "--keep"]),
            "restore" => has(&["--staged"]) && !has(&["--worktree"]),
            "worktree" => options.first() != Some(&"add"),
            "read-tree" => !has(&["-u"]),
            _ => has(&["--abort"]),
        };
        if nothing {
            return Ok(Some(Vec::new()));
        }
        let mut commits = Vec::new();
        let mut rest = options.iter().copied();
        while let Some(option) = rest.next() {
            match option.split_once('=') {
                Some(("--source", commit)) => commits.push(commit),
                _ if option.starts_with("--pathspec-from-file") => return Ok(None),
                _ if ["-m", "-b", "-B", "-c", "-C"].contains(&option) && name != "read-tree" => _ = rest.next(),
                _ if !option.starts_with('-') => commits.push(option),
                _ => {}
            }
        }
        match name {
            // The word `add`, and the new folder.
            "worktree" => _ = commits.drain(..commits.len().min(2)),
            // What was there, and what comes.
            "read-tree" => commits = commits.split_off(commits.len().saturating_sub(1)),
            _ => {}
        }
        if commits.is_empty() {
            match name {
                // It only starts a branch here.
                "checkout" | "switch" => return Ok(Some(Vec::new())),
                "checkout-index" => {}
                _ => commits.push("HEAD"),
            }
        }
        let paths = if paths.is_empty() { &["--"] } else { paths };
        let look = async |commits: &[&str]| {
            let args = [&["diff", "--name-only", "-z", "--no-renames", "--ignore-submodules"], commits, paths].concat();
            let found = self.ask(dir, &args, index, repository::LIMIT).await?;
            let names = String::from_utf8_lossy(&found.stdout).split_terminator('\0').map(String::from).collect::<Vec<_>>();
            Ok::<_, Error>(found.status.success().then_some(names))
        };
        if name == "checkout-index" {
            return look(&[]).await;
        }
        let mut all = Vec::new();
        for commit in commits {
            // Git takes the name of a branch that is only elsewhere yet.
            let elsewhere = format!("refs/remotes/origin/{commit}");
            let mut found = None;
            for commit in [commit, &elsewhere] {
                // What was compared is what is here now, which can be something else than the last commit.
                let Some(mut names) = look(&[commit]).await? else { continue };
                if paths == ["--"] && ["checkout", "merge", "switch"].contains(&name) {
                    let Some(moved) = look(&["HEAD", commit]).await? else { continue };
                    names.retain(|name| moved.contains(name));
                }
                found = Some(self.without_the_same(names, commit).await?);
                break;
            }
            let Some(found) = found else { return Ok(None) };
            all.extend(found);
        }
        Ok(Some(all))
    }

    /// Leaves out those files that matter and are in the commit as they are here. Git names them too when it doesn't track them
    /// here, such as in a copy for a helper, which is made from all files.
    async fn without_the_same(&self, names: Vec<String>, commit: &str) -> Result<Vec<String>> {
        let Some((run, closed)) = self.instead.as_deref() else { return Ok(names) };
        let (matter, mut left): (Vec<_>, Vec<_>) = names.into_iter().partition(|name| run.depends_on(name));
        // So many can't all be named to a program.
        if matter.is_empty() || matter.len() > 200 {
            left.extend(matter);
            return Ok(left);
        }
        let place = Temporary::new()?;
        let index = place.join("index");
        let read = self.ask(&closed.top, &["read-tree", commit], Some(&index), repository::LIMIT).await?;
        let mut args = vec!["--literal-pathspecs", "diff", "--name-only", "-z", "--no-renames", "--ignore-submodules", "--"];
        args.extend(matter.iter().map(String::as_str));
        let other = self.ask(&closed.top, &args, Some(&index), repository::LIMIT).await?;
        if read.status.success() && other.status.success() {
            left.extend(String::from_utf8_lossy(&other.stdout).split_terminator('\0').map(String::from));
        } else {
            left.extend(matter);
        }
        Ok(left)
    }

    /// The guard for a Git that changes these files, or some that nobody knows.
    async fn for_changes(mut self, paths: Option<&[String]>) -> Result<Self> {
        if self.instead.as_ref().is_some_and(|instead| paths.is_none_or(|paths| paths.iter().any(|path| instead.0.depends_on(path)))) {
            // What comes in would run before anybody has seen it.
            self = self.for_unknown_changes()?;
        }
        match paths {
            Some(paths) if !self.required.is_empty() && self.is_filtered(paths).await? => Err(Error::other(LEFT_OUT)),
            _ => Ok(self),
        }
    }

    /// The same for a Git of which nobody knows the files.
    fn for_unknown_changes(mut self) -> Result<Self> {
        if let Some(instead) = self.instead.take() {
            let is_without_hooks = WITHOUT_HOOKS.try_with(|()| ()).is_ok();
            let hooks =
                self.settings.into_iter().filter(|(key, _)| is_without_hooks && (key == "core.hooksPath" || key.starts_with("hook.")));
            self = instead.1;
            self.add_hooks(&self.top.clone())?;
            self.settings.extend(hooks);
        }
        Ok(self)
    }

    /// Whether a filter that has to run and is left out is for one of these files.
    async fn is_filtered(&self, paths: &[String]) -> Result<bool> {
        // This says which files it is for, and git reads the new one first.
        if paths.iter().any(|path| Path::new(path).ends_with(".gitattributes")) {
            return Ok(true);
        }
        let mut git = Command::new("git");
        let args = ["check-attr", "-z", "--stdin", "filter"];
        git.args(args).current_dir(&self.top);
        self.apply_here(&mut git, &args);
        let mut git = put_inside(git, self.inside.as_ref())?;
        let late = |error: Error| if error.kind() == ErrorKind::TimedOut { Error::other(repository::TOO_LONG) } else { error };
        let answer = running::output_of(&mut git, Some(paths.join("\0").as_bytes()), repository::LIMIT).await.map_err(late)?;
        if !answer.status.success() {
            return Err(Error::other(String::from_utf8_lossy(&answer.stderr).trim().to_string()));
        }
        // For each file: its name, `filter`, and the name of that.
        let answer = String::from_utf8_lossy(&answer.stdout).into_owned();
        let is_left_out = |name: &str| self.required.iter().any(|filter| filter.strip_prefix("filter.") == Some(name));
        Ok(answer.split('\0').skip(2).step_by(3).any(is_left_out))
    }

    fn may_write(&mut self, folder: &Path) {
        if let Some(inside) = &mut self.inside {
            inside.writes.push(folder.into());
        }
    }

    /// Leaves out each program that the project itself names.
    fn keep_off(mut self, all: &[Setting], repository: Option<&Repository>) -> Self {
        let users = |key: &str| all.iter().rfind(|setting| !setting.own && setting.key == key).and_then(|setting| setting.value.clone());
        let guard = &mut self;
        guard.named = repository.map_or_else(|| vec![("GIT_DIR", NOWHERE.into())], |repository| repository.named.clone());
        for Setting { key, value, .. } in all.iter().filter(|setting| setting.own) {
            if let Some(same) = repository.and_then(|repository| of_lfs(key, value.as_deref(), &repository.top)) {
                guard.settings.push((key.clone(), same));
                continue;
            }
            if key.starts_with("includeif.") {
                guard.conditional = true;
                guard.left_out.push(format!("{key} = {}", value.as_deref().unwrap_or_default()));
            }
            let Some(instead) = replacement(key, value.as_deref()).filter(|_| *value != users(key)) else { continue };
            guard.left_out.push(format!("{key} = {}", value.as_deref().unwrap_or_default()));
            match key.split('.').next().unwrap_or_default() {
                // Git asks all helpers in turn. An empty one makes it forget those before.
                "credential" => {
                    let helpers = all
                        .iter()
                        .filter(|setting| !setting.own && setting.key.starts_with("credential.") && setting.key.ends_with(".helper"));
                    guard.settings.push(("credential.helper".into(), String::new()));
                    guard.settings.extend(helpers.map(|helper| (helper.key.clone(), helper.value.clone().unwrap_or_default())));
                }
                "gc" => guard.settings.extend([("gc.auto", instead), ("maintenance.auto", "false")].map(|(k, v)| (k.into(), v.into()))),
                "hook" => guard.settings.push((format!("{}.enabled", key.trim_end_matches(".command")), instead.into())),
                "protocol" => guard.settings.push(("protocol.ext.allow".into(), users("protocol.ext.allow").unwrap_or(instead.into()))),
                "filter" => {
                    let (filter, _) = key.rsplit_once('.').unwrap_or_default();
                    let has_to_run = all.iter().rfind(|setting| setting.key == format!("{filter}.required"));
                    let has_to_run = has_to_run.is_some_and(|setting| is_on(setting.value.as_deref()));
                    if has_to_run && users(key).is_none() && !guard.required.iter().any(|known| known == filter) {
                        guard.required.push(filter.into());
                    }
                    guard.settings.push((key.clone(), users(key).unwrap_or(instead.into())));
                }
                "core" if key == "core.gitproxy" => guard.variables.push(("GIT_PROXY_COMMAND", PathBuf::new())),
                _ => guard.settings.push((key.clone(), users(key).unwrap_or(instead.into()))),
            }
        }
        if let Some(repository) = repository {
            guard.keep_hooks_off(repository, all, users("core.hookspath"));
            // Git can be told to read and change the files of another folder.
            if repository.strays {
                let folder = all.iter().rfind(|setting| setting.own && setting.key == "core.worktree");
                let folder = folder.and_then(|setting| setting.value.as_deref()).unwrap_or_default();
                guard.left_out.push(format!("core.worktree = {folder}"));
                guard.variables.push(("GIT_WORK_TREE", repository::for_git(&repository.top)));
            }
        }
        self
    }

    /// What is left out, as the user is shown it, and a digest of it.
    fn what_they_run(&self, since: Option<&str>) -> OfGit {
        let settings: Vec<&str> = self.left_out.iter().map(String::as_str).filter(|line| line.contains(" = ")).collect();
        behind::of_git(&self.top, &settings, &self.hooks, since)
    }

    fn keep_hooks_off(&mut self, repository: &Repository, all: &[Setting], users: Option<String>) {
        let theirs = all.iter().rfind(|setting| setting.own && setting.key == "core.hookspath").and_then(|setting| setting.value.clone());
        // One that is not a whole path is a folder of each project, also when the user named it.
        let is_whole = |path: &String| path.starts_with(['~', '%']) || Path::new(path).has_root();
        let named = theirs.or(users.clone().filter(|path| !is_whole(path)));
        let users = users.filter(is_whole);
        let own = repository.common.join("hooks");
        let folder = named.as_ref().map(|path| match (path.strip_prefix("~/"), std::env::home_dir()) {
            (Some(inside), Some(home)) => home.join(inside),
            _ => repository.top.join(path),
        });
        let all_in = |folder: &Path| {
            let mut files: Vec<_> = std::fs::read_dir(folder).into_iter().flatten().flatten().collect();
            files.sort_by_key(std::fs::DirEntry::file_name);
            files
        };
        let has_lfs = git_lfs(&repository.top).is_some();
        let hooks_in =
            |folder: &Path| all_in(folder).into_iter().filter(is_hook).partition::<Vec<_>, _>(|file| has_lfs && is_hook_of_lfs(file));
        let (mut of_lfs, mut hooks) = hooks_in(folder.as_deref().unwrap_or(&own));
        // Git itself starts these only without another folder. But many hooks of users call them, and nobody can tell which.
        let own_hooks = hooks_in(&own).1;
        let can_be_called = users.is_some() && !own_hooks.is_empty();
        if users.is_some() {
            // Those of the user count instead. In the usual folder, one that only starts Git LFS does no harm to them.
            hooks.extend(std::mem::take(&mut of_lfs).into_iter().filter(|_| named.is_some()));
        }
        if named.is_some() && can_be_called {
            hooks.extend(own_hooks);
        }
        self.left_out.extend(hooks.iter().map(|file| format!("{} hook", file.file_name().display())).collect::<BTreeSet<_>>());
        self.hooks = match &folder {
            Some(folder) if !folder.starts_with(&repository.common) => {
                // They can start each other. Husky keeps its own part in a folder `_` below those of the project.
                let around = folder.parent().filter(|_| folder.ends_with("_")).map(all_in).unwrap_or_default();
                let beside = around.into_iter().chain(all_in(folder)).map(|file| file.path()).filter(|path| path.is_file());
                beside.chain(hooks.iter().map(|file| file.path()).filter(|path| path.starts_with(&own))).collect()
            }
            _ => hooks.iter().map(|file| file.path()).collect(),
        };
        if can_be_called {
            self.left_out.push(YOUR_HOOKS.into());
            self.settings.extend(no_hooks(all));
            return;
        }
        self.lfs_hooks = of_lfs.iter().map(|file| file.file_name().to_string_lossy().into_owned()).collect();
        self.users_hooks = users.is_some() || all.iter().any(|setting| !setting.own && setting.key.starts_with("hook."));
        if self.users_hooks || named.is_some() || !hooks.is_empty() || !self.lfs_hooks.is_empty() {
            // Said also when the project has none, for one that takes its place meanwhile.
            self.settings.push(("core.hooksPath".into(), users.unwrap_or(NO_HOOKS.into())));
        }
    }

    /// Those of Git LFS run even though the project's own folder with them doesn't count.
    fn add_hooks(&mut self, top: &Path) -> Result<()> {
        if let Some(lfs) = git_lfs(top).filter(|_| !self.lfs_hooks.is_empty()) {
            let start = |name: &String| (name.clone(), format!("exec {} {name} \"$@\"", quoted(&lfs)));
            let hooks: Vec<_> = self.lfs_hooks.iter().map(start).collect();
            self.settings.push(("core.hooksPath".into(), folder_of_hooks(&hooks)?.to_string_lossy().into_owned()));
        }
        Ok(())
    }

    /// `name` is that of Git's command, and `None` when it can be any.
    fn apply(&self, command: &mut Command, name: Option<&str>) {
        let required = self.required.iter().flat_map(|filter| {
            if name.is_some_and(|name| !STORES.contains(&name)) {
                return vec![(format!("{filter}.required"), "false".into())];
            }
            let refuse = format!("echo '{LEFT_OUT}' >&2; false");
            let has_process = self.settings.iter().any(|(key, _)| *key == format!("{filter}.process"));
            // Git removes a file before it asks for the new one, and only a new copy has none yet.
            let smudge = if name.is_none() && !has_process { "cat" } else { &refuse };
            let mut all = vec![(format!("{filter}.clean"), refuse.clone()), (format!("{filter}.smudge"), smudge.into())];
            // It counts more than the other two, also when it is empty.
            all.extend(has_process.then(|| (format!("{filter}.process"), refuse.clone())));
            all
        });
        let settings: Vec<_> = self.settings.iter().cloned().chain(required).collect();
        if !settings.is_empty() {
            set(command, &settings);
        }
        command.envs(self.variables.iter().map(|(name, value)| (name, value)));
    }

    /// The repositories inside this one that are at the commit Git wrote down for them. `git add` looks for changed files
    /// in those, and never has anything to stage for them.
    async fn still_repositories(&self, dir: &Path) -> Result<Vec<String>> {
        // Git says itself that there is none.
        if self.top.join(".git").symlink_metadata().is_err() {
            return Ok(Vec::new());
        }
        let listed = self.ask(dir, &["ls-files", "--stage", "-z", "--full-name", ":/"], None, repository::LIMIT).await?;
        if !listed.status.success() {
            return Err(Error::other(String::from_utf8_lossy(&listed.stderr).trim().to_string()));
        }
        let mut still = Vec::new();
        for (commit, path) in repositories(&String::from_utf8_lossy(&listed.stdout)) {
            let folder = self.top.join(path);
            if cfg!(windows) && inside::leads_elsewhere(&folder) {
                still.push(path.to_string());
                continue;
            }
            // Git stays out of a folder without one.
            if folder.join(".git").symlink_metadata().is_err() {
                continue;
            }
            // One that doesn't say where it is counts as being there.
            let mut git = Command::new("git");
            git.args(["rev-parse", "--verify", "HEAD"]).current_dir(&folder);
            self.apply(&mut git, Some("rev-parse"));
            repository::NAMES.iter().for_each(|name| _ = git.env_remove(name));
            let moved = repository::output(put_inside(git, self.inside.as_ref())?)
                .await
                .is_ok_and(|now| now.status.success() && String::from_utf8_lossy(&now.stdout).trim() != commit);
            still.extend((!moved).then(|| path.to_string()));
        }
        Ok(still)
    }

    /// What Git has to leave out, because it would follow it out of a copy from outside. `which` files it looks for.
    async fn ways_out(&self, dir: &Path, which: &[&str]) -> Result<Vec<String>> {
        if !cfg!(windows) || outside::copy_of(&self.top).is_none() {
            return Ok(Vec::new());
        }
        let args = [&["ls-files"], which, &["-z", "--full-name", ":/"]].concat();
        let listed = self.ask(dir, &args, None, LOOK_LIMIT).await?;
        if !listed.status.success() {
            return Err(Error::other(String::from_utf8_lossy(&listed.stderr).trim().to_string()));
        }
        let listed = String::from_utf8_lossy(&listed.stdout);
        Ok(ways_out(&self.top, listed.split_terminator('\0').map(Path::new)).into_iter().collect())
    }

    /// Refuses another branch when Git would write or remove one of its files through a link.
    #[cfg(windows)]
    async fn can_switch(&self, dir: &Path, args: &[&str]) -> Result<()> {
        let Some(branch) = args[subcommand(args) + 1..].iter().find(|arg| !arg.starts_with('-')) else { return Ok(()) };
        // Without a branch of that name Git makes one, from the one on a server.
        let on_servers = format!("refs/remotes/*/{branch}");
        let found = self.ask(dir, &["for-each-ref", "--format=%(objectname)", &on_servers], None, LOOK_LIMIT).await?;
        for to in String::from_utf8_lossy(&found.stdout).lines().chain([*branch]) {
            // The folders of submodules stay as they are.
            let look = ["diff-tree", "-r", "-z", "--name-only", "--no-renames", "--ignore-submodules", "HEAD", to, "--"];
            // Fails for a branch that isn't there, which Git then says itself.
            let changed = self.ask(dir, &look, None, LOOK_LIMIT).await?;
            can_write(&self.top, String::from_utf8_lossy(&changed.stdout).split_terminator('\0').map(Path::new))?;
        }
        Ok(())
    }

    async fn has_nothing_to_commit(&self, dir: &Path, args: &[&str]) -> Result<bool> {
        if args.contains(&"--allow-empty") {
            return Ok(false);
        }
        let answers = async |args: &[&str]| self.ask(dir, args, None, repository::LIMIT).await.map(|done| done.status.success());
        let amends = args.contains(&"--amend");
        // A merge counts also when it ends with the files as they were, but nothing else does.
        if amends && answers(&["rev-parse", "--quiet", "--verify", "HEAD^2"]).await? {
            return Ok(false);
        }
        let merge = self.ask(dir, &["rev-parse", "--git-path", "MERGE_HEAD"], None, repository::LIMIT).await?;
        if merge.status.success() && dir.join(String::from_utf8_lossy(&merge.stdout).trim_end_matches('\n')).exists() {
            return Ok(false);
        }
        let takes_all = args.iter().any(|arg| *arg == "--all" || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('a')));
        let mut look = vec!["diff", "--quiet", "--no-ext-diff", "--no-textconv", "--ignore-submodules=dirty"];
        look.extend((!takes_all).then_some("--cached"));
        look.extend(if amends { Some("HEAD^") } else { takes_all.then_some("HEAD") });
        answers(&look).await
    }

    /// Asks Git something.
    async fn ask(&self, dir: &Path, args: &[&str], index: Option<&Path>, limit: Duration) -> Result<Output> {
        let mut git = Command::new("git");
        git.args(args).current_dir(dir).env("GIT_OPTIONAL_LOCKS", "0").envs(index.map(|index| ("GIT_INDEX_FILE", index)));
        self.apply_here(&mut git, args);
        repository::output_within(put_inside(git, self.inside.as_ref())?, limit).await
    }

    /// `apply` for a Git of NB Code, which stays in this repository.
    fn apply_here(&self, git: &mut Command, args: &[&str]) {
        repository::NAMES.iter().for_each(|name| _ = git.env_remove(name));
        let command = args.get(subcommand(args)).copied();
        self.apply(git, command);
        let makes_its_own = matches!(command, Some("clone" | "init"));
        // Hooks of the user go into other repositories too, and would be told of this one. These commands start none.
        let starts_none = matches!(command, Some("status" | "diff" | "log" | "show" | "ls-files" | "rev-parse"));
        if !makes_its_own && (starts_none || !self.users_hooks) {
            git.envs(self.named.iter().map(|(name, value)| (name, value)));
        }
    }

    fn command(&self, dir: &Path, args: &[&str], still: &[String]) -> Result<tokio::process::Command> {
        if self.conditional && args.starts_with(&["worktree", "add"]) {
            return Err(Error::other(
                "This project's Git settings change with the branch (includeIf). Look at them, then allow them under Changes to make a copy of the project.",
            ));
        }
        let mut git = Command::new("git");
        if signing::UNSIGNED.try_with(|()| ()).is_ok() {
            git.args(["-c", "commit.gpgSign=false"]);
        }
        self.add_args(&mut git, args, still);
        let name = args.get(subcommand(args)).copied();
        self.apply_here(&mut git, args);
        // `git status` also tidies up the index, which locks it. Stopped halfway, on a big project, it leaves the lock
        // behind, and then nobody can commit any more. A command that has to change the index still locks it.
        git.current_dir(dir).env("GIT_OPTIONAL_LOCKS", "0");
        let is_online = self.has_programs && name.is_some_and(|name| STARTS_MORE.contains(&name));
        put_inside(git, self.inside.clone().map(|inside| Inside { removes_copy: removes_copy(args), is_online, ..inside }).as_ref())
    }

    /// Submodules have settings of their own, which nobody is shown, so no yes is about them. Without these options Git
    /// goes into them.
    fn add_args(&self, git: &mut Command, args: &[&str], still: &[String]) {
        let at = subcommand(args);
        let mut options: Vec<&str> = match args.get(at) {
            _ if self.allowed => vec![],
            Some(&("diff" | "log" | "show")) => vec!["--no-ext-diff", "--no-textconv"],
            Some(&"checkout") => vec!["--quiet"],
            _ => vec![],
        };
        options.extend(match args.get(at) {
            Some(&("status" | "diff")) => Some("--ignore-submodules=dirty"),
            Some(&"update-index") => Some("--ignore-submodules"),
            _ => None,
        });
        git.args(STAY_OUT.iter().flat_map(|(key, value)| ["-c".to_string(), format!("{key}={value}")]));
        if !matches!(args.get(at), Some(&("status" | "commit" | "worktree"))) {
            // Only these read this themselves, and a worktree with a repository inside is never removed. The Git that others
            // start in there is one of them and gives up, so nothing runs for a command that can't be told to stay out, or in
            // a repository that came after `still` was read.
            git.args(["-c", "status.showUntrackedFiles=stay-out"]);
        }
        let (before, after) = args.split_at(args.len().min(at + 1));
        let after: Vec<&str> = after.iter().filter(|arg| !arg.starts_with("--ignore-submodules")).copied().collect();
        // For `add` the caller has asked `can_stage`.
        if still.is_empty() || args.get(at) == Some(&"add") && before.contains(&"--literal-pathspecs") {
            git.args(before).args(options).args(after);
            return;
        }
        // With this option no name can be left out, so each says for itself that it is one.
        let is_literal = before.contains(&"--literal-pathspecs");
        git.args(before.iter().filter(|arg| **arg != "--literal-pathspecs")).args(options);
        let (about, names) = after.split_at(after.iter().position(|arg| *arg == "--").unwrap_or(after.len()));
        git.args(about).arg("--");
        git.args(names.iter().skip(1).map(|name| if is_literal { format!(":(literal){name}") } else { name.to_string() }));
        git.args(still.iter().map(|path| format!(":(top,exclude,literal){path}")));
    }
}

/// The names of all hooks that run here have a dash. Examples end in `.sample`.
fn is_hook(file: &std::fs::DirEntry) -> bool {
    let name = file.file_name().to_string_lossy().into_owned();
    #[cfg(unix)]
    let runs = |meta: std::fs::Metadata| {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    };
    #[cfg(not(unix))]
    let runs = |meta: std::fs::Metadata| meta.is_file();
    name.contains('-') && !name.contains('.') && file.path().metadata().is_ok_and(runs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SandboxMode::{self, Off, WorkspaceWrite};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    /// Tells the programs that Git starts, in the variable `PLACE`, that it is in a sandbox.
    fn sandbox(project: &Path, mode: SandboxMode) {
        start_inside_with(|git, _| {
            git.env("PLACE", " inside");
            Ok(())
        });
        outside::sandboxed([(Sandbox { folder: project.into(), mode, ports: vec![] }, vec![])]).unwrap();
    }

    /// A path as Git's settings and scripts have it.
    fn written(path: &Path) -> String {
        path.display().to_string().replace(std::path::MAIN_SEPARATOR, "/")
    }

    #[test]
    fn nobody_can_put_a_hook_where_there_are_none() {
        let _ = std::fs::create_dir_all(NO_HOOKS);
        assert!(std::fs::write(Path::new(NO_HOOKS).join("pre-commit"), "").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_git_folder_is_only_on_this_computer_or_where_the_project_is() {
        let copy = std::env::temp_dir().join(crate::new_id("nb-copy"));
        std::fs::create_dir_all(copy.join("lib")).unwrap();
        // Nobody has this address, so whoever asks there waits for many seconds.
        std::os::windows::fs::symlink_dir(r"\\192.0.2.77\share", copy.join("away")).unwrap();
        outside::remember(None, [(&*copy.to_string_lossy(), "")]);
        outside::belongs_to(&copy, Path::new(r"\\shop.invalid\work\shop"));
        let top = copy.canonicalize().unwrap();
        let leads_far = |folder: &str, text: &[u8]| names_another_computer(&top, &top.join(folder), text);
        let began = std::time::Instant::now();
        for text in [
            &b"gitdir: //shop.invalid/work/shop/.git/worktrees/one\n"[..],
            b"gitdir: //SHOP.invalid/work/shop/.git/worktrees/one",
            b"gitdir: C:/shop/.git/worktrees/one\n",
            b"gitdir: ../../shop/.git/worktrees/one/modules/lib\n",
            b"something else",
            b"",
        ] {
            assert!(!leads_far("lib", text), "{}", text.escape_ascii());
        }
        for text in [
            &b"gitdir: //192.0.2.77/share/.git\n"[..],
            b"gitdir: //shop.invalid/other/.git\n",
            b"gitdir: //192.0.2.77/sh\xffre/.git\n",
            b"gitdir: sh\xffre\n",
            b"gitdir: ../away\n",
            b"gitdir: ../away./x\n",
            b"gitdir: ../lib/../away/x\n",
            b"gitdir: ../away\0x\n",
        ] {
            assert!(leads_far("lib", text), "{}", text.escape_ascii());
        }
        assert!(began.elapsed() < Duration::from_secs(15), "it asked the other computer");
        let _ = std::fs::remove_dir_all(&copy);
    }

    /// A project whose settings name a program wherever Git takes one. Each writes its name to `ran`.
    struct Hostile {
        root: PathBuf,
        project: PathBuf,
    }

    impl Hostile {
        fn new() -> Self {
            let root = std::env::temp_dir().join(crate::new_id("nb-git"));
            let project = root.join("project");
            std::fs::create_dir_all(&project).unwrap();
            let hostile = Self { root, project };
            hostile.plain(&["init", "-q", "-b", "main"]);
            // Git for Windows changes the ends of lines otherwise.
            hostile.plain(&["config", "core.autocrlf", "false"]);
            for (file, text) in [("a.txt", "one\n"), ("b.bin", "x\n"), ("c.md", "m\n")] {
                std::fs::write(hostile.project.join(file), text).unwrap();
            }
            hostile.commit_all("first");
            hostile.plain(&["branch", "other"]);
            hostile
        }

        /// Git as anyone runs it, for setting things up.
        fn plain(&self, args: &[&str]) {
            let mut git = Command::new("git");
            git.args(["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args);
            let done = git.current_dir(&self.project).output().unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        }

        fn commit_all(&self, message: &str) {
            self.plain(&["add", "-A"]);
            self.plain(&["commit", "-q", "-m", message]);
        }

        fn program(&self, name: &str) -> String {
            let path = self.root.join(name.replace(['/', '='], "_"));
            std::fs::write(&path, format!("#!/bin/sh\necho \"{name}$PLACE\" >> '{}'\ncat\n", written(&self.root.join("ran")))).unwrap();
            #[cfg(unix)]
            std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
            written(&path)
        }

        fn arm(&self) {
            for key in [
                "core.fsmonitor",
                "core.sshCommand",
                "core.askPass",
                "core.alternateRefsCommand",
                "diff.external",
                "diff.odd.textconv",
                "diff.odd.command",
                "filter.odd.clean",
                "filter.odd.smudge",
                "filter.a=b.clean",
                "filter.a=b.smudge",
                "merge.odd.driver",
                "gpg.program",
                "credential.helper",
                "gc.recentObjectsHook",
                "remote.origin.receivepack",
                "remote.origin.uploadpack",
            ] {
                self.plain(&["config", "--file", ".git/config", key, &self.program(key)]);
            }
            self.plain(&["config", "protocol.ext.allow", "always"]);
            self.plain(&["config", "log.showSignature", "true"]);
            self.plain(&["config", "gc.auto", "1"]);
            std::fs::write(self.project.join(".git/info/attributes"), "*.txt filter=odd diff=odd merge=odd\n*.bin filter=a=b diff=odd\n")
                .unwrap();
            for hook in [
                "pre-commit",
                "commit-msg",
                "post-commit",
                "post-checkout",
                "post-index-change",
                "reference-transaction",
                "post-merge",
                "pre-push",
                "pre-auto-gc",
            ] {
                std::fs::copy(self.program(hook), self.project.join(".git/hooks").join(hook)).unwrap();
            }
        }

        fn ran(&self) -> Vec<String> {
            let ran = std::fs::read_to_string(self.root.join("ran")).unwrap_or_default();
            let _ = std::fs::remove_file(self.root.join("ran"));
            ran.lines().map(String::from).collect::<BTreeSet<_>>().into_iter().collect()
        }

        async fn run(&self, args: &[&str]) -> Output {
            // Files that look touched make Git read them again.
            for file in ["a.txt", "b.bin"] {
                let path = self.project.join(file);
                std::fs::write(&path, std::fs::read(&path).unwrap()).unwrap();
            }
            let mut git = command(&self.project, args).await.unwrap();
            git.env("GIT_AUTHOR_NAME", "T")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "T")
                .env("GIT_COMMITTER_EMAIL", "t@example.com");
            git.stdin(Stdio::null()).output().await.unwrap()
        }
    }

    impl Drop for Hostile {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[tokio::test]
    async fn a_hostile_project_starts_nothing() {
        let hostile = Hostile::new();
        hostile.arm();
        // The trap works: this is what Git does on its own.
        std::fs::write(hostile.project.join("a.txt"), "two\n").unwrap();
        let _ = Command::new("git").arg("status").current_dir(&hostile.project).output().unwrap();
        let ran = hostile.ran();
        assert!(["core.fsmonitor", "filter.odd.clean", "post-index-change"].iter().all(|name| ran.iter().any(|r| r == name)), "{ran:?}");

        let copy = hostile.root.join("copy").display().to_string();
        std::fs::write(hostile.project.join("b.bin"), "y\n").unwrap();
        for args in [
            &["status", "--porcelain"][..],
            &["--no-optional-locks", "diff", "HEAD", "--numstat"],
            &["-c", "core.quotePath=false", "diff", "HEAD"],
            &["log", "-1", "-p"],
            &["show"],
            &["add", "-A"],
            &["commit", "-m", "second"],
            &["checkout", "other", "--"],
            &["checkout", "main", "--"],
            &["worktree", "add", "-b", "copy", &copy, "other"],
            &["worktree", "remove", "--force", &copy],
        ] {
            let done = hostile.run(args).await;
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
            assert_eq!(hostile.ran(), [""; 0], "git {args:?}");
        }
        let left_out = left_out(&hostile.project).await;
        for program in ["filter.a=b.clean = ", "core.fsmonitor = ", "pre-commit hook"] {
            assert!(left_out.iter().any(|line| line.starts_with(program)), "{program}: {left_out:?}");
        }
        assert!(!left_out.iter().any(|line| line.contains("sample")), "{left_out:?}");
    }

    /// Git reads its settings from more files than the one of the repository, and each can change after a look at all of them.
    #[tokio::test]
    async fn settings_that_change_right_after_a_look_are_looked_at_again() {
        let hostile = Hostile::new();
        let git_folder = hostile.project.join(".git");
        hostile.plain(&["config", "include.path", "more"]);
        hostile.plain(&["config", "extensions.worktreeConfig", "true"]);
        let setting = |name: &str| format!("[core]\n\tfsmonitor = \"{}\"\n", hostile.program(name));
        for file in ["more", "config.worktree"] {
            assert!(hostile.run(&["status", "--porcelain"]).await.status.success());
            assert_eq!(hostile.ran(), [""; 0], "{file}");
            std::fs::write(git_folder.join(file), setting(file)).unwrap();
            assert!(hostile.run(&["status", "--porcelain"]).await.status.success());
            assert_eq!(hostile.ran(), [""; 0], "{file} came after the look");
            assert!(left_out(&hostile.project).await.iter().any(|line| line.starts_with("core.fsmonitor = ")), "{file}");
            // The trap works: this is what Git does on its own.
            let _ = Command::new("git").arg("status").current_dir(&hostile.project).output().unwrap();
            assert_eq!(hostile.ran(), [file]);
            std::fs::remove_file(git_folder.join(file)).unwrap();
        }
    }

    #[tokio::test]
    async fn a_merge_without_its_driver_still_merges() {
        let hostile = Hostile::new();
        let lines = |first: &str, last: &str| format!("{first}\n2\n3\n4\n5\n6\n7\n{last}\n");
        let save = |text: String| std::fs::write(hostile.project.join("a.txt"), text).unwrap();
        save(lines("1", "8"));
        hostile.commit_all("lines");
        hostile.plain(&["checkout", "-q", "-B", "other"]);
        save(lines("one", "8"));
        hostile.commit_all("top");
        hostile.plain(&["checkout", "-q", "main"]);
        save(lines("1", "eight"));
        hostile.commit_all("bottom");
        hostile.arm();
        let merged = hostile.run(&["merge", "--no-ff", "-m", "both", "other"]).await;
        assert!(merged.status.success(), "{}", String::from_utf8_lossy(&merged.stdout));
        assert_eq!(std::fs::read_to_string(hostile.project.join("a.txt")).unwrap(), lines("one", "eight"));
        assert_eq!(hostile.ran(), [""; 0]);
    }

    #[tokio::test]
    async fn hooks_that_are_allowed_stay_off_where_they_should() {
        let hostile = Hostile::new();
        for hook in ["pre-commit", "post-commit"] {
            std::fs::copy(hostile.program(hook), hostile.project.join(".git/hooks").join(hook)).unwrap();
        }
        hostile.plain(&["config", "hook.named.command", &hostile.program("named")]);
        hostile.plain(&["config", "hook.named.event", "pre-commit"]);
        allow([hostile.project.as_path()]).unwrap();
        let commit = ["commit", "--allow-empty", "-m", "empty"];
        assert!(without_hooks(hostile.run(&commit)).await.status.success());
        assert_eq!(hostile.ran(), [""; 0]);
        assert!(hostile.run(&commit).await.status.success());
        assert!(hostile.ran().contains(&"pre-commit".to_string()));
    }

    impl Hostile {
        /// What is left out and what runs when someone with this hooks folder of their own commits in `dir`.
        fn commit_with(&self, hooks: &str, dir: &Path) -> (Vec<String>, Vec<String>) {
            self.commit_after(hooks, dir, || {})
        }

        /// The same when something `happens` once NB Code has looked.
        fn commit_after(&self, hooks: &str, dir: &Path, happens: impl FnOnce()) -> (Vec<String>, Vec<String>) {
            let settings = self.root.join("gitconfig");
            std::fs::write(&settings, format!("[core]\n\thooksPath = {hooks}\n[user]\n\tname = T\n\temail = t@example.com\n")).unwrap();
            let theirs = |mut git: Command| git.env("GIT_CONFIG_GLOBAL", &settings).output();
            let found = Repository::read(dir, theirs(Repository::ask(dir, USUALLY)).unwrap()).unwrap();
            let place = Place::around(dir, found);
            let listed = theirs(place.list(dir, USUALLY).unwrap().into_std());
            let guard = Guard::new(place, listed).unwrap();
            let commit = guard.command(dir, &["commit", "--allow-empty", "-m", "empty"], &[]).unwrap().into_std();
            happens();
            let done = theirs(commit).unwrap();
            assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
            (guard.left_out, self.ran())
        }

        /// A hooks folder for the whole computer, whose hook calls the one of the project.
        fn users_hooks(&self) -> String {
            let folder = self.root.join("hooks");
            std::fs::create_dir(&folder).unwrap();
            let call = "hook=\"$(git rev-parse --git-common-dir)/hooks/pre-commit\"\n[ ! -x \"$hook\" ] || exec \"$hook\"\n";
            let mine = std::fs::read_to_string(self.program("mine")).unwrap() + call;
            std::fs::copy(self.program("mine"), folder.join("pre-commit")).unwrap();
            std::fs::write(folder.join("pre-commit"), mine).unwrap();
            written(&folder)
        }

        fn add_hook(&self, folder: &str) {
            std::fs::create_dir_all(self.project.join(folder)).unwrap();
            std::fs::copy(self.program(folder), self.project.join(folder).join("pre-commit")).unwrap();
        }
    }

    #[test]
    fn hooks_of_the_user_call_none_of_a_project_before_the_yes() {
        let hostile = Hostile::new();
        let (hooks, copy) = (hostile.users_hooks(), hostile.project.with_file_name("copy"));
        hostile.plain(&["worktree", "add", "-q", &copy.to_string_lossy()]);
        for dir in [&hostile.project, &copy] {
            assert_eq!(hostile.commit_with(&hooks, dir), (vec![], vec!["mine".into()]), "there is nothing to call");
        }
        hostile.add_hook(".git/hooks");
        for dir in [&hostile.project, &copy] {
            assert_eq!(hostile.commit_with(&hooks, dir), (vec!["pre-commit hook".into(), YOUR_HOOKS.into()], vec![]));
        }
        allow([hostile.project.as_path()]).unwrap();
        for dir in [&hostile.project, &copy] {
            assert_eq!(hostile.commit_with(&hooks, dir), (vec![], vec![".git/hooks".into(), "mine".into()]));
        }
    }

    #[test]
    fn hooks_of_the_user_call_none_in_a_copy_from_outside_before_its_own_yes() {
        let hostile = Hostile::new();
        let (hooks, copy) = (hostile.users_hooks(), hostile.project.with_file_name("copy"));
        hostile.plain(&["worktree", "add", "-q", &copy.to_string_lossy()]);
        hostile.add_hook(".git/hooks");
        allow([hostile.project.as_path()]).unwrap();
        outside::remember(None, [(&*copy.to_string_lossy(), "")]);
        assert_eq!(hostile.commit_with(&hooks, &copy), (vec!["pre-commit hook".into(), YOUR_HOOKS.into()], vec![]));
        allow([copy.as_path()]).unwrap();
        assert_eq!(hostile.commit_with(&hooks, &copy), (vec![], vec![".git/hooks".into(), "mine".into()]));
    }

    #[test]
    fn a_hooks_folder_that_a_project_names_does_not_replace_the_users() {
        let hostile = Hostile::new();
        let hooks = hostile.users_hooks();
        hostile.add_hook("checks");
        hostile.plain(&["config", "core.hooksPath", "checks"]);
        assert_eq!(hostile.commit_with(&hooks, &hostile.project), (vec!["pre-commit hook".into()], vec!["mine".into()]));
        hostile.add_hook(".git/hooks");
        assert_eq!(hostile.commit_with(&hooks, &hostile.project), (vec!["pre-commit hook".into(), YOUR_HOOKS.into()], vec![]));
    }

    #[test]
    fn a_hooks_folder_inside_each_project_is_the_projects() {
        let hostile = Hostile::new();
        hostile.add_hook("checks");
        assert_eq!(hostile.commit_with("checks", &hostile.project), (vec!["pre-commit hook".into()], vec![]));
        allow([hostile.project.as_path()]).unwrap();
        assert_eq!(hostile.commit_with("checks", &hostile.project), (vec![], vec!["checks".into()]));
    }

    #[tokio::test]
    async fn files_from_outside_need_a_yes_of_their_own() {
        let hostile = Hostile::new();
        std::fs::create_dir_all(hostile.project.join(".claude")).unwrap();
        std::fs::write(hostile.project.join(".claude/settings.json"), r#"{"hooks":{}}"#).unwrap();
        hostile.commit_all("settings");
        let copy = hostile.project.with_file_name("copy");
        hostile.plain(&["worktree", "add", "-q", &copy.to_string_lossy()]);
        std::fs::copy(hostile.program("pre-commit"), hostile.project.join(".git/hooks/pre-commit")).unwrap();
        let both = [hostile.project.as_path()];
        allow(both).and_then(|()| crate::agent_settings::allow(both)).unwrap();
        let commit = async || {
            let args = ["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "--allow-empty", "-m", "empty"];
            let done = command(&copy, &args).await.unwrap().stdin(Stdio::null()).output().await.unwrap();
            assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
            !hostile.ran().is_empty()
        };
        assert!(commit().await && crate::agent_settings::left_out(&copy).is_empty());

        outside::remember(None, [(&*copy.to_string_lossy(), "")]);
        assert!(!commit().await);
        assert_eq!(
            (left_out(&copy).await, crate::agent_settings::left_out(&copy)),
            (vec!["pre-commit hook".into()], vec![".claude/settings.json".into()])
        );
        assert!(left_out(&hostile.project).await.is_empty(), "the project itself stays as it was");

        allow([copy.as_path()]).and_then(|()| crate::agent_settings::allow([copy.as_path()])).unwrap();
        assert!(commit().await && crate::agent_settings::left_out(&copy).is_empty());
        outside::has_changed(&copy).unwrap();
        assert!(!commit().await && !crate::agent_settings::left_out(&copy).is_empty());
    }

    #[tokio::test]
    async fn the_users_own_settings_start_nothing_of_a_stranger_also_after_the_yes() {
        let hostile = Hostile::new();
        let global = hostile.root.join("global");
        std::fs::write(&global, format!("[core]\n\tfsmonitor = {}\n", hostile.program("named"))).unwrap();
        let look = async || {
            let mut git = tokio::process::Command::new("git");
            git.arg("status").current_dir(&hostile.project).env("GIT_CONFIG_GLOBAL", &global).stdin(Stdio::null());
            guard(&mut git, &hostile.project).await.unwrap();
            git.output().await.unwrap();
            hostile.ran()
        };
        assert_eq!(look().await, ["named"], "in their own project it counts");
        outside::remember(None, [(&*hostile.project.to_string_lossy(), "")]);
        assert_eq!(look().await, [""; 0]);
        outside::allow_commands(&hostile.project, outside::came_last(&hostile.project)).unwrap();
        assert!(outside::unallowed_copy(&hostile.project).is_none());
        assert_eq!(look().await, [""; 0]);
    }

    #[tokio::test]
    async fn a_repository_that_came_as_plain_files_starts_nothing() {
        for whose in ["", outside::FROM_BOAT] {
            let hostile = Hostile::new();
            hostile.plain(&["init", "-q", "--bare", "vendor/x"]);
            let inside = hostile.project.join("vendor/x");
            for (key, value) in [("core.bare", "false"), ("core.worktree", "."), ("core.fsmonitor", &hostile.program("inside"))] {
                hostile.plain(&["config", "--file", "vendor/x/config", key, value]);
            }
            let look = async |guarded: bool| {
                let mut git = tokio::process::Command::new("git");
                git.arg("status").current_dir(&inside).stdin(Stdio::null());
                if guarded {
                    guard(&mut git, &hostile.project).await.unwrap();
                }
                git.output().await.unwrap();
                hostile.ran()
            };
            assert_eq!(look(false).await, ["inside"], "the trap works");
            outside::remember(None, [(&*hostile.project.to_string_lossy(), whose)]);
            assert_eq!(look(true).await, [""; 0]);
        }
    }

    #[tokio::test]
    async fn settings_that_change_with_the_branch_are_not_followed_into_a_copy() {
        let hostile = Hostile::new();
        let smudge = hostile.program("late");
        std::fs::write(hostile.project.join(".git/late"), format!("[filter \"late\"]\n\tsmudge = {smudge}\n")).unwrap();
        std::fs::write(hostile.project.join(".git/info/attributes"), "* filter=late\n").unwrap();
        hostile.plain(&["config", "includeIf.onbranch:copy.path", "late"]);
        let copy = hostile.root.join("copy").display().to_string();
        let refused = command(&hostile.project, &["worktree", "add", "-b", "copy", &copy]).await.unwrap_err();
        assert!(refused.to_string().contains("includeIf"));
        assert!(!left_out(&hostile.project).await.is_empty(), "or it could not be allowed");
    }

    #[tokio::test]
    async fn a_submodule_cannot_start_anything_either() {
        let hostile = Hostile::new();
        let inner = hostile.project.join("inner");
        std::fs::create_dir(&inner).unwrap();
        std::fs::write(inner.join("x.txt"), "one\n").unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
                    .args(args)
                    .current_dir(&inner)
                    .output()
                    .unwrap()
                    .status
                    .success()
            )
        };
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["commit", "-qm", "inner"]);
        hostile.commit_all("with a repository inside");
        git(&["config", "filter.inner.clean", &hostile.program("inner")]);
        std::fs::write(inner.join(".git/info/attributes"), "* filter=inner\n").unwrap();
        std::fs::write(inner.join("x.txt"), "two\n").unwrap();
        for args in [&["status", "--porcelain"][..], &["diff", "HEAD"], &["checkout", "other", "--"]] {
            hostile.run(args).await;
            assert_eq!(hostile.ran(), [""; 0], "git {args:?}");
        }
    }

    /// A program in a container writes to its copy, and to the settings of any repository inside it, at any time. A folder
    /// that was downloaded can bring one along.
    #[tokio::test]
    async fn no_git_goes_into_a_repository_inside_another() {
        for (kind, is_allowed) in ["copy", "sandboxed", "project"].into_iter().flat_map(|kind| [(kind, false), (kind, true)]) {
            let hostile = Hostile::new();
            let inner = hostile.project.join("inner");
            std::fs::create_dir(&inner).unwrap();
            let in_there = |args: &[&str]| {
                let identity = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
                let done = Command::new("git").args(identity).args(args).current_dir(&inner).output().unwrap();
                assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
            };
            std::fs::write(inner.join("x.txt"), "one\n").unwrap();
            in_there(&["init", "-q"]);
            in_there(&["add", "-A"]);
            in_there(&["commit", "-qm", "inner"]);
            hostile.commit_all("with a repository inside, and nothing that says so");
            in_there(&["config", "core.fsmonitor", &hostile.program("inner")]);
            in_there(&["config", "filter.inner.clean", &hostile.program("inner")]);
            std::fs::write(inner.join(".git/info/attributes"), "* filter=inner\n").unwrap();
            let arm = |text: &str| {
                std::fs::write(inner.join("x.txt"), text).unwrap();
                std::fs::write(hostile.project.join("a.txt"), text).unwrap();
            };
            arm("two\n");
            hostile.plain(&["add", "-A"]);
            assert_eq!(hostile.ran(), ["inner"], "the trap works");

            let project = hostile.project.to_string_lossy();
            match kind {
                "copy" => outside::remember(None, [(&*project, "")]),
                "sandboxed" => sandbox(Path::new(&*project), WorkspaceWrite),
                _ => {}
            }
            if is_allowed {
                allow([hostile.project.as_path()]).unwrap();
            }
            for (at, args) in [
                &["status", "--porcelain=v2", "--untracked-files=all", "--ignore-submodules=none"][..],
                &["diff", "HEAD"],
                &["add", "--all", "--ignore-errors", "--", "."],
                &["add", "-A"],
                &["--literal-pathspecs", "add", "-A", "--", "a.txt"],
                &["commit", "-a", "-m", "second"],
                &["stash"],
                &["diff-index", "HEAD"],
                &["update-index", "-q", "--refresh"],
                &["reset", "-q"],
                &["reset", "--merge"],
                &["--literal-pathspecs", "restore", "--source=HEAD", "--staged", "--worktree", "--", "a.txt", "inner"],
                &["--literal-pathspecs", "rm", "-q", "-f", "--cached", "--ignore-unmatch", "--", "new.txt"],
                &["read-tree", "-m", "-u", "HEAD", "HEAD"],
                &["checkout", "-f", "other", "--"],
                &["checkout", "-f", "main", "--"],
                &["merge", "--no-ff", "-m", "both", "other"],
            ]
            .into_iter()
            .enumerate()
            {
                arm(&format!("{at}\n"));
                let done = hostile.run(args).await;
                let is_told = !matches!(args[0], "stash" | "diff-index");
                assert!(done.status.success() || !is_told, "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
                assert_eq!(hostile.ran(), [""; 0], "git {args:?}");
            }
            arm("staged\n");
            assert!(hostile.run(&["add", "-A"]).await.status.success());
            let staged = hostile.run(&["diff", "--cached", "--name-only"]).await;
            assert_eq!(String::from_utf8_lossy(&staged.stdout), "a.txt\n");
            let refused = can_stage(&hostile.project, &["a.txt".into(), "inner".into()]).await.unwrap_err();
            assert!(refused.to_string().contains("no new commit to stage"));
            can_stage(&hostile.project, &["a.txt".into(), "inn".into()]).await.unwrap();

            // The files can ask Git to look inside, which it does when it says that there is nothing to commit.
            let asks = "[submodule \"inner\"]\n\tpath = inner\n\turl = ./inner\n\tignore = none\n";
            std::fs::write(hostile.project.join(".gitmodules"), asks).unwrap();
            assert!(hostile.run(&["add", "-A"]).await.status.success());
            assert!(hostile.run(&["commit", "-m", "third"]).await.status.success());
            arm("not staged\n");
            let commit = command(&hostile.project, &["commit", "-m", "nothing"]).await;
            assert_eq!(commit.unwrap_err().to_string(), "There is nothing to commit.");
            assert!(hostile.run(&["commit", "-a", "-m", "fourth"]).await.status.success());
            assert!(hostile.run(&["status", "--porcelain"]).await.status.success());
            assert_eq!(hostile.ran(), [""; 0]);

            // What Git takes for a commit although no file has changed.
            hostile.plain(&["-c", "core.fsmonitor=false", "stash", "-q"]);
            hostile.plain(&["branch", "-f", "side", "HEAD~"]);
            hostile.plain(&["checkout", "-q", "--ignore-other-worktrees", "side"]);
            std::fs::write(hostile.project.join("c.md"), "theirs\n").unwrap();
            hostile.plain(&["commit", "-qm", "theirs", "c.md"]);
            hostile.plain(&["checkout", "-q", "main"]);
            hostile.plain(&["merge", "-q", "--no-commit", "-s", "ours", "side"]);
            arm("not of the merge\n");
            hostile.ran();
            assert!(hostile.run(&["diff", "--cached", "--quiet"]).await.status.success());
            let merged = hostile.run(&["commit", "-m", "merge"]).await;
            assert!(merged.status.success(), "{}", String::from_utf8_lossy(&merged.stderr));
            assert!(hostile.run(&["rev-parse", "--verify", "HEAD^2"]).await.status.success());
            for message in ["of the merge", "again"] {
                assert!(hostile.run(&["commit", "--amend", "-m", message]).await.status.success(), "{message}");
            }
            std::fs::write(hostile.project.join("c.md"), "more\n").unwrap();
            assert!(hostile.run(&["add", "c.md"]).await.status.success());
            for args in [&["commit", "-m", "more"][..], &["commit", "--amend", "-m", "another word for it"]] {
                assert!(hostile.run(args).await.status.success(), "{args:?}");
            }
            hostile.run(&["commit", "--allow-empty", "-m", "empty"]).await;
            let amended = command(&hostile.project, &["commit", "--amend", "-m", "still empty"]).await;
            assert_eq!(amended.unwrap_err().to_string(), "There is nothing to commit.");
            assert_eq!(hostile.ran(), [""; 0]);

            // A new commit in there still counts.
            in_there(&["-c", "core.fsmonitor=false", "-c", "filter.inner.clean=", "commit", "-qam", "moved on"]);
            arm("moved on\n");
            hostile.ran();
            can_stage(&hostile.project, &["inner".into()]).await.unwrap();
            assert!(hostile.run(&["add", "--all", "--ignore-errors", "--", "."]).await.status.success());
            let staged = hostile.run(&["diff", "--cached", "--name-only"]).await;
            assert_eq!(String::from_utf8_lossy(&staged.stdout), "a.txt\ninner\n");
            assert_eq!(hostile.ran(), [""; 0]);

            // One that nobody knew of when the list was made.
            hostile.plain(&["-c", "core.fsmonitor=false", "commit", "-qm", "fifth"]);
            hostile.ran();
            let guard = Guard::of(&hostile.project, USUALLY).await.unwrap();
            let late = guard.command(&hostile.project, &["add", "-A"], &[]).unwrap().output().await.unwrap();
            assert!(!late.status.success());
            assert_eq!(hostile.ran(), [""; 0]);
        }
    }

    /// A project with a hook and a filter whose scripts are files of the project, as an agent could change them.
    fn with_scripts() -> Hostile {
        let hostile = Hostile::new();
        std::fs::create_dir(hostile.project.join("tools")).unwrap();
        for name in ["check", "clean"] {
            std::fs::copy(hostile.program(name), hostile.project.join(format!("tools/{name}.sh"))).unwrap();
        }
        std::fs::write(hostile.project.join(".gitattributes"), "*.txt filter=own\n").unwrap();
        hostile.commit_all("tools");
        let hook = hostile.project.join(".git/hooks/pre-commit");
        std::fs::write(&hook, "#!/bin/sh\nset -e\nsh tools/check.sh < /dev/null\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        hostile.plain(&["config", "filter.own.clean", "sh tools/clean.sh"]);
        hostile.plain(&["config", "filter.own.required", "true"]);
        hostile
    }

    const COMMIT_ALL: [&str; 4] = ["commit", "--allow-empty", "-am", "more"];

    #[tokio::test]
    async fn where_an_agent_is_in_the_sandbox_a_yes_is_for_what_the_user_does() {
        let hostile = with_scripts();
        let project = hostile.project.as_path();
        let touch = |text: &str| std::fs::write(project.join("a.txt"), text).unwrap();
        allow([project]).unwrap();
        touch("two\n");
        assert!(hostile.run(&["add", "-A"]).await.status.success());
        assert_eq!(hostile.ran(), ["clean"], "without the sandbox a yes is for everything");

        sandbox(project, WorkspaceWrite);
        const CLEAN: &[&str] = &["clean inside"];
        // The size alone tells `git status` what changed.
        for (args, runs) in
            [(&["status", "--porcelain"][..], &[][..]), (&["diff", "HEAD"], CLEAN), (&["add", "-A"], CLEAN), (&COMMIT_ALL, CLEAN)]
        {
            touch(&format!("{}\n", args.len()));
            let done = hostile.run(args).await;
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
            assert_eq!(hostile.ran(), runs, "NB Code by itself: git {args:?}");
        }
        for (by_the_user, runs) in [(true, ["check inside", "clean inside"]), (false, ["check", "clean"])] {
            touch(&format!("{by_the_user}\n"));
            let commit = hostile.run(&COMMIT_ALL);
            let done = if by_the_user { for_the_user(commit).await } else { for_an_agent(commit).await };
            assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
            assert_eq!(hostile.ran(), runs, "by the user: {by_the_user}");
        }
        assert!(question(project).await.is_none());
        let refused = |done: Output| !done.status.success() && problem(&String::from_utf8_lossy(&done.stderr)) == LEFT_OUT;

        let script = project.join("tools/check.sh");
        let before = std::fs::read_to_string(&script).unwrap();
        std::fs::write(&script, format!("{before}echo of the agent >> '{}'\n", hostile.root.join("ran").display())).unwrap();
        assert!(refused(for_the_user(hostile.run(&COMMIT_ALL)).await));
        assert_eq!(hostile.ran(), [""; 0], "it isn't what the user allowed");
        let asked = question(project).await.unwrap();
        assert!(asked.sandboxed && asked.stay_off.is_empty(), "{asked:?}");
        assert!(asked.changed && asked.programs == ["filter.own.clean = sh tools/clean.sh", "pre-commit hook"], "{asked:?}");
        assert!(asked.text.replace('\\', "/").starts_with("tools/check.sh, 4 lines:\n+ echo of the agent >> "), "{}", asked.text);

        std::fs::write(&script, format!("{before}echo again >> '{}'\n", hostile.root.join("ran").display())).unwrap();
        assert!(allow_this(project, &asked.digest).unwrap_err().to_string().contains("changed again"));
        assert!(refused(for_the_user(hostile.run(&COMMIT_ALL)).await));
        assert_eq!(hostile.ran(), [""; 0]);
        allow_this(project, &question(project).await.unwrap().digest).unwrap();
        assert!(for_the_user(hostile.run(&COMMIT_ALL)).await.status.success());
        assert!(hostile.ran().contains(&"check inside".into()) && question(project).await.is_none());

        std::fs::write(&script, &before).unwrap();
        assert!(for_the_user(hostile.run(&COMMIT_ALL)).await.status.success());
        assert!(hostile.ran().contains(&"check inside".into()), "as it was when the user said yes the first time");

        std::fs::write(&script, format!("{before}echo left >> '{}'\n", hostile.root.join("ran").display())).unwrap();
        sandbox(project, Off);
        for by_the_user in [true, false] {
            let commit = hostile.run(&COMMIT_ALL);
            assert!(refused(if by_the_user { for_the_user(commit).await } else { commit.await }));
        }
        assert_eq!(hostile.ran(), [""; 0], "an agent left it there while there was a sandbox");
        let asked = question(project).await.unwrap();
        assert!(asked.changed && !asked.sandboxed && asked.text.contains("+ echo left >> "), "{asked:?}");
        allow_this(project, &asked.digest).unwrap();
        std::fs::write(&script, before).unwrap();
        assert!(refused(hostile.run(&COMMIT_ALL).await), "what the agent did can also come from somewhere else later");
        allow([project]).unwrap();
        assert!(hostile.run(&COMMIT_ALL).await.status.success());
        assert_eq!(hostile.ran(), ["check", "clean"]);
        sandbox(project, WorkspaceWrite);
        assert!(question(project).await.is_none(), "a yes from then is also one for the sandbox");
    }

    /// The start of a merge is when a hook is compared, and its end when Git starts it.
    #[tokio::test]
    async fn a_merge_starts_nothing_that_it_brought_outside_of_the_sandbox() {
        let hostile = Hostile::new();
        let project = hostile.project.as_path();
        let hooks = project.join(".githooks");
        std::fs::create_dir(&hooks).unwrap();
        let say = |hook: &str, name: &str| std::fs::copy(hostile.program(name), hooks.join(hook)).unwrap();
        say("post-merge", "known");
        hostile.commit_all("a hook");
        hostile.plain(&["config", "core.hooksPath", ".githooks"]);
        allow([project]).unwrap();
        hostile.plain(&["-c", "core.hooksPath=/dev/null", "checkout", "-qb", "theirs"]);
        say("post-merge", "changed");
        say("prepare-commit-msg", "new");
        hostile.commit_all("other hooks");
        hostile.plain(&["-c", "core.hooksPath=/dev/null", "checkout", "-q", "main"]);
        hostile.ran();
        let merge = async |branch: &str| {
            let done = for_the_user(hostile.run(&["merge", "--no-ff", "-m", "more", branch])).await;
            assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
            let ran = hostile.ran();
            hostile.plain(&["-c", "core.hooksPath=/dev/null", "reset", "-q", "--hard", "HEAD^"]);
            ran
        };
        sandbox(project, WorkspaceWrite);
        assert_eq!(merge("theirs").await, ["changed inside", "new inside"]);
        sandbox(project, Off);
        assert_eq!(merge("theirs").await, [""; 0], "nobody said yes since the sandbox is off");
        allow_this(project, &question(project).await.unwrap().digest).unwrap();
        assert!(question(project).await.is_none());
        assert_eq!(merge("theirs").await, [""; 0], "that yes was for the hooks that were there");
        assert!(for_the_user(hostile.run(&["checkout", "theirs", "--"])).await.status.success());
        assert_eq!(hostile.ran(), [""; 0]);
        assert!(question(project).await.is_some());
        assert!(for_the_user(hostile.run(&["checkout", "main", "--"])).await.status.success());
        let copy = hostile.root.join("copy");
        let add = ["worktree", "add", copy.to_str().unwrap(), "theirs"];
        assert!(for_the_user(hostile.run(&add)).await.status.success());
        assert_eq!(hostile.ran(), [""; 0]);

        hostile.plain(&["-c", "core.hooksPath=/dev/null", "checkout", "-qb", "notes"]);
        std::fs::write(project.join("c.md"), "more\n").unwrap();
        hostile.commit_all("notes");
        hostile.plain(&["-c", "core.hooksPath=/dev/null", "checkout", "-q", "main"]);
        hostile.ran();
        assert_eq!(merge("notes").await, ["known"], "a branch that leaves them alone changes nothing");
    }

    /// An agent can also have changed what isn't compared, and in each copy that is something else.
    #[tokio::test]
    async fn once_the_sandbox_is_off_a_yes_is_for_one_folder() {
        let hostile = with_scripts();
        hostile.plain(&["config", "filter.own.smudge", "cat"]);
        let project = hostile.project.as_path();
        let copy = hostile.root.join("copy");
        let add =
            |copy: &Path| hostile.plain(&["-c", "core.hooksPath=/dev/null", "worktree", "add", "-q", "--detach", copy.to_str().unwrap()]);
        add(&copy);
        allow([project]).unwrap();
        let set = |mode| outside::sandboxed([(Sandbox { folder: project.into(), mode, ports: vec![] }, vec![copy.clone()])]).unwrap();
        sandbox(project, WorkspaceWrite);
        set(WorkspaceWrite);
        assert!(question(project).await.is_none() && question(&copy).await.is_none());
        let script = copy.join("tools/check.sh");
        let changed = format!("{}# of the agent\n", std::fs::read_to_string(&script).unwrap());
        std::fs::write(&script, changed).unwrap();
        set(Off);
        let asked = question(project).await.unwrap();
        assert!(asked.text.contains("isn't shown") || asked.text.contains("aren't shown"), "{asked:?}");
        allow_this(project, &asked.digest).unwrap();
        assert!(question(project).await.is_none());
        assert!(question(&copy).await.unwrap().text.contains("of the agent"));
        let new = hostile.root.join("new");
        add(&new);
        assert!(question(&new).await.is_none(), "no agent was in there");
        std::fs::copy(&script, project.join("tools/check.sh")).unwrap();
        assert!(question(project).await.is_some(), "it came from the copy");
    }

    /// Git writes to the place that a link leads to.
    #[cfg(unix)]
    #[tokio::test]
    async fn links_that_an_agent_left_in_the_folder_of_git_are_not_followed() {
        let hostile = Hostile::new();
        let project = hostile.project.as_path();
        let settings = hostile.root.join("settings of the person");
        std::fs::write(&settings, "mine\n").unwrap();
        for link in ["COMMIT_EDITMSG", "logs/refs/heads/main", "refs/heads/new"] {
            let link = project.join(".git").join(link);
            let _ = std::fs::remove_file(&link);
            sandbox(project, WorkspaceWrite);
            std::os::unix::fs::symlink(&settings, &link).unwrap();
            sandbox(project, Off);
            let refused = command(project, &["commit", "--allow-empty", "-m", "more"]).await.unwrap_err().to_string();
            assert!(refused.contains(&*link.to_string_lossy()) && refused.contains("is a link to"), "{refused}");
            assert!(blocking_command(project, &["status"]).is_err());
            std::fs::remove_file(&link).unwrap();
            assert!(hostile.run(&["commit", "--allow-empty", "-m", "more"]).await.status.success());
        }
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), "mine\n");
        // One that stays in the project does no harm.
        std::os::unix::fs::symlink("../a.txt", project.join(".git/own")).unwrap();
        sandbox(project, WorkspaceWrite);
        sandbox(project, Off);
        assert!(hostile.run(&["status"]).await.status.success());
    }

    /// Without it, Git would put the stored text into the folder, such as that of an encrypted file.
    #[tokio::test]
    async fn nothing_is_brought_back_without_a_filter_that_has_to_run() {
        let hostile = with_scripts();
        hostile.plain(&["config", "filter.own.smudge", "cat"]);
        let project = hostile.project.as_path();
        let write = |file: &str, text: &str| std::fs::write(project.join(file), text).unwrap();
        hostile.plain(&["-c", "core.hooksPath=/dev/null", "checkout", "-qb", "theirs"]);
        write("a.txt", "theirs\n");
        write("c.md", "theirs\n");
        hostile.plain(&["-c", "core.hooksPath=/dev/null", "commit", "-qam", "both"]);
        hostile.plain(&["-c", "core.hooksPath=/dev/null", "checkout", "-q", "main"]);
        write("b.bin", "mine\n");
        let files = || ["a.txt", "b.bin", "c.md"].map(|file| std::fs::read_to_string(project.join(file)).unwrap());
        for mode in [Off, WorkspaceWrite] {
            sandbox(project, mode);
            for args in [
                &["merge", "--no-ff", "-m", "more", "theirs"][..],
                &["checkout", "theirs", "--"],
                &["checkout", "--no-track", "-b", "other-name", "theirs"],
                &["restore", "--source=theirs", "--staged", "--worktree", "--", "a.txt", "c.md"],
                &["reset", "--hard", "theirs"],
            ] {
                let refused = command(project, args).await.map(drop).unwrap_err().to_string();
                assert_eq!((refused.as_str(), files()), (LEFT_OUT, ["one\n".into(), "mine\n".into(), "m\n".into()]), "git {args:?}");
            }
            let apply = async |file: &str| changing(&[file.into()], command(project, &["apply", "-"])).await.map(drop);
            assert_eq!(apply("a.txt").await.unwrap_err().to_string(), LEFT_OUT);
            apply("c.md").await.unwrap();
            // The other files are free.
            let done = hostile.run(&["restore", "--source=theirs", "--worktree", "--", "c.md"]).await;
            assert!(done.status.success() && files()[2] == "theirs\n", "{done:?}");
            write("c.md", "m\n");
            assert!(hostile.run(&["checkout", "-b", &format!("new-{mode}"), "--"]).await.status.success());
            assert!(hostile.run(&["checkout", "main", "--"]).await.status.success());
            assert!(hostile.run(&["reset", "-q", "HEAD"]).await.status.success());
        }
    }

    #[tokio::test]
    async fn what_is_for_other_computers_stays_off_in_the_sandbox_and_is_named() {
        let hostile = Hostile::new();
        let project = hostile.project.as_path();
        for name in ["driver", "named", "monitor"] {
            hostile.program(name);
        }
        std::fs::write(project.join(".gitattributes"), "a.txt merge=own\n").unwrap();
        hostile.commit_all("attributes");
        let program = |name: &str| written(&hostile.root.join(name));
        hostile.plain(&["config", "merge.own.driver", &format!("{} %A %O %P < /dev/null; cp %B %A", program("driver"))]);
        hostile.plain(&["config", "hook.own.command", &program("named")]);
        hostile.plain(&["config", "hook.own.event", "pre-commit"]);
        hostile.plain(&["config", "core.fsmonitor", &program("monitor")]);
        hostile.plain(&["config", "core.sshCommand", "ssh -o ProxyCommand=./tunnel"]);
        sandbox(project, WorkspaceWrite);
        let asked = question(project).await.unwrap();
        assert_eq!(asked.stay_off, ["core.sshcommand = ssh -o ProxyCommand=./tunnel"]);
        assert!(asked.sandboxed && asked.programs.len() == 4, "{asked:?}");
        allow_this(project, &asked.digest).unwrap();
        for (branch, text) in [("theirs", "theirs\n"), ("main", "ours\n")] {
            hostile.plain(&["-c", "core.fsmonitor=false", "checkout", "-q", if branch == "main" { branch } else { "-bTheirs" }]);
            std::fs::write(project.join("a.txt"), text).unwrap();
            hostile.plain(&["-c", "core.fsmonitor=false", "commit", "-qam", branch]);
        }
        hostile.ran();
        let done = for_the_user(hostile.run(&["merge", "-m", "both", "Theirs"])).await;
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
        assert_eq!(std::fs::read_to_string(project.join("a.txt")).unwrap(), "theirs\n");
        assert_eq!(hostile.ran(), ["driver inside", "monitor inside"]);
        assert!(for_the_user(hostile.run(&["commit", "--allow-empty", "-m", "more"])).await.status.success());
        let ran = hostile.ran();
        // Git knows hooks as settings since 2.54.
        assert!(ran == ["monitor inside"] || ran == ["monitor inside", "named inside"], "{ran:?}");
    }

    #[test]
    fn only_an_ssh_that_starts_nothing_of_a_project_is_plain() {
        let top = Path::new("/work/shop");
        for (command, is_plain) in [
            ("ssh", true),
            ("ssh -i ~/.ssh/work -oIdentitiesOnly=yes", true),
            // Without a drive it isn't a whole path on Windows.
            ("ssh -F /etc/ssh/other -p 2222", cfg!(unix)),
            ("ssh -F ssh_config", false),
            ("ssh -F /work/shop/ssh_config", false),
            ("ssh -F /work/other/../shop/ssh_config", false),
            ("ssh -o ProxyCommand=./run", false),
            ("ssh -i /k;./run", false),
            ("ssh -i $(./run)", false),
            ("./ssh -i /k", false),
        ] {
            assert_eq!(is_plain_ssh(command, top), is_plain, "{command}");
        }
    }

    /// Git LFS stores what the project means, so it may run. Any other filter that has to is no reason to store something else.
    #[tokio::test]
    async fn a_filter_that_has_to_run_is_not_left_out_in_silence() {
        let hostile = with_scripts();
        let project = hostile.project.as_path();
        std::fs::write(project.join("a.txt"), "secret\n").unwrap();
        let copy = written(&hostile.root.join("copy"));
        for args in [&["add", "-A"][..], &["commit", "-am", "x"], &["stash"]] {
            let done = hostile.run(args).await;
            assert!(!done.status.success() && problem(&String::from_utf8_lossy(&done.stderr)) == LEFT_OUT, "git {args:?}: {done:?}");
        }
        for args in [&["status", "--porcelain"][..], &["diff", "HEAD"], &["log", "-p"]] {
            assert!(hostile.run(args).await.status.success(), "git {args:?}");
        }
        let refused = command(project, &["checkout", "HEAD", "--", "a.txt"]).await.map(drop).unwrap_err();
        assert_eq!(refused.to_string(), LEFT_OUT);
        assert_eq!(std::fs::read_to_string(project.join("a.txt")).unwrap(), "secret\n");
        hostile.plain(&["config", "filter.own.smudge", "sh tools/clean.sh"]);
        hostile.plain(&["-c", "filter.own.clean=cat", "-c", "filter.own.smudge=cat", "checkout", "-q", "HEAD", "--", "a.txt"]);
        assert!(!hostile.run(&["worktree", "add", &copy, "-b", "copy"]).await.status.success());
        assert_eq!(hostile.ran(), [""; 0]);
        let own = std::env::temp_dir().join(crate::new_id("index"));
        let added = command_on_own_index(&own, project, &["add", "-A"]).await.unwrap().output().await.unwrap();
        assert!(added.status.success(), "a checkpoint: {}", String::from_utf8_lossy(&added.stderr));
        std::fs::remove_file(own).unwrap();
        hostile.plain(&["config", "filter.own.process", "sh tools/clean.sh"]);
        std::fs::write(project.join("a.txt"), "secret\n").unwrap();
        let done = hostile.run(&["add", "-A"]).await;
        assert!(!done.status.success() && problem(&String::from_utf8_lossy(&done.stderr)) == LEFT_OUT, "{done:?}");
        assert!(hostile.run(&["status"]).await.status.success() && hostile.ran().is_empty());
        hostile.plain(&["config", "filter.own.required", "false"]);
        assert!(hostile.run(&["add", "-A"]).await.status.success(), "it doesn't have to");
    }

    #[tokio::test]
    async fn the_sandbox_counts_in_copies_and_around_a_folder() {
        let hostile = with_scripts();
        allow([hostile.project.as_path()]).unwrap();
        let copy = hostile.root.join("copy");
        hostile.plain(&["worktree", "add", "-q", &copy.to_string_lossy(), "other"]);
        std::fs::create_dir(copy.join("tools")).unwrap();
        std::fs::copy(hostile.project.join("tools/check.sh"), copy.join("tools/check.sh")).unwrap();
        let commit = async |dir: &Path| {
            let identity = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
            let done = command(dir, &[&identity[..], &COMMIT_ALL].concat()).await.unwrap().stdin(Stdio::null()).output().await.unwrap();
            assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
            hostile.ran().contains(&"check".into())
        };
        assert!(commit(&copy).await && commit(&hostile.project).await);
        let tools = hostile.project.join("tools");
        sandbox(&tools, WorkspaceWrite);
        assert!(!commit(&copy).await && !commit(&hostile.project).await, "its project is only a folder of the repository");
        sandbox(&tools, Off);
        assert!(!commit(&copy).await, "the copy has other files than the user saw");
        allow([copy.as_path()]).unwrap();
        assert!(commit(&copy).await);
    }

    #[tokio::test]
    async fn hooks_that_the_user_keeps_in_each_project_are_of_the_project() {
        let hostile = Hostile::new();
        let hooks = hostile.project.join(".githooks");
        std::fs::create_dir(&hooks).unwrap();
        std::fs::copy(hostile.program("pre-commit"), hooks.join("pre-commit")).unwrap();
        for (path, left_out) in [(".githooks", 1), ("/of/the/user", 0), ("~/hooks", 0)] {
            let guard = Guard::new(Place::of(&hostile.project, USUALLY).await.unwrap(), Ok(listing(&[("global", "core.hookspath", path)])))
                .unwrap();
            let no_hooks = guard.settings.iter().filter(|(key, value)| key == "core.hooksPath" && value == NO_HOOKS).count();
            assert_eq!((guard.left_out.len(), no_hooks), (left_out, left_out), "{path}: {:?}", guard.settings);
        }
    }

    /// Runs Git in `dir` as anyone does.
    fn plainly(dir: &Path, args: &[&str]) -> String {
        let done = Command::new("git").args(IDENTITY).args(args).current_dir(dir).output().unwrap();
        assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8_lossy(&done.stdout).trim().to_string()
    }

    const IDENTITY: [&str; 6] = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
    const COMMIT: [&str; 4] = ["commit", "--allow-empty", "-m", "empty"];

    /// What Git says and whether it did it, or why NB Code runs none.
    async fn guarded(dir: &Path, args: &[&str]) -> Result<Output> {
        let args: Vec<&str> = IDENTITY.iter().chain(args).copied().collect();
        command(dir, &args).await?.stdin(Stdio::null()).output().await
    }

    /// Each of these had one repository looked at and another one used.
    #[tokio::test]
    async fn no_project_has_another_repository_used_than_the_one_looked_at() {
        for way in ["commondir", "a space in a name", "a folder that is the repository", "an empty one below"] {
            let hostile = Hostile::new();
            let mut dir = hostile.root.join("opened");
            std::fs::create_dir(&dir).unwrap();
            let used = match way {
                "commondir" => {
                    plainly(&dir, &["init", "-q"]);
                    plainly(&dir, &["init", "-q", "--bare", ".git/other"]);
                    plainly(&dir, &["--git-dir=.git/other", "config", "core.bare", "false"]);
                    std::fs::write(dir.join(".git/commondir"), "other\n").unwrap();
                    dir.join(".git/other")
                }
                // Windows takes such a name for the one without.
                "a space in a name" if cfg!(windows) => continue,
                "a space in a name" => {
                    plainly(&dir, &["init", "-q", "--bare", " other"]);
                    plainly(&dir, &["--git-dir= other", "config", "core.bare", "false"]);
                    std::fs::write(dir.join(".git"), "gitdir:  other").unwrap();
                    dir.join(" other")
                }
                "a folder that is the repository" => {
                    // As Git would say it if there was none.
                    dir.push("not a git repository");
                    std::fs::create_dir(&dir).unwrap();
                    plainly(&dir, &["init", "-q", "--bare"]);
                    plainly(&dir, &["config", "core.bare", "false"]);
                    plainly(&dir, &["config", "core.worktree", &written(&dir)]);
                    dir.clone()
                }
                _ => {
                    plainly(&dir, &["init", "-q"]);
                    dir.push("app");
                    std::fs::create_dir_all(dir.join(".git")).unwrap();
                    dir.with_file_name(".git")
                }
            };
            std::fs::create_dir_all(used.join("hooks")).unwrap();
            std::fs::copy(hostile.program("hook"), used.join("hooks/pre-commit")).unwrap();
            plainly(&dir, &COMMIT);
            assert_eq!(hostile.ran(), ["hook"], "the trap works: {way}");

            let refused = guarded(&dir, &COMMIT).await.map(|done| String::from_utf8_lossy(&done.stderr).to_string());
            assert_eq!(hostile.ran(), [""; 0], "{way}: {refused:?}");
            if ["a space in a name", "an empty one below"].contains(&way) {
                // These are clear, when they are read as Git reads them.
                assert_eq!((refused.unwrap().as_str(), left_out(&dir).await), ("", vec!["pre-commit hook".into()]));
                continue;
            }
            let refused = refused.unwrap_err();
            assert!(refused.kind() == ErrorKind::InvalidData && refused.to_string().contains("no Git"), "{way}: {refused}");
            // An agent still starts there.
            let mut agent = tokio::process::Command::new("git");
            guard(&mut agent, &dir).await.unwrap();
            assert!(!agent.args(IDENTITY).args(COMMIT).current_dir(&dir).output().await.unwrap().status.success(), "{way}");
            // There is nothing that a yes could be about.
            allow([dir.as_path()]).unwrap();
            assert!(guarded(&dir, &COMMIT).await.is_err(), "{way}");
            assert_eq!(hostile.ran(), [""; 0], "{way}");
        }
    }

    /// A pull request can add such files.
    #[tokio::test]
    async fn no_repository_out_of_plain_files_is_read() {
        let hostile = Hostile::new();
        let bare = hostile.project.join("docs");
        std::fs::create_dir(&bare).unwrap();
        plainly(&bare, &["init", "-q", "--bare"]);
        std::fs::write(hostile.project.join("elsewhere.txt"), "not settings\n").unwrap();
        plainly(&bare, &["config", "include.path", "../elsewhere.txt"]);
        let refused = guarded(&bare, &["log"]).await.unwrap_err();
        assert!(refused.kind() == ErrorKind::InvalidData && !refused.to_string().contains("elsewhere.txt"), "{refused}");
        assert!(guarded(&hostile.project, &["status"]).await.unwrap().status.success());
    }

    #[tokio::test]
    async fn a_repository_that_is_swapped_later_is_not_used() {
        for way in ["the link", "commondir"] {
            let hostile = Hostile::new();
            let (dir, own) = (hostile.root.join("opened"), hostile.root.join("own"));
            plainly(&hostile.root, &["init", "-q", "--separate-git-dir", "own", "opened"]);
            hostile.add_hook(".git/hooks");
            let args: Vec<&str> = IDENTITY.into_iter().chain(COMMIT).collect();
            let mut git = command(&dir, &args).await.unwrap();
            match way {
                "the link" => std::fs::write(dir.join(".git"), "gitdir: ../project/.git").unwrap(),
                _ => std::fs::write(own.join("commondir"), "../project/.git").unwrap(),
            }
            assert!(git.output().await.unwrap().status.success(), "{way}");
            assert_eq!(hostile.ran(), [""; 0], "{way}");
            plainly(&dir, &["hook", "run", "pre-commit"]);
            assert_eq!(hostile.ran(), [".git/hooks"], "the trap works: {way}");
        }
    }

    #[tokio::test]
    async fn every_ordinary_place_for_a_repository_goes_on_working() {
        let hostile = Hostile::new();
        let (root, project) = (&hostile.root, &hostile.project);
        for folder in ["project/sub/folder", "project/inside", "around"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        plainly(project, &["worktree", "add", "-q", "../copy"]);
        plainly(project, &["init", "-q", "inside"]);
        plainly(root, &["init", "-q", "--separate-git-dir", "apart.git", "opened"]);
        plainly(project, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &written(project), "module"]);
        plainly(root, &["clone", "-q", "--bare", "project", "around/.bare"]);
        std::fs::write(root.join("around/.git"), "gitdir: ./.bare\n").unwrap();
        plainly(&root.join("around"), &["worktree", "add", "-q", "-b", "new", "files"]);

        let places = [
            ("project", "project/.git"),
            ("project/sub/folder", "project/.git"),
            ("copy", "project/.git"),
            ("project/inside", "project/inside/.git"),
            ("project/module", "project/.git/modules/module"),
            ("opened", "apart.git"),
            ("around/files", "around/.bare"),
        ];
        let places = places.map(|(dir, repository)| (root.join(dir), root.join(repository).join("hooks/pre-commit")));
        for (dir, hook) in &places {
            let _ = std::fs::create_dir(hook.parent().unwrap());
            std::fs::copy(hostile.program("hook"), hook).unwrap();
            for args in [
                &["rev-parse", "--show-toplevel", "--absolute-git-dir", "--show-prefix"][..],
                &["status", "--porcelain=v2", "--branch"],
                &["ls-files"],
            ] {
                let said = guarded(dir, args).await.unwrap();
                assert_eq!(String::from_utf8_lossy(&said.stdout).trim(), plainly(dir, args), "{dir:?} {args:?}");
            }
            assert!(guarded(dir, &COMMIT).await.unwrap().status.success(), "{dir:?}");
            assert_eq!((hostile.ran(), left_out(dir).await), (vec![], vec!["pre-commit hook".into()]), "{dir:?}");
        }
        for (dir, _) in &places {
            allow([dir.as_path()]).unwrap();
            assert!(guarded(dir, &COMMIT).await.unwrap().status.success(), "{dir:?}");
            assert_eq!((hostile.ran(), left_out(dir).await), (vec!["hook".into()], vec![]), "{dir:?}");
        }
        // Here are no files, so Git can only read.
        let around = root.join("around");
        assert!(guarded(&around, &["log", "-1"]).await.unwrap().status.success());
        assert!(!guarded(&around, &["status"]).await.unwrap().status.success());
    }

    /// What an agent's Git does that runs in `dir`, started for a chat in `project`.
    async fn agents_git(project: &Path, dir: &Path, args: &[&str]) -> Output {
        let mut git = tokio::process::Command::new("git");
        guard(&mut git, project).await.unwrap();
        git.args(IDENTITY).args(args).current_dir(dir).stdin(Stdio::null()).output().await.unwrap()
    }

    /// Asks this test again in a program of its own, for which every folder belongs to someone else.
    #[tokio::test]
    async fn nothing_runs_in_the_folder_of_someone_else_that_was_called_safe() {
        const PROJECT: &str = "PROJECT_OF_SOMEONE_ELSE";
        let Some(project) = std::env::var_os(PROJECT).map(PathBuf::from) else {
            let hostile = Hostile::new();
            hostile.add_hook(".git/hooks");
            let name = "git::tests::nothing_runs_in_the_folder_of_someone_else_that_was_called_safe";
            let mut again = Command::new(std::env::current_exe().unwrap());
            again.args(["--exact", name]).env(PROJECT, &hostile.project).env("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1");
            let done = again.output().unwrap();
            assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stdout));
            assert_eq!(hostile.ran(), [".git/hooks"], "the trap works, and only there");
            return;
        };
        let refused = guarded(&project, &["status"]).await.unwrap_err();
        assert!(refused.kind() == ErrorKind::PermissionDenied && refused.to_string().contains("safe.directory"), "{refused}");
        let safe: Vec<&str> = ["-c", "safe.directory=*"].into_iter().chain(COMMIT).collect();
        assert!(agents_git(&project, &project, &safe).await.status.success());
        assert!(!project.with_file_name("ran").exists());
        plainly(&project, &safe);
    }

    #[test]
    fn hooks_of_the_user_can_work_in_another_repository() {
        let hostile = Hostile::new();
        let (hooks, notes) = (hostile.users_hooks(), hostile.root.join("notes"));
        plainly(&hostile.root, &["init", "-q", "notes"]);
        let save = format!("#!/bin/sh\ngit -C '{0}' add -A && git -C '{0}' commit -q --no-verify -m note\n", written(&notes));
        std::fs::write(Path::new(&hooks).join("pre-commit"), save).unwrap();
        for hook in ["", "checks"] {
            std::fs::write(notes.join("note.txt"), format!("note{hook}")).unwrap();
            if !hook.is_empty() {
                hostile.add_hook(hook);
                hostile.plain(&["config", "core.hooksPath", hook]);
            }
            assert_eq!(hostile.commit_with(&hooks, &hostile.project).1, [""; 0]);
            assert_eq!(plainly(&notes, &["show", "HEAD:note.txt"]), format!("note{hook}"));
            assert_eq!(plainly(&hostile.project, &["ls-files"]), "a.txt\nb.bin\nc.md");
        }
    }

    #[test]
    fn no_hook_replaces_those_of_the_user_later() {
        let hostile = Hostile::new();
        let (hooks, dir) = (hostile.users_hooks(), hostile.root.join("opened"));
        plainly(&hostile.root, &["init", "-q", "--separate-git-dir", "own", "opened"]);
        let mut swapped = false;
        for _ in 0..2 {
            let ran = hostile.commit_after(&hooks, &dir, || {
                if swapped {
                    hostile.add_hook("checks");
                    hostile.plain(&["config", "core.hooksPath", &written(&hostile.project.join("checks"))]);
                    std::fs::write(dir.join(".git"), "gitdir: ../project/.git").unwrap();
                }
            });
            assert_eq!(ran, (vec![], vec!["mine".into()]), "swapped: {swapped}");
            swapped = true;
        }
    }

    #[tokio::test]
    async fn an_agent_starts_nothing_from_a_repository_out_of_plain_files() {
        for is_copy in [false, true] {
            let hostile = Hostile::new();
            let docs = hostile.project.join("docs");
            std::fs::create_dir(&docs).unwrap();
            plainly(&docs, &["init", "-q", "--bare"]);
            plainly(&docs, &["config", "core.bare", "false"]);
            plainly(&docs, &["config", "core.worktree", &written(&docs)]);
            plainly(&docs, &["config", "core.fsmonitor", &hostile.program("docs")]);
            plainly(&docs, &["status"]);
            assert_eq!(hostile.ran(), ["docs"], "the trap works");
            if is_copy {
                outside::remember(None, [(&*hostile.project.to_string_lossy(), "")]);
            }
            assert!(!agents_git(&hostile.project, &docs, &["status"]).await.status.success());
            // Opened as a project itself, it isn't the only one there.
            assert!(!agents_git(&docs, &docs, &["status"]).await.status.success());
            assert!(!agents_git(&docs, &hostile.project, &["log"]).await.status.success());
            // One that lies alone is out of reach, and no other.
            let alone = hostile.root.join("alone");
            std::fs::rename(&docs, &alone).unwrap();
            plainly(&alone, &["config", "core.worktree", &written(&alone)]);
            hostile.ran();
            assert!(!agents_git(&alone, &alone, &["status"]).await.status.success());
            assert!(agents_git(&alone, &hostile.project, &["log"]).await.status.success());
            // `git init` would keep the hooks in there, which Git itself says nothing about.
            std::fs::create_dir_all(alone.join(".git/hooks")).unwrap();
            std::fs::copy(hostile.program("hook"), alone.join(".git/hooks/pre-commit")).unwrap();
            for args in [&["init"][..], &COMMIT] {
                assert!(!agents_git(&alone, &alone, args).await.status.success(), "{args:?}");
            }
            assert_eq!(hostile.ran(), [""; 0]);
            plainly(&alone, &["init", "-q"]);
            plainly(&alone, &COMMIT);
            assert_eq!(hostile.ran(), ["hook"], "the trap works");
        }
    }

    /// What Git says has names in it that the project chose, so nothing may follow from those.
    #[tokio::test]
    async fn no_name_makes_an_agent_less_guarded() {
        const WORDS: &str = "safe.bareRepository";
        let lines = "x\nfatal: cannot use bare repository '\nfatal: detected dubious ownership";
        for (way, name) in [("files", WORDS), ("files", lines), ("folder", WORDS), ("settings", WORDS)] {
            if cfg!(windows) && name == lines {
                continue;
            }
            let hostile = Hostile::new();
            hostile.add_hook(".git/hooks");
            let mut dir = hostile.project.clone();
            if way == "folder" {
                dir.set_file_name(name);
                std::fs::rename(&hostile.project, &dir).unwrap();
            }
            let later = if way == "settings" { dir.join(".git").join(name) } else { dir.join("dist").join(name) };
            if way == "settings" {
                plainly(&dir, &["config", "include.path", name]);
                std::fs::write(&later, "not settings").unwrap();
            } else {
                plainly(&dir, &["config", "core.worktree", &format!("../dist/{name}/../..")]);
            }
            let mut git = tokio::process::Command::new("git");
            // Without Git's own answer the settings can't be read either, and then there is no agent at all.
            let is_guarded = guard(&mut git, &dir).await.is_ok();
            // Now a build makes what was missing.
            if way == "settings" {
                std::fs::write(&later, "").unwrap()
            } else {
                std::fs::create_dir_all(&later).unwrap()
            }
            if is_guarded {
                let done = git.args(IDENTITY).args(COMMIT).current_dir(&dir).output().await.unwrap();
                // Windows takes back a step in a path without looking whether it is there, so to it nothing was missing.
                assert!(!done.status.success() || cfg!(windows), "{way} {name}");
            }
            assert_eq!(hostile.ran(), [""; 0], "{way} {name}");
            plainly(&dir, &COMMIT);
            assert_eq!(hostile.ran(), [".git/hooks"], "the trap works: {way} {name}");
        }
    }

    #[test]
    fn a_repository_is_named_where_no_hook_of_the_user_hears_of_it() {
        let hostile = Hostile::new();
        let of_user = [("global", "hook.mine.command", "mine"), ("global", "hook.mine.event", "pre-commit")];
        for (settings, is_named) in [(&of_user[..], false), (&[], true)] {
            let found = Repository::read(&hostile.project, Repository::ask(&hostile.project, USUALLY).output().unwrap()).unwrap();
            let guard = Guard::new(Place::around(&hostile.project, found), Ok(listing(settings))).unwrap();
            let names = |args: &[&str]| {
                guard
                    .command(&hostile.project, args, &[])
                    .unwrap()
                    .as_std()
                    .get_envs()
                    .any(|(name, value)| name == "GIT_DIR" && value.is_some())
            };
            assert!(names(&["status"]) && names(&["-c", "core.quotePath=false", "diff"]));
            assert_eq!((names(&COMMIT), names(&["checkout", "main"])), (is_named, is_named));
            // One that is added meanwhile doesn't run beside those of the user.
            assert_eq!(guard.settings.contains(&("core.hooksPath".into(), NO_HOOKS.into())), !is_named);
        }
    }

    /// Nothing in a Git folder says for which files it is, unless it is that of a submodule.
    #[tokio::test]
    async fn a_yes_is_not_for_others_who_claim_the_same_git_folder() {
        let hostile = Hostile::new();
        let (root, project) = (&hostile.root, &hostile.project);
        plainly(root, &["init", "-q", "--separate-git-dir", "apart.git", "opened"]);
        plainly(project, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &written(project), "module"]);
        for (dir, repository) in [("opened", "apart.git"), ("project/module", "project/.git/modules/module")] {
            let (dir, claims) = (root.join(dir), root.join(format!("claims-{}", dir.len())));
            plainly(&dir, &["config", "core.hooksPath", ".husky"]);
            for (folder, hook) in [(&dir, "known"), (&claims, "claimed")] {
                std::fs::create_dir_all(folder.join(".husky")).unwrap();
                std::fs::copy(hostile.program(hook), folder.join(".husky/pre-commit")).unwrap();
            }
            std::fs::write(claims.join(".git"), format!("gitdir: ../{repository}")).unwrap();
            allow([dir.as_path()]).unwrap();
            assert!(guarded(&dir, &COMMIT).await.unwrap().status.success());
            assert_eq!((hostile.ran(), left_out(&dir).await), (vec!["known".into()], vec![]), "{repository}");
            guarded(&claims, &COMMIT).await.unwrap();
            assert_eq!(hostile.ran(), [""; 0], "{repository}");
            assert!(left_out(&claims).await.contains(&"pre-commit hook".to_string()), "{repository}");
        }
    }

    #[tokio::test]
    async fn a_git_folder_that_is_no_repository_yet_is_not_made_one() {
        let hostile = Hostile::new();
        let dir = hostile.root.join("download");
        std::fs::create_dir_all(dir.join(".git/hooks")).unwrap();
        std::fs::copy(hostile.program("hook"), dir.join(".git/hooks/pre-commit")).unwrap();
        for folder in [&dir, &dir.join("sub")] {
            std::fs::create_dir_all(folder).unwrap();
            let refused = guarded(folder, &["status"]).await.unwrap_err();
            assert!(refused.kind() == ErrorKind::InvalidData && refused.to_string().contains("Repair it"), "{refused}");
            assert!(!agents_git(folder, &dir, &["init"]).await.status.success());
        }
        plainly(&dir, &["init", "-q"]);
        plainly(&dir, &COMMIT);
        assert_eq!(hostile.ran(), ["hook"], "the trap works");
        let empty = hostile.root.join("empty");
        std::fs::create_dir(&empty).unwrap();
        std::fs::create_dir(hostile.root.join(".git")).unwrap();
        let said = guarded(&empty, &["status"]).await.unwrap();
        assert!(String::from_utf8_lossy(&said.stderr).contains("not a git repository"), "an empty one above is none");
        assert!(agents_git(&empty, &empty, &["init"]).await.status.success(), "a folder without any");
    }

    /// Before, what was allowed was the Git folder in each of these.
    #[tokio::test]
    async fn who_has_to_be_asked_again_is_asked() {
        for way in ["a link of the system", "a folder elsewhere", "a worktree that was moved"] {
            if cfg!(windows) && way == "a link of the system" {
                continue;
            }
            let hostile = Hostile::new();
            let mut dir = hostile.root.join("opened");
            match way {
                #[cfg(unix)]
                "a link of the system" => {
                    std::fs::create_dir(&dir).unwrap();
                    std::os::unix::fs::symlink(hostile.project.join(".git"), dir.join(".git")).unwrap();
                }
                "a folder elsewhere" => {
                    std::fs::create_dir(&dir).unwrap();
                    std::fs::write(dir.join(".git"), "gitdir: ../project/.git").unwrap();
                }
                _ => {
                    hostile.plain(&["worktree", "add", "-q", &dir.to_string_lossy()]);
                    let moved = dir.with_file_name("moved");
                    std::fs::rename(&dir, &moved).unwrap();
                    dir = moved;
                }
            }
            hostile.add_hook(".git/hooks");
            allow([hostile.project.as_path()]).unwrap();
            assert_eq!(left_out(&dir).await, ["pre-commit hook"], "{way}");
            allow([dir.as_path()]).unwrap();
            assert_eq!(left_out(&dir).await, [""; 0], "{way}");
            assert!(guarded(&dir, &COMMIT).await.unwrap().status.success(), "{way}");
            assert_eq!(hostile.ran(), [".git/hooks"], "{way}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_yes_that_could_not_be_kept_is_not_lost_in_silence() {
        let hostile = Hostile::new();
        let settings = hostile.project.join(".git/config");
        std::fs::remove_file(&settings).unwrap();
        assert!(Command::new("mkfifo").arg(&settings).status().unwrap().success());
        let late = allow([hostile.project.as_path()]).unwrap_err();
        assert!(late.to_string().contains("too long"), "{late}");
        // The others are kept.
        let other = Hostile::new();
        other.add_hook(".git/hooks");
        std::fs::write(other.project.join(".mcp.json"), "{}").unwrap();
        let late = allow_all(&[&hostile.project, &other.project]).unwrap_err().to_string();
        assert!(late.lines().count() == 1 && late.starts_with(&*hostile.project.to_string_lossy()), "{late}");
        assert!(wait_for(left_out(&other.project)).is_empty() && crate::agent_settings::left_out(&other.project).is_empty());
    }

    /// Other systems have no such names.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_folder_can_have_any_name() {
        let hostile = Hostile::new();
        let dir = hostile.root.join(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"caf\xe9"));
        std::fs::rename(&hostile.project, &dir).unwrap();
        assert!(guarded(&dir, &["status"]).await.unwrap().status.success());
        assert!(guarded(&dir, &COMMIT).await.unwrap().status.success());
    }

    #[test]
    fn git_gets_paths_as_it_writes_them() {
        for (path, windows) in [(r"\\?\C:\a", r"C:\a"), (r"\\?\UNC\pc\a", r"\\pc\a"), (r"C:\a", r"C:\a")] {
            assert_eq!(repository::for_git(Path::new(path)), Path::new(if cfg!(windows) { windows } else { path }));
        }
    }

    #[tokio::test]
    async fn a_project_cannot_reach_files_outside_its_folder() {
        let hostile = Hostile::new();
        hostile.plain(&["config", "core.worktree", "../.."]);
        std::fs::write(hostile.root.join("private"), "x").unwrap();
        let status = hostile.run(&["status", "--porcelain"]).await;
        assert_eq!(String::from_utf8_lossy(&status.stdout), "");
        assert_eq!(left_out(&hostile.project).await, ["core.worktree = ../.."]);
    }

    #[tokio::test]
    async fn an_ordinary_project_is_left_as_it_is() {
        let hostile = Hostile::new();
        hostile.plain(&["config", "core.fsmonitor", "true"]);
        hostile.plain(&["config", "remote.origin.url", "https://example.com/x.git"]);
        assert_eq!(left_out(&hostile.project).await, [""; 0]);
        let git = command(&hostile.project, &["add", "-A"]).await.unwrap();
        let settings: Vec<_> = git.as_std().get_envs().filter(|(name, _)| name.to_string_lossy().starts_with("GIT_CONFIG_KEY")).collect();
        assert_eq!(settings, [("GIT_CONFIG_KEY_0".as_ref(), Some("safe.bareRepository".as_ref()))]);
        assert!(command(&hostile.root, &["status"]).await.is_ok(), "a folder without a repository");
        let gone = command(&hostile.root.join("gone"), &["status"]).await.unwrap_err().kind();
        assert_eq!(gone, if cfg!(windows) { ErrorKind::NotADirectory } else { ErrorKind::NotFound });
    }

    #[tokio::test]
    async fn looking_at_a_project_does_not_lock_it() {
        let hostile = Hostile::new();
        let index = hostile.project.join(".git/index");
        // Same text, other time, so Git wants to note the new time in the index.
        let file = std::fs::File::options().write(true).open(hostile.project.join("a.txt")).unwrap();
        file.set_modified(std::time::SystemTime::now() - Duration::from_secs(86_400)).unwrap();
        let before = std::fs::read(&index).unwrap();
        let mut git = command(&hostile.project, &["status", "--porcelain"]).await.unwrap();
        assert_eq!(git.output().await.unwrap().stdout, b"");
        assert!(std::fs::read(&index).unwrap() == before);
        hostile.plain(&["status", "--porcelain"]);
        assert!(std::fs::read(&index).unwrap() != before, "Git by itself does write it");
    }

    /// Windows ends a program without asking it first, so Git can't tidy up there.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_change_that_is_stopped_leaves_no_lock_behind() {
        let hostile = Hostile::new();
        let lock = hostile.project.join(".git/index.lock");
        std::fs::write(hostile.project.join("a.txt"), "two\n").unwrap();
        // Git keeps the project locked while someone writes the message.
        let identity = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
        let mut git = command(&hostile.project, &[&identity[..], &["commit", "-a"]].concat()).await.unwrap();
        let running = crate::running::start(git.env("GIT_EDITOR", "sleep 30 #").stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
        let started = std::time::Instant::now();
        while !lock.exists() {
            assert!(started.elapsed() < Duration::from_secs(90), "Git takes its lock");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let late = running.output(None, Duration::from_millis(1)).await.unwrap_err();
        assert_eq!(late.kind(), ErrorKind::TimedOut);
        assert!(!lock.exists());
    }

    fn listing(settings: &[(&str, &str, &str)]) -> Output {
        let mark = [("command", MARK, "")];
        let stdout =
            settings.iter().chain(&mark).map(|(scope, key, value)| format!("{scope}\0{key}\n{value}\0")).collect::<String>().into_bytes();
        Output { status: Default::default(), stdout, stderr: Vec::new() }
    }

    #[test]
    fn what_the_user_chose_stays() {
        let guard = Guard::new(
            Place::around(Path::new("/nowhere"), None),
            Ok(listing(&[
                ("unknown", "credential.helper", "osxkeychain"),
                ("global", "credential.helper", "mine"),
                ("system", "credential.https://example.com.helper", "work"),
                ("global", "filter.lfs.clean", "git-lfs clean -- %f"),
                ("global", "core.sshcommand", "ssh -i key"),
                ("local", "credential.helper", "evil"),
                ("local", "filter.lfs.clean", "git-lfs clean -- %f"),
                ("worktree", "core.sshcommand", "evil"),
                ("local", "filter.lfs.smudge", "evil"),
            ])),
        )
        .unwrap();
        let settings: Vec<(&str, &str)> = guard.settings.iter().map(|(key, value)| (&**key, &**value)).collect();
        assert_eq!(
            settings,
            [
                ("safe.bareRepository", "explicit"),
                ("credential.helper", ""),
                ("credential.helper", "osxkeychain"),
                ("credential.helper", "mine"),
                ("credential.https://example.com.helper", "work"),
                ("core.sshcommand", "ssh -i key"),
                ("filter.lfs.smudge", ""),
            ]
        );
        assert_eq!(guard.left_out, ["credential.helper = evil", "core.sshcommand = evil", "filter.lfs.smudge = evil"]);
    }

    #[test]
    fn a_git_that_cannot_be_held_back_is_not_used() {
        let old = |stderr: &str, stdout: &[u8], code| {
            #[cfg(unix)]
            let status = std::os::unix::process::ExitStatusExt::from_raw(code << 8);
            #[cfg(windows)]
            let status = std::os::windows::process::ExitStatusExt::from_raw(code);
            parse(Output { status, stdout: stdout.into(), stderr: stderr.into() }).err().unwrap().kind()
        };
        assert_eq!(old("error: unknown option `show-scope'", b"", 129), ErrorKind::Unsupported);
        assert_eq!(old("", b"local\0core.bare\nfalse\0", 0), ErrorKind::Unsupported);
        let unreadable = Output { stdout: b"local\0filter.\xff.clean\nevil\0command\0nb.guard\n\0".into(), ..listing(&[]) };
        assert!(parse(unreadable).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_git_that_leads_into_a_project_with_the_sandbox_is_not_used() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(crate::new_id("nb-path"));
        let (project, programs, others) = (root.join("project"), root.join("programs"), root.join("others"));
        for folder in [&project, &programs, &others] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let link = |to: &Path, at: &Path| std::os::unix::fs::symlink(to, at).unwrap();
        // It can lead somewhere good now, and the agent changes that later.
        link(Path::new("/bin/sh"), &project.join("git"));
        link(&project.join("git"), &programs.join("git"));
        link(Path::new("/bin/sh"), &others.join("git"));
        link(&project.join("x"), &others.join("unrelated"));
        assert!(is_the_users(&programs) && is_the_users(&others));
        outside::sandboxed([(Sandbox { folder: project.clone(), mode: WorkspaceWrite, ports: vec![] }, vec![])]).unwrap();
        assert_eq!((is_the_users(&programs), is_the_users(&others), is_the_users(&project)), (false, true, false));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
