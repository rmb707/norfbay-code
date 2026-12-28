//! Which repository Git uses in a folder.
//!
//! Git says so itself. Whatever NB Code would read in another way than Git does is a way for a project to have one
//! repository looked at and another one used, with hooks that nobody was shown.

use crate::running::Tries;
use std::ffi::OsString;
use std::future::Future;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

/// A project can name a pipe as one of its settings files. Reading that never ends. On a busy computer an ordinary answer
/// can take more than five seconds, and whoever asked would go without.
pub(crate) const LIMIT: Duration = Duration::from_secs(20);
pub(crate) const TOO_LONG: &str = "Git took too long to look at this project.";

/// These name a repository for Git, and count more than the folder it is in.
pub(crate) const NAMES: [&str; 3] = ["GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE"];

/// For folders inside a repository that brings its settings and hooks along as plain files, as a pull request can.
pub(crate) const NO_PLAIN_FILES: &str = "safe.bareRepository";
const PLAIN_FILES: &str =
    "This folder is a repository without files of its own, and anyone can put one into a project. So NB Code runs no Git in this folder.";

/// Git's own options for looking at a folder. Neither question starts a program.
pub(crate) const USUALLY: &[&str] = &[];
/// Also at one that belongs to someone else, which Git itself keeps out of.
pub(crate) const WHOEVER_OWNS_IT: &[&str] = &["-c", "safe.directory=*"];

pub(crate) struct Repository {
    /// The folder with the files and `.git`.
    pub top: PathBuf,
    /// The Git folder of these files alone.
    own: PathBuf,
    /// The folder with the settings and hooks, which worktrees share.
    pub common: PathBuf,
    /// Its settings have Git read and change the files of another folder.
    pub strays: bool,
    /// The Git folder knows of these files. Without that they only claim to belong to it.
    is_known_there: bool,
    /// Has Git use this repository, whatever becomes of `.git` meanwhile.
    pub named: Vec<(&'static str, OsString)>,
}

impl Repository {
    /// `None` without one. Fails with `InvalidData` when it isn't clear which one it is, and then no Git may run there.
    /// Fails with `PermissionDenied` when Git doesn't use it because of whose it is.
    pub async fn of(dir: &Path, how: &[&str]) -> Result<Option<Self>> {
        crate::git::stays_here(dir)?;
        let mut found = Self::read(dir, output(Self::ask(dir, how)).await?)?;
        if let Some(found) = found.as_mut().filter(|found| !found.is_known_there && found.own == found.common) {
            // One that was put apart from its files may say where they are, as those of submodules do. Asked in there, Git
            // names no other folder but that.
            let mut git = asking(&found.own, how);
            git.arg("--show-toplevel").env("GIT_DIR", &found.own);
            let said = output(git).await?;
            let files = lines(&said.stdout).first().and_then(|files| path(files).canonicalize().ok());
            found.is_known_there = said.status.success() && files.as_ref() == Some(&found.top);
        }
        Ok(found)
    }

    pub fn ask(dir: &Path, how: &[&str]) -> Command {
        let mut git = asking(dir, how);
        git.args(["--absolute-git-dir", "--git-common-dir", "--show-toplevel"]);
        git
    }

    pub fn read(dir: &Path, said: Output) -> Result<Option<Self>> {
        let unclear = |why: String| Err(Error::new(ErrorKind::InvalidData, format!("{why} So NB Code runs no Git in this folder.")));
        let error = String::from_utf8_lossy(&said.stderr);
        // Any of its words can be a name that the project chose, so only the first ones count.
        let first = |what| error.strip_prefix("fatal: ").is_some_and(|error| error.starts_with(what));
        // Git can have warned about something before. Where this isn't true, a `.git` is in the way.
        let is_none = error.lines().any(|line| line.starts_with("fatal: not a git repository"));
        let (own_name, common_name, files) = match lines(&said.stdout)[..] {
            [b"--path-format=absolute", ..] => return Err(Error::new(ErrorKind::Unsupported, "This Git is too old to name its folders.")),
            [own, common, files] if said.status.success() => (path(own), path(common), Some(path(files))),
            // Without files of its own it has no such folder.
            [own, common] if !said.status.success() => (path(own), path(common), None),
            _ if first("cannot use bare repository") && error.lines().count() == 1 => match passed_over(dir) {
                None => return Err(Error::new(ErrorKind::InvalidData, PLAIN_FILES)),
                Some(entry) => {
                    return unclear(format!(
                        "This folder is a repository without files of its own, but there is also {}.",
                        entry.display()
                    ));
                }
            },
            _ if is_none => match passed_over(dir) {
                None => return Ok(None),
                // `git init` would keep the hooks and settings that are in there.
                Some(entry) => {
                    return unclear(format!(
                        "Git doesn't take {} for a repository. Repair it, or move it away if you don't need it.",
                        entry.display()
                    ));
                }
            },
            // Git itself keeps out of the folder of another user, until this one says that it is safe.
            _ if first("detected dubious ownership") => {
                return Err(Error::new(ErrorKind::PermissionDenied, error.trim().trim_start_matches("fatal: ")));
            }
            _ => return unclear(format!("Git can't tell which repository this is: {}.", error.trim().trim_start_matches("fatal: "))),
        };
        let (Ok(dir), Ok(own), Ok(common)) = (dir.canonicalize(), own_name.canonicalize(), common_name.canonicalize()) else {
            return unclear(format!("Git names the folder {}, which can't be read.", own_name.display()));
        };
        let Some(top) = dir.ancestors().find(|dir| is_there(&dir.join(".git"))).map(Path::to_path_buf) else {
            return unclear(format!("Git would use the repository {}, which is not the one of this folder.", own_name.display()));
        };
        let entry = top.join(".git");
        if leads_to(&entry).as_ref() != Some(&own) {
            return unclear(format!("Git would not use {} but the repository {}.", entry.display(), own_name.display()));
        }
        if own != common && own.parent() != Some(&common.join("worktrees")) {
            return unclear(format!(
                "The repository {} takes its settings and hooks from {}, where Git doesn't put them.",
                own_name.display(),
                common_name.display()
            ));
        }
        let strays = files.as_ref().is_some_and(|files| files.canonicalize().ok().as_ref() != Some(&top));
        let is_known_there = if own == common {
            own == entry
        } else {
            // Git writes down the way back for real worktrees only.
            let back = std::fs::read(own.join("gitdir")).unwrap_or_default();
            own.join(path(back.trim_ascii())).canonicalize().is_ok_and(|back| back == entry)
        };
        let mut named = vec![("GIT_DIR", own_name.into()), ("GIT_COMMON_DIR", common_name.into())];
        named.push(match files {
            Some(_) if strays => ("GIT_WORK_TREE", for_git(&top).into()),
            Some(files) => ("GIT_WORK_TREE", files.into()),
            // Git takes the folder it is in for the files otherwise.
            None => ("GIT_IMPLICIT_WORK_TREE", "0".into()),
        });
        Ok(Some(Self { top, own, common, strays, is_known_there, named }))
    }

