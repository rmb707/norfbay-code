use anyhow::{Context, Result, bail};
use nb_core::git::Look;
use nb_core::inside;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiffStatSummary {
    pub additions: usize,
    pub deletions: usize,
    pub files: usize,
}

/// What is known about the changed lines in one folder.
#[derive(Default)]
struct Counted {
    stats: DiffStatSummary,
    /// When they were counted last.
    at: Option<Instant>,
    /// When that count began to read the files.
    read: Option<Instant>,
    /// What Git had written down when that began.
    git: GitTimes,
    /// There may be more to come: someone was at work there, or the numbers had just changed.
    moving: bool,
    /// Files that Git knows had changed, so there will likely be lines to compare again.
    tracked: bool,
    /// When the count that is under way began.
    counting: Option<Instant>,
}

/// Git writes these for a commit, a checkout, a reset and whatever is staged, also from a terminal.
type GitTimes = [Option<SystemTime>; 3];

/// Counting reads every file's date, so where nobody is at work it is done seldom. An edit from another program shows there
/// within this time, and a commit with the next look.
const SELDOM: Duration = Duration::from_secs(300);
pub(crate) const SOON: Duration = Duration::from_secs(15);
/// Where an agent works in a thread that nobody has open. Only a number in the list of threads is behind.
pub(crate) const UNSEEN: Duration = Duration::from_secs(60);
/// For a folder that is on screen when a window comes back into view. It is counted once then, so this only holds back
/// someone who goes to and fro.
const AT_ONCE: Duration = Duration::from_secs(2);
const MAX_COUNTED_FOLDERS: usize = 256;

/// Who has a use for the numbers of a folder now.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Use {
    Nobody,
    /// An agent works there.
    Working,
    /// A thread of it is open in a window, here or on a phone.
    Open,
}

static COUNTED: LazyLock<Mutex<HashMap<String, Counted>>> = LazyLock::new(Mutex::default);
static DIFF_EVENT_TX: OnceLock<tokio::sync::broadcast::Sender<Arc<serde_json::Value>>> = OnceLock::new();
static DIFF_STATS_VERSION: AtomicU64 = AtomicU64::new(1);

pub fn diff_stats_version() -> u64 {
    DIFF_STATS_VERSION.load(Ordering::Acquire)
}

pub fn set_diff_event_tx(tx: tokio::sync::broadcast::Sender<Arc<serde_json::Value>>) {
    let _ = DIFF_EVENT_TX.set(tx);
}

/// Also ends the wait for a count that is under way, which may have read the files before they changed.
pub fn invalidate_diff_cache(root: &Path) {
    COUNTED.lock().expect("counted folders").remove(&*root.to_string_lossy());
    DIFF_STATS_VERSION.fetch_add(1, Ordering::Release);
}

fn git_times(root: &Path) -> GitTimes {
    let entry = root.join(".git");
    // A worktree has a file there that names its folder. Reading a pipe would never end.
    let link = if inside::is_file(&entry) { inside::read_to_string(&entry).unwrap_or_default() } else { String::new() };
    let named = link.strip_prefix("gitdir:").map(|own| Path::new(own.trim()));
    // In a copy from outside an agent can have written that. Git itself doesn't start there then.
    if named.is_some_and(inside::is_far) && nb_core::outside::is_copy(root) {
        return GitTimes::default();
    }
    let folder = named.map_or(entry, |own| root.join(own));
    ["index", "HEAD", "logs/HEAD"].map(|file| inside::metadata(&folder.join(file)).and_then(|file| file.modified()).ok())
}

/// The changed lines against the last commit, and whether any are in files that Git knows. `tracked`: there were some at the
/// last count, so the lines are compared right away.
async fn compute_diff_stats(root: &Path, tracked: bool) -> Option<(DiffStatSummary, bool)> {
    let look = Look::at(root).await.ok()?;
    let top = &look.top();
    stays_with(root, top).ok()?;
    let status = async { read_all(top, look.command(&STATUS).await.ok()?).await.ok() };
    let (status, early) = tokio::join!(status, async {
        match tracked {
            true => Some(numstat(&look).await),
            false => None,
        }
    });

    // NEVER overwrite a valid cached diff stat with zeros if git timed out or failed!
    let changed = status_files(top, &status?);
    let tracked = changed.iter().any(|file| !file.untracked());
    let numstat_raw = match early {
        Some(compared) => compared?,
        // A second program would only say the same: nothing.
        None if !tracked => String::new(),
        // Looked at again, because the status can have taken a while.
        None => numstat(&Look::at(root).await.ok()?).await?,
    };

    let mut additions = 0usize;
    let mut deletions = 0usize;
    for line in numstat_raw.lines() {
        let mut parts = line.split('\t');
        additions += parts.next().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
        deletions += parts.next().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
    }

    for file in changed.iter().filter(|file| file.untracked()).take(24) {
        let full = top.join(&file.path);
        if let Ok(meta) = inside::metadata(&full)
            && meta.is_file()
            && meta.len() <= 262_144
            && let Ok(text) = inside::read_to_string(&full)
        {
            additions += text.lines().count();
        }
    }
    let files = changed.len();

    Some((DiffStatSummary { additions, deletions, files }, tracked))
}

