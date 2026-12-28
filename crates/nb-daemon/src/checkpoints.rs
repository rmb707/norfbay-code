#[cfg(unix)]
use crate::untracked::{check_some, entries, mistakes, settled, stage_tree};
use anyhow::{Context, Result, bail};
use nb_core::git::Temporary;
use nb_core::inside;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::fs::File;
use std::path::{Component, Path, PathBuf};
#[cfg(unix)]
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) const GIT_TIMEOUT: Duration = Duration::from_secs(45);
/// Trees under these refs are the saved checkpoints. `git log --all` and branch lists skip them.
const KEEP_REFS: &str = "refs/nb-code/checkpoints";
/// The files as each reply left them. Kept apart, so that they never push a checkpoint out.
const REPLY_REFS: &str = "refs/nb-code/replies";
const MAX_KEPT: usize = 2000;
static KEEP_TREE_OPS: AtomicUsize = AtomicUsize::new(0);

#[cfg(unix)]
static QUICK_SNAPSHOTS: LazyLock<crate::shared_work::SharedWork<Result<Option<WorkspaceSnapshot>, String>>> =
    LazyLock::new(Default::default);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSnapshot {
    pub tree_sha: String,
    pub head_sha: String,
    pub branch: String,
    pub dirty_files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindResult {
    pub restored_tree_sha: String,
    pub files_restored: usize,
    pub untracked_removed: usize,
}

/// An index of our own, and what else Git reads or writes beside it.
pub(crate) struct TempIndexGuard {
    folder: Temporary,
    path: PathBuf,
}

impl TempIndexGuard {
    pub(crate) fn new() -> std::io::Result<Self> {
        let folder = Temporary::new()?;
        Ok(Self { path: folder.join("index"), folder })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The place for another file.
    pub(crate) fn beside(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    /// Runs `git` and lets it write here. Its index is the one here too.
    pub(crate) async fn command(&self, cwd: &Path, args: &[&str]) -> std::io::Result<tokio::process::Command> {
        nb_core::git::command_on_own_index(&self.path, cwd, args).await
    }

    /// Starts with the project's own index. `real` is where Git says that is, which can be anything where an agent works.
    pub(crate) async fn start_from(&self, workspace: &Path, real: &str) -> Result<()> {
        let folder = workspace.to_path_buf();
        let history = tokio::task::spawn_blocking(move || nb_core::git::shared_folder(&folder)).await??;
        // Git doesn't write the mark that Windows puts in front of it.
        let history = history.map(|history| nb_core::files::real_path(&history).unwrap_or(history));
        let inside = history.as_ref().and_then(|history| Some((history, Path::new(real).strip_prefix(history).ok()?)));
        self.copy(inside.and_then(|(history, index)| nb_core::inside::open_in(history, index).ok()))
    }

    #[cfg(unix)]
    pub(crate) fn start_like(&self, other: &Self) -> Result<()> {
        self.copy(File::open(&other.path).ok())
    }

    fn copy(&self, from: Option<File>) -> Result<()> {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(self.beside("index.lock"));
        if let Some(mut from) = from
            && let Ok(real) = from.metadata()
            && real.len() > 0
        {
            let mut copy = File::create_new(&self.path)?;
            std::io::copy(&mut from, &mut copy).context("could not copy the git index")?;
            // git only compares the content of a file that changed as late as the index did, so with a
            // newer time on the copy it would miss an edit made right after a commit.
            copy.set_modified(real.modified()?)?;
        }
        Ok(())
    }
}

/// Runs git in `cwd` and returns what it printed. Everything stays inside `cwd`: a project can be a
/// folder of a larger repository, whose other files are not ours to touch.
pub(crate) async fn git(cwd: &Path, args: &[&str], index: Option<&TempIndexGuard>, input: Option<&[u8]>) -> Result<Vec<u8>> {
    let (code, out) = git_codes(cwd, args, index, input, &[0]).await?;
    debug_assert_eq!(code, 0);
    Ok(out)
}

/// Like `git`, for commands whose exit code also carries an answer.
pub(crate) async fn git_codes(
    cwd: &Path,
    args: &[&str],
    index: Option<&TempIndexGuard>,
    input: Option<&[u8]>,
    accepted: &[i32],
) -> Result<(i32, Vec<u8>)> {
    let no_hooks = format!("core.hooksPath={}", nb_core::git::NO_HOOKS);
    let all = [&["-c", &no_hooks], args].concat();
    let mut cmd = match index {
        // Nobody else uses this one, and Git is faster when it may tidy it up.
        Some(index) => index.command(cwd, &all).await?,
        None => nb_core::git::command(cwd, &all).await?,
    };
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    let what = args.iter().find(|a| !a.starts_with('-')).copied().unwrap_or_default();
    let out = nb_core::running::output_of(&mut cmd, input, GIT_TIMEOUT).await;
    let out = out.map_err(|error| anyhow::anyhow!("git {what} failed: {error}"))?;
    match out.status.code() {
        Some(code) if accepted.contains(&code) => Ok((code, out.stdout)),
        _ => bail!("git {what} failed: {}", String::from_utf8_lossy(&out.stderr).trim()),
    }
}

/// One line of git output, or empty when git has no answer.
pub(crate) async fn git_line(cwd: &Path, args: &[&str]) -> String {
    let out = git(cwd, args, None, None).await.unwrap_or_default();
    String::from_utf8_lossy(&out).trim().to_string()
}

fn nul_joined(paths: &[PathBuf]) -> Vec<u8> {
    paths.iter().flat_map(|p| p.as_os_str().as_encoded_bytes().iter().copied().chain([0])).collect()
}

fn parse_nul_paths(bytes: &[u8]) -> Vec<PathBuf> {
    bytes.split(|&b| b == 0).filter(|slice| !slice.is_empty()).filter_map(bytes_to_path).collect()
}

#[cfg(unix)]
fn bytes_to_path(bytes: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
}

#[cfg(not(unix))]
fn bytes_to_path(bytes: &[u8]) -> Option<PathBuf> {
    std::str::from_utf8(bytes).ok().map(PathBuf::from)
}

fn is_safe_rel_path(rel: &Path) -> bool {
    let mut has_normal = false;
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                if part == ".git" {
                    return false;
                }
                has_normal = true;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    has_normal
}

fn prune_empty_parents(rel: &Path, workspace: &Path) {
    for folder in rel.ancestors().skip(1).filter(|folder| !folder.as_os_str().is_empty()) {
        let is_git = folder.file_name().is_some_and(|name| name == ".git");
        if is_git || inside::remove_dir(&workspace.join(folder)).is_err() {
            break;
        }
    }
}

fn validate_sha_token(raw: &str) -> Result<&str> {
    let sha = raw.trim();
    if sha.len() < 4 || sha.len() > 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("invalid git tree SHA: {raw:?}");
    }
    Ok(sha)
}

/// Saves the files in `workspace` as a hidden git tree, without touching the repository's index,
/// branches or log. `None` when the folder is not in a git repository.
pub async fn capture_workspace_snapshot(workspace: &Path) -> Result<Option<WorkspaceSnapshot>> {
    let _permit = crate::governor::acquire_git_op().await;
    if git_line(workspace, &["rev-parse", "--is-inside-work-tree"]).await != "true" {
        return Ok(None);
    }
    save_everything(workspace, &TempIndexGuard::new()?).await.map(Some)
}

/// `capture_workspace_snapshot` for when someone waits: files that look unchanged are not read again. Not for a copy that is
/// made before files are deleted or replaced.
/// Chats that start together in one folder share a copy, so that ten of them don't run sixty `git` at once.
#[cfg(unix)]
pub async fn quick_snapshot(workspace: &Path) -> Result<Option<WorkspaceSnapshot>> {
    let copy = || async { quick_snapshot_inner(workspace).await.map_err(|e| format!("{e:#}")) };
    QUICK_SNAPSHOTS.begun_from_now(workspace, copy).await.map_err(anyhow::Error::msg)
}

#[cfg(unix)]
async fn quick_snapshot_inner(workspace: &Path) -> Result<Option<WorkspaceSnapshot>> {
    let _permit = crate::governor::acquire_git_op().await;
    // Fast-path for clean repos: 2 lightweight git calls (no temp index copy, read-tree, write-tree,
    // or update-ref) when `git status --porcelain` is empty and HEAD exists.
    let rev = git_line(workspace, &["rev-parse", "--is-inside-work-tree", "--verify", "HEAD", "HEAD^{tree}", "--abbrev-ref", "HEAD"]).await;
    let mut rev_lines = rev.lines();
    if rev_lines.next() == Some("true") {
        if let (Some(head_sha), Some(tree_sha), Some(branch)) = (rev_lines.next(), rev_lines.next(), rev_lines.next())
            && !head_sha.is_empty()
            && !tree_sha.is_empty()
            && let Ok(porcelain) =
                git(workspace, &["--no-optional-locks", "status", "--porcelain", "--untracked-files=normal"], None, None).await
            && porcelain.is_empty()
        {
            return Ok(Some(WorkspaceSnapshot {
                tree_sha: tree_sha.to_string(),
                head_sha: head_sha.to_string(),
                branch: if branch.is_empty() { "HEAD".to_string() } else { branch.to_string() },
                dirty_files: 0,
            }));
        }
    } else if git_line(workspace, &["rev-parse", "--is-inside-work-tree"]).await != "true" {
        return Ok(None);
    }
    let index = TempIndexGuard::new()?;
    let tree = stage_tree(workspace, &index, settled()).await?;
    let snapshot = describe(workspace, &index, tree).await?;
    let folder = workspace.to_path_buf();
    // Nobody waits for this one.
    tokio::spawn(async move {
        if let Err(error) = check_some(&folder).await {
            tracing::debug!("could not read some files of {} again: {error:#}", folder.display());
        }
    });
    Ok(Some(snapshot))
}

async fn save_everything(workspace: &Path, index: &TempIndexGuard) -> Result<WorkspaceSnapshot> {
    stage_everything(workspace, index).await?;
    describe(workspace, index, write_tree(workspace, index).await?).await
}

/// Keeps `tree`, which is what `index` holds.
async fn describe(workspace: &Path, index: &TempIndexGuard, tree_sha: String) -> Result<WorkspaceSnapshot> {
    let head_sha = git_line(workspace, &["rev-parse", "--verify", "--quiet", "HEAD"]).await;
    let branch = match git_line(workspace, &["symbolic-ref", "--short", "--quiet", "HEAD"]).await {
        name if name.is_empty() => "HEAD".to_string(),
        name => name,
    };

    let changed = if head_sha.is_empty() {
        git(workspace, &["ls-files", "-z"], Some(index), None).await?
    } else {
        git(workspace, &["diff", "--cached", "--name-only", "--no-renames", "--no-ext-diff", "-z", "HEAD", "--", "."], Some(index), None)
            .await?
    };
    keep_tree(workspace, &tree_sha, KEEP_REFS).await?;
    Ok(WorkspaceSnapshot { tree_sha, head_sha, branch, dirty_files: parse_nul_paths(&changed).len() })
}

/// The files in `workspace` as they are now, as a tree. `keep` it when it has to outlive the next cleanup of git.
pub async fn current_tree(workspace: &Path, keep: bool) -> Result<String> {
    let index = TempIndexGuard::new()?;
    stage_everything(workspace, &index).await?;
    let tree = write_tree(workspace, &index).await?;
    if keep {
        keep_tree(workspace, &tree, REPLY_REFS).await?;
    }
    Ok(tree)
}

/// `current_tree` for when someone waits, with the same limits as `quick_snapshot`.
#[cfg(unix)]
pub async fn quick_tree(workspace: &Path, keep: bool) -> Result<String> {
    let _permit = crate::governor::acquire_git_op().await;
    let tree = stage_tree(workspace, &TempIndexGuard::new()?, settled()).await?;
    if keep {
        keep_tree(workspace, &tree, REPLY_REFS).await?;
    }
    Ok(tree)
}

/// Windows doesn't say through `std` when a file last changed, only when it was written, which programs can set. So Git reads
/// every file each time, as `untracked.rs` has it do whenever it isn't sure.
#[cfg(not(unix))]
pub use self::{capture_workspace_snapshot as quick_snapshot, current_tree as quick_tree};

/// Puts every file of `workspace` in our own index. Reads all files that git doesn't track.
pub(crate) async fn stage_everything(workspace: &Path, index: &TempIndexGuard) -> Result<()> {
    // Starting from the real index keeps git's record of unchanged files, and tracked files that
    // are ignored. git rejects an empty index file, so none is made for a new repository.
    index.start_from(workspace, &git_line(workspace, &["rev-parse", "--path-format=absolute", "--git-path", "index"]).await).await?;

    // Exit code 1: some files could not be read, or a folder is a repository without commits. The
    // rest is still worth keeping, and `Rewind` leaves alone what a snapshot does not hold.
    git_codes(workspace, &["add", "--all", "--ignore-errors", "--", "."], Some(index), None, &[0, 1]).await?;
    Ok(())
}

pub(crate) async fn write_tree(workspace: &Path, index: &TempIndexGuard) -> Result<String> {
    let out = git(workspace, &["write-tree"], Some(index), None).await?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// Points a private ref at a tree, because `git gc` deletes what no ref leads to.
pub(crate) async fn keep_tree(workspace: &Path, tree_sha: &str, refs: &str) -> Result<()> {
    let millis = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    git(workspace, &["update-ref", &format!("{refs}/{millis:015}-{tree_sha}"), tree_sha], None, None).await?;

    // Prune periodically instead of spawning `for-each-ref` on every single checkpoint write.
    if KEEP_TREE_OPS.fetch_add(1, Ordering::Relaxed).is_multiple_of(32) {
        let kept = git(workspace, &["for-each-ref", "--format=%(refname)", refs], None, None).await?;
        let kept = String::from_utf8_lossy(&kept);
        let refs: Vec<&str> = kept.lines().collect();
        if refs.len() > MAX_KEPT {
            let old: String = refs[..refs.len() - MAX_KEPT].iter().map(|name| format!("delete {name}\n")).collect();
            let _ = git(workspace, &["update-ref", "--stdin"], None, Some(old.as_bytes())).await;
        }
    }
    Ok(())
}

async fn tree_files(workspace: &Path, tree_sha: &str) -> Result<Vec<PathBuf>> {
    let out = git(workspace, &["ls-tree", "-r", "--name-only", "-z", tree_sha], None, None).await?;
    Ok(parse_nul_paths(&out).into_iter().filter(|rel| is_safe_rel_path(rel)).collect())
}

/// Those files of a tree that Git writes. The folder of a submodule is an entry too, and stays whatever it is.
async fn written_files(workspace: &Path, tree_sha: &str) -> Result<Vec<PathBuf>> {
    let out = git(workspace, &["ls-tree", "-r", "-z", "--format=%(objecttype) %(path)", tree_sha], None, None).await?;
    let files = out.split(|byte| *byte == 0).filter_map(|entry| entry.strip_prefix(b"blob ")).collect::<Vec<_>>().join(&0);
    Ok(parse_nul_paths(&files).into_iter().filter(|rel| is_safe_rel_path(rel)).collect())
}

/// What Git removes to write `rel`: that file as it is now, or a file or link in the place of a folder it is in.
fn in_the_way(workspace: &Path, rel: &Path) -> Option<PathBuf> {
    let way: Vec<&Path> = rel.ancestors().filter(|at| !at.as_os_str().is_empty()).collect();
    let stops = |at: &&&Path| {
        let full = workspace.join(at);
        // Git for Windows goes through this kind of link as if it were a folder.
        #[cfg(windows)]
        if inside::is_junction(&full).unwrap_or(false) {
            return false;
        }
        inside::is_file_or_link(&full)
    };
    way.iter().rev().find(stops).map(|at| at.to_path_buf())
}

/// Puts the files in `workspace` back to how a checkpoint saved them, after saving how they are now.
pub async fn restore_workspace_snapshot(workspace: &Path, target_tree_sha: &str) -> Result<RewindResult> {
    Rewind::prepare(workspace, target_tree_sha).await?.apply().await
}

/// A rewind that has not changed anything yet. `safety` holds every file it is going to replace or
/// delete, so it can always be undone.
pub struct Rewind {
    workspace: PathBuf,
    target_tree_sha: String,
    pub safety: WorkspaceSnapshot,
    index: TempIndexGuard,
    current_files: Vec<PathBuf>,
    target_files: Vec<PathBuf>,
    written_files: Vec<PathBuf>,
}

impl Rewind {
    pub async fn prepare(workspace: &Path, target_tree_sha: &str) -> Result<Self> {
        let target_tree_sha = validate_sha_token(target_tree_sha)?.to_string();
        if git_line(workspace, &["rev-parse", "--is-inside-work-tree"]).await != "true" {
            bail!("{} is no longer a folder in a git repository", workspace.display());
        }
        if git_line(workspace, &["cat-file", "-t", &target_tree_sha]).await != "tree" {
            bail!("the files of this checkpoint are no longer in the git repository");
        }
        let target_files = tree_files(workspace, &target_tree_sha).await?;
        let written_files = written_files(workspace, &target_tree_sha).await?;
        nb_core::git::can_write(workspace, written_files.iter().map(PathBuf::as_path))?;

        let index = TempIndexGuard::new()?;
        // Of all files, also those that were read before: `apply` leaves alone what git's record says is unchanged.
        let save = save_everything(workspace, &index);
        let mut safety = save.await.context("could not save the current files first, so nothing was changed")?;
        #[cfg(unix)]
        let target_tree_sha = without_mistakes(workspace, target_tree_sha, &index).await?;
        let mut current_files = tree_files(workspace, &safety.tree_sha).await?;
        // Files that are ignored by now, but that the checkpoint would overwrite. Also those in a folder that it has a file for.
        let known: HashSet<&PathBuf> = current_files.iter().collect();
        let replaced = target_files.iter().filter(|rel| !known.contains(rel)).filter_map(|rel| in_the_way(workspace, rel));
        let folders = written_files.iter().filter(|rel| !known.contains(rel) && inside::is_dir(&workspace.join(rel))).cloned();
        let unsaved: BTreeSet<PathBuf> = replaced.chain(folders).filter(|rel| !known.contains(rel)).collect();
        let unsaved: Vec<PathBuf> = unsaved.into_iter().collect();
        if !unsaved.is_empty() {
            git(
                workspace,
                &["--literal-pathspecs", "add", "--force", "--pathspec-from-file=-", "--pathspec-file-nul"],
                Some(&index),
                Some(&nul_joined(&unsaved)),
            )
            .await
            .context("could not save the current files first, so nothing was changed")?;
            safety.tree_sha = write_tree(workspace, &index).await?;
            keep_tree(workspace, &safety.tree_sha, KEEP_REFS).await?;
            current_files.extend(unsaved);
        }
        let rewind =
            Self { workspace: workspace.to_path_buf(), target_tree_sha, safety, index, current_files, target_files, written_files };
        rewind.stays_in_copy()?;
        Ok(rewind)
    }

    /// Whether Git still only reaches what is in the workspace. Any folder in there can become a link at any time.
    fn stays_in_copy(&self) -> Result<()> {
        nb_core::git::stays_in_copy(&self.workspace, self.current_files.iter().map(PathBuf::as_path))?;
        Ok(nb_core::git::can_write(&self.workspace, self.written_files.iter().map(PathBuf::as_path))?)
    }

    pub async fn apply(self) -> Result<RewindResult> {
        let Self { workspace, index, target_files, .. } = &self;
        let target_set: HashSet<&PathBuf> = target_files.iter().collect();
        let (stale_rules, mut stale): (Vec<_>, Vec<_>) =
            self.current_files.iter().filter(|rel| !target_set.contains(rel)).cloned().partition(|rel| is_gitignore(rel));

        self.stays_in_copy()?;
        // Only the entries that differ lose git's record of the file on disk, so unchanged files
        // are not written again.
        git(workspace, &["read-tree", "--reset", &self.target_tree_sha], Some(index), None).await?;

        // The checkpoint's own ignore rules decide what it did not know about: a file they ignore
        // was probably there all along, and stays.
        let mut untracked_removed = remove_files(workspace, &stale_rules)?;
        let rules: Vec<PathBuf> = target_files.iter().filter(|rel| is_gitignore(rel)).cloned().collect();
        self.stays_in_copy()?;
        git(workspace, &["checkout-index", "--force", "-z", "--stdin"], Some(index), Some(&nul_joined(&rules))).await?;
        // This command has no literal mode: a name that starts with a colon would be read as a pattern.
        let asked: Vec<PathBuf> = stale.iter().map(|rel| Path::new(".").join(rel)).collect();
        let (_, ignored) =
            git_codes(workspace, &["check-ignore", "--no-index", "-z", "--stdin"], None, Some(&nul_joined(&asked)), &[0, 1]).await?;
        let ignored: HashSet<PathBuf> = parse_nul_paths(&ignored).into_iter().collect();
        stale.retain(|rel| !ignored.contains(&Path::new(".").join(rel)));

        untracked_removed += remove_files(workspace, &stale)?;
        self.stays_in_copy()?;
        git(workspace, &["checkout-index", "--all", "--force"], Some(index), None).await?;
        Ok(RewindResult { restored_tree_sha: self.target_tree_sha.clone(), files_restored: target_files.len(), untracked_removed })
    }
}

/// The same tree, but with what is in a file now, as in `current`, where the checkpoint has what was wrongly noted about it.
/// Nothing told that such a file changed, so it is not known what it was like then.
#[cfg(unix)]
async fn without_mistakes(workspace: &Path, tree: String, current: &TempIndexGuard) -> Result<String> {
    // Without an answer the checkpoint is taken as it is.
    let mistakes = mistakes(workspace, current).await.unwrap_or_default();
    if mistakes.is_empty() {
        return Ok(tree);
    }
    let index = TempIndexGuard::new()?;
    git(workspace, &["read-tree", &tree], Some(&index), None).await?;
    let mut entries = entries(workspace, &index).await?;
    let right = mistakes.iter().filter(|mistake| entries.remove(&mistake.name).is_some_and(|entry| entry == mistake.noted));
    let prefix = git(workspace, &["rev-parse", "--show-prefix"], None, None).await?;
    let right: Vec<u8> = right.flat_map(|it| [it.real.as_bytes(), b" 0\t", prefix.trim_ascii_end(), &it.name, b"\0"].concat()).collect();
    git(workspace, &["update-index", "-z", "--index-info"], Some(&index), Some(&right)).await?;
    write_tree(workspace, &index).await
}

fn is_gitignore(rel: &Path) -> bool {
    rel.file_name().is_some_and(|name| name == ".gitignore")
}

/// Deletes these files, and the folders they leave empty. Submodules are folders and stay.
fn remove_files(workspace: &Path, files: &[PathBuf]) -> Result<usize> {
    let mut removed = 0;
    for rel in files {
        let full = workspace.join(rel);
        // Git has no files behind a link, so what is found there is another one.
        if nb_core::globs::without_links(workspace, rel) && inside::is_file_or_link(&full) {
            inside::remove_file(&full).with_context(|| format!("could not remove {}", full.display()))?;
            removed += 1;
            prune_empty_parents(rel, workspace);
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[cfg(unix)]
    #[test]
    fn going_back_removes_nothing_through_a_link() {
        let around = TempDirGuard::new("nb-back-links");
        let (project, keys) = (around.path().join("project"), around.path().join("keys"));
        std::fs::create_dir_all(project.join("a/b")).unwrap();
        std::fs::create_dir(&keys).unwrap();
        std::fs::write(keys.join("id"), "KEY-7781").unwrap();
        std::fs::write(project.join("a/b/new.txt"), "new").unwrap();
        std::os::unix::fs::symlink(&keys, project.join("src")).unwrap();
        crate::orchestrator::tests::sandboxed_agent_in(&project);
        remove_files(&project, &["src/id".into(), "a/b/new.txt".into()]).unwrap();
        assert!(keys.join("id").exists() && !project.join("a").exists() && project.exists());
    }

    static TEMP_INDEX_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let pid = std::process::id();
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            let seq = TEMP_INDEX_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("{prefix}-{pid}-{nanos:x}-{seq:x}"));
            std::fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn git_sync(cwd: &Path, args: &[&str]) -> String {
        let out = StdCommand::new("git").args(args).current_dir(cwd).env("GIT_TERMINAL_PROMPT", "0").output().expect("spawn git");
        assert!(out.status.success(), "git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_repo(dir: &Path) {
        git_sync(dir, &["init"]);
        git_sync(dir, &["config", "user.name", "NB Test"]);
        git_sync(dir, &["config", "user.email", "test@nbcode.local"]);
        git_sync(dir, &["config", "commit.gpgsign", "false"]);
        git_sync(dir, &["config", "core.autocrlf", "false"]);
    }

    #[tokio::test]
    async fn snapshot_and_rewind_preserves_ignored_and_history() {
        let repo = TempDirGuard::new("nb-ckpt-main");
        init_repo(repo.path());

        // Commit a.txt and .gitignore
        std::fs::write(repo.path().join(".gitignore"), "ignored.log\n").unwrap();
        std::fs::write(repo.path().join("a.txt"), "initial-a\n").unwrap();
        git_sync(repo.path(), &["add", ".gitignore", "a.txt"]);
        git_sync(repo.path(), &["commit", "-m", "initial commit"]);

        let head_before = git_sync(repo.path(), &["rev-parse", "HEAD"]);
        assert_eq!(git_sync(repo.path(), &["rev-list", "--count", "HEAD"]), "1");

        // Snapshot 1 state: modify a.txt, add untracked b.txt, add ignored.log
        std::fs::write(repo.path().join("a.txt"), "snap1-a\n").unwrap();
        std::fs::write(repo.path().join("b.txt"), "snap1-b\n").unwrap();
        std::fs::write(repo.path().join("ignored.log"), "keep-this-log\n").unwrap();

        let snap1 = capture_workspace_snapshot(repo.path()).await.expect("capture snap1").expect("should return Some inside git repo");
        assert_eq!(snap1.tree_sha.len(), 40);
        assert_eq!(snap1.head_sha, head_before);
        assert!(snap1.dirty_files >= 2);

        // Verify real index was NOT polluted (nothing staged)
        assert_eq!(git_sync(repo.path(), &["diff", "--cached", "--name-only"]), "");

        // Mutate workspace further: edit a.txt, edit b.txt, add c.txt + nested/dir/d.txt
        std::fs::write(repo.path().join("a.txt"), "post-snap1-a\n").unwrap();
        std::fs::write(repo.path().join("b.txt"), "post-snap1-b\n").unwrap();
        std::fs::write(repo.path().join("c.txt"), "remove-me\n").unwrap();
        std::fs::create_dir_all(repo.path().join("nested/dir")).unwrap();
        std::fs::write(repo.path().join("nested/dir/d.txt"), "remove-nested\n").unwrap();

        // Rewind to snapshot 1
        let rewind = Rewind::prepare(repo.path(), &snap1.tree_sha).await.expect("prepare snap1");
        let safety = rewind.safety.clone();
        let rewind = rewind.apply().await.expect("restore snap1");
        assert_eq!(rewind.restored_tree_sha, snap1.tree_sha);
        assert!(rewind.files_restored >= 3);
        assert_eq!(rewind.untracked_removed, 2);

        assert_ne!(safety.tree_sha, snap1.tree_sha);

        // Verify exact working tree restoration
        assert_eq!(std::fs::read_to_string(repo.path().join("a.txt")).unwrap(), "snap1-a\n");
        assert!(repo.path().join("b.txt").exists());
        assert_eq!(std::fs::read_to_string(repo.path().join("b.txt")).unwrap(), "snap1-b\n");
        assert!(!repo.path().join("c.txt").exists());
        assert!(!repo.path().join("nested").exists(), "empty parent dirs should be pruned");
        assert_eq!(std::fs::read_to_string(repo.path().join("ignored.log")).unwrap(), "keep-this-log\n");

        // Zero git history or index pollution
        assert_eq!(git_sync(repo.path(), &["rev-list", "--count", "HEAD"]), "1");
        assert_eq!(git_sync(repo.path(), &["rev-parse", "HEAD"]), head_before);
        assert_eq!(git_sync(repo.path(), &["diff", "--cached", "--name-only"]), "");

        // Rewind forward using the auto-captured safety snapshot ("undo the rewind")
        let redo = restore_workspace_snapshot(repo.path(), &safety.tree_sha).await.expect("restore safety snapshot");
        assert_eq!(redo.restored_tree_sha, safety.tree_sha);
        assert_eq!(std::fs::read_to_string(repo.path().join("a.txt")).unwrap(), "post-snap1-a\n");
        assert_eq!(std::fs::read_to_string(repo.path().join("c.txt")).unwrap(), "remove-me\n");
        assert_eq!(std::fs::read_to_string(repo.path().join("ignored.log")).unwrap(), "keep-this-log\n");
    }

    #[tokio::test]
    async fn non_git_directory_returns_none_and_rejects_restore() {
        let dir = TempDirGuard::new("nb-ckpt-nongit");
        std::fs::write(dir.path().join("plain.txt"), "hello").unwrap();

        let snap = capture_workspace_snapshot(dir.path()).await.expect("capture should not error for non-git dir");
        assert!(snap.is_none());

        let err = restore_workspace_snapshot(dir.path(), "4b825dc642cb6eb9a060e54bf8d69288fbee4904").await;
        assert!(err.is_err());
    }

    #[tokio::test]
    async fn unborn_repo_and_object_validation() {
        let repo = TempDirGuard::new("nb-ckpt-unborn");
        init_repo(repo.path());
        std::fs::write(repo.path().join("draft.txt"), "v1\n").unwrap();

        let snap1 = capture_workspace_snapshot(repo.path()).await.expect("unborn capture").expect("unborn git repo is still a work tree");
        assert!(snap1.head_sha.is_empty());
        assert!(!snap1.branch.is_empty());
        assert_eq!(snap1.dirty_files, 1);

        std::fs::write(repo.path().join("draft.txt"), "v2\n").unwrap();
        std::fs::write(repo.path().join("extra.txt"), "temp\n").unwrap();

        restore_workspace_snapshot(repo.path(), &snap1.tree_sha).await.expect("restore unborn snapshot");
        assert_eq!(std::fs::read_to_string(repo.path().join("draft.txt")).unwrap(), "v1\n");
        assert!(!repo.path().join("extra.txt").exists());

        // Reject invalid flag-like token and missing SHA
        assert!(restore_workspace_snapshot(repo.path(), "--help").await.is_err());
        assert!(restore_workspace_snapshot(repo.path(), "0000000000000000000000000000000000000000").await.is_err());

        // Commit and ensure passing a commit SHA (not a tree SHA) is rejected
        git_sync(repo.path(), &["add", "draft.txt"]);
        git_sync(repo.path(), &["commit", "-m", "first"]);
        let commit_sha = git_sync(repo.path(), &["rev-parse", "HEAD"]);
        let err = restore_workspace_snapshot(repo.path(), &commit_sha).await;
        assert!(err.is_err(), "commit SHA must not be accepted as a tree SHA");
    }

    #[tokio::test]
    async fn linked_worktree_and_file_dir_swap() {
        let main_repo = TempDirGuard::new("nb-ckpt-wt-main");
        let wt_parent = TempDirGuard::new("nb-ckpt-wt-leaf");
        let wt_path = wt_parent.path().join("linked-wt");

        init_repo(main_repo.path());
        std::fs::write(main_repo.path().join("entry"), "i-am-a-file\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let script = main_repo.path().join("run.sh");
            std::fs::write(&script, "#!/bin/sh\necho ok\n").unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        git_sync(main_repo.path(), &["add", "-A"]);
        git_sync(main_repo.path(), &["commit", "-m", "seed"]);

        git_sync(main_repo.path(), &["worktree", "add", "-b", "wt-branch", wt_path.to_str().unwrap()]);

        // Snapshot inside linked worktree
        let snap1 = capture_workspace_snapshot(&wt_path).await.expect("capture in linked worktree").expect("linked worktree snapshot");
        assert_eq!(snap1.branch, "wt-branch");

        // Replace regular file `entry` with a directory `entry/nested.txt` and strip script +x
        std::fs::remove_file(wt_path.join("entry")).unwrap();
        std::fs::create_dir_all(wt_path.join("entry")).unwrap();
        std::fs::write(wt_path.join("entry/nested.txt"), "nested\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let script = wt_path.join("run.sh");
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        restore_workspace_snapshot(&wt_path, &snap1.tree_sha).await.expect("restore linked worktree");

        assert!(wt_path.join("entry").is_file());
        assert_eq!(std::fs::read_to_string(wt_path.join("entry")).unwrap(), "i-am-a-file\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(wt_path.join("run.sh")).unwrap().permissions().mode();
            assert_ne!(mode & 0o111, 0, "executable permission should be restored");
        }
    }

    async fn snapshot(dir: &Path) -> WorkspaceSnapshot {
        capture_workspace_snapshot(dir).await.unwrap().unwrap()
    }

    fn read(path: PathBuf) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[tokio::test]
    async fn a_project_inside_a_larger_repository_rewinds_only_itself() {
        let repo = TempDirGuard::new("nb-ckpt-mono");
        init_repo(repo.path());
        let project = repo.path().join("app");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("a.txt"), "one\n").unwrap();
        std::fs::write(repo.path().join("other.txt"), "one\n").unwrap();
        git_sync(repo.path(), &["add", "-A"]);
        git_sync(repo.path(), &["commit", "-m", "seed"]);
        let before = snapshot(&project).await;
        assert_eq!(before.dirty_files, 0);

        std::fs::write(project.join("a.txt"), "two\n").unwrap();
        std::fs::write(project.join("new.txt"), "new\n").unwrap();
        std::fs::write(repo.path().join("other.txt"), "not yours\n").unwrap();
        std::fs::write(repo.path().join("mine.txt"), "not yours either\n").unwrap();
        assert_eq!(snapshot(&project).await.dirty_files, 2);
        restore_workspace_snapshot(&project, &before.tree_sha).await.unwrap();
        assert_eq!(read(project.join("a.txt")), "one\n");
        assert!(!project.join("new.txt").exists());
        assert_eq!(read(repo.path().join("other.txt")), "not yours\n");
        assert_eq!(read(repo.path().join("mine.txt")), "not yours either\n");
    }

    #[tokio::test]
    async fn an_edit_right_after_a_commit_is_in_the_checkpoint() {
        let repo = TempDirGuard::new("nb-ckpt-instant");
        init_repo(repo.path());
        git_sync(repo.path(), &["config", "core.trustctime", "false"]);
        let file = repo.path().join("a.txt");
        let moment = SystemTime::now() - Duration::from_secs(60);
        let at_that_moment = |path: &Path| std::fs::File::options().write(true).open(path).unwrap().set_modified(moment).unwrap();
        std::fs::write(&file, "one\n").unwrap();
        at_that_moment(&file);
        git_sync(repo.path(), &["add", "-A"]);
        git_sync(repo.path(), &["commit", "-m", "seed"]);
        at_that_moment(&repo.path().join(".git/index"));
        std::fs::write(&file, "two\n").unwrap();
        at_that_moment(&file);
        assert_eq!(snapshot(repo.path()).await.dirty_files, 1);
    }

    #[tokio::test]
    async fn a_checkpoint_survives_garbage_collection_out_of_sight() {
        let repo = TempDirGuard::new("nb-ckpt-gc");
        init_repo(repo.path());
        std::fs::write(repo.path().join("a.txt"), "one\n").unwrap();
        git_sync(repo.path(), &["add", "-A"]);
        git_sync(repo.path(), &["commit", "-m", "seed"]);
        std::fs::write(repo.path().join("a.txt"), "unsaved\n").unwrap();
        let before = snapshot(repo.path()).await;
        std::fs::write(repo.path().join("a.txt"), "two\n").unwrap();
        git_sync(repo.path(), &["gc", "--quiet", "--prune=now"]);
        restore_workspace_snapshot(repo.path(), &before.tree_sha).await.unwrap();
        assert_eq!(read(repo.path().join("a.txt")), "unsaved\n");
        assert_eq!(git_sync(repo.path(), &["log", "--all", "--oneline"]).lines().count(), 1);
        assert_eq!(git_sync(repo.path(), &["branch", "--all"]).lines().count(), 1);
    }

    #[tokio::test]
    async fn changed_ignore_rules_never_cost_a_file() {
        let repo = TempDirGuard::new("nb-ckpt-ignore");
        init_repo(repo.path());
        let write = |name: &str, text: &str| std::fs::write(repo.path().join(name), text).unwrap();
        write(".gitignore", "secret.env\n");
        write("secret.env", "KEY=1\n");
        write("notes.txt", "old notes\n");
        let before = snapshot(repo.path()).await;

        // The secret is no longer ignored, and the notes are.
        write(".gitignore", "notes.txt\n");
        write("notes.txt", "new notes\n");
        let rewind = Rewind::prepare(repo.path(), &before.tree_sha).await.unwrap();
        let safety = rewind.safety.tree_sha.clone();
        rewind.apply().await.unwrap();
        assert_eq!(read(repo.path().join("secret.env")), "KEY=1\n");
        assert_eq!(read(repo.path().join("notes.txt")), "old notes\n");

        restore_workspace_snapshot(repo.path(), &safety).await.unwrap();
        assert_eq!(read(repo.path().join("notes.txt")), "new notes\n", "the overwritten file is in the safety copy");
        assert_eq!(read(repo.path().join("secret.env")), "KEY=1\n");
    }

    #[tokio::test]
    async fn a_committed_file_that_is_ignored_comes_back_too() {
        let repo = TempDirGuard::new("nb-ckpt-tracked");
        init_repo(repo.path());
        std::fs::write(repo.path().join(".gitignore"), "local.env\n").unwrap();
        std::fs::write(repo.path().join("local.env"), "A=1\n").unwrap();
        git_sync(repo.path(), &["add", "--force", ".gitignore", "local.env"]);
        git_sync(repo.path(), &["commit", "-m", "both"]);
        let before = snapshot(repo.path()).await;
        assert_eq!(before.dirty_files, 0);
        std::fs::write(repo.path().join("local.env"), "A=2\n").unwrap();
        restore_workspace_snapshot(repo.path(), &before.tree_sha).await.unwrap();
        assert_eq!(read(repo.path().join("local.env")), "A=1\n");
    }

    #[tokio::test]
    async fn a_nested_repository_without_commits_does_not_stop_checkpoints() {
        let repo = TempDirGuard::new("nb-ckpt-nested");
        init_repo(repo.path());
        std::fs::write(repo.path().join("a.txt"), "one\n").unwrap();
        let nested = repo.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        init_repo(&nested);
        std::fs::write(nested.join("draft.txt"), "draft\n").unwrap();
        let before = snapshot(repo.path()).await;
        std::fs::write(repo.path().join("a.txt"), "two\n").unwrap();
        restore_workspace_snapshot(repo.path(), &before.tree_sha).await.unwrap();
        assert_eq!(read(repo.path().join("a.txt")), "one\n");
        assert_eq!(read(nested.join("draft.txt")), "draft\n");
    }

    #[tokio::test]
    async fn work_inside_a_submodule_is_left_alone() {
        let repo = TempDirGuard::new("nb-ckpt-submodule");
        init_repo(repo.path());
        std::fs::write(repo.path().join("a.txt"), "one\n").unwrap();
        let library = repo.path().join("library");
        std::fs::create_dir(&library).unwrap();
        init_repo(&library);
        let commit = |text: &str| {
            std::fs::write(library.join("lib.txt"), text).unwrap();
            git_sync(&library, &["add", "."]);
            git_sync(&library, &["commit", "-q", "-m", text]);
        };
        commit("first\n");
        let before = snapshot(repo.path()).await;
        commit("second\n");
        std::fs::write(library.join("draft.txt"), "draft\n").unwrap();
        std::fs::write(repo.path().join("a.txt"), "two\n").unwrap();
        restore_workspace_snapshot(repo.path(), &before.tree_sha).await.unwrap();
        assert_eq!(read(repo.path().join("a.txt")), "one\n");
        assert_eq!(read(library.join("lib.txt")), "second\n");
        assert_eq!(read(library.join("draft.txt")), "draft\n");
    }

    #[tokio::test]
    async fn unusual_names_and_binary_files_come_back_and_unchanged_files_are_not_rewritten() {
        let repo = TempDirGuard::new("nb-ckpt-names");
        init_repo(repo.path());
        #[cfg(unix)]
        let names: &[&str] = &["a b.txt", "ünï.txt", "new\nline.txt", "*.glob", "-dash", "[...slug].tsx", "\"quoted\""];
        #[cfg(not(unix))]
        let names: &[&str] = &["a b.txt", "ünï.txt", "-dash", "[...slug].tsx"];
        for name in names {
            std::fs::write(repo.path().join(name), [0, 159, 146, 150, b'\r', b'\n', 1]).unwrap();
        }
        std::fs::write(repo.path().join("same.txt"), "same\n").unwrap();
        let before = snapshot(repo.path()).await;
        let written = std::fs::metadata(repo.path().join("same.txt")).unwrap().modified().unwrap();
        for name in names {
            std::fs::remove_file(repo.path().join(name)).unwrap();
        }
        let extra = if cfg!(windows) { "extra-new.txt" } else { ":(new).txt" };
        std::fs::write(repo.path().join(extra), "new").unwrap();
        restore_workspace_snapshot(repo.path(), &before.tree_sha).await.unwrap();
        assert!(!repo.path().join(extra).exists());
        for name in names {
            assert_eq!(std::fs::read(repo.path().join(name)).unwrap(), [0, 159, 146, 150, b'\r', b'\n', 1], "{name:?}");
        }
        assert_eq!(std::fs::metadata(repo.path().join("same.txt")).unwrap().modified().unwrap(), written);
    }

    /// Keeps everyone from reading a file, as another user or program can.
    fn shut(file: &Path) -> impl Drop + use<> {
        struct Shut(
            #[cfg(unix)] PathBuf,
            #[cfg(windows)]
            #[allow(dead_code)]
            std::fs::File,
        );
        impl Drop for Shut {
            fn drop(&mut self) {
                #[cfg(unix)]
                let _ = std::fs::set_permissions(&self.0, std::os::unix::fs::PermissionsExt::from_mode(0o700));
            }
        }
        #[cfg(unix)]
        std::fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
        #[cfg(unix)]
        return Shut(file.into());
        #[cfg(windows)]
        Shut(std::os::windows::fs::OpenOptionsExt::share_mode(std::fs::OpenOptions::new().read(true), 0).open(file).unwrap())
    }

    /// Git writes over these without a word.
    #[tokio::test]
    async fn going_back_destroys_nothing_that_git_ignores_by_now() {
        let repo = TempDirGuard::new("nb-ckpt-ignored");
        init_repo(repo.path());
        let at = |name: &str| repo.path().join(name);
        std::fs::create_dir(at("logs")).unwrap();
        for name in ["logs/a.txt", "key", "out"] {
            std::fs::write(at(name), "old\n").unwrap();
        }
        let before = snapshot(repo.path()).await;
        std::fs::remove_dir_all(at("logs")).unwrap();
        std::fs::remove_file(at("out")).unwrap();
        std::fs::create_dir(at("out")).unwrap();
        for name in ["logs", "key", "out/b.txt"] {
            std::fs::write(at(name), "mine\n").unwrap();
        }
        std::fs::write(at(".gitignore"), "logs\nkey\nout\n").unwrap();

        let key = at("key");
        let locked = shut(&key);
        let done = restore_workspace_snapshot(repo.path(), &before.tree_sha).await;
        drop(locked);
        // An administrator can read it all the same.
        if done.is_err() {
            for name in ["logs", "key", "out/b.txt"] {
                assert_eq!(std::fs::read_to_string(at(name)).unwrap(), "mine\n", "{name}");
            }
            restore_workspace_snapshot(repo.path(), &before.tree_sha).await.unwrap();
        }
        let refs = git_sync(repo.path(), &["for-each-ref", "--sort=-refname", "--format=%(objectname)", KEEP_REFS]);
        for name in ["logs", "key", "out/b.txt"] {
            assert_eq!(git_sync(repo.path(), &["show", &format!("{}:{name}", refs.lines().next().unwrap())]), "mine", "{name}");
        }
        for name in ["logs/a.txt", "key", "out"] {
            assert_eq!(std::fs::read_to_string(at(name)).unwrap(), "old\n", "{name}");
        }
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_removed_is_not_passed_over() {
        let repo = TempDirGuard::new("nb-ckpt-shut");
        init_repo(repo.path());
        std::fs::write(repo.path().join("a.txt"), "a\n").unwrap();
        let before = snapshot(repo.path()).await;
        std::fs::create_dir(repo.path().join("new")).unwrap();
        let new = repo.path().join("new/b.txt");
        std::fs::write(&new, "new\n").unwrap();
        let rewind = Rewind::prepare(repo.path(), &before.tree_sha).await.unwrap();
        let locked = shut(if cfg!(windows) { &new } else { new.parent().unwrap() });
        let done = rewind.apply().await;
        drop(locked);
        assert!(done.is_err() || !new.exists(), "it says that everything is as it was");
    }

    #[test]
    fn unsafe_and_escaped_paths_are_rejected() {
        assert!(is_safe_rel_path(Path::new("src/main.rs")));
        for bad in ["../outside.txt", "a/../../escape", "/etc/passwd", ".git/config", "sub/.git/HEAD", ""] {
            assert!(!is_safe_rel_path(Path::new(bad)), "{bad}");
        }
        #[cfg(windows)]
        for bad in [r"C:\Windows\System32\cmd.exe", r"\\server\share\file.txt", r"..\escape.txt"] {
            assert!(!is_safe_rel_path(Path::new(bad)), "{bad}");
        }
        assert_eq!(bytes_to_path(b"src/app.rs"), Some(PathBuf::from("src/app.rs")));
    }
}