    /// What has to be allowed for it. A folder can claim to belong to any repository, also to one that is allowed.
    pub fn decides(&self) -> &Path {
        if self.is_known_there { &self.common } else { &self.top }
    }

    /// The folder of the project that this is a worktree of. A Git folder with a name of its own isn't in one.
    pub fn original(&self) -> Option<&Path> {
        self.common.parent().filter(|_| self.own != self.common && self.is_known_there && self.common.ends_with(".git"))
    }
}

/// Whether no Git runs there because of `error` that can't do any harm in there if it is told `NO_PLAIN_FILES`.
pub(crate) fn is_of_plain_files(error: &Error) -> bool {
    error.to_string() == PLAIN_FILES
}

fn asking(dir: &Path, how: &[&str]) -> Command {
    let mut git = Command::new("git");
    git.args(["-c", &format!("{NO_PLAIN_FILES}=explicit")]).args(how).args(["rev-parse", "--path-format=absolute"]);
    git.current_dir(dir).env("LC_ALL", "C");
    NAMES.iter().for_each(|name| _ = git.env_remove(name));
    git
}

/// A name on Linux can have any bytes in it.
fn lines(said: &[u8]) -> Vec<&[u8]> {
    said.strip_suffix(b"\n").map(|said| said.split(|byte| *byte == b'\n').collect()).unwrap_or_default()
}

fn path(name: &[u8]) -> PathBuf {
    #[cfg(unix)]
    return <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(name).into();
    #[cfg(not(unix))]
    String::from_utf8_lossy(name).into_owned().into()
}

/// `path` without the start that `canonicalize` gives it on Windows, which not every Git takes.
pub(crate) fn for_git(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\").filter(|_| cfg!(windows)) {
        Some(rest) => rest.strip_prefix(r"UNC\").map_or_else(|| rest.into(), |share| format!(r"\\{share}").into()),
        None => path.into(),
    }
}

/// The `.git` around `dir` that Git looked at and didn't take. It looks no further than the disk that the folder is on.
fn passed_over(dir: &Path) -> Option<PathBuf> {
    let dir = dir.canonicalize().ok()?;
    #[cfg(unix)]
    let disk = |dir: &Path| dir.metadata().ok().map(|about| std::os::unix::fs::MetadataExt::dev(&about));
    #[cfg(not(unix))]
    let disk = |_: &Path| Some(0);
    let around = dir.ancestors().take_while(|above| disk(above) == disk(&dir));
    around.map(|above| above.join(".git")).find(|entry| is_there(entry))
}

/// Git looks further up when the folder of that name is empty.
fn is_there(entry: &Path) -> bool {
    entry.symlink_metadata().is_ok() && !entry.read_dir().is_ok_and(|mut inside| inside.next().is_none())
}

/// The Git folder that a `.git` is or names, in the words of Git: a space at either end is part of the name.
fn leads_to(entry: &Path) -> Option<PathBuf> {
    if entry.is_dir() {
        return entry.canonicalize().ok();
    }
    let link = std::fs::read(entry).ok()?;
    let mut name = link.strip_prefix(b"gitdir: ")?;
    while let [rest @ .., b'\r' | b'\n'] = name {
        name = rest;
    }
    entry.parent()?.join(path(name)).canonicalize().ok()
}

/// What a command says that can't take long.
pub(crate) async fn output(git: impl Into<tokio::process::Command>) -> Result<Output> {
    output_within(git, LIMIT).await
}

pub(crate) async fn output_within(git: impl Into<tokio::process::Command>, limit: Duration) -> Result<Output> {
    let mut git = git.into();
    git.stdin(Stdio::null()).kill_on_drop(true);
    let mut tries = Tries::default();
    loop {
        let late = |_| Error::new(ErrorKind::TimedOut, TOO_LONG);
        let done = tokio::time::timeout(limit, git.output()).await.map_err(late)??;
        if !tries.again(&git, &done).await {
            return Ok(done);
        }
    }
}

/// Waits for `work` in code that isn't async, which can itself be called from code that is.
pub(crate) fn wait_for<T: Send>(work: impl Future<Output = T> + Send) -> T {
    let run = || tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime").block_on(work);
    std::thread::scope(|scope| scope.spawn(run).join()).unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}