async fn numstat(look: &Look) -> Option<String> {
    let mut git = look.command(&["--no-optional-locks", "diff", "HEAD", "--numstat"]).await.ok()?;
    let out = nb_core::running::output(&mut git, Duration::from_secs(6)).await.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn count(root: PathBuf, key: String, began: Instant) {
    let _permit = crate::governor::acquire_git_op().await;
    let tracked = COUNTED.lock().expect("counted folders").get(&key).is_some_and(|folder| folder.tracked);
    let counted = compute_diff_stats(&root, tracked).await;
    let stats = counted.map(|(stats, _)| stats);
    let (is_new, stats_changed) = {
        let mut folders = COUNTED.lock().expect("counted folders");
        let Some(folder) = folders.get_mut(&key).filter(|folder| folder.counting == Some(began)) else { return };
        let is_first = folder.at.is_none();
        let changed = stats.is_some_and(|stats| stats != folder.stats);
        let is_new = stats.is_some_and(|stats| is_first || stats != folder.stats);
        folder.counting = None;
        folder.read = Some(began);
        folder.at = Some(Instant::now());
        // Without an answer from Git the last numbers stay, and it is asked again soon.
        folder.moving |= stats.is_none() || is_new && !is_first;
        folder.stats = stats.unwrap_or(folder.stats);
        folder.tracked = counted.map_or(folder.tracked, |(_, tracked)| tracked);
        (is_new, changed)
    };
    if let Some(stats) = stats.filter(|_| is_new) {
        if stats_changed {
            DIFF_STATS_VERSION.fetch_add(1, Ordering::Release);
        }
        if let Some(tx) = DIFF_EVENT_TX.get() {
            let _ = tx.send(Arc::new(serde_json::json!({
                "event": {
                    "type": "workspace_diff_updated",
                    "root": key,
                    "additions": stats.additions,
                    "deletions": stats.deletions,
                    "files": stats.files,
                }
            })));
        }
    }
}

/// The changed lines in a folder as they were counted last, at once. Where they may have changed since, they are counted
/// again in the background. `returned`: when a window last came into view. Whoever looks at it expects what was changed
/// while it was away, in every folder.
pub async fn cached_diff_stats(root: &Path, used: Use, returned: Option<Instant>) -> DiffStatSummary {
    if !inside::is_dir(root) || !inside::exists(&root.join(".git")) {
        return DiffStatSummary::default();
    }
    let git = git_times(root);
    let key = root.to_string_lossy().into_owned();
    let mut folders = COUNTED.lock().expect("counted folders");
    if folders.len() >= MAX_COUNTED_FOLDERS
        && !folders.contains_key(&key)
        && let Some(oldest_key) = folders.iter().filter(|(_, c)| c.counting.is_none()).min_by_key(|(_, c)| c.at).map(|(k, _)| k.clone())
    {
        folders.remove(&oldest_key);
    }
    let folder = folders.entry(key.clone()).or_default();
    // Kept until the next count, so that there is one more after the work has ended.
    let in_use = used != Use::Nobody;
    folder.moving |= in_use;
    let pace = if used == Use::Working { UNSEEN } else { SOON };
    let is_due = folder.at.is_none_or(|at| {
        let age = at.elapsed();
        let is_from_before = folder.read < returned;
        // A commit and a window that came back don't wait for the slower pace.
        let soon = folder.moving && age >= pace || age >= SOON && (folder.git != git || is_from_before);
        age >= SELDOM || soon || age >= AT_ONCE && in_use && is_from_before
    });
    if is_due && folder.counting.is_none() {
        let began = Instant::now();
        (folder.git, folder.moving, folder.counting) = (git, in_use, Some(began));
        tokio::spawn(count(root.to_path_buf(), key, began));
    }
    folder.stats
}

#[cfg(test)]
pub(crate) fn is_counted(root: &Path) -> bool {
    COUNTED.lock().expect("counted folders").contains_key(&*root.to_string_lossy())
}

async fn git_out_fast(root: &Path, args: &[&str]) -> Option<String> {
    let mut git = nb_core::git::command(root, args).await.ok()?;
    let out = nb_core::running::output(&mut git, Duration::from_secs(6)).await.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffHunk {
    pub hunk_index: usize,
    pub header: String,
    pub old_start: usize,
    pub old_lines: usize,
    pub new_start: usize,
    pub new_lines: usize,
    pub staged: bool,
    pub patch_text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiffFileEntry {
    pub path: String,
    pub status: String, // "M" | "A" | "D" | "R" | "??"
    #[serde(default)]
    pub staged: bool,
    #[serde(default)]
    pub unstaged: bool,
    pub additions: usize,
    pub deletions: usize,
    pub patch: String,
    #[serde(default)]
    pub hunks: Vec<DiffHunk>,
    /// The name before a rename.
    #[serde(default)]
    pub old_path: Option<String>,
    /// Both sides of a merge changed it and nobody has chosen yet.
    #[serde(default)]
    pub conflict: bool,
    #[serde(default)]
    pub binary: bool,
    /// `patch` or `hunks` leaves some of the change out.
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitPrResult {
    pub ok: bool,
    pub url: Option<String>,
    pub branch: String,
    pub base_branch: String,
    pub output: String,
    /// Why the review the project wants before a pull request didn't finish.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceDiff {
    /// Top folder of the repository. File paths are relative to it.
    pub root: String,
    pub branch: String,
    pub head_sha: String,
    pub total_additions: usize,
    pub total_deletions: usize,
    #[serde(default)]
    pub staged_count: usize,
    #[serde(default)]
    pub unstaged_count: usize,
    pub files: Vec<DiffFileEntry>,
    /// How many files changed. `files` stops at `MAX_FILES`.
    #[serde(default)]
    pub file_count: usize,
    /// Why the changes could not be read. Without this an empty list means nothing changed.
    #[serde(default)]
    pub problem: Option<String>,
    #[serde(default)]
    pub not_a_repo: bool,
    #[serde(default, flatten)]
    pub left_out: LeftOut,
}

/// Programs that the project's own settings name and that stay off until the user allows them.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LeftOut {
    #[serde(rename = "left_out")]
    pub all: Vec<String>,
    /// What Git's own ones among them do.
    pub question: Option<nb_core::git::Question>,
    /// Stands for the settings for agents among them as they are now.
    pub settings: Option<String>,
    /// Where NB Code didn't go, because the project's settings lead there only since an agent works in the sandbox.
    pub way: Option<nb_core::git::own_repository::NewWay>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitBranchesPayload {
    pub current: String,
    pub branches: Vec<String>,
    /// The branch pull requests go into, when it can be told.
    #[serde(default)]
    pub default_branch: Option<String>,
}

const MAX_FILES: usize = 500;
/// Text of one file's changes, and of all of them together, that is sent to the page.
const MAX_FILE_PATCH: usize = 256 * 1024;
const MAX_ALL_PATCHES: usize = 6 * 1024 * 1024;
/// Nothing is read past this, so a rewritten database dump can't fill the memory.
const MAX_GIT_OUTPUT: usize = 24 * 1024 * 1024;

/// `git diff` in the one format this file reads, whatever the user's own git settings say.
pub(crate) const DIFF: [&str; 11] = [
    "-c",
    "core.quotePath=false",
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--no-relative",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--submodule=short",
    "--find-renames",
];

async fn git_out(root: &Path, args: &[&str]) -> String {
    git_out_fast(root, args).await.unwrap_or_default()
}

pub(crate) async fn git_run_checked(root: &Path, args: &[&str], timeout_secs: u64) -> Result<String> {
    let mut cmd = nb_core::git::command(root, args).await?;
    // Nobody can answer a password question here: fail with the reason instead of waiting.
    let command = args.iter().find(|arg| !arg.starts_with('-')).copied().unwrap_or("");
    let out = nb_core::running::output(cmd.env("GIT_TERMINAL_PROMPT", "0"), Duration::from_secs(timeout_secs))
        .await
        .map_err(|error| anyhow::anyhow!("git {command} failed: {error}"))?;
    if !out.status.success() {
        let stderr = nb_core::git::problem(&String::from_utf8_lossy(&out.stderr)).to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        bail!("git {command} failed: {detail}");
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Reads what git prints, up to `MAX_GIT_OUTPUT`.
pub(crate) async fn git_read(root: &Path, args: &[&str]) -> Result<String> {
    let git = nb_core::git::command(root, args).await.map_err(|error| not_started(root, error))?;
    read_all(root, git).await
}

fn not_started(root: &Path, error: std::io::Error) -> anyhow::Error {
    match error.kind() {
        std::io::ErrorKind::NotFound if root.is_dir() => anyhow::anyhow!("Git isn't installed on this computer."),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {
            anyhow::anyhow!("The folder {} doesn't exist anymore.", root.display())
        }
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::InvalidData | std::io::ErrorKind::PermissionDenied => error.into(),
        _ => anyhow::anyhow!("Git could not start: {error}"),
    }
}

async fn read_all(root: &Path, mut git: tokio::process::Command) -> Result<String> {
    use tokio::io::AsyncReadExt;
    git.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut tries = nb_core::running::Tries::default();
    loop {
        let mut child = nb_core::running::start(&mut git).map_err(|error| not_started(root, error))?;
        let mut out = Vec::new();
        let mut stdout = child.stdout.take().context("git has no output")?.take(MAX_GIT_OUTPUT as u64);
        let problems = nb_core::running::beginning(child.stderr.take().context("git has no error output")?, 8 * 1024);
        let reading = async {
            let listing = async {
                stdout.read_to_end(&mut out).await?;
                Ok::<_, anyhow::Error>(if out.len() == MAX_GIT_OUTPUT { None } else { Some(child.wait().await?) })
            };
            tokio::pin!(listing, problems);
            tokio::select! {
                // With more to list than is read, Git never gets to its end, and doesn't close what it complains on either.
                ended = &mut listing => match ended? {
                    Some(status) => Ok(Some((status, problems.await?))),
                    None => Ok(None),
                },
                said = &mut problems => {
                    let said = said?;
                    Ok::<_, anyhow::Error>(listing.await?.map(|status| (status, said)))
                }
            }
        };
        let late = "Git took longer than 20 seconds to list the changes.";
        let ended = tokio::time::timeout(Duration::from_secs(20), reading).await.context(late)??;
        let Some((status, stderr)) = ended.filter(|(status, _)| !status.success()) else {
            return Ok(String::from_utf8_lossy(&out).into_owned());
        };
        let done = std::process::Output { status, stdout: out, stderr };
        if !tries.again(&git, &done).await {
            bail!("{}", String::from_utf8_lossy(&done.stderr).trim());
        }
    }
}

/// Top folder of the repository. Git names files relative to it, wherever inside it a project is.
pub(crate) async fn repo_top(root: &Path) -> Result<PathBuf> {
    let top = git_read(root, &["rev-parse", "--show-toplevel"]).await?;
    let top = PathBuf::from(top.trim_end_matches(['\n', '\r']));
    stays_with(root, &top)?;
    Ok(top)
}

/// The folder can be a link by now that leads to another repository.
fn stays_with(root: &Path, top: &Path) -> Result<()> {
    if nb_core::outside::copy_of(root).is_some_and(|copy| nb_core::outside::copy_of(top) != Some(copy)) {
        bail!("This folder leads out of the copy of the project.");
    }
    Ok(())
}

/// Every file under `root` that git tracks or would track, or `None` outside a repository.
pub async fn project_files(root: &Path) -> Option<Vec<String>> {
    let listed = git_read(&inside::real(root).ok()?, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"]).await.ok()?;
    let mut files: Vec<String> = listed.split('\0').filter(|path| !path.is_empty()).map(String::from).collect();
    files.dedup(); // A conflicted file is listed once per side.
    Some(files)
}

/// The files Git doesn't know yet, or those of them in `paths`. A link that leads out of a copy is one of them, also where
/// Git goes on to what it leads to.
pub(crate) async fn new_files(top: &Path, paths: &[String]) -> Result<Vec<String>> {
    let mut args = vec!["--literal-pathspecs", "ls-files", "-z", "--others", "--exclude-standard", "--"];
    args.extend(paths.iter().map(String::as_str));
    let listed = git_read(top, &args).await?;
    let files = listed.split('\0').filter(|path| !path.is_empty());
    let ways = nb_core::git::ways_out(top, files.clone().map(Path::new));
    let own = files.filter(|path| !ways.iter().any(|way| Path::new(path).starts_with(way)));
    Ok(own.map(String::from).chain(ways.iter().cloned()).collect())
}

pub(crate) struct ChangedFile {
    pub path: String,
    pub old_path: Option<String>,
    pub index: char,
    pub worktree: char,
}

impl ChangedFile {
    pub fn untracked(&self) -> bool {
        self.index == '?'
    }

    pub fn conflict(&self) -> bool {
        matches!((self.index, self.worktree), ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D'))
    }
}

const STATUS: [&str; 5] = ["status", "--porcelain=v1", "-z", "--untracked-files=all", "--find-renames"];

pub(crate) async fn changed_files(top: &Path) -> Result<Vec<ChangedFile>> {
    Ok(status_files(top, &git_read(top, &STATUS).await?))
}

/// What `git status` with `STATUS` said.
fn status_files(top: &Path, raw: &str) -> Vec<ChangedFile> {
    let mut entries = raw.split('\0');
    let mut files = Vec::new();
    while let Some(entry) = entries.next() {
        let mut codes = entry.chars();
        let (Some(index), Some(worktree), Some(path)) = (codes.next(), codes.next(), entry.get(3..)) else { continue };
        let old_path = if matches!(index, 'R' | 'C') { entries.next().map(String::from) } else { None };
        files.push(ChangedFile { path: path.to_string(), old_path, index, worktree });
    }
    // A link is one entry, also where Git goes on to what it leads to.
    let ways = nb_core::git::ways_out(top, files.iter().map(|file| Path::new(&file.path)));
    files.retain(|file| !ways.iter().any(|way| Path::new(&file.path).starts_with(way)));
    files.extend(ways.into_iter().map(|path| ChangedFile { path, old_path: None, index: '?', worktree: '?' }));
    files
}

/// A file name as git prints it in a patch: in quotes, with escapes, when it holds unusual characters.
pub(crate) fn unquote(name: &str) -> String {
    let Some(quoted) = name.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) else {
        return name.to_string();
    };
    let mut bytes = Vec::with_capacity(quoted.len());
    let mut rest = quoted.bytes();
    while let Some(byte) = rest.next() {
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        bytes.push(match rest.next().unwrap_or(b'\\') {
            b't' => b'\t',
            b'n' => b'\n',
            b'r' => b'\r',
            first @ b'0'..=b'3' => {
                let (second, third) = (rest.next().unwrap_or(b'0'), rest.next().unwrap_or(b'0'));
                (first - b'0') * 64 + (second.wrapping_sub(b'0') & 7) * 8 + (third.wrapping_sub(b'0') & 7)
            }
            other => other,
        });
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The file a section of `git diff` is about, by its new name.
pub(crate) fn section_path(section: &str) -> Option<String> {
    let named = |line: &str, side: &str| {
        // Git ends a name that contains spaces with a tab.
        let name = unquote(line.trim_end_matches(['\n', '\r', '\t']));
        name.strip_prefix(side).map(String::from)
    };
    let mut old = None;
    for line in section.lines().take_while(|line| !line.starts_with("@@")) {
        if let Some(rest) = line.strip_prefix("+++ ") {
            return named(rest, "b/").or(old);
        } else if let Some(rest) = line.strip_prefix("--- ") {
            old = named(rest, "a/");
        } else if let Some(rest) = line.strip_prefix("rename to ") {
            return Some(unquote(rest));
        } else if let Some(rest) = line.strip_prefix("diff --cc ") {
            return Some(unquote(rest));
        }
    }
    // Without text changes (binary, mode, empty) both sides have the same name.
    let both = section.lines().next()?.strip_prefix("diff --git ")?;
    named(both.get(both.len() / 2 + 1..)?, "b/")
}

/// Splits `git diff` output by file. A file over `most` bytes is cut before a change that no longer fits.
pub(crate) fn patches_by_file(raw: &str, most: usize) -> HashMap<String, (String, bool)> {
    let mut starts: Vec<usize> = raw.match_indices("\ndiff --").map(|(at, _)| at + 1).collect();
    if raw.starts_with("diff --") {
        starts.insert(0, 0);
    }
    let ends = starts.iter().copied().skip(1).chain([raw.len()]).collect::<Vec<_>>();
    let mut out = HashMap::new();
    for (start, end) in starts.into_iter().zip(ends) {
        let mut section = &raw[start..end];
        let Some(path) = section_path(section) else { continue };
        // The last section may be cut off by `MAX_GIT_OUTPUT` as well.
        let too_long = section.len() > most;
        let cut = too_long || (end == raw.len() && raw.len() + 4 >= MAX_GIT_OUTPUT);
        if cut {
            let room = section.floor_char_boundary(most);
            let first_change = section.find("\n@@").unwrap_or(room);
            let last_whole = section[..room].rfind("\n@@").filter(|at| *at > first_change);
            section = &section[..last_whole.unwrap_or(first_change.min(room)) + 1];
        }
        out.insert(path, (section.to_string(), cut));
    }
    out
}

pub(crate) fn stats_by_file(raw: &str) -> HashMap<String, (usize, usize, bool)> {
    let mut stats = HashMap::new();
    let mut entries = raw.split('\0');
    while let Some(entry) = entries.next() {
        let mut parts = entry.splitn(3, '\t');
        let (Some(added), Some(deleted), Some(path)) = (parts.next(), parts.next(), parts.next()) else { continue };
        // A rename leaves the path empty and lists the old and new names after it.
        let path = if path.is_empty() { entries.nth(1).unwrap_or_default() } else { path };
        let count = |text: &str| text.trim().parse().unwrap_or(0);
        stats.insert(path.to_string(), (count(added), count(deleted), added.trim() == "-"));
    }
    stats
}

fn parse_hunk_range(spec: &str) -> Option<(usize, usize)> {
    if let Some((start_s, count_s)) = spec.split_once(',') {
        Some((start_s.parse::<usize>().ok()?, count_s.parse::<usize>().ok()?))
    } else {
        Some((spec.parse::<usize>().ok()?, 1))
    }
}

pub(crate) fn parse_hunk_header(line: &str) -> Option<(usize, usize, usize, usize)> {
    let rest = line.strip_prefix("@@ ")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let mut parts = ranges.split_whitespace();
    let old_spec = parts.next()?.strip_prefix('-')?;
    let new_spec = parts.next()?.strip_prefix('+')?;
    let (old_start, old_lines) = parse_hunk_range(old_spec)?;
    let (new_start, new_lines) = parse_hunk_range(new_spec)?;
    Some((old_start, old_lines, new_start, new_lines))
}

/// The file header for a part of the changes: only what says where its lines go. A new mode or name belongs to the whole
/// file, and every part would bring it along. A file that is new or gone is one part, and keeps its header.
fn part_header(header: &str) -> String {
    let new = header.lines().find_map(|line| line.strip_prefix("+++ "));
    let Some(new) = new.filter(|new| *new != "/dev/null" && !header.contains("\n--- /dev/null")) else {
        return header.to_string();
    };
    // In front of the name there is at most a quote.
    let old = new.replacen("b/", "a/", 1);
    let index: String = header.lines().filter(|line| line.starts_with("index ")).map(|line| format!("{line}\n")).collect();
    format!("diff --git {} {}\n{index}--- {old}\n+++ {new}\n", old.trim_end_matches('\t'), new.trim_end_matches('\t'))
}

/// Pure parser that splits a unified diff patch into individual `DiffHunk` entries.
/// Each emitted `patch_text` includes a file header (`diff --git ...`, `--- ...`, `+++ ...`)
/// plus the single hunk body ending with `\n`, suitable for piping directly to `git apply`.
pub fn parse_unified_hunks(raw_patch: &str, staged: bool) -> Vec<DiffHunk> {
    let mut hunks = Vec::new();
    let mut file_header = String::new();
    let mut in_hunk = false;
    let mut cur_header = String::new();
    let mut cur_meta: (usize, usize, usize, usize) = (0, 0, 0, 0);
    let mut cur_body = String::new();

    let flush_hunk = |hunks: &mut Vec<DiffHunk>,
                      file_header: &str,
                      cur_header: &mut String,
                      cur_meta: (usize, usize, usize, usize),
                      cur_body: &mut String| {
        if cur_header.is_empty() {
            return;
        }
        let mut patch_text = String::with_capacity(file_header.len() + cur_header.len() + cur_body.len() + 2);
        patch_text.push_str(file_header);
        patch_text.push_str(cur_header);
        patch_text.push('\n');
        patch_text.push_str(cur_body);
        if !patch_text.ends_with('\n') {
            patch_text.push('\n');
        }
        let hunk_index = hunks.len();
        hunks.push(DiffHunk {
            hunk_index,
            header: std::mem::take(cur_header),
            old_start: cur_meta.0,
            old_lines: cur_meta.1,
            new_start: cur_meta.2,
            new_lines: cur_meta.3,
            staged,
            patch_text,
        });
        cur_body.clear();
    };

    // Not `lines()`: it would drop the \r of Windows line endings, and the change would no longer apply.
    for line in raw_patch.split_terminator('\n') {
        if line.starts_with("diff --git ") {
            if in_hunk {
                flush_hunk(&mut hunks, &file_header, &mut cur_header, cur_meta, &mut cur_body);
                in_hunk = false;
            }
            file_header.clear();
            file_header.push_str(line);
            file_header.push('\n');
            continue;
        }

        if let Some(meta) = parse_hunk_header(line) {
            if in_hunk {
                flush_hunk(&mut hunks, &file_header, &mut cur_header, cur_meta, &mut cur_body);
            } else {
                file_header = part_header(&file_header);
            }
            in_hunk = true;
            cur_header = line.to_string();
            cur_meta = meta;
            cur_body.clear();
            continue;
        }

        if in_hunk {
            if line.starts_with('+') || line.starts_with('-') || line.starts_with(' ') || line.starts_with('\\') {
                cur_body.push_str(line);
                cur_body.push('\n');
            } else if line.is_empty() {
                cur_body.push_str(" \n");
            } else {
                flush_hunk(&mut hunks, &file_header, &mut cur_header, cur_meta, &mut cur_body);
                in_hunk = false;
            }
        } else {
            file_header.push_str(line);
            file_header.push('\n');
        }
    }

    if in_hunk {
        flush_hunk(&mut hunks, &file_header, &mut cur_header, cur_meta, &mut cur_body);
    }

    hunks
}

/// A new file as a patch, so it reads like any other change. `most` is how much of it is read.
pub(crate) fn untracked_entry(top: &Path, path: &str, most: usize) -> (String, usize, bool, bool) {
    use std::io::Read;
    let full = top.join(path);
    let Ok(place) = inside::place_of_link(&full) else { return Default::default() };
    let mut bytes = Vec::new();
    let mut size = 0;
    if let Some(to) = place.link() {
        bytes = to.to_string_lossy().into_owned().into_bytes();
    } else {
        let Ok(file) = place.open() else { return Default::default() };
        let Ok(meta) = file.metadata() else { return Default::default() };
        if !meta.is_file() {
            return Default::default();
        }
        size = meta.len();
        let mut file = file.take(most as u64);
        // The start of a file that isn't text is enough.
        let start = (&mut file).take(8000).read_to_end(&mut bytes);
        if start.is_err() || (!bytes.contains(&0) && file.read_to_end(&mut bytes).is_err()) {
            return Default::default();
        }
    }
    if bytes[..bytes.len().min(8000)].contains(&0) {
        return (String::new(), 0, true, false);
    }
    let cut = size > bytes.len() as u64;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
    if cut {
        lines.pop();
    }
    if lines.is_empty() {
        return (String::new(), 0, false, cut);
    }
    let mut patch = format!("--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n", lines.len());
    for line in &lines {
        patch.push('+');
        patch.push_str(line);
    }
    if !patch.ends_with('\n') {
        patch.push_str("\n\\ No newline at end of file\n");
    }
    (patch, lines.len(), false, cut)
}

/// Staged, unstaged and new files.
pub async fn collect_workspace_diff(root: &Path) -> WorkspaceDiff {
    match read_changes(root).await {
        Ok(diff) => diff,
        Err(error) => {
            let reason = format!("{error:#}");
            let not_a_repo = reason.contains("not a git repository");
            let left_out = left_out(root).await;
            WorkspaceDiff {
                root: root.display().to_string(),
                problem: Some(if not_a_repo { "This folder isn't a Git repository.".into() } else { reason }),
                not_a_repo,
                left_out,
                ..Default::default()
            }
        }
    }
}

/// The programs of this project that stay off until the user allows them.
pub(crate) async fn left_out(root: &Path) -> LeftOut {
    let question = nb_core::git::question(root).await;
    let mut all = question.as_ref().map(|question| question.programs.clone()).unwrap_or_default();
    let folder = root.to_path_buf();
    // These wait for Git.
    let of_agents = tokio::task::spawn_blocking(move || {
        let files = nb_core::agent_settings::left_out(&folder);
        let settings = (!files.is_empty()).then(|| nb_core::agent_settings::digest(&folder));
        (files, settings, nb_core::git::own_repository::asked(&folder))
    });
    let (files, settings, way) = of_agents.await.unwrap_or_default();
    all.extend(files);
    LeftOut { all, question, settings, way }
}

async fn read_changes(root: &Path) -> Result<WorkspaceDiff> {
    let top = repo_top(root).await?;
    let has_head = git_read(&top, &["rev-parse", "--verify", "--quiet", "HEAD"]).await.is_ok();
    // Before the first commit there is nothing to compare with but the empty index.
    let all = if has_head { "HEAD" } else { "--cached" };
    let diff = |extra: &[&'static str]| {
        let mut args = DIFF.to_vec();
        args.extend(extra);
        let top = &top;
        async move { git_read(top, &args).await }
    };
    let (branch, head, changed, stats, full, unstaged, staged, left_out) = tokio::join!(
        git_out(&top, &["branch", "--show-current"]),
        git_out(&top, &["rev-parse", "--short", "HEAD"]),
        changed_files(&top),
        diff(&[all, "--numstat", "-z"]),
        diff(&[all]),
        diff(&[]),
        diff(&["--cached"]),
        left_out(root),
    );
    let changed = changed?;
    let stats = stats_by_file(&stats?);
    let (mut full, mut unstaged, mut staged) =
        (patches_by_file(&full?, MAX_FILE_PATCH), patches_by_file(&unstaged?, MAX_FILE_PATCH), patches_by_file(&staged?, MAX_FILE_PATCH));

    let mut result = WorkspaceDiff {
        root: top.display().to_string(),
        branch: branch.trim().to_string(),
        head_sha: head.trim().to_string(),
        file_count: changed.len(),
        left_out,
        ..Default::default()
    };
    let mut room = MAX_ALL_PATCHES;
    for (at, file) in changed.into_iter().enumerate() {
        let (untracked, conflict) = (file.untracked(), file.conflict());
        let is_staged = !untracked && !conflict && file.index != ' ';
        let is_unstaged = untracked || conflict || file.worktree != ' ';
        result.staged_count += usize::from(is_staged);
        result.unstaged_count += usize::from(is_unstaged);

        let (mut additions, deletions, mut binary) = stats.get(&file.path).copied().unwrap_or_default();
        let mut hunks = Vec::new();
        if at >= MAX_FILES {
            result.total_additions += additions;
            result.total_deletions += deletions;
            continue;
        }
        let (mut patch, mut truncated);
        if untracked {
            (patch, additions, binary, truncated) = untracked_entry(&top, &file.path, MAX_FILE_PATCH);
        } else if conflict {
            (patch, truncated) = unstaged.remove(&file.path).unwrap_or_default();
        } else {
            (patch, truncated) = full.remove(&file.path).unwrap_or_default();
            for (side, is_staged) in [(&mut staged, true), (&mut unstaged, false)] {
                if let Some((text, cut)) = side.remove(&file.path) {
                    hunks.extend(parse_unified_hunks(&text, is_staged));
                    truncated |= cut;
                }
            }
            for (idx, hunk) in hunks.iter_mut().enumerate() {
                hunk.hunk_index = idx;
            }
            // The same text again for agents and the reviewer, who read it whole. The page shows the hunks.
            if patch.len() > 14_000 {
                // Before it's cut: half a key is harder to tell.
                patch = nb_core::redact_private_keys(&patch);
                patch.truncate(patch.floor_char_boundary(14_000));
                patch.push_str("\n[... truncated]");
            }
        }
        let size = patch.len() + hunks.iter().map(|hunk| hunk.patch_text.len()).sum::<usize>();
        if size > room {
            (patch, hunks, truncated) = (String::new(), Vec::new(), true);
        } else {
            room -= size;
        }

        result.total_additions += additions;
        result.total_deletions += deletions;
        let status = format!("{}{}", file.index, file.worktree).trim().to_string();
        result.files.push(DiffFileEntry {
            path: file.path,
            status,
            staged: is_staged,
            unstaged: is_unstaged,
            additions,
            deletions,
            patch,
            hunks,
            old_path: file.old_path,
            conflict,
            binary,
            truncated,
        });
    }
    Ok(result)
}

fn validate_rel_paths(paths: &[String]) -> Result<Vec<String>> {
    let mut clean = Vec::with_capacity(paths.len());
    for path in paths {
        let inside = Path::new(path).components().all(|part| matches!(part, std::path::Component::Normal(_)));
        if path.is_empty() || !inside {
            bail!("Invalid relative git path: `{path}`");
        }
        clean.push(path.clone());
    }
    Ok(clean)
}

/// Git hears the names through its input: Windows takes no more than 32,767 characters as arguments, which some hundred
/// files fill. Literal: `[slug].tsx` is a name here, not a pattern.
async fn git_with_files(top: &Path, args: &[&str], files: &[impl AsRef<str>]) -> Result<()> {
    let args = [&["--literal-pathspecs"], args, &["--pathspec-from-file=-", "--pathspec-file-nul"]].concat();
    let names: Vec<&str> = files.iter().map(AsRef::as_ref).collect();
    nb_core::git::stays_in_copy(top, names.iter().map(Path::new))?;
    crate::checkpoints::git(top, &args, None, Some(names.join("\0").as_bytes())).await?;
    Ok(())
}

pub async fn git_stage_files(root: &Path, paths: &[String]) -> Result<()> {
    let clean = validate_rel_paths(paths)?;
    let top = &repo_top(root).await?;
    if clean.is_empty() {
        git_run_checked(top, &["add", "-A"], 60).await?;
    } else {
        nb_core::git::can_stage(top, &clean).await?;
        git_with_files(top, &["add", "-A"], &clean).await?;
    }
    invalidate_diff_cache(root);
    Ok(())
}

/// Whether a merge, cherry-pick or revert waits for its commit.
pub(crate) async fn is_merging(top: &Path) -> bool {
    let args = ["rev-parse", "--git-path", "MERGE_HEAD", "--git-path", "CHERRY_PICK_HEAD", "--git-path", "REVERT_HEAD"];
    git_read(top, &args).await.is_ok_and(|files| files.lines().any(|file| top.join(file).exists()))
}

pub async fn git_unstage_files(root: &Path, paths: &[String]) -> Result<()> {
    let top = &repo_top(root).await?;
    let clean = with_old_names(&changed_files(top).await?, validate_rel_paths(paths)?);
    if clean.is_empty() && is_merging(top).await {
        bail!("A merge isn't finished yet, and unstaging everything would end it. Unstage single files instead.");
    }
    let has_head = !git_out(top, &["rev-parse", "--verify", "HEAD"]).await.trim().is_empty();
    if clean.is_empty() {
        if has_head {
            git_run_checked(top, &["reset", "-q", "HEAD"], 60).await?;
        } else {
            git_run_checked(top, &["rm", "-r", "--cached", "."], 60).await?;
        }
    } else {
        let args: &[&str] = if has_head { &["reset", "-q", "HEAD"] } else { &["rm", "-q", "--cached"] };
        git_with_files(top, args, &clean).await?;
    }
    invalidate_diff_cache(root);
    Ok(())
}

/// What putting a snapshot back would do to the files as they are now.
pub async fn changes_back_to(root: &Path, snapshot: &str) -> Result<Vec<(String, &'static str)>> {
    let now = crate::checkpoints::quick_snapshot(root).await?.context("This folder isn't a Git repository.")?.tree_sha;
    let raw = git_read(root, &["diff", "--name-status", "--no-renames", "--no-ext-diff", "-z", &now, snapshot, "--"]).await?;
    let mut parts = raw.split('\0');
    let mut files = Vec::new();
    while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
        let change = match status {
            "A" => "restored",
            "D" => "removed",
            _ => "changed",
        };
        files.push((path.to_string(), change));
    }
    Ok(files)
}

/// Adds the earlier name of every renamed file, which is a change of its own to git.
fn with_old_names(changed: &[ChangedFile], paths: Vec<String>) -> Vec<String> {
    let old = changed.iter().filter(|file| paths.contains(&file.path)).filter_map(|file| file.old_path.clone());
    let old: Vec<String> = old.filter(|path| !paths.contains(path)).collect();
    paths.into_iter().chain(old).collect()
}

/// Which of `paths` exist in a commit or tree.
async fn paths_in(top: &Path, tree: &str, paths: &[String]) -> Result<Vec<String>> {
    let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let all = git_read(top, &["ls-tree", "-r", "-z", "--name-only", tree]).await?;
    Ok(all.split('\0').filter(|path| wanted.contains(path)).map(String::from).collect())
}

/// Puts files back to the last commit and removes new ones. Returns a snapshot that
/// `git_undo_discard` can bring them back from.
pub async fn git_discard_files(root: &Path, paths: &[String]) -> Result<String> {
    let paths = validate_rel_paths(paths)?;
    if paths.is_empty() {
        bail!("Specify at least one file path to discard");
    }
    let top = &repo_top(root).await?;
    let changed = changed_files(top).await?;
    if let Some(path) = paths.iter().find(|path| !changed.iter().any(|file| file.path == **path)) {
        bail!("{path} has no changes to discard.");
    }
    let paths = with_old_names(&changed, paths);
    if let Some(path) = paths.iter().find(|path| path.ends_with('/')) {
        bail!("{path} is a separate Git repository. Remove it yourself if you no longer want it.");
    }
    let snapshot = crate::checkpoints::capture_workspace_snapshot(top)
        .await
        .context("Nothing was discarded, because a copy to undo it could not be kept")?
        .context("This folder isn't a Git repository.")?
        .tree_sha;

    let committed = match git_read(top, &["rev-parse", "--verify", "--quiet", "HEAD"]).await {
        Ok(_) => paths_in(top, "HEAD", &paths).await?,
        Err(_) => Vec::new(),
    };
    let new: Vec<&str> = paths.iter().filter(|path| !committed.contains(path)).map(String::as_str).collect();
    // A new link can be in the place of a folder with some of the committed files. It is gone before those are written.
    let is_free = |file: &&Path| !new.iter().any(|new| file.starts_with(new));
    let stay: Vec<&Path> = committed.iter().map(Path::new).filter(is_free).collect();
    nb_core::git::can_write(top, stay)?;
    if !new.is_empty() {
        // Only what has exactly these names. `git rm` would take what the index has in a folder of that name.
        nb_core::git::stays_in_copy(top, new.iter().map(Path::new))?;
        let names = new.join("\0");
        crate::checkpoints::git(top, &["update-index", "--force-remove", "-z", "--stdin"], None, Some(names.as_bytes())).await?;
        for path in new {
            remove_file(top, path)?;
        }
    }
    if !committed.is_empty() {
        nb_core::git::can_write(top, committed.iter().map(Path::new))?;
        nb_core::git::changing(&committed, git_with_files(top, &["restore", "--source=HEAD", "--staged", "--worktree"], &committed))
            .await?;
    }
    invalidate_diff_cache(root);
    Ok(snapshot)
}

/// Git has no files behind a link, so what is found there is another one.
fn remove_file(top: &Path, path: &str) -> Result<()> {
    if !nb_core::globs::without_links(top, Path::new(path)) {
        return Ok(());
    }
    match inside::remove_file(&top.join(path)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error).with_context(|| format!("Could not remove {path}")),
        _ => Ok(()),
    }
}

/// Brings discarded files back as they were, unless they changed again since.
pub async fn git_undo_discard(root: &Path, snapshot: &str, paths: &[String]) -> Result<()> {
    if snapshot.len() < 40 || !snapshot.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("Invalid snapshot: `{snapshot}`");
    }
    let paths = validate_rel_paths(paths)?;
    let top = &repo_top(root).await?;
    if let Some(file) = changed_files(top).await?.into_iter().find(|file| paths.contains(&file.path)) {
        bail!("{} changed again since, so it was left alone.", file.path);
    }
    let kept = paths_in(top, snapshot, &paths).await?;
    if !kept.is_empty() {
        nb_core::git::can_write(top, kept.iter().map(Path::new))?;
        let source = format!("--source={snapshot}");
        git_with_files(top, &["restore", &source, "--worktree"], &kept).await?;
    }
    for path in paths.iter().filter(|path| !kept.contains(path)) {
        remove_file(top, path)?;
    }
    invalidate_diff_cache(root);
    Ok(())
}

pub async fn git_commit_staged(root: &Path, message: &str) -> Result<String> {
    let msg = message.trim();
    if msg.is_empty() {
        bail!("Commit message cannot be empty");
    }
    // Checks that run before a commit can take minutes.
    if let Err(error) = nb_core::git::signed(root, git_run_checked(root, &["commit", "-m", msg], 600)).await {
        let reason = format!("{error:#}");
        if reason.contains("tell me who you are") || reason.contains("empty ident name") {
            bail!(
                "Git doesn't know who you are yet. Run these two commands in the terminal, then commit again:\n\
                 git config --global user.name \"Your name\"\ngit config --global user.email \"you@example.com\""
            );
        }
        return Err(error);
    }
    invalidate_diff_cache(root);
    let sha = git_out(root, &["rev-parse", "--short", "HEAD"]).await;
    Ok(sha.trim().to_string())
}

pub async fn git_list_branches(root: &Path) -> Result<GitBranchesPayload> {
    let current = git_out(root, &["branch", "--show-current"]).await.trim().to_string();
    let raw = git_out(root, &["branch", "--format=%(refname:short)"]).await;
    let branches: Vec<String> = raw.lines().map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
    let remote_default = git_out(root, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]).await;
    let default_branch = remote_default
        .trim()
        .strip_prefix("origin/")
        .map(String::from)
        .or_else(|| ["main", "master"].map(String::from).into_iter().find(|name| branches.contains(name)));
    Ok(GitBranchesPayload { current, branches, default_branch })
}

pub async fn git_checkout_branch(root: &Path, branch: &str, create: bool) -> Result<String> {
    let clean = branch.trim();
    if clean.is_empty() || clean.starts_with('-') || clean.contains("..") || clean.chars().any(|c| c.is_whitespace()) {
        bail!("Invalid branch name: `{clean}`");
    }
    if create {
        git_run_checked(root, &["checkout", "-b", clean, "--"], 60).await?;
    } else {
        // Without the dashes a missing branch can mean a folder, whose changes git then throws away.
        git_run_checked(root, &["checkout", clean, "--"], 60).await?;
    }
    invalidate_diff_cache(root);
    Ok(clean.to_string())
}

pub struct PullRequestChanges {
    pub branch: String,
    pub base: String,
    pub patch: String,
    /// Subjects of the commits that would be in the pull request, newest first.
    pub commits: Vec<String>,
}

async fn default_base(root: &Path) -> Result<String> {
    git_list_branches(root).await?.default_branch.context("Enter the branch to merge into.")
}

/// What a pull request into `base` would contain: the commits, not the uncommitted edits.
pub async fn pull_request_changes(root: &Path, base: Option<&str>) -> Result<PullRequestChanges> {
    let base = match base.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => name.to_string(),
        None => default_base(root).await?,
    };
    let branch = git_read(root, &["branch", "--show-current"]).await?.trim().to_string();
    let remote = format!("refs/remotes/origin/{base}");
    let local = format!("refs/heads/{base}");
    let known = |name: String| async move { git_read(root, &["rev-parse", "--verify", "--quiet", &name]).await.is_ok() };
    let from = if known(remote.clone()).await {
        remote
    } else if known(local.clone()).await {
        local
    } else {
        bail!("There is no branch called {base}.");
    };
    let commits: Vec<String> =
        git_read(root, &["log", "--format=%s", "-50", &format!("{from}..HEAD")]).await?.lines().map(String::from).collect();
    if commits.is_empty() {
        bail!("{branch} has no commits that aren't in {base} yet. Commit your changes first.");
    }
    let range = format!("{from}...HEAD");
    let mut args = DIFF.to_vec();
    args.push(&range);
    Ok(PullRequestChanges { branch, base, patch: git_read(root, &args).await?, commits })
}

/// The GitHub page that opens a pull request for a pushed branch.
fn compare_url(remote: &str, base: &str, branch: &str) -> Option<String> {
    let remote = remote.trim().trim_end_matches('/').trim_end_matches(".git");
    let repo = ["git@github.com:", "ssh://git@github.com/", "https://github.com/"].iter().find_map(|prefix| remote.strip_prefix(prefix))?;
    Some(format!("https://github.com/{repo}/compare/{base}...{branch}?expand=1"))
}

/// A branch that was pushed for a pull request.
#[derive(Debug)]
pub struct PushedBranch {
    pub title: String,
    pub body: String,
    pub base: String,
    pub branch: String,
    pub draft: bool,
}

/// Pushes the checked-out branch, after checking that a pull request can be made of it.
pub async fn push_for_pull_request(root: &Path, title: &str, body: &str, base: Option<&str>, draft: bool) -> Result<PushedBranch> {
    let title = title.trim();
    if title.is_empty() {
        bail!("PR title cannot be empty");
    }
    let branch = git_run_checked(root, &["rev-parse", "--abbrev-ref", "HEAD"], 10).await.context("Failed to detect current git branch")?;
    let branch = branch.trim().to_string();
    if branch.is_empty() || branch == "HEAD" {
        bail!("Cannot create a pull request from a detached HEAD; checkout a branch first");
    }
    let base = match base.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => name.to_string(),
        None => default_base(root).await?,
    };
    if base.starts_with('-') || base.contains("..") || base.chars().any(|c| c.is_whitespace()) {
        bail!("Invalid base branch name: `{base}`");
    }
    if branch == base {
        bail!("Current branch `{branch}` matches base branch `{base}`; checkout a feature branch first");
    }
    if git_out(root, &["remote", "get-url", "origin"]).await.trim().is_empty() {
        bail!("This repository has no remote called origin, so there is nowhere to open a pull request.");
    }
    if nb_core::git::runs_inside(root).await? {
        let pushed = nb_core::git::own_repository::push(root, "origin", &branch).await;
        // It can have a question for the person, which is shown with the changes.
        invalidate_diff_cache(root);
        pushed?;
        crate::thread_worktrees::follow(root, &branch, "origin", &branch).await?;
    } else {
        git_run_checked(root, &["push", "-u", "origin", &branch], 300).await?;
    }
    Ok(PushedBranch { title: title.into(), body: body.trim().into(), base, branch, draft })
}

/// The page to go on from when the branch was pushed and the rest didn't work.
pub async fn pull_request_page(root: &Path, base: &str, branch: &str) -> Option<String> {
    compare_url(&git_out(root, &["remote", "get-url", "origin"]).await, base, branch)
}

pub async fn git_fetch(root: &Path, from: &str, what: &str) -> Result<()> {
    if nb_core::git::runs_inside(root).await? {
        let fetched = nb_core::git::own_repository::fetch(root, from, what).await;
        invalidate_diff_cache(root);
        return fetched;
    }
    git_run_checked(root, &["fetch", "--no-tags", "--", from, what], 300).await.map(|_| ())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::hunk_actions::{HunkError, restore_hunk, revert_hunk, stage_hunk};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    pub(crate) struct TempGitRepo {
        pub path: PathBuf,
    }

    impl TempGitRepo {
        pub fn new(label: &str) -> Self {
            let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let dir = std::env::temp_dir().join(format!("nb-git-diff-test-{label}-{pid}-{seq}"));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp git repo dir");
            Self { path: dir }
        }

        pub fn run_git(&self, args: &[&str]) -> String {
            let out = std::process::Command::new("git").args(args).current_dir(&self.path).output().expect("run git in temp repo");
            assert!(
                out.status.success(),
                "git {:?} failed: stdout={} stderr={}",
                args,
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).into_owned()
        }
    }

    impl Drop for TempGitRepo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// Lets time pass for a folder that was counted.
    pub(crate) fn later(root: &Path, by: Duration) {
        let mut folders = COUNTED.lock().unwrap();
        let folder = folders.get_mut(&*root.to_string_lossy()).expect("it was counted");
        folder.at = Some(folder.at.unwrap() - by);
    }

    pub(crate) fn is_counting(root: &Path) -> bool {
        COUNTED.lock().unwrap().get(&*root.to_string_lossy()).is_some_and(|folder| folder.counting.is_some())
    }

    pub(crate) fn age(root: &Path) -> Option<Duration> {
        COUNTED.lock().unwrap().get(&*root.to_string_lossy()).and_then(|folder| folder.at).map(|at| at.elapsed())
    }

    /// What a look after `by` starts: the numbers once they are counted again, or `None` when nothing is counted.
    async fn look(root: &Path, by: Duration, used: Use) -> Option<(usize, usize, usize)> {
        if age(root).is_some() {
            later(root, by);
        }
        cached_diff_stats(root, used, None).await;
        if !is_counting(root) {
            return None;
        }
        while is_counting(root) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let stats = cached_diff_stats(root, Use::Nobody, None).await;
        Some((stats.additions, stats.deletions, stats.files))
    }

    /// A repository with one commit whose files look old, because Git reads new ones twice.
    pub(crate) fn settled_repo(label: &str) -> TempGitRepo {
        let repo = TempGitRepo::new(label);
        repo.run_git(&["init", "-q", "-b", "main"]);
        repo.run_git(&["config", "user.email", "t@example.com"]);
        repo.run_git(&["config", "user.name", "T"]);
        write_old(&repo.path, "one\n");
        repo.run_git(&["add", "."]);
        repo.run_git(&["commit", "-qm", "start"]);
        repo
    }

    fn write_old(root: &Path, text: &str) {
        std::fs::write(root.join("note.txt"), text).unwrap();
        let file = std::fs::File::options().write(true).open(root.join("note.txt")).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
    }

    const NOW: Duration = Duration::ZERO;

    #[tokio::test]
    async fn a_folder_is_counted_again_only_when_something_can_have_changed_there() {
        let repo = settled_repo("due");
        let copy = TempGitRepo::new("due-copy");
        repo.run_git(&["worktree", "add", "-q", "-b", "copy", copy.path.to_str().unwrap()]);
        for root in [&repo.path, &copy.path] {
            write_old(root, "one\ntwo\n");
            assert_eq!(look(root, NOW, Use::Nobody).await, Some((1, 0, 1)), "nothing was known yet");
            // Git may have written down what it learned by looking.
            look(root, SOON, Use::Nobody).await;
            for _ in 0..3 {
                assert_eq!(look(root, SOON, Use::Nobody).await, None, "nobody is at work there");
            }

            write_old(root, "one\ntwo\nthree\n");
            assert_eq!(look(root, SOON, Use::Open).await, Some((2, 0, 1)), "someone looks at it");
            assert_eq!(look(root, NOW, Use::Open).await, None, "but not at every look");
            write_old(root, "one\n2\n3\n4\n");
            assert_eq!(look(root, SOON, Use::Nobody).await, Some((3, 0, 1)), "what was done last before they left");
            assert_eq!(look(root, SOON, Use::Nobody).await, Some((3, 0, 1)), "the numbers had just changed");
            assert_eq!(look(root, SOON, Use::Nobody).await, None);

            write_old(root, "2\n");
            assert_eq!(look(root, SOON, Use::Nobody).await, None, "an edit from outside, where nobody looks");
            assert_eq!(look(root, SELDOM, Use::Nobody).await, Some((1, 1, 1)), "shows within the time that is promised");
            assert_eq!(look(root, SOON, Use::Nobody).await, Some((1, 1, 1)));

            let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(root).status().unwrap().success());
            git(&["commit", "-qam", "from a terminal"]);
            assert_eq!(look(root, SOON, Use::Nobody).await, Some((0, 0, 0)), "a commit shows with the next look");
            look(root, SOON, Use::Nobody).await;
            assert_eq!(look(root, SOON, Use::Nobody).await, None);
            git(&["reset", "-q", "--soft", "HEAD^"]);
            assert_eq!(look(root, SOON, Use::Nobody).await, Some((1, 1, 1)), "and so does taking it back");
        }
    }

    #[tokio::test]
    async fn where_nobody_has_the_thread_open_an_agent_is_counted_every_minute() {
        let repo = settled_repo("unseen");
        let root = &repo.path;
        assert_eq!(look(root, NOW, Use::Working).await, Some((0, 0, 0)));
        write_old(root, "one\ntwo\n");
        for _ in 0..3 {
            assert_eq!(look(root, SOON, Use::Working).await, None, "nobody waits for this number");
        }
        assert_eq!(look(root, SOON, Use::Working).await, Some((1, 0, 1)), "a minute after the last count");
        write_old(root, "one\ntwo\nthree\n");
        assert_eq!(look(root, SOON, Use::Open).await, Some((2, 0, 1)), "somebody has opened it");
        repo.run_git(&["commit", "-qam", "from a terminal"]);
        assert_eq!(look(root, SOON, Use::Working).await, Some((0, 0, 0)), "a commit doesn't wait");
        later(root, SOON);
        cached_diff_stats(root, Use::Working, Some(Instant::now())).await;
        assert!(is_counting(root), "and neither does a window that comes back");
        while is_counting(root) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Runs once more by itself, because Git is told through the environment to write down each of its starts.
    #[tokio::test]
    async fn a_count_starts_git_as_seldom_as_it_can() {
        const NAME: &str = "git_diff::tests::a_count_starts_git_as_seldom_as_it_can";
        let Ok(log) = std::env::var("GIT_TRACE2_EVENT") else {
            let log = std::env::temp_dir().join(nb_core::new_id("nb-git-starts"));
            let mut alone = tokio::process::Command::new(std::env::current_exe().unwrap());
            let done = alone.args([NAME, "--exact"]).env("GIT_TRACE2_EVENT", &log).output().await.unwrap();
            let _ = std::fs::remove_file(&log);
            let said = String::from_utf8_lossy(&done.stdout);
            assert!(done.status.success() && said.contains("1 passed"), "{said}");
            return;
        };
        let repo = settled_repo("starts");
        let root = &repo.path;
        // The first one also asks which Git this is.
        compute_diff_stats(root, false).await.unwrap();
        let count = async |tracked| {
            std::fs::write(&log, "").unwrap();
            let (stats, tracked) = compute_diff_stats(root, tracked).await.unwrap();
            let starts = std::fs::read_to_string(&log).unwrap().matches(r#""event":"start""#).count();
            (starts, (stats.additions, stats.deletions, stats.files), tracked)
        };
        // The repository, its settings and the status.
        assert_eq!(count(false).await, (3, (0, 0, 0), false));
        write_old(root, "one\ntwo\n");
        assert_eq!(count(false).await, (6, (1, 0, 1), true), "the settings are read again before the comparison");
        assert_eq!(count(true).await, (4, (1, 0, 1), true), "and once where a comparison was to be expected");
        write_old(root, "one\n");
        assert_eq!(count(true).await, (4, (0, 0, 0), false));
    }

    #[tokio::test]
    async fn a_window_that_comes_back_hears_of_an_edit_right_after_the_last_count() {
        let repo = settled_repo("back");
        let root = &repo.path;
        write_old(root, "one\ntwo\n");
        assert_eq!(look(root, NOW, Use::Open).await, Some((1, 0, 1)));
        write_old(root, "one\ntwo\nthree\n");
        let back = Some(Instant::now());
        cached_diff_stats(root, Use::Open, back).await;
        assert!(!is_counting(root), "it was counted a moment ago");
        later(root, AT_ONCE);
        cached_diff_stats(root, Use::Nobody, back).await;
        assert!(!is_counting(root), "a folder that nobody sees can wait");
        cached_diff_stats(root, Use::Open, None).await;
        assert!(!is_counting(root), "and so can one that was on screen all the time");
        cached_diff_stats(root, Use::Open, back).await;
        assert!(is_counting(root), "whoever comes back sees what was done meanwhile");
        while is_counting(root) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        later(root, AT_ONCE);
        assert_eq!(cached_diff_stats(root, Use::Open, back).await.additions, 2);
        assert!(!is_counting(root), "once for each time");
    }

    #[tokio::test]
    async fn a_count_from_before_a_change_is_not_kept() {
        let repo = settled_repo("overtaken");
        let key = repo.path.to_string_lossy().into_owned();
        cached_diff_stats(&repo.path, Use::Nobody, None).await;
        let began = COUNTED.lock().unwrap()[&key].counting.unwrap();
        // A turn ends while the count is under way.
        invalidate_diff_cache(&repo.path);
        count(repo.path.clone(), key.clone(), began).await;
        assert!(age(&repo.path).is_none(), "the numbers are from before");
        write_old(&repo.path, "one\ntwo\n");
        assert_eq!(look(&repo.path, NOW, Use::Nobody).await, Some((1, 0, 1)));
        count(repo.path.clone(), key, began).await;
        assert!(!is_counting(&repo.path) && age(&repo.path).is_some());
    }

    #[tokio::test]
    async fn numbers_stay_when_git_can_not_answer() {
        let repo = settled_repo("broken");
        write_old(&repo.path, "one\ntwo\n");
        assert_eq!(look(&repo.path, NOW, Use::Nobody).await, Some((1, 0, 1)));
        std::fs::rename(repo.path.join(".git/HEAD"), repo.path.join(".git/HEAD.away")).unwrap();
        assert_eq!(look(&repo.path, SELDOM, Use::Nobody).await, Some((1, 0, 1)));
        assert_eq!(look(&repo.path, NOW, Use::Nobody).await, None, "it isn't asked at every look");
        std::fs::rename(repo.path.join(".git/HEAD.away"), repo.path.join(".git/HEAD")).unwrap();
        write_old(&repo.path, "one\ntwo\nthree\n");
        assert_eq!(look(&repo.path, SOON, Use::Nobody).await, Some((2, 0, 1)));
    }

    #[test]
    fn parse_unified_hunks_handles_omitted_counts_and_no_newline() {
        let patch = "\
diff --git a/note.txt b/note.txt
index 1111111..2222222 100644
--- a/note.txt
+++ b/note.txt
@@ -1 +1,2 @@
 alpha
+beta
\\ No newline at end of file
";
        let hunks = parse_unified_hunks(patch, false);
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].hunk_index, 0);
        assert_eq!(hunks[0].old_start, 1);
        assert_eq!(hunks[0].old_lines, 1);
        assert_eq!(hunks[0].new_start, 1);
        assert_eq!(hunks[0].new_lines, 2);
        assert!(!hunks[0].staged);
        assert!(hunks[0].patch_text.contains("\\ No newline at end of file\n"));
        assert!(hunks[0].patch_text.starts_with("diff --git a/note.txt b/note.txt\n"));
    }

    #[tokio::test]
    async fn a_merge_that_keeps_our_version_can_be_finished() {
        let repo = TempGitRepo::new("our-version");
        repo.run_git(&["init", "-b", "main"]);
        for (name, value) in [("user.name", "NB Test"), ("user.email", "nb-test@example.com"), ("commit.gpgsign", "false")] {
            repo.run_git(&["config", name, value]);
        }
        let app = |folder: &Path, text: &str| std::fs::write(folder.join("app.txt"), text).unwrap();
        app(&repo.path, "one\n");
        repo.run_git(&["add", "app.txt"]);
        repo.run_git(&["commit", "-m", "one"]);
        repo.run_git(&["checkout", "-q", "-b", "theirs"]);
        app(&repo.path, "theirs\n");
        repo.run_git(&["commit", "-am", "theirs"]);
        repo.run_git(&["checkout", "-q", "main"]);
        app(&repo.path, "ours\n");
        repo.run_git(&["commit", "-am", "ours"]);
        repo.run_git(&["worktree", "add", "-q", "-b", "copy", "copy"]);
        for folder in [repo.path.clone(), repo.path.join("copy")] {
            let merge = std::process::Command::new("git").args(["merge", "theirs"]).current_dir(&folder).output().unwrap();
            assert!(!merge.status.success(), "both changed the same line");
            app(&folder, "ours\n");
            git_stage_files(&folder, &["app.txt".into()]).await.unwrap();
            git_commit_staged(&folder, "Keep ours").await.unwrap();
            assert!(!is_merging(&folder).await);
            assert!(git_read(&folder, &["rev-parse", "--verify", "HEAD^2"]).await.is_ok());
            let nothing = git_commit_staged(&folder, "Once more").await.unwrap_err();
            assert!(format!("{nothing:#}").contains("There is nothing to commit."), "{nothing:#}");
        }
    }

    #[tokio::test]
    async fn multi_hunk_parse_stage_unstage_and_discard() {
        let repo = TempGitRepo::new("multi-hunk");
        repo.run_git(&["init", "-b", "main"]);
        repo.run_git(&["config", "user.name", "NB Test"]);
        repo.run_git(&["config", "user.email", "nb-test@example.com"]);
        repo.run_git(&["config", "commit.gpgsign", "false"]);
        repo.run_git(&["config", "core.autocrlf", "false"]);

        let file_path = repo.path.join("sample.txt");
        let original_lines: Vec<String> = (1..=25).map(|i| format!("line {i}")).collect();
        std::fs::write(&file_path, format!("{}\n", original_lines.join("\n"))).expect("write initial sample.txt");
        repo.run_git(&["add", "sample.txt"]);
        repo.run_git(&["commit", "-m", "initial"]);

        // Create two well-separated hunks (near line 2 and near line 24)
        let mut modified = original_lines.clone();
        modified[1] = "line 2 edited top".to_string();
        modified.insert(2, "line 2b inserted top".to_string());
        let last_idx = modified.len() - 2; // original line 24
        modified[last_idx] = "line 24 edited bottom".to_string();
        std::fs::write(&file_path, format!("{}\n", modified.join("\n"))).expect("write modified sample.txt");

        let raw_diff = repo.run_git(&["diff"]);
        let hunks = parse_unified_hunks(&raw_diff, false);
        assert_eq!(hunks.len(), 2, "expected 2 hunks, got: {hunks:#?}");
        assert_eq!(hunks[0].hunk_index, 0);
        assert_eq!(hunks[0].old_start, 1);
        assert_eq!(hunks[0].old_lines, 5);
        assert_eq!(hunks[0].new_start, 1);
        assert_eq!(hunks[0].new_lines, 6);
        assert!(!hunks[0].staged);
        assert_eq!(hunks[1].hunk_index, 1);
        assert_eq!(hunks[1].old_start, 21);
        assert_eq!(hunks[1].old_lines, 5);
        assert_eq!(hunks[1].new_start, 22);
        assert_eq!(hunks[1].new_lines, 5);
        assert!(!hunks[1].staged);

        // collect_workspace_diff should surface both unstaged hunks cleanly
        let ws_diff = collect_workspace_diff(&repo.path).await;
        assert_eq!(ws_diff.files.len(), 1);
        assert_eq!(ws_diff.files[0].hunks.len(), 2);
        assert!(ws_diff.files[0].hunks.iter().all(|h| !h.staged));

        // 1. Stage ONLY hunk 0 (leaving hunk 1 unstaged)
        stage_hunk(&repo.path, &hunks[0].patch_text, "sample.txt", false).await.expect("stage hunk 0");
        let cached = repo.run_git(&["diff", "--cached"]);
        let unstaged = repo.run_git(&["diff"]);
        assert!(cached.contains("line 2 edited top"));
        assert!(cached.contains("line 2b inserted top"));
        assert!(!cached.contains("line 24 edited bottom"));
        assert!(unstaged.contains("line 24 edited bottom"));
        assert!(!unstaged.contains("line 2b inserted top"));

        let partial_diff = collect_workspace_diff(&repo.path).await;
        assert_eq!(partial_diff.files.len(), 1);
        assert_eq!(partial_diff.files[0].hunks.len(), 2);
        assert!(partial_diff.files[0].hunks.iter().any(|h| h.staged));
        assert!(partial_diff.files[0].hunks.iter().any(|h| !h.staged));

        // 2. Unstage hunk 0 cleanly
        stage_hunk(&repo.path, &hunks[0].patch_text, "sample.txt", true).await.expect("unstage hunk 0");
        let cached_after = repo.run_git(&["diff", "--cached"]);
        let unstaged_after = repo.run_git(&["diff"]);
        assert!(cached_after.trim().is_empty(), "expected empty index after unstage");
        assert!(unstaged_after.contains("line 2b inserted top"));
        assert!(unstaged_after.contains("line 24 edited bottom"));

        // 3. Discard ONLY hunk 1 while preserving hunk 0 in the working tree
        revert_hunk(&repo.path, &hunks[1].patch_text, "sample.txt", false).await.expect("discard hunk 1");
        let final_content = std::fs::read_to_string(&file_path).expect("read final sample.txt");
        assert!(final_content.contains("line 2 edited top"));
        assert!(final_content.contains("line 2b inserted top"));
        assert!(final_content.contains("line 24\n"));
        assert!(!final_content.contains("line 24 edited bottom"));

        let after_discard = collect_workspace_diff(&repo.path).await;
        assert_eq!(after_discard.files.len(), 1);
        assert_eq!(after_discard.files[0].hunks.len(), 1);
        assert!(after_discard.files[0].hunks[0].patch_text.contains("line 2b inserted top"));
    }

    #[tokio::test]
    async fn a_pull_request_needs_a_title_and_a_branch_of_its_own() {
        let repo = TempGitRepo::new("pr-validation");
        repo.run_git(&["init", "-b", "main"]);
        repo.run_git(&["config", "user.name", "NB Test"]);
        repo.run_git(&["config", "user.email", "nb-test@example.com"]);
        repo.run_git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.path.join("README.md"), "hello\n").expect("write readme");
        repo.run_git(&["add", "README.md"]);
        repo.run_git(&["commit", "-m", "init"]);

        // Empty title rejected
        let empty_err = push_for_pull_request(&repo.path, "   ", "", Some("main"), false).await;
        assert!(empty_err.is_err());

        // Same branch as base rejected
        let same_err = push_for_pull_request(&repo.path, "Test PR", "", Some("main"), false).await;
        assert!(same_err.is_err());

        // Detached HEAD rejected
        repo.run_git(&["checkout", "--detach", "HEAD"]);
        let detached_err = push_for_pull_request(&repo.path, "Detached PR", "", Some("main"), false).await;
        assert!(detached_err.is_err());
    }

    /// A repository with one commit, holding `files`.
    pub(crate) fn repo_with(label: &str, files: &[(&str, &str)]) -> TempGitRepo {
        let repo = TempGitRepo::new(label);
        repo.run_git(&["init", "-qb", "main"]);
        repo.run_git(&["config", "user.name", "NB Test"]);
        repo.run_git(&["config", "user.email", "nb-test@example.com"]);
        repo.run_git(&["config", "commit.gpgsign", "false"]);
        repo.run_git(&["config", "core.autocrlf", "false"]);
        for (path, text) in files {
            repo.write(path, text);
        }
        repo.run_git(&["add", "-A"]);
        repo.run_git(&["commit", "-qm", "init"]);
        repo
    }

    /// A repository in which Git has a warning for each of its thousand changed files, more than fits into a pipe.
    pub(crate) fn repo_with_warnings(label: &str) -> TempGitRepo {
        let paths: Vec<_> = (0..1000).map(|at| format!("{}/{at}.txt", "a-long-name-".repeat(7))).collect();
        let repo = repo_with(label, &paths.iter().map(|path| (path.as_str(), "one\n")).collect::<Vec<_>>());
        repo.run_git(&["config", "core.autocrlf", "true"]);
        for path in &paths {
            repo.write(path, "one\nneedle\n");
        }
        let said = std::process::Command::new("git").args(["diff", "HEAD"]).current_dir(&repo.path).output().unwrap().stderr;
        assert!(said.len() > 100_000, "{}", said.len());
        repo
    }

    impl TempGitRepo {
        pub fn write(&self, path: &str, text: &str) {
            let full = self.path.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }

        pub fn read(&self, path: &str) -> Option<String> {
            std::fs::read_to_string(self.path.join(path)).ok()
        }
    }

    fn file<'a>(diff: &'a WorkspaceDiff, path: &str) -> &'a DiffFileEntry {
        let all: Vec<_> = diff.files.iter().map(|file| &file.path).collect();
        diff.files.iter().find(|file| file.path == path).unwrap_or_else(|| panic!("{path} is not in {all:?}"))
    }

    pub(crate) fn names(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| path.to_string()).collect()
    }

    #[tokio::test]
    async fn unusual_names_are_listed_and_staged() {
        #[cfg(unix)]
        let odd = ["app/[...slug].tsx", "café notes.txt", "tab\there.txt", "say \"hi\".txt", "-dash.txt"];
        // Windows allows no tabs and quotes in a name.
        #[cfg(windows)]
        let odd = ["app/[...slug].tsx", "café notes.txt", "-dash.txt"];
        let repo = repo_with("names", &odd[1..odd.len() - 1].iter().map(|name| (*name, "a\n")).collect::<Vec<_>>());
        for name in odd {
            repo.write(name, "changed\n");
        }
        repo.write("app/other.tsx", "stays unstaged\n");
        let diff = collect_workspace_diff(&repo.path).await;
        for name in odd {
            assert_eq!(file(&diff, name).additions, 1, "{name}");
        }
        assert_eq!(file(&diff, "café notes.txt").hunks.len(), 1);
        #[cfg(unix)]
        assert_eq!(file(&diff, "tab\there.txt").hunks.len(), 1);

        git_stage_files(&repo.path, &names(&odd)).await.unwrap();
        let diff = collect_workspace_diff(&repo.path).await;
        assert_eq!((diff.staged_count, diff.unstaged_count), (odd.len(), 1));
        assert!(git_stage_files(&repo.path, &names(&["../outside"])).await.is_err());
    }

    #[tokio::test]
    async fn folders_renames_and_binaries_are_described() {
        let repo = repo_with("kinds", &[("old.txt", "one\ntwo\nthree\nfour\n"), ("logo.png", "PNG\0one")]);
        repo.run_git(&["mv", "old.txt", "new name.txt"]);
        repo.write("new name.txt", "one\ntwo\nthree\nfour\nfive\n");
        repo.write("logo.png", "PNG\0two");
        repo.write("dir/a.txt", "1\n2");
        repo.write("dir/b.bin", "\0");
        let diff = collect_workspace_diff(&repo.path).await;
        let renamed = file(&diff, "new name.txt");
        assert_eq!((renamed.old_path.as_deref(), renamed.additions, renamed.deletions), (Some("old.txt"), 1, 0));
        assert!(file(&diff, "logo.png").binary);
        assert!(file(&diff, "dir/b.bin").binary);
        let new = file(&diff, "dir/a.txt");
        assert_eq!(new.additions, 2);
        assert!(new.patch.contains("@@ -0,0 +1,2 @@\n+1\n+2\n\\ No newline"));
    }

    #[tokio::test]
    async fn the_users_git_settings_do_not_change_what_is_read() {
        let repo = repo_with("settings", &[("a.txt", "one\n")]);
        for (name, value) in
            [("diff.noprefix", "true"), ("color.ui", "always"), ("diff.external", "false"), ("status.showUntrackedFiles", "no")]
        {
            repo.run_git(&["config", name, value]);
        }
        repo.write("a.txt", "two\n");
        repo.write("b.txt", "new\n");
        let diff = collect_workspace_diff(&repo.path).await;
        assert_eq!(diff.files.len(), 2);
        stage_hunk(&repo.path, &file(&diff, "a.txt").hunks[0].patch_text, "a.txt", false).await.unwrap();
        assert!(file(&collect_workspace_diff(&repo.path).await, "a.txt").staged);
    }

    #[tokio::test]
    async fn a_change_in_a_windows_file_can_be_staged_and_discarded() {
        let repo = repo_with("crlf", &[("a.txt", "one\r\ntwo\r\nthree\r\n")]);
        repo.write("a.txt", "one\r\nTWO\r\nthree\r\n");
        let patch = collect_workspace_diff(&repo.path).await.files[0].hunks[0].patch_text.clone();
        stage_hunk(&repo.path, &patch, "a.txt", false).await.unwrap();
        stage_hunk(&repo.path, &patch, "a.txt", true).await.unwrap();
        revert_hunk(&repo.path, &patch, "a.txt", false).await.unwrap();
        assert_eq!(repo.read("a.txt").unwrap(), "one\r\ntwo\r\nthree\r\n");
        let part = nb_core::undone_parts::UndonePart { path: "a.txt".into(), patch: patch.clone(), ..Default::default() };
        restore_hunk(&repo.path, &part).await.unwrap();
        assert_eq!(repo.read("a.txt").unwrap(), "one\r\nTWO\r\nthree\r\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_part_leaves_the_mode_and_the_name_of_the_file_alone() {
        let text: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        let repo = repo_with("part-header", &[("run me.sh", &text), ("old name.txt", &text)]);
        let edited = text.replace("line 2\n", "second\n").replace("line 28\n", "late\n");
        repo.write("run me.sh", &edited);
        std::fs::set_permissions(repo.path.join("run me.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        repo.run_git(&["mv", "old name.txt", "ünd \"new\".txt"]);
        repo.write("ünd \"new\".txt", &edited);
        repo.run_git(&["add", "ünd \"new\".txt"]);

        let diff = collect_workspace_diff(&repo.path).await;
        let part = &file(&diff, "run me.sh").hunks[1].patch_text;
        revert_hunk(&repo.path, part, "run me.sh", false).await.unwrap();
        assert_eq!(repo.read("run me.sh").unwrap(), text.replace("line 2\n", "second\n"));
        assert!(repo.run_git(&["diff", "--", "run me.sh"]).contains("new mode 100755"));
        stage_hunk(&repo.path, &file(&diff, "run me.sh").hunks[0].patch_text, "run me.sh", false).await.unwrap();
        assert!(!repo.run_git(&["diff", "--cached", "--", "run me.sh"]).contains("new mode"));

        stage_hunk(&repo.path, &file(&diff, "ünd \"new\".txt").hunks[0].patch_text, "ünd \"new\".txt", true).await.unwrap();
        let staged = repo.run_git(&["-c", "core.quotePath=false", "diff", "--cached", "-M", "HEAD"]);
        let (_, staged) = staged.split_once("rename from old name.txt").unwrap();
        assert!(staged.contains("+late") && !staged.contains("+second"), "{staged}");
        assert_eq!(repo.read("ünd \"new\".txt").unwrap(), edited);
    }

    #[tokio::test]
    async fn a_part_that_is_not_utf8_is_refused() {
        let repo = repo_with("latin1", &[("b.txt", "one\n")]);
        std::fs::write(repo.path.join("a.txt"), b"caf\xe9\n").unwrap();
        repo.run_git(&["add", "a.txt"]);
        repo.run_git(&["commit", "-qm", "Latin-1"]);
        repo.write("a.txt", "cafe\n");
        let diff = collect_workspace_diff(&repo.path).await;
        let part = &file(&diff, "a.txt").hunks[0].patch_text;
        let refused = revert_hunk(&repo.path, part, "a.txt", false).await.unwrap_err();
        assert!(matches!(&refused, HunkError::BadRequest(why) if why.contains("whole file")), "{refused:?}");
        assert!(stage_hunk(&repo.path, part, "a.txt", false).await.is_err());
        assert_eq!(repo.read("a.txt").unwrap(), "cafe\n");
        git_discard_files(&repo.path, &names(&["a.txt"])).await.unwrap();
        assert_eq!(std::fs::read(repo.path.join("a.txt")).unwrap(), b"caf\xe9\n");
    }

    #[tokio::test]
    async fn unstaging_everything_does_not_end_a_merge() {
        let repo = repo_with("merging", &[("a.txt", "one\n"), ("b.txt", "one\n")]);
        repo.run_git(&["checkout", "-qb", "feature"]);
        repo.write("a.txt", "theirs\n");
        repo.run_git(&["commit", "-qam", "Theirs"]);
        repo.run_git(&["checkout", "-q", "main"]);
        repo.write("b.txt", "ours\n");
        repo.run_git(&["commit", "-qam", "Ours"]);
        repo.run_git(&["merge", "-q", "--no-commit", "--no-ff", "feature"]);
        assert!(crate::changes::uncommitted(&repo.path).await.merging);
        let before = repo.run_git(&["status", "--porcelain"]);
        assert!(git_unstage_files(&repo.path, &[]).await.unwrap_err().to_string().contains("merge"));
        assert_eq!(repo.run_git(&["status", "--porcelain"]), before);
        git_unstage_files(&repo.path, &names(&["a.txt"])).await.unwrap();
        repo.run_git(&["commit", "-qam", "Merge"]);
        assert_eq!(repo.run_git(&["log", "-1", "--format=%P"]).split_whitespace().count(), 2, "both sides are still its parents");
        assert!(!crate::changes::uncommitted(&repo.path).await.merging);
    }

    #[tokio::test]
    async fn a_project_inside_a_repository_can_stage_and_discard() {
        let repo = repo_with("nested", &[("packages/app/a.txt", "one\n"), ("other.txt", "one\n")]);
        let project = repo.path.join("packages/app");
        repo.write("packages/app/a.txt", "two\n");
        let diff = collect_workspace_diff(&project).await;
        let changed = file(&diff, "packages/app/a.txt");
        stage_hunk(&project, &changed.hunks[0].patch_text, "packages/app/a.txt", false).await.unwrap();
        assert_eq!(collect_workspace_diff(&project).await.staged_count, 1);
        git_unstage_files(&project, &names(&["packages/app/a.txt"])).await.unwrap();
        git_discard_files(&project, &names(&["packages/app/a.txt"])).await.unwrap();
        assert_eq!(repo.read("packages/app/a.txt").unwrap(), "one\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn discarding_removes_nothing_through_a_link() {
        let repo = repo_with("links", &[("a.txt", "a\n")]);
        let keys = std::env::temp_dir().join(nb_core::new_id("nb-discard-keys"));
        std::fs::create_dir(&keys).unwrap();
        std::fs::write(keys.join("id"), "KEY-7781").unwrap();
        repo.write("src/id", "code\n");
        repo.run_git(&["add", "src/id"]);
        std::fs::remove_dir_all(repo.path.join("src")).unwrap();
        std::os::unix::fs::symlink(&keys, repo.path.join("src")).unwrap();
        crate::orchestrator::tests::sandboxed_agent_in(&repo.path);
        let snapshot = git_discard_files(&repo.path, &names(&["src/id"])).await.unwrap();
        assert!(keys.join("id").exists(), "discarded");
        git_undo_discard(&repo.path, &snapshot, &names(&["src/id"])).await.unwrap();
        assert!(keys.join("id").exists(), "brought back");
        std::fs::remove_dir_all(keys).unwrap();
    }

    #[tokio::test]
    async fn discarded_files_can_be_brought_back() {
        let repo =
            repo_with("undo", &[("staged.txt", "a\n"), ("gone.txt", "b\n"), ("before.txt", "one\ntwo\nthree\n"), ("kept.txt", "a\n")]);
        repo.write("staged.txt", "staged work\n");
        repo.run_git(&["add", "staged.txt"]);
        repo.write("staged.txt", "staged work and more\n");
        std::fs::remove_file(repo.path.join("gone.txt")).unwrap();
        repo.run_git(&["mv", "before.txt", "after.txt"]);
        repo.write("dir/new.txt", "never saved anywhere\n");
        repo.write("kept.txt", "not touched\n");
        let paths = names(&["staged.txt", "gone.txt", "after.txt", "dir/new.txt"]);

        let snapshot = git_discard_files(&repo.path, &paths).await.unwrap();
        assert_eq!(repo.read("staged.txt").unwrap(), "a\n");
        assert_eq!(repo.read("gone.txt").unwrap(), "b\n");
        assert_eq!(repo.read("before.txt").unwrap(), "one\ntwo\nthree\n");
        assert_eq!((repo.read("after.txt"), repo.read("dir/new.txt")), (None, None));
        assert_eq!(collect_workspace_diff(&repo.path).await.files.len(), 1, "only kept.txt is still changed");

        git_undo_discard(&repo.path, &snapshot, &paths).await.unwrap();
        assert_eq!(repo.read("staged.txt").unwrap(), "staged work and more\n");
        assert_eq!(repo.read("gone.txt"), None);
        assert_eq!(repo.read("after.txt").unwrap(), "one\ntwo\nthree\n");
        assert_eq!(repo.read("dir/new.txt").unwrap(), "never saved anywhere\n");

        let snapshot = git_discard_files(&repo.path, &names(&["staged.txt"])).await.unwrap();
        repo.write("staged.txt", "written since\n");
        assert!(git_undo_discard(&repo.path, &snapshot, &names(&["staged.txt"])).await.is_err());
        assert_eq!(repo.read("staged.txt").unwrap(), "written since\n");
    }

    #[tokio::test]
    async fn more_files_than_fit_on_a_command_line_are_staged_and_discarded() {
        let all: Vec<String> = (0..700).map(|n| format!("a folder with a rather long name/and another one/file number {n}.txt")).collect();
        let files: Vec<(&str, &str)> = all.iter().map(|file| (file.as_str(), "a\n")).collect();
        let repo = repo_with("many", &files);
        all.iter().skip(1).for_each(|file| repo.write(file, "changed\n"));
        std::fs::remove_file(repo.path.join(&all[0])).unwrap();
        let is_staged = async || {
            let staged = git_read(&repo.path, &["diff", "--cached", "--name-only", "-z"]).await.unwrap();
            staged.split('\0').filter(|file| !file.is_empty()).count()
        };
        git_stage_files(&repo.path, &all).await.unwrap();
        assert_eq!(is_staged().await, 700);
        git_unstage_files(&repo.path, &all).await.unwrap();
        assert_eq!(is_staged().await, 0);
        let snapshot = git_discard_files(&repo.path, &all).await.unwrap();
        assert!(all.iter().all(|file| repo.read(file).as_deref() == Some("a\n")));
        git_undo_discard(&repo.path, &snapshot, &all).await.unwrap();
        assert_eq!((repo.read(&all[0]), repo.read(&all[699]).as_deref()), (None, Some("changed\n")));
    }

    #[tokio::test]
    async fn switching_to_a_missing_branch_keeps_a_folder_of_that_name() {
        let repo = TempGitRepo::new("checkout");
        repo.run_git(&["init", "-qb", "main"]);
        repo.run_git(&["config", "user.name", "Test"]);
        repo.run_git(&["config", "user.email", "test@example.com"]);
        std::fs::create_dir(repo.path.join("docs")).unwrap();
        std::fs::write(repo.path.join("docs/a.md"), "old\n").unwrap();
        repo.run_git(&["add", "."]);
        repo.run_git(&["commit", "-qm", "init"]);
        let before = crate::checkpoints::capture_workspace_snapshot(&repo.path).await.unwrap().unwrap().tree_sha;
        std::fs::write(repo.path.join("docs/a.md"), "edited\n").unwrap();
        assert!(git_checkout_branch(&repo.path, "docs", false).await.is_err());
        assert_eq!(std::fs::read_to_string(repo.path.join("docs/a.md")).unwrap(), "edited\n");
        git_checkout_branch(&repo.path, "docs", true).await.unwrap();
        assert_eq!(git_list_branches(&repo.path).await.unwrap().current, "docs");

        // What a rewind to the first state would do.
        std::fs::write(repo.path.join("new é.txt"), "new\n").unwrap();
        let changes = changes_back_to(&repo.path, &before).await.unwrap();
        assert_eq!(changes, [("docs/a.md".to_string(), "changed"), ("new é.txt".to_string(), "removed")]);
    }

    #[tokio::test]
    async fn a_repository_inside_the_project_is_never_deleted() {
        let repo = repo_with("inner", &[("a.txt", "a\n")]);
        repo.write("inner/work.txt", "work\n");
        let inner = TempGitRepo { path: repo.path.join("inner") };
        inner.run_git(&["init", "-qb", "main"]);
        std::mem::forget(inner);
        assert!(git_discard_files(&repo.path, &names(&["inner/"])).await.is_err());
        assert_eq!(repo.read("inner/work.txt").unwrap(), "work\n");
    }

    #[tokio::test]
    async fn conflicts_are_marked_and_can_be_discarded() {
        let repo = repo_with("conflict", &[("a.txt", "one\n")]);
        repo.run_git(&["checkout", "-qb", "other"]);
        repo.write("a.txt", "theirs\n");
        repo.run_git(&["commit", "-qam", "theirs"]);
        repo.run_git(&["checkout", "-q", "main"]);
        repo.write("a.txt", "ours\n");
        repo.run_git(&["commit", "-qam", "ours"]);
        let merge = std::process::Command::new("git").args(["merge", "-q", "other"]).current_dir(&repo.path).output().unwrap();
        assert!(!merge.status.success());
        let diff = collect_workspace_diff(&repo.path).await;
        let changed = file(&diff, "a.txt");
        assert!(changed.conflict && !changed.staged && changed.patch.contains("<<<<<<<"));
        git_discard_files(&repo.path, &names(&["a.txt"])).await.unwrap();
        assert_eq!(repo.read("a.txt").unwrap(), "ours\n");
    }

    #[tokio::test]
    async fn an_unreadable_folder_is_not_called_clean() {
        let folder = TempGitRepo::new("no-repo");
        let diff = collect_workspace_diff(&folder.path).await;
        assert!(diff.not_a_repo && diff.problem.is_some());
        let missing = collect_workspace_diff(&folder.path.join("gone")).await;
        assert!(!missing.not_a_repo && missing.problem.unwrap().contains("doesn't exist"));

        folder.run_git(&["init", "-qb", "main"]);
        folder.write("first.txt", "a\n");
        let unborn = collect_workspace_diff(&folder.path).await;
        assert_eq!((unborn.problem, unborn.files.len()), (None, 1));
        git_stage_files(&folder.path, &[]).await.unwrap();
        assert_eq!(collect_workspace_diff(&folder.path).await.files[0].hunks.len(), 1);
        git_discard_files(&folder.path, &names(&["first.txt"])).await.unwrap();
        assert_eq!(folder.read("first.txt"), None);
    }

    #[tokio::test]
    async fn large_changes_are_cut_whole_and_say_so() {
        let lines =
            |mark: &str| (0..60_000).map(|i| if i % 12 == 0 { format!("{mark} {i}\n") } else { format!("line {i}\n") }).collect::<String>();
        let repo = repo_with("large", &[("big.txt", &lines("old"))]);
        repo.write("big.txt", &lines("new"));
        repo.write("dump.sql", &lines("new"));
        let diff = collect_workspace_diff(&repo.path).await;
        let big = file(&diff, "big.txt");
        assert!(big.truncated && big.additions == 5000 && big.hunks.len() > 100);
        stage_hunk(&repo.path, &big.hunks.last().unwrap().patch_text, "big.txt", false).await.unwrap();
        assert!(file(&diff, "dump.sql").truncated);
    }

    #[tokio::test]
    async fn many_warnings_do_not_stop_the_list_of_changes() {
        let repo = repo_with_warnings("warnings");
        let diff = collect_workspace_diff(&repo.path).await;
        assert_eq!((diff.problem, diff.file_count, diff.files.len()), (None, 1000, MAX_FILES));
    }

    #[tokio::test]
    async fn more_than_is_read_is_cut_off_at_once() {
        let repo = repo_with("endless", &[("a.txt", "one\n")]);
        repo.write("a.txt", &"a line of a huge file\n".repeat(MAX_GIT_OUTPUT / 15));
        let started = std::time::Instant::now();
        assert_eq!(git_read(&repo.path, &["diff", "HEAD"]).await.unwrap().len(), MAX_GIT_OUTPUT);
        assert!(started.elapsed() < Duration::from_secs(15), "{:?}", started.elapsed());
    }

    #[tokio::test]
    async fn a_pull_request_is_drafted_from_commits() {
        let repo = repo_with("pr-draft", &[("a.txt", "one\n")]);
        repo.run_git(&["checkout", "-qb", "feature"]);
        repo.write("a.txt", "two\n");
        let error = pull_request_changes(&repo.path, None).await.err().unwrap().to_string();
        assert!(error.contains("Commit your changes first"), "{error}");
        repo.run_git(&["commit", "-qam", "Change a"]);
        let changes = pull_request_changes(&repo.path, None).await.unwrap();
        assert_eq!((changes.base.as_str(), changes.commits), ("main", names(&["Change a"])));
        assert!(changes.patch.contains("+two"));
        assert_eq!(
            compare_url("git@github.com:me/app.git\n", "main", "feature").unwrap(),
            "https://github.com/me/app/compare/main...feature?expand=1"
        );
    }
}
