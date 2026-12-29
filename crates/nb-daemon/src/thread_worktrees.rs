use anyhow::{Context, Result, bail};
use nb_core::files::real_path;
use nb_core::git::Temporary;
#[cfg(unix)]
use nb_core::git::put_aside;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;

pub(crate) const GIT_FAST_TIMEOUT_SECS: u64 = 15;
pub(crate) const GIT_MUTATE_TIMEOUT_SECS: u64 = 45;
const MAX_SLUG_LEN: usize = 24;
pub(crate) const MAX_CHANGED_FILES: usize = 200;
const MAX_UNTRACKED_INSPECT: usize = 64;
const MAX_UNTRACKED_BYTES: u64 = 262_144;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreatedThreadWorktree {
    pub worktree_path: String,
    pub branch: String,
    pub base_branch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadWorktreeStatus {
    pub exists: bool,
    pub worktree_path: String,
    pub branch: String,
    pub base_branch: String,
    pub ahead: usize,
    pub behind: usize,
    pub dirty_files: usize,
    pub lines_added: usize,
    pub lines_deleted: usize,
    pub changed_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadWorktreeMergeResult {
    pub ok: bool,
    /// None when there was nothing to merge.
    pub merged_commit: Option<String>,
    pub merged_files: Vec<String>,
    pub summary: String,
    pub conflicts: Vec<String>,
    pub cleaned_up: bool,
}

#[cfg(test)]
tokio::task_local! {
    static TEST_WORKTREES_ROOT: PathBuf;
}

/// Runs `body` with new worktrees placed under `root`.
#[cfg(test)]
pub async fn with_test_worktrees_root<F: std::future::Future>(root: PathBuf, body: F) -> F::Output {
    TEST_WORKTREES_ROOT.scope(root, body).await
}

pub(crate) fn worktrees_base_dir() -> PathBuf {
    #[cfg(test)]
    if let Ok(root) = TEST_WORKTREES_ROOT.try_with(|p| p.clone()) {
        return root;
    }
    nb_core::nb_home_dir().join("worktrees")
}

pub(crate) struct CmdOutcome {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

pub(crate) async fn run_cmd(program: &str, cwd: &Path, args: &[&str], timeout_secs: u64) -> Result<CmdOutcome> {
    let cmd = match program {
        "git" => nb_core::git::command(cwd, args).await?,
        _ => {
            let mut cmd = Command::new(program);
            cmd.args(args).current_dir(cwd);
            nb_core::git::guard(&mut cmd, cwd).await?;
            cmd
        }
    };
    finish(program, cmd, args, timeout_secs).await
}

pub(crate) async fn finish(program: &str, mut cmd: Command, args: &[&str], timeout_secs: u64) -> Result<CmdOutcome> {
    // Nobody can answer a password or editor prompt here.
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    let out = nb_core::running::output(&mut cmd, Duration::from_secs(timeout_secs))
        .await
        .map_err(|error| anyhow::anyhow!("{program} {} failed: {error}", args.first().unwrap_or(&"")))?;
    Ok(CmdOutcome {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: nb_core::git::problem(&String::from_utf8_lossy(&out.stderr)).into(),
    })
}

pub(crate) async fn git_out(cwd: &Path, args: &[&str], timeout_secs: u64) -> Result<String> {
    let out = run_cmd("git", cwd, args, timeout_secs).await?;
    if !out.success {
        bail!("git {} failed: {}", args[0], out.stderr.trim());
    }
    Ok(out.stdout)
}

/// The folder itself, or what git says is the top of the working tree it is in.
pub(crate) async fn top_level(folder: &Path) -> PathBuf {
    match git_try(folder, &["rev-parse", "--show-toplevel"], GIT_FAST_TIMEOUT_SECS).await {
        Some(top) => PathBuf::from(top.trim_end_matches(['\r', '\n'])),
        None => folder.to_path_buf(),
    }
}

/// Where a folder is, and not where it leads.
fn place(folder: &Path) -> Option<PathBuf> {
    Some(real_path(folder.parent()?).ok()?.join(folder.file_name()?))
}

/// The top folder of the copy that `folder` is in, for removing it. Git follows links, and an agent can have put one in the place
/// of its folder that leads to another copy or to the person's own repository.
async fn top_to_remove(folder: &Path) -> PathBuf {
    let (top, base) = (top_level(folder).await, worktrees_base_dir());
    let holds = |path: Option<PathBuf>| path.is_some_and(|path| real_path(&top).is_ok_and(|top| path.starts_with(top)));
    // The folder of all copies can itself be in a repository.
    if holds(place(folder)) && !(folder.starts_with(&base) && holds(real_path(&base).ok())) {
        return top;
    }
    let name = folder.strip_prefix(&base).ok().and_then(|inside| inside.components().next());
    name.map_or_else(|| folder.to_path_buf(), |name| base.join(name))
}

async fn current_branch(folder: &Path) -> Result<String> {
    Ok(git_out(folder, &["branch", "--show-current"], GIT_FAST_TIMEOUT_SECS).await?.trim().to_string())
}

pub(crate) async fn git_try(cwd: &Path, args: &[&str], timeout_secs: u64) -> Option<String> {
    let out = run_cmd("git", cwd, args, timeout_secs).await.ok()?;
    if out.success { Some(out.stdout) } else { None }
}

fn validate_git_ref_name(name: &str) -> Result<String> {
    let clean = name.trim();
    if clean.is_empty()
        || clean.starts_with('-')
        || clean.starts_with('/')
        || clean.ends_with('/')
        || clean.ends_with('.')
        || clean.contains("..")
        || clean.contains("@{")
        || clean.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
    {
        bail!("invalid git ref name: `{clean}`");
    }
    Ok(clean.to_string())
}

fn slugify_title(title: &str) -> String {
    let mut out = String::with_capacity(MAX_SLUG_LEN);
    let mut prev_dash = true;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= MAX_SLUG_LEN {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() { "task".to_string() } else { trimmed }
}

fn short_thread_suffix(thread_id: &str) -> String {
    let trimmed = thread_id.trim();
    let lower = trimmed.to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("thread_")
        .or_else(|| lower.strip_prefix("thread-"))
        .or_else(|| lower.strip_prefix("thr_"))
        .or_else(|| lower.strip_prefix("thr-"))
        .unwrap_or(&lower);
    let alnum: String = stripped.chars().filter(|c| c.is_ascii_alphanumeric()).collect();

    if alnum.len() >= 8 {
        alnum[alnum.len() - 8..].to_string()
    } else if !alnum.is_empty() {
        let digest = hex::encode(Sha256::digest(trimmed.as_bytes()));
        let mut combined = alnum;
        combined.push_str(&digest);
        combined.truncate(8);
        combined
    } else {
        let digest = hex::encode(Sha256::digest(trimmed.as_bytes()));
        digest[..8].to_string()
    }
}

async fn ensure_git_repo(repo_root: &Path) -> Result<()> {
    if !repo_root.is_dir() {
        bail!("repository directory does not exist: {}", repo_root.display());
    }
    let inside = git_try(repo_root, &["rev-parse", "--is-inside-work-tree"], GIT_FAST_TIMEOUT_SECS).await;
    if inside.as_deref().map(str::trim) != Some("true") {
        bail!("{} is not a git repository", repo_root.display());
    }
    Ok(())
}

async fn resolve_git_dir(repo_root: &Path) -> Result<PathBuf> {
    let raw = git_try(repo_root, &["rev-parse", "--git-dir"], GIT_FAST_TIMEOUT_SECS)
        .await
        .ok_or_else(|| anyhow::anyhow!("failed to resolve .git directory"))?;
    let p = PathBuf::from(raw.trim());
    Ok(if p.is_absolute() { p } else { repo_root.join(p) })
}

pub(crate) async fn has_in_progress_git_op(repo_root: &Path) -> Result<Option<&'static str>> {
    let git_dir = resolve_git_dir(repo_root).await?;
    let markers = [
        ("MERGE_HEAD", "merge"),
        ("REBASE_HEAD", "rebase"),
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
    ];
    for (file, label) in markers {
        if git_dir.join(file).exists() {
            return Ok(Some(label));
        }
    }
    Ok(None)
}

/// What git said when it could not commit, in plain words for the one reason every new user meets.
pub(crate) fn commit_error(out: &CmdOutcome) -> String {
    let said = format!("{} {}", out.stderr.trim(), out.stdout.trim());
    if said.contains("tell me who you are") {
        return "Git does not know your name yet. Run `git config --global user.name \"Your Name\"` and \
                `git config --global user.email \"you@example.com\"` in a terminal, then try again."
            .into();
    }
    said.trim().to_string()
}

/// For commits that never get into the person's history: they work without a name in Git, and nobody is asked to sign them.
pub(crate) const NOT_KEPT: [&str; 6] = ["-c", "user.name=NB Code", "-c", "user.email=nb@localhost", "-c", "commit.gpgsign=false"];

async fn auto_commit_worktree_if_dirty(worktree_path: &Path, message: &str, stays: bool) -> Result<bool> {
    if !nb_core::inside::exists(worktree_path) {
        return Ok(false);
    }
    let status = run_cmd(
        "git",
        worktree_path,
        // The user's own settings may leave new files out.
        &["status", "--porcelain=v1", "--untracked-files=normal"],
        GIT_FAST_TIMEOUT_SECS,
    )
    .await?;
    if !status.success {
        bail!("git status failed in worktree {}: {}", worktree_path.display(), status.stderr.trim());
    }
    if status.stdout.trim().is_empty() {
        return Ok(false);
    }

    let add_out = run_cmd("git", worktree_path, &["add", "-A"], GIT_MUTATE_TIMEOUT_SECS).await?;
    if !add_out.success {
        bail!("git add -A failed in worktree: {}", add_out.stderr.trim());
    }

    // What stays in the history is the user's: with their name, and past their hooks.
    let commit = ["commit", "-m", message];
    let args = if stays { commit.to_vec() } else { [&NOT_KEPT[..], &commit, &["--no-verify"]].concat() };
    let committing = run_cmd("git", worktree_path, &args, GIT_MUTATE_TIMEOUT_SECS);
    let commit_out = if stays { nb_core::git::signed(worktree_path, committing).await? } else { committing.await? };
    if !commit_out.success {
        bail!("Could not save the uncommitted changes. {}", commit_error(&commit_out));
    }
    Ok(true)
}

/// Splits `-z` output, the only form in which git leaves file names as they are.
pub(crate) fn nul_separated(raw: &str) -> impl Iterator<Item = &str> {
    raw.split('\0').filter(|s| !s.is_empty())
}

/// Changed files, relative to the top of the repository, and whether each one is untracked.
async fn list_porcelain_files(cwd: &Path, include_untracked_all: bool) -> Result<Vec<(String, bool)>> {
    let args: &[&str] =
        if include_untracked_all { &["status", "--porcelain=v1", "-z", "-uall"] } else { &["status", "--porcelain=v1", "-z", "-unormal"] };
    let raw = git_out(cwd, args, GIT_FAST_TIMEOUT_SECS).await?;
    let mut entries = nul_separated(&raw);
    let mut out = Vec::new();
    while let Some(entry) = entries.next() {
        let (Some(status), Some(path)) = (entry.get(..2), entry.get(3..)) else {
            continue;
        };
        out.push((path.to_string(), status == "??"));
        if status.contains(['R', 'C']) {
            entries.next(); // the old name
        }
    }
    if cfg!(windows) && nb_core::outside::is_copy(cwd) {
        // A link that leads out is one entry, and not what Git finds behind it.
        let ways = nb_core::git::ways_out(&top_level(cwd).await, out.iter().map(|(path, _)| Path::new(path)));
        out.retain(|(path, _)| !ways.iter().any(|way| Path::new(path).starts_with(way)));
        out.extend(ways.into_iter().map(|way| (way, true)));
    }
    Ok(out)
}

/// The first files with uncommitted changes in `folder`.
pub async fn changed_files(folder: &Path) -> Result<Vec<String>> {
    Ok(list_porcelain_files(folder, false).await?.into_iter().map(|(path, _)| path).take(MAX_CHANGED_FILES).collect())
}

/// What Git says to a question about `folder`. No where there is no repository, or no Git at all. An error when Git could not
/// find out: that is no "no", and whoever asks may be about to work in the person's own files because of it.
async fn git_says(folder: &Path, args: &[&str]) -> Result<bool> {
    let mut git = nb_core::git::command(folder, args).await?;
    git.env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C");
    let out = match nb_core::running::output(&mut git, Duration::from_secs(GIT_FAST_TIMEOUT_SECS)).await {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => bail!("Git could not look at {}: {e}", folder.display()),
    };
    let said = String::from_utf8_lossy(&out.stderr);
    if out.status.success() || out.status.code() == Some(1) || said.contains("not a git repository") {
        return Ok(out.status.success());
    }
    bail!("Git could not look at {}: {}", folder.display(), nb_core::git::problem(&said))
}

pub async fn has_commits(folder: &Path) -> Result<bool> {
    git_says(folder, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await
}

pub async fn has_branch(repo_root: &Path, branch: &str) -> Result<bool> {
    git_says(repo_root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).await
}

pub async fn branch_exists(repo_root: &Path, branch: &str) -> bool {
    has_branch(repo_root, branch).await.unwrap_or(false)
}

fn count_text_lines_if_small(path: &Path) -> Option<usize> {
    let meta = nb_core::inside::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_UNTRACKED_BYTES {
        return None;
    }
    let bytes = nb_core::inside::read(path).ok()?;
    if bytes.iter().take(4096).any(|&b| b == 0) {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    Some(text.lines().count())
}

/// Creates a dedicated isolated git worktree and branch (`nb/thr-<slug>-<short>`) for a regular
/// task thread under `nb_core::nb_home_dir()/worktrees/thr_<short>`.
pub async fn create_thread_worktree(
    repo_root: &Path,
    thread_id: &str,
    title: &str,
    base_branch: Option<&str>,
) -> Result<CreatedThreadWorktree> {
    ensure_git_repo(repo_root).await?;

    // Require at least one commit so `git worktree add -b <branch> <path> <base>` has a valid base.
    if !has_commits(repo_root).await? {
        bail!("repository at {} has no commits yet; create an initial commit before using isolated worktree mode", repo_root.display());
    }

    let base = if let Some(explicit) = base_branch.map(str::trim).filter(|s| !s.is_empty()) {
        let validated = validate_git_ref_name(explicit)?;
        let commit_ref = format!("{validated}^{{commit}}");
        if git_try(repo_root, &["rev-parse", "--verify", "--quiet", &commit_ref], GIT_FAST_TIMEOUT_SECS).await.is_none() {
            bail!("base branch `{validated}` was not found in repository");
        }
        validated
    } else {
        git_try(repo_root, &["branch", "--show-current"], GIT_FAST_TIMEOUT_SECS)
            .await
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "HEAD".to_string())
    };

    let slug = slugify_title(title);
    let short = short_thread_suffix(thread_id);
    let wt_root = worktrees_base_dir();
    std::fs::create_dir_all(&wt_root).with_context(|| format!("failed to create worktrees dir {}", wt_root.display()))?;

    let mut chosen: Option<(PathBuf, String)> = None;
    for attempt in 0u8..10 {
        let (dir_name, br_name) = if attempt == 0 {
            (format!("thr_{short}"), format!("nb/thr-{slug}-{short}"))
        } else {
            let n = attempt + 1;
            (format!("thr_{short}_{n}"), format!("nb/thr-{slug}-{short}-{n}"))
        };
        let candidate_path = wt_root.join(dir_name);
        if !candidate_path.exists() && !branch_exists(repo_root, &br_name).await {
            chosen = Some((candidate_path, br_name));
            break;
        }
    }

    let (wt_path, branch) =
        chosen.ok_or_else(|| anyhow::anyhow!("could not allocate unique worktree path/branch for thread `{thread_id}`"))?;

    add_copy(repo_root, &wt_path, &branch, Some(&base)).await?;

    // A project can be a folder of a larger repository: the thread works in the same folder of its copy.
    let prefix = git_try(repo_root, &["rev-parse", "--show-prefix"], GIT_FAST_TIMEOUT_SECS).await.unwrap_or_default();
    let folder = wt_path.join(prefix.trim_end_matches(['\n', '/']));
    std::fs::create_dir_all(&folder).with_context(|| format!("failed to create {}", folder.display()))?;

    Ok(CreatedThreadWorktree {
        // Joining an empty prefix adds a slash; `components` takes it off again.
        worktree_path: folder.components().collect::<PathBuf>().to_string_lossy().into_owned(),
        branch,
        base_branch: base,
    })
}

/// Brings a worktree back from its branch after its folder was deleted.
pub async fn restore_worktree(repo_root: &Path, worktree_path: &Path, branch: &str) -> Result<()> {
    if nb_core::inside::exists(worktree_path) {
        return Ok(());
    }
    let branch = validate_git_ref_name(branch)?;
    // A project that is a folder of a larger repository has its path inside the worktree.
    let base = worktrees_base_dir();
    let top = match worktree_path.strip_prefix(&base).ok().and_then(|inside| inside.components().next()) {
        Some(name) => base.join(name),
        None => worktree_path.to_path_buf(),
    };
    forget_copy(repo_root, &top).await;
    add_copy(repo_root, &top, &branch, None).await?;
    std::fs::create_dir_all(worktree_path).with_context(|| format!("failed to create {}", worktree_path.display()))
}

/// Inspects live git state of a thread's isolated worktree (commits ahead/behind base, dirty file
/// count, cumulative added/deleted line counts relative to base, and changed file paths).
pub async fn inspect_thread_worktree(
    repo_root: &Path,
    worktree_path: &Path,
    branch: &str,
    base_branch: &str,
) -> Result<ThreadWorktreeStatus> {
    let wt_str = worktree_path.to_string_lossy().into_owned();
    let mut status = ThreadWorktreeStatus {
        exists: false,
        worktree_path: wt_str,
        branch: branch.to_string(),
        base_branch: base_branch.to_string(),
        ahead: 0,
        behind: 0,
        dirty_files: 0,
        lines_added: 0,
        lines_deleted: 0,
        changed_files: Vec::new(),
    };

    if !nb_core::inside::exists(worktree_path) {
        return Ok(status);
    }
    status.exists = true;

    if status.branch.trim().is_empty()
        && let Some(cur) = git_try(worktree_path, &["branch", "--show-current"], GIT_FAST_TIMEOUT_SECS).await
    {
        let trimmed = cur.trim();
        if !trimmed.is_empty() {
            status.branch = trimmed.to_string();
        }
    }

    // Resolve an unambiguous commit ref for `base_branch` (handling detached "HEAD" in repo_root).
    let base_ref = if base_branch.trim().is_empty() || base_branch.trim() == "HEAD" {
        // Never the word itself: in the worktree it means the worktree's own commit, which has nothing new.
        let head = git_out(repo_root, &["rev-parse", "--verify", "HEAD"], GIT_FAST_TIMEOUT_SECS).await;
        head.context("could not read which commit the project is on")?.trim().to_string()
    } else {
        base_branch.trim().to_string()
    };

    let range = format!("{base_ref}...HEAD");
    let rev_list_args = ["rev-list", "--left-right", "--count", range.as_str()];
    let merge_base_args = ["merge-base", base_ref.as_str(), "HEAD"];
    // A number that could not be read must not show up as "nothing changed".
    let (rev_counts, merge_base_raw, porcelain_entries) = tokio::join!(
        git_out(worktree_path, &rev_list_args, GIT_FAST_TIMEOUT_SECS),
        git_try(worktree_path, &merge_base_args, GIT_FAST_TIMEOUT_SECS),
        list_porcelain_files(worktree_path, true),
    );
    let rev_counts = rev_counts.with_context(|| format!("could not compare this worktree with `{base_ref}`"))?;
    let porcelain_entries = porcelain_entries?;

    // `<base>...HEAD`: left = behind (commits on base not in HEAD), right = ahead (commits on HEAD not in base)
    let counts = rev_counts.trim().split_once('\t').and_then(|(behind, ahead)| Some((behind.parse().ok()?, ahead.parse().ok()?)));
    (status.behind, status.ahead) = counts.with_context(|| format!("could not count the commits since `{base_ref}`"))?;

    status.dirty_files = porcelain_entries.len();

    let diff_base = merge_base_raw.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&base_ref);

    let numstat_args = ["diff", "--no-ext-diff", "--numstat", diff_base];
    let committed_files_args = ["diff", "--name-only", "-z", range.as_str()];
    let (numstat_raw, committed_files_raw) = tokio::try_join!(
        git_out(worktree_path, &numstat_args, GIT_FAST_TIMEOUT_SECS),
        git_out(worktree_path, &committed_files_args, GIT_FAST_TIMEOUT_SECS),
    )?;
    for line in numstat_raw.lines() {
        let mut cols = line.split('\t').map(|s| s.parse::<usize>().unwrap_or(0));
        status.lines_added += cols.next().unwrap_or(0);
        status.lines_deleted += cols.next().unwrap_or(0);
    }

    let top = top_level(worktree_path).await;
    let mut seen = HashSet::new();
    let mut untracked_checked = 0usize;
    for (rel, is_untracked) in &porcelain_entries {
        if seen.insert(rel.clone()) && status.changed_files.len() < MAX_CHANGED_FILES {
            status.changed_files.push(rel.clone());
        }
        if *is_untracked
            && untracked_checked < MAX_UNTRACKED_INSPECT
            && !rel.contains("node_modules/")
            && !rel.starts_with("target/")
            && !rel.contains("/target/")
        {
            if let Some(lines) = count_text_lines_if_small(&top.join(rel)) {
                status.lines_added += lines;
            }
            untracked_checked += 1;
        }
    }

    for path in nul_separated(&committed_files_raw) {
        if seen.insert(path.to_string()) && status.changed_files.len() < MAX_CHANGED_FILES {
            status.changed_files.push(path.to_string());
        }
    }

    Ok(status)
}

/// Merges a thread's isolated worktree branch back into `base_branch` in `repo_root`, and leaves
/// `repo_root` on the branch it was on. Uncommitted edits in the worktree are committed first and a
/// conflict undoes the merge. With `tidy_up` that runs next, and the worktree and its branch are removed.
pub async fn merge_thread_worktree(
    repo_root: &Path,
    worktree_path: &Path,
    branch: &str,
    base_branch: &str,
    squash: bool,
    commit_message: Option<&str>,
    tidy_up: Option<impl Future<Output = ()>>,
) -> Result<ThreadWorktreeMergeResult> {
    ensure_git_repo(repo_root).await?;
    let branch_before = current_branch(repo_root).await?;
    let before = if branch_before.is_empty() {
        git_out(repo_root, &["rev-parse", "HEAD"], GIT_FAST_TIMEOUT_SECS).await?.trim().to_string()
    } else {
        branch_before.clone()
    };
    let mut result = merge_into_base(repo_root, worktree_path, branch, base_branch, squash, commit_message, tidy_up).await;
    if current_branch(repo_root).await? != branch_before {
        git_out(repo_root, &["checkout", &before, "--"], GIT_MUTATE_TIMEOUT_SECS)
            .await
            .with_context(|| format!("the project folder could not go back to `{before}`"))?;
        if let Ok(merged) = &mut result
            && merged.ok
        {
            merged.summary.push_str(&format!(" The project folder is still on `{before}`."));
        }
    }
    result
}

/// Says how to go on, because nothing in the dialog does.
fn does_not_fit(base_branch: &str) -> String {
    format!(
        "Nothing was merged. The same lines were changed in {base_branch} meanwhile. Ask the agent to merge {base_branch} into its branch and to settle the conflicts, then merge again."
    )
}

pub(crate) fn refused(summary: String, conflicts: Vec<String>) -> Result<ThreadWorktreeMergeResult> {
    Ok(ThreadWorktreeMergeResult { ok: false, merged_commit: None, merged_files: Vec::new(), summary, conflicts, cleaned_up: false })
}

/// A merge takes along which commit a repository inside the worktree is on, but not its files.
async fn work_in_another_repository(worktree_path: &Path) -> Result<Option<String>> {
    let status = git_out(
        worktree_path,
        &["status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all", "--ignore-submodules=dirty"],
        GIT_MUTATE_TIMEOUT_SECS,
    )
    .await?;
    // Listed one by one, only a repository still ends with a slash.
    if let Some(folder) = nul_separated(&status).find_map(|entry| entry.strip_prefix("?? ")?.strip_suffix('/')) {
        return Ok(Some(format!(
            "Nothing was merged: `{folder}` is a Git repository of its own, so its files would stay behind. Delete its `.git` folder to make it part of this project, or move it out of the worktree."
        )));
    }
    let top = top_level(worktree_path).await;
    let files = git_out(worktree_path, &["ls-files", "--stage", "-z", "--full-name", ":/"], GIT_FAST_TIMEOUT_SECS).await?;
    for path in nul_separated(&files).filter_map(|file| Some(file.strip_prefix("160000 ")?.split_once('\t')?.1)) {
        // Each is asked on its own. From out here, Git would run what the settings in there name.
        let inside = top.join(path);
        // Its settings can change between a look at them and Git.
        if nb_core::outside::is_open(&top) {
            return Ok(Some(format!(
                "Nothing was merged: `{path}` is a Git repository of its own. Stop the container of this chat first."
            )));
        }
        if inside.join(".git").exists()
            && !git_out(&inside, &["status", "--porcelain", "--untracked-files=all"], GIT_MUTATE_TIMEOUT_SECS).await?.is_empty()
        {
            return Ok(Some(format!(
                "Nothing was merged: the submodule `{path}` has changes that would stay behind. Commit and push them inside it first."
            )));
        }
    }
    Ok(None)
}

/// Commits what is in a worktree to its branch. Returns what stands in the way when something would be left behind.
pub(crate) async fn commit_copy(worktree_path: &Path, branch: &str, message: &str, stays: bool) -> Result<Option<String>> {
    if nb_core::inside::exists(worktree_path) {
        // Work on any other branch would be left out of the merge and then deleted with the folder.
        let on = current_branch(worktree_path).await?;
        if on != branch {
            let on = if on.is_empty() { "no branch".into() } else { format!("`{on}`") };
            return Ok(Some(format!(
                "The worktree is on {on} instead of `{branch}`. Check out `{branch}` there first, so nothing is left behind."
            )));
        }
        if let Some(op) = has_in_progress_git_op(worktree_path).await? {
            return Ok(Some(format!("The worktree has an unfinished {op}. Finish or abort it first.")));
        }
        if let Some(reason) = work_in_another_repository(worktree_path).await? {
            return Ok(Some(reason));
        }
    }
    auto_commit_worktree_if_dirty(worktree_path, message, stays).await?;
    Ok(None)
}

/// The branch of the project folder that a merge into `base_branch` ends up on. It is empty when that is none.
pub async fn lands_on(repo_root: &Path, base_branch: &str) -> Result<String> {
    // The worktree was made while the project folder was on no branch.
    if base_branch == "HEAD" {
        return current_branch(repo_root).await;
    }
    match base_branch.strip_prefix("origin/") {
        Some(name) if !branch_exists(repo_root, base_branch).await => Ok(name.to_string()),
        _ => Ok(base_branch.to_string()),
    }
}

async fn merge_into_base(
    repo_root: &Path,
    worktree_path: &Path,
    branch: &str,
    base_branch: &str,
    squash: bool,
    commit_message: Option<&str>,
    tidy_up: Option<impl Future<Output = ()>>,
) -> Result<ThreadWorktreeMergeResult> {
    let branch = validate_git_ref_name(branch)?;
    let current_branch = current_branch(repo_root).await?;
    let base_branch = lands_on(repo_root, base_branch).await?;
    if base_branch.is_empty() {
        return refused(
            "The project folder is not on a branch. Check one out there first, or the merge would be easy to lose.".into(),
            Vec::new(),
        );
    }
    let base_branch = validate_git_ref_name(&base_branch)?;

    // 1. Auto-commit uncommitted worktree changes onto the thread branch before merging.
    if let Some(reason) = commit_copy(worktree_path, &branch, commit_message.unwrap_or("Save uncommitted changes"), true).await? {
        return refused(reason, Vec::new());
    }

    // Verify the source branch exists as a commit ref.
    let branch_commit_ref = format!("{branch}^{{commit}}");
    if git_try(repo_root, &["rev-parse", "--verify", "--quiet", &branch_commit_ref], GIT_FAST_TIMEOUT_SECS).await.is_none() {
        bail!("worktree branch `{branch}` does not exist in repository");
    }

    // 2. Ensure main repo is not mid-merge/rebase/cherry-pick/revert.
    if let Some(op) = has_in_progress_git_op(repo_root).await? {
        return refused(format!("Nothing was merged. A {op} is under way in your project folder. Finish or stop it first."), Vec::new());
    }

    let repo_dirty = list_porcelain_files(repo_root, false).await?;

    // 3. Checkout `base_branch` if needed (only when main repo is clean).
    if current_branch != base_branch {
        if !repo_dirty.is_empty() {
            return refused(
                format!(
                    "Nothing was merged. Your project folder is on {}, not on {base_branch}, and has changes that are not committed yet. Commit them there, then merge.",
                    if current_branch.is_empty() { "no branch" } else { &current_branch },
                ),
                Vec::new(),
            );
        }
        // Checked out as `origin/name` it would be no branch, and what is merged there is lost.
        let is_new = !branch_exists(repo_root, &base_branch).await;
        let on_origin = format!("origin/{base_branch}");
        let checkout =
            if is_new { vec!["checkout", "--no-track", "-b", &base_branch, &on_origin] } else { vec!["checkout", &base_branch, "--"] };
        let co = run_cmd("git", repo_root, &checkout, GIT_MUTATE_TIMEOUT_SECS).await?;
        if !co.success {
            bail!("failed to checkout `{base_branch}` in main repository: {}", co.stderr.trim());
        }
        if is_new {
            follow(repo_root, &base_branch, "origin", &base_branch).await?;
        }
    }

    // 4. Reject if main repo has uncommitted edits to files touched by the incoming branch,
    // or any staged changes before a squash merge (which would silently bundle unrelated staged edits).
    if squash {
        let cached = git_out(repo_root, &["diff", "--cached", "--name-only", "-z"], GIT_FAST_TIMEOUT_SECS).await?;
        let staged_files: Vec<String> = nul_separated(&cached).map(String::from).collect();
        if !staged_files.is_empty() {
            return refused(
                "Nothing was merged. Files are staged in your project folder, and they would end up in the same commit. Commit or unstage them first.".to_string(),
                staged_files,
            );
        }
    }

    if !repo_dirty.is_empty() {
        let incoming_range = format!("HEAD...{branch}");
        let incoming_raw = git_out(repo_root, &["diff", "--name-only", "-z", &incoming_range], GIT_FAST_TIMEOUT_SECS).await?;
        let incoming_set: HashSet<&str> = nul_separated(&incoming_raw).collect();
        let overlapping: Vec<String> =
            repo_dirty.iter().filter(|(path, _)| incoming_set.contains(path.as_str())).map(|(path, _)| path.clone()).collect();
        if !overlapping.is_empty() {
            return refused(
                "Nothing was merged. Your project folder has changes in the same files that are not committed yet. Commit or undo them there, then merge.".to_string(),
                overlapping,
            );
        }
    }

    // 5. Fast-path when branch has zero commits ahead of HEAD.
    let ahead_range = format!("HEAD..{branch}");
    let ahead_count: usize = git_out(repo_root, &["rev-list", "--count", &ahead_range], GIT_FAST_TIMEOUT_SECS).await?.trim().parse()?;

    if ahead_count == 0 {
        let mut cleaned_up = false;
        if let Some(tidy_up) = tidy_up {
            tidy_up.await;
            cleaned_up = remove_merged_worktree(repo_root, worktree_path, &branch).await.is_ok();
        }
        return Ok(ThreadWorktreeMergeResult {
            ok: true,
            merged_commit: None,
            merged_files: Vec::new(),
            summary: format!("Branch `{branch}` has no new commits ahead of `{base_branch}`."),
            conflicts: Vec::new(),
            cleaned_up,
        });
    }

    let resolved_msg = commit_message.map(str::trim).filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| {
        if squash { format!("Squash merge `{branch}` into `{base_branch}`") } else { format!("Merge `{branch}` into `{base_branch}`") }
    });

    let before = git_out(repo_root, &["rev-parse", "HEAD"], GIT_FAST_TIMEOUT_SECS).await?.trim().to_string();

    // 6. Execute merge (`--no-ff` or `--squash` + commit) and guarantee clean rollback on conflict.
    if squash {
        let sq = run_cmd("git", repo_root, &["merge", "--squash", &branch], GIT_MUTATE_TIMEOUT_SECS).await?;
        if !sq.success {
            let conflicts = collect_unmerged_conflicts(repo_root).await;
            abort_squash_merge_cleanly(repo_root).await;
            let detail = format!("{} {}", sq.stderr.trim(), sq.stdout.trim());
            let summary = if conflicts.is_empty() {
                format!("Squash merge failed and was aborted safely: {}", detail.trim())
            } else {
                does_not_fit(&base_branch)
            };
            return refused(summary, conflicts);
        }

        // Check if squash produced any staged diff before committing.
        let has_staged =
            run_cmd("git", repo_root, &["diff", "--cached", "--quiet"], GIT_FAST_TIMEOUT_SECS).await.map(|o| !o.success).unwrap_or(true);

        if has_staged {
            let args = ["commit", "-m", &resolved_msg];
            let problem = match nb_core::git::signed(repo_root, run_cmd("git", repo_root, &args, GIT_MUTATE_TIMEOUT_SECS)).await {
                Ok(commit) => (!commit.success).then(|| commit_error(&commit)),
                Err(error) => Some(format!("{error:#}")),
            };
            if let Some(problem) = problem {
                abort_squash_merge_cleanly(repo_root).await;
                bail!("Nothing was merged. {problem}");
            }
        } else if let Ok(git_dir) = resolve_git_dir(repo_root).await {
            let _ = std::fs::remove_file(git_dir.join("SQUASH_MSG"));
        }
    } else {
        let args = ["merge", "--no-ff", "-m", &resolved_msg, &branch];
        let merge = nb_core::git::signed(repo_root, run_cmd("git", repo_root, &args, GIT_MUTATE_TIMEOUT_SECS)).await?;
        if !merge.success {
            let conflicts = collect_unmerged_conflicts(repo_root).await;
            let _ = run_cmd("git", repo_root, &["merge", "--abort"], GIT_MUTATE_TIMEOUT_SECS).await;
            let summary =
                if conflicts.is_empty() { format!("Nothing was merged. {}", commit_error(&merge)) } else { does_not_fit(&base_branch) };
            return refused(summary, conflicts);
        }
    }

    let merged_commit = git_try(repo_root, &["rev-parse", "--short", "HEAD"], GIT_FAST_TIMEOUT_SECS)
        .await
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !before.starts_with(s.as_str()));
    let came_in = git_try(repo_root, &["diff", "--name-only", "-z", &before, "HEAD"], GIT_FAST_TIMEOUT_SECS).await.unwrap_or_default();
    let merged_files = nul_separated(&came_in).take(MAX_CHANGED_FILES).map(String::from).collect();

    crate::git_diff::invalidate_diff_cache(repo_root);

    let (cleaned_up, cleanup_note) = clean_up(repo_root, worktree_path, &branch, tidy_up).await;

    let mode = if squash { "Squash-merged" } else { "Merged" };
    let sha_suffix = merged_commit.as_deref().map(|s| format!(" at `{s}`")).unwrap_or_default();
    let cleaned_suffix = if cleaned_up { " and removed worktree" } else { "" };

    Ok(ThreadWorktreeMergeResult {
        ok: true,
        merged_commit,
        merged_files,
        summary: format!("{mode} `{branch}` into `{base_branch}`{sha_suffix}{cleaned_suffix}.{cleanup_note}"),
        conflicts: Vec::new(),
        cleaned_up,
    })
}

/// Removes a worktree after its work was added, if that is wanted. Returns whether it is gone, and what to say if not.
pub(crate) async fn clean_up(
    repo_root: &Path,
    worktree_path: &Path,
    branch: &str,
    tidy_up: Option<impl Future<Output = ()>>,
) -> (bool, String) {
    let Some(tidy_up) = tidy_up else { return (false, String::new()) };
    tidy_up.await;
    match remove_merged_worktree(repo_root, worktree_path, branch).await {
        Ok(()) => (true, String::new()),
        Err(e) => {
            tracing::warn!("thread worktree cleanup after merge failed for `{branch}`: {e}");
            (false, format!(" The worktree was kept, because Git could not remove it: {e}"))
        }
    }
}

async fn collect_unmerged_conflicts(repo_root: &Path) -> Vec<String> {
    git_try(repo_root, &["diff", "--name-only", "--diff-filter=U", "-z"], GIT_FAST_TIMEOUT_SECS)
        .await
        .map(|raw| nul_separated(&raw).map(String::from).collect())
        .unwrap_or_default()
}

async fn abort_squash_merge_cleanly(repo_root: &Path) {
    let _ = run_cmd("git", repo_root, &["reset", "--merge"], GIT_MUTATE_TIMEOUT_SECS).await;
    if let Ok(git_dir) = resolve_git_dir(repo_root).await {
        let _ = std::fs::remove_file(git_dir.join("SQUASH_MSG"));
    }
}

/// Writes down where `branch` is pulled from and pushed to. With `--track`, Git does it itself, which it can't in the
/// sandbox: its settings are closed there.
pub(crate) async fn follow(folder: &Path, branch: &str, remote: &str, name: &str) -> Result<()> {
    let (from, to) = (format!("branch.{branch}.remote"), format!("branch.{branch}.merge"));
    nb_core::git::change_settings(folder, &[&[&from, remote], &[&to, &format!("refs/heads/{name}")]]).await
}

/// Gives the branch that is checked out in a new copy another name. `git branch -m` would also change the settings.
pub(crate) async fn rename_branch(folder: &Path, old: &str, new: &str) -> Result<()> {
    nb_core::git::without_hooks(git_out(folder, &["switch", "--no-track", "-c", new], GIT_MUTATE_TIMEOUT_SECS)).await?;
    git_out(folder, &["branch", "-D", old], GIT_FAST_TIMEOUT_SECS).await.map(drop)
}

/// Makes the folder `top` with what is on `branch`, which starts at `from` when it is a new one.
async fn add_copy(repo_root: &Path, top: &Path, branch: &str, from: Option<&str>) -> Result<()> {
    let folder = top.to_string_lossy();
    let mut args = match from {
        Some(from) => vec!["worktree", "add", "-b", branch, &folder, from],
        None => vec!["worktree", "add", &folder, branch],
    };
    let is_own_branch = from.is_some() && !has_branch(repo_root, branch).await?;
    for pause in [50, 200, 800, 0] {
        // From the sandbox, Git only gets to a folder that is there.
        std::fs::create_dir_all(top).with_context(|| format!("failed to create {}", top.display()))?;
        let git = nb_core::git::command_writing_to(top, repo_root, &args).await?;
        let added = finish("git", git, &args, GIT_MUTATE_TIMEOUT_SECS).await?;
        if added.success {
            return Ok(());
        }
        // Git reads the file `commondir` of every other copy, and gives up on one that another Git has just made and not
        // written yet. While it is empty, nobody can delete the branch either that this try has made, so the next one takes it.
        let is_early = pause > 0 && added.stderr.contains("/commondir");
        if is_early {
            tokio::time::sleep(Duration::from_millis(pause)).await;
        }
        let _ = std::fs::remove_dir_all(top);
        forget_copy(repo_root, top).await;
        if is_early {
            if is_own_branch {
                args[2] = "-B";
            }
        } else {
            if is_own_branch && let Err(e) = delete_branch(repo_root, branch).await {
                tracing::warn!("The branch of a copy that could not be made stays: {e:#}");
            }
            bail!("git worktree add failed: {}", format!("{} {}", added.stderr.trim(), added.stdout.trim()).trim());
        }
    }
    unreachable!("the last try returns")
}

/// `git worktree remove`: without `force` only when all the work in it is committed. From the sandbox of an agent, Git can't
/// remove the folder itself, so there it goes first, all at once. On Windows Git removes nothing: at least until 2.51 it empties
/// the folders that junctions in it lead to.
async fn remove_copy(repo_root: &Path, top: &Path, force: bool) -> Result<()> {
    let folder = top.to_string_lossy();
    let is_inside = nb_core::git::runs_inside(repo_root).await?;
    if !is_inside && !cfg!(windows) {
        let args = [&["worktree", "remove"][..], if force { &["--force"] } else { &[] }, &[&folder]].concat();
        return git_out(repo_root, &args, GIT_MUTATE_TIMEOUT_SECS).await.map(drop);
    }
    #[cfg(windows)]
    let note = by_hand::note_about(repo_root, top).await?;
    if !force && !git_out(top, &["status", "--porcelain=v1", "-unormal"], GIT_FAST_TIMEOUT_SECS).await?.is_empty() {
        bail!("some of its files are changed or new, and not committed");
    }
    if !force && has_submodules(top).await? {
        bail!("it has submodules, and their commits could be nowhere else");
    }
    #[cfg(windows)]
    {
        by_hand::remove(top).await?;
        return Ok(std::fs::remove_dir_all(note)?);
    }
    #[cfg(unix)]
    {
        let _gone = Temporary::for_removing(top)?;
        std::fs::rename(top, put_aside(top))?;
        git_out(repo_root, &["worktree", "remove", "--force", &folder], GIT_FAST_TIMEOUT_SECS).await.map(drop)
    }
}

/// What Git does elsewhere with the folders of copies. Rust removes a link and nothing behind it.
#[cfg(windows)]
mod by_hand {
    use super::*;
    use std::io::ErrorKind;

    /// The folders in which Git notes its copies, each with the `.git` of its copy. Without those that somebody locked.
    async fn notes(repo_root: &Path) -> Result<Vec<(PathBuf, PathBuf)>> {
        let root = repo_root.to_path_buf();
        let shared = tokio::task::spawn_blocking(move || nb_core::git::shared_folder(&root)).await??;
        let all = real_path(&shared.context("this folder is not in a Git repository")?)?.join("worktrees");
        let notes = all.read_dir().into_iter().flatten().flatten().map(|note| note.path()).filter(|note| !note.join("locked").exists());
        let with_copy = |note: PathBuf| {
            let git = std::fs::read_to_string(note.join("gitdir")).ok()?;
            Some((note.clone(), note.join(git.trim_end())))
        };
        Ok(notes.filter_map(with_copy).collect())
    }

    pub async fn note_about(repo_root: &Path, top: &Path) -> Result<PathBuf> {
        let wanted = place(top).with_context(|| format!("there is no folder {}", top.display()))?;
        let mut notes = notes(repo_root).await?.into_iter();
        let found = notes.find(|(_, git)| git.parent().and_then(place).as_ref() == Some(&wanted));
        Ok(found.with_context(|| format!("{} is no copy of this repository, or it is locked", top.display()))?.0)
    }

    /// Lets Git know about copies whose folder is gone, as `git worktree prune` does.
    pub async fn forget_gone(repo_root: &Path) -> Result<()> {
        for (note, _) in notes(repo_root).await?.into_iter().filter(|(_, git)| !git.exists()) {
            std::fs::remove_dir_all(note)?;
        }
        Ok(())
    }

    /// Removes a folder, or a link in its place. It is moved first, which fails while a program uses anything in it. Then all of it stays.
    pub async fn remove(folder: &Path) -> Result<()> {
        let gone = Temporary::new()?;
        let mut tries = 0;
        loop {
            match std::fs::rename(folder, gone.join("copy")) {
                Ok(()) => return Ok(()),
                // The copies can be on another disk.
                Err(e) if e.kind() == ErrorKind::CrossesDevices => {
                    let beside = folder.with_file_name(nb_core::new_id("removed"));
                    std::fs::rename(folder, &beside)?;
                    return Ok(std::fs::remove_dir_all(beside)?);
                }
                // NB Code's own Git and virus scanners are soon done.
                Err(_) if tries < 20 => tries += 1,
                Err(e) => return Err(e).with_context(|| format!("{} stays, because a program still uses it", folder.display())),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

/// Whether the history of other repositories would go with the copy at `top`. Git itself refuses then too.
async fn has_submodules(top: &Path) -> Result<bool> {
    if resolve_git_dir(top).await?.join("modules").read_dir().is_ok_and(|mut all| all.next().is_some()) {
        return Ok(true);
    }
    let listed = git_out(top, &["ls-files", "--stage", "-z"], GIT_FAST_TIMEOUT_SECS).await?;
    let mut inside = nul_separated(&listed).filter_map(|file| Some(file.strip_prefix("160000 ")?.split_once('\t')?.1));
    Ok(inside.any(|path| top.join(path).join(".git").symlink_metadata().is_ok()))
}

/// Lets Git know about copies whose folder is gone.
#[cfg(windows)]
async fn forget_copy(repo_root: &Path, _: &Path) {
    if let Err(e) = by_hand::forget_gone(repo_root).await {
        tracing::warn!("Git may still know copies that are gone: {e:#}");
    }
}

/// Lets Git know about copies whose folder is gone.
#[cfg(unix)]
async fn forget_copy(repo_root: &Path, top: &Path) {
    let folder = top.to_string_lossy();
    // From the sandbox, the folders of other copies can look as if they were gone.
    let is_inside = nb_core::git::runs_inside(repo_root).await.unwrap_or(true);
    let args = if is_inside { vec!["worktree", "remove", "--force", &*folder] } else { vec!["worktree", "prune"] };
    if !is_inside || !top.exists() {
        let _ = git_out(repo_root, &args, GIT_FAST_TIMEOUT_SECS).await;
    }
}

/// Removes a worktree whose branch was merged. git refuses when something in it was not committed.
pub async fn remove_merged_worktree(repo_root: &Path, worktree_path: &Path, branch: &str) -> Result<()> {
    if nb_core::inside::exists(worktree_path) {
        remove_copy(repo_root, &top_to_remove(worktree_path).await, false).await?;
    }
    delete_branch(repo_root, branch).await
}

/// Folders and files that a build or an install makes again. Git ignores them, and nobody misses them.
const MADE_AGAIN: [&str; 18] = [
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    ".next",
    ".nuxt",
    ".turbo",
    ".cache",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".gradle",
    "Pods",
    "coverage",
    ".DS_Store",
];

pub(crate) fn is_made_again(path: &str) -> bool {
    path.trim_end_matches('/').rsplit('/').next().is_some_and(|name| MADE_AGAIN.contains(&name))
}

/// Removes the folder of a worktree and keeps its branch, from which `restore_worktree` brings it back. `false` when
/// something in it is nowhere else: uncommitted work, commits outside its branch, or an ignored file such as `.env`,
/// unless `comes_again` says that it is brought along each time. `tidy_up` runs once it is sure that the folder may go.
pub async fn remove_idle_worktree(
    repo_root: &Path,
    worktree_path: &Path,
    branch: &str,
    comes_again: impl Fn(&Path) -> bool,
    tidy_up: impl Future<Output = ()>,
) -> Result<bool> {
    if current_branch(worktree_path).await? != branch.trim() {
        return Ok(false);
    }
    let left = git_out(worktree_path, &["status", "--porcelain=v1", "-z", "-unormal", "--ignored"], GIT_FAST_TIMEOUT_SECS).await?;
    let top = top_to_remove(worktree_path).await;
    let only_made_again =
        nul_separated(&left).all(|entry| entry.strip_prefix("!! ").is_some_and(|path| is_made_again(path) || comes_again(&top.join(path))));
    if !only_made_again {
        return Ok(false);
    }
    tidy_up.await;
    remove_copy(repo_root, &top, false).await?;
    crate::git_diff::invalidate_diff_cache(repo_root);
    Ok(true)
}

/// Throws away a worktree with everything in it, and its branch.
pub async fn discard_thread_worktree(repo_root: &Path, worktree_path: &Path, branch: &str) -> Result<()> {
    ensure_git_repo(repo_root).await?;

    if nb_core::inside::exists(worktree_path) {
        let top = top_to_remove(worktree_path).await;
        if let Err(e) = remove_copy(repo_root, &top, true).await
            && nb_core::inside::exists(worktree_path)
        {
            // A folder git no longer knows as a worktree. Only delete one that we made.
            if !worktree_path.starts_with(worktrees_base_dir()) {
                return Err(e);
            }
            #[cfg(windows)]
            by_hand::remove(worktree_path).await?;
            #[cfg(unix)]
            std::fs::remove_dir_all(worktree_path).with_context(|| format!("failed to remove worktree dir {}", worktree_path.display()))?;
        }
    }
    forget_copy(repo_root, worktree_path).await;
    delete_branch(repo_root, branch).await?;
    crate::git_diff::invalidate_diff_cache(repo_root);
    Ok(())
}

async fn delete_branch(repo_root: &Path, branch: &str) -> Result<()> {
    let clean_branch = branch.trim();
    if !clean_branch.is_empty() {
        let validated = validate_git_ref_name(clean_branch)?;
        if branch_exists(repo_root, &validated).await {
            let del = run_cmd("git", repo_root, &["branch", "-D", &validated], GIT_FAST_TIMEOUT_SECS).await?;
            if !del.success {
                bail!("failed to delete branch `{validated}`: {}", del.stderr.trim());
            }
            if nb_core::git::runs_inside(repo_root).await? {
                // There Git can't do this part itself. Most have no settings.
                let _ = nb_core::git::change_settings(repo_root, &[&["--remove-section", &format!("branch.{validated}")]]).await;
            }
        }
    }

    crate::git_diff::invalidate_diff_cache(repo_root);
    Ok(())
}

/// Where the work of a discarded worktree stays, so it can come back.
fn kept_ref(branch: &str) -> String {
    format!("refs/nb/discarded/{branch}")
}

async fn git_or_fail(cwd: &Path, args: &[&str]) -> Result<String> {
    let out = run_cmd("git", cwd, args, GIT_MUTATE_TIMEOUT_SECS).await?;
    if !out.success {
        bail!("{}", out.stderr.trim());
    }
    Ok(out.stdout.trim().to_string())
}

/// Keeps everything in a worktree, committed or not, as one commit on top of its branch.
pub async fn keep_thread_worktree(repo_root: &Path, worktree_path: &Path, branch: &str) -> Result<()> {
    let branch = validate_git_ref_name(branch)?;
    let tip = format!("refs/heads/{branch}");
    if !run_cmd("git", repo_root, &["show-ref", "--verify", "--quiet", &tip], GIT_FAST_TIMEOUT_SECS).await?.success {
        if nb_core::inside::exists(worktree_path) {
            bail!(
                "Git can't find the branch `{branch}`. Save what you need from {} and delete that folder, then try again.",
                worktree_path.display()
            );
        }
        return Ok(()); // Both are gone: nothing to keep.
    }
    // The project can be a folder inside the worktree: keep all of it.
    let top = git_try(worktree_path, &["rev-parse", "--show-toplevel"], GIT_FAST_TIMEOUT_SECS).await;
    let top = top.map_or(worktree_path.to_path_buf(), |top| PathBuf::from(top.trim_end_matches('\n')));
    let tree = match crate::checkpoints::capture_workspace_snapshot(&top).await? {
        Some(snapshot) => snapshot.tree_sha,
        None => format!("{tip}^{{tree}}"), // The folder is gone, the branch is all there is.
    };
    let message = "Everything in this worktree when it was discarded";
    let commit = [&NOT_KEPT[..], &["commit-tree", &tree, "-p", &tip, "-m", message]].concat();
    let kept = git_or_fail(repo_root, &commit).await?;
    git_or_fail(repo_root, &["update-ref", &kept_ref(&branch), &kept]).await?;
    Ok(())
}

/// Brings a worktree back: all of it after a discard, or its folder when only that is gone.
pub async fn restore_thread_worktree(repo_root: &Path, worktree_path: &Path, branch: &str) -> Result<()> {
    let branch = validate_git_ref_name(branch)?;
    let base = worktrees_base_dir();
    // A project inside a larger repository has its folder further down in the worktree.
    let folder = match worktree_path.strip_prefix(&base).ok().and_then(|rest| rest.components().next()) {
        Some(std::path::Component::Normal(name)) => base.join(name),
        _ => bail!("{} isn't in NB Code's worktree folder.", worktree_path.display()),
    };
    if folder.exists() {
        bail!("{} already exists.", folder.display());
    }
    forget_copy(repo_root, &folder).await;
    let tip = format!("refs/heads/{branch}");
    if git_try(repo_root, &["show-ref", "--verify", "--quiet", &tip], GIT_FAST_TIMEOUT_SECS).await.is_some() {
        return add_copy(repo_root, &folder, &branch, None).await;
    }
    let kept = kept_ref(&branch);
    add_copy(repo_root, &folder, &branch, Some(&kept)).await?;
    // What was not committed is not committed now either.
    git_or_fail(&folder, &["reset", "-q", "HEAD~1"]).await?;
    git_or_fail(repo_root, &["update-ref", "-d", &kept]).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nothing_first() -> Option<std::future::Ready<()>> {
        Some(std::future::ready(()))
    }
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("nb-twt-{label}-{pid}-{seq}"));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    async fn git_ok(cwd: &Path, args: &[&str]) -> String {
        let out = run_cmd("git", cwd, args, 60).await.expect("spawn git");
        assert!(out.success, "git {:?} in {} failed:\nstdout: {}\nstderr: {}", args, cwd.display(), out.stdout, out.stderr);
        out.stdout
    }

    async fn init_temp_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        git_ok(dir, &["init", "-b", "main"]).await;
        git_ok(dir, &["config", "user.name", "NB Test"]).await;
        git_ok(dir, &["config", "user.email", "nb-test@example.com"]).await;
        git_ok(dir, &["config", "core.autocrlf", "false"]).await;
        std::fs::write(dir.join("README.md"), "# Demo Repo\nline two\n").unwrap();
        git_ok(dir, &["add", "README.md"]).await;
        git_ok(dir, &["commit", "-m", "initial commit"]).await;
    }

    #[tokio::test]
    async fn work_that_git_cannot_keep_is_not_taken_for_none() {
        let sandbox = TempDirGuard::new("unkept");
        let repo = sandbox.path.join("repo");
        init_temp_repo(&repo).await;
        TEST_WORKTREES_ROOT
            .scope(sandbox.path.join("worktrees"), async {
                let created = create_thread_worktree(&repo, "thr_0011223344556688", "Work", None).await.unwrap();
                let folder = PathBuf::from(&created.worktree_path);
                std::fs::write(folder.join("page.txt"), "new\n").unwrap();
                let keep = async || keep_thread_worktree(&repo, &folder, &created.branch).await;

                // A power cut can leave the branch empty.
                let tip = repo.join(".git/refs/heads").join(&created.branch);
                let commit = std::fs::read(&tip).unwrap();
                std::fs::write(&tip, "").unwrap();
                let kept = keep().await;
                if kept.is_ok() {
                    discard_thread_worktree(&repo, &folder, &created.branch).await.unwrap();
                }
                assert_eq!(std::fs::read_to_string(folder.join("page.txt")).unwrap(), "new\n");
                assert!(kept.unwrap_err().to_string().contains(&created.branch));

                std::fs::write(&tip, commit).unwrap();
                keep().await.unwrap();
                std::fs::remove_dir_all(&folder).unwrap();
                std::fs::remove_file(&tip).unwrap();
                keep().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn work_that_git_cannot_count_is_never_reported_as_none() {
        let sandbox = TempDirGuard::new("uncounted");
        let repo = sandbox.path.join("repo");
        init_temp_repo(&repo).await;
        TEST_WORKTREES_ROOT
            .scope(sandbox.path.join("worktrees"), async {
                let created = create_thread_worktree(&repo, "thr_0011223344556677", "Work", None).await.unwrap();
                let folder = PathBuf::from(&created.worktree_path);
                std::fs::write(folder.join("page.txt"), "new\n").unwrap();
                git_ok(&folder, &["add", "-A"]).await;
                git_ok(&folder, &["commit", "-m", "a page"]).await;
                let look = async || inspect_thread_worktree(&repo, &folder, &created.branch, "HEAD").await;
                assert_eq!(look().await.unwrap().ahead, 1);

                // The project's own commit can't be read.
                let head = std::fs::read(repo.join(".git/HEAD")).unwrap();
                std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/nothing-here\n").unwrap();
                assert!(look().await.is_err());
                std::fs::write(repo.join(".git/HEAD"), head).unwrap();

                // The folder is there, but git can't open it.
                let moved = sandbox.path.join("moved");
                std::fs::rename(repo.join(".git"), &moved).unwrap();
                assert!(look().await.is_err());
                std::fs::rename(moved, repo.join(".git")).unwrap();

                std::fs::remove_dir_all(&folder).unwrap();
                assert!(!look().await.unwrap().exists);
            })
            .await;
    }

    #[test]
    fn slug_and_suffix_sanitization() {
        assert_eq!(slugify_title("Fix Auth Middleware!"), "fix-auth-middleware");
        assert_eq!(slugify_title("   !!!   "), "task");
        let long = slugify_title("this is an exceedingly long thread title for testing truncation");
        assert!(long.len() <= MAX_SLUG_LEN);
        assert!(!long.ends_with('-'));

        assert_eq!(short_thread_suffix("thr_a1b2c3d4e5f67890"), "e5f67890");
        assert_eq!(short_thread_suffix("thr_deadbeef"), "deadbeef");
        assert_eq!(short_thread_suffix("short").len(), 8);
        assert_eq!(short_thread_suffix("!!!").len(), 8);
        assert_ne!(short_thread_suffix("thread-001"), short_thread_suffix("thread-002"));
    }

    #[tokio::test]
    async fn create_inspect_merge_and_cleanup_lifecycle() {
        let sandbox = TempDirGuard::new("lifecycle");
        let repo = sandbox.path.join("repo");
        let wt_root = sandbox.path.join("worktrees");
        init_temp_repo(&repo).await;

        TEST_WORKTREES_ROOT
            .scope(wt_root.clone(), async {
                let created = create_thread_worktree(&repo, "thr_11223344aabbccdd", "Add Isolated Worktree Support", None)
                    .await
                    .expect("create_thread_worktree should succeed");

                assert_eq!(created.base_branch, "main");
                assert_eq!(created.branch, "nb/thr-add-isolated-worktree-su-aabbccdd");
                let wt_path = PathBuf::from(&created.worktree_path);
                assert!(wt_path.starts_with(&wt_root));
                assert_eq!(wt_path.file_name().and_then(|s| s.to_str()), Some("thr_aabbccdd"));
                assert!(wt_path.is_dir());

                // Edit tracked file AND add new untracked file inside the worktree.
                std::fs::write(wt_path.join("README.md"), "# Demo Repo\nline two\nadded in worktree\n").unwrap();
                std::fs::write(wt_path.join("feature.rs"), "pub fn hi() -> u32 {\n    42\n}\n").unwrap();

                // Main repo MUST remain completely untouched!
                assert!(!repo.join("feature.rs").exists());
                assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "# Demo Repo\nline two\n");
                assert!(git_ok(&repo, &["status", "--porcelain=v1"]).await.trim().is_empty());

                // Inspect live worktree status before committing.
                let st = inspect_thread_worktree(&repo, &wt_path, &created.branch, &created.base_branch).await.unwrap();
                assert!(st.exists);
                assert_eq!(st.branch, created.branch);
                assert_eq!(st.base_branch, "main");
                assert_eq!(st.ahead, 0);
                assert_eq!(st.behind, 0);
                assert_eq!(st.dirty_files, 2);
                assert_eq!(st.lines_added, 4); // +1 in README.md, +3 in feature.rs
                assert_eq!(st.lines_deleted, 0);
                assert!(st.changed_files.contains(&"README.md".to_string()));
                assert!(st.changed_files.contains(&"feature.rs".to_string()));

                // Merge with auto-commit + cleanup enabled.
                let merged = merge_thread_worktree(
                    &repo,
                    &wt_path,
                    &created.branch,
                    &created.base_branch,
                    false,
                    Some("feat: merge isolated worktree"),
                    nothing_first(),
                )
                .await
                .expect("merge_thread_worktree should succeed");

                assert!(merged.ok, "unexpected merge failure: {}", merged.summary);
                assert!(merged.merged_commit.is_some());
                assert!(merged.conflicts.is_empty());
                assert!(merged.cleaned_up);

                // Main repo now has both changes, worktree directory is gone, branch is deleted.
                assert_eq!(std::fs::read_to_string(repo.join("feature.rs")).unwrap(), "pub fn hi() -> u32 {\n    42\n}\n");
                assert!(std::fs::read_to_string(repo.join("README.md")).unwrap().contains("added in worktree"));
                assert!(!wt_path.exists());
                let branches = git_ok(&repo, &["branch", "--list", &created.branch]).await;
                assert!(branches.trim().is_empty());

                // Inspect after cleanup reports exists == false cleanly.
                let after = inspect_thread_worktree(&repo, &wt_path, &created.branch, &created.base_branch).await.unwrap();
                assert!(!after.exists);
            })
            .await;
    }

    #[tokio::test]
    async fn merge_conflict_aborts_cleanly_for_noff_and_squash() {
        let sandbox = TempDirGuard::new("conflict");
        let repo = sandbox.path.join("repo");
        let wt_root = sandbox.path.join("worktrees");
        init_temp_repo(&repo).await;

        TEST_WORKTREES_ROOT
            .scope(wt_root.clone(), async {
                let created = create_thread_worktree(&repo, "thr_99887766", "Conflict Test", Some("main")).await.unwrap();
                let wt_path = PathBuf::from(&created.worktree_path);

                // Conflicting change in worktree
                std::fs::write(wt_path.join("README.md"), "# Worktree Version\n").unwrap();
                git_ok(&wt_path, &["add", "README.md"]).await;
                git_ok(&wt_path, &["commit", "-m", "worktree edit"]).await;

                // Conflicting change in main repo
                std::fs::write(repo.join("README.md"), "# Main Version\n").unwrap();
                git_ok(&repo, &["add", "README.md"]).await;
                git_ok(&repo, &["commit", "-m", "main edit"]).await;

                let st = inspect_thread_worktree(&repo, &wt_path, &created.branch, &created.base_branch).await.unwrap();
                assert_eq!(st.ahead, 1);
                assert_eq!(st.behind, 1);
                assert_eq!(st.dirty_files, 0);

                // 1. Standard --no-ff merge conflicts and aborts cleanly.
                let res = merge_thread_worktree(&repo, &wt_path, &created.branch, &created.base_branch, false, None, nothing_first())
                    .await
                    .unwrap();
                assert!(!res.ok);
                assert_eq!(res.conflicts, vec!["README.md".to_string()]);
                assert!(!res.cleaned_up);
                assert!(wt_path.is_dir());
                assert!(git_ok(&repo, &["status", "--porcelain=v1"]).await.trim().is_empty());
                assert!(has_in_progress_git_op(&repo).await.unwrap().is_none());
                assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "# Main Version\n");

                // 2. Squash merge also reports conflict and leaves main repo 100% clean.
                let sq_res = merge_thread_worktree(
                    &repo,
                    &wt_path,
                    &created.branch,
                    &created.base_branch,
                    true,
                    Some("should abort"),
                    nothing_first(),
                )
                .await
                .unwrap();
                assert!(!sq_res.ok);
                assert_eq!(sq_res.conflicts, vec!["README.md".to_string()]);
                assert!(!sq_res.cleaned_up);
                assert!(git_ok(&repo, &["status", "--porcelain=v1"]).await.trim().is_empty());
                assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "# Main Version\n");

                // 3. Explicit discard cleans up worktree & branch.
                discard_thread_worktree(&repo, &wt_path, &created.branch).await.unwrap();
                assert!(!wt_path.exists());
                let branches = git_ok(&repo, &["branch", "--list", &created.branch]).await;
                assert!(branches.trim().is_empty());
            })
            .await;
    }

    #[tokio::test]
    async fn squash_merge_collapses_multiple_commits_and_cleans_up() {
        let sandbox = TempDirGuard::new("squash");
        let repo = sandbox.path.join("repo");
        let wt_root = sandbox.path.join("worktrees");
        init_temp_repo(&repo).await;

        TEST_WORKTREES_ROOT
            .scope(wt_root.clone(), async {
                let created = create_thread_worktree(&repo, "thr_55443322", "Squash Feature", None).await.unwrap();
                let wt_path = PathBuf::from(&created.worktree_path);

                std::fs::write(wt_path.join("one.txt"), "one\n").unwrap();
                git_ok(&wt_path, &["add", "one.txt"]).await;
                git_ok(&wt_path, &["commit", "-m", "commit 1"]).await;

                std::fs::write(wt_path.join("two.txt"), "two\n").unwrap();
                git_ok(&wt_path, &["add", "two.txt"]).await;
                git_ok(&wt_path, &["commit", "-m", "commit 2"]).await;

                let before_count: usize = git_ok(&repo, &["rev-list", "--count", "HEAD"]).await.trim().parse().unwrap();

                let merged = merge_thread_worktree(
                    &repo,
                    &wt_path,
                    &created.branch,
                    &created.base_branch,
                    true,
                    Some("feat: squashed two commits"),
                    nothing_first(),
                )
                .await
                .unwrap();

                assert!(merged.ok, "unexpected squash failure: {}", merged.summary);
                assert!(merged.cleaned_up);
                assert!(!wt_path.exists());
                assert!(repo.join("one.txt").is_file());
                assert!(repo.join("two.txt").is_file());

                let after_count: usize = git_ok(&repo, &["rev-list", "--count", "HEAD"]).await.trim().parse().unwrap();
                assert_eq!(after_count, before_count + 1);
                let subject = git_ok(&repo, &["log", "-1", "--pretty=%s"]).await;
                assert_eq!(subject.trim(), "feat: squashed two commits");
            })
            .await;
    }

    #[tokio::test]
    async fn a_discarded_worktree_comes_back_with_its_commits_and_files() {
        let sandbox = TempDirGuard::new("restore");
        let repo = sandbox.path.join("repo");
        init_temp_repo(&repo).await;
        with_test_worktrees_root(sandbox.path.join("worktrees"), async {
            let made = create_thread_worktree(&repo, "thr_12345678", "Work", None).await.unwrap();
            let (worktree, branch) = (PathBuf::from(made.worktree_path), made.branch);
            std::fs::write(worktree.join("done.txt"), "committed\n").unwrap();
            git_ok(&worktree, &["add", "."]).await;
            git_ok(&worktree, &["commit", "-qm", "done"]).await;
            std::fs::write(worktree.join("ideas é.txt"), "not committed\n").unwrap();

            keep_thread_worktree(&repo, &worktree, &branch).await.unwrap();
            discard_thread_worktree(&repo, &worktree, &branch).await.unwrap();
            assert!(!worktree.exists());

            restore_thread_worktree(&repo, &worktree, &branch).await.unwrap();
            assert_eq!(std::fs::read_to_string(worktree.join("ideas é.txt")).unwrap(), "not committed\n");
            assert_eq!(git_ok(&worktree, &["log", "-1", "--format=%s"]).await.trim(), "done");
            assert_eq!(git_ok(&worktree, &["status", "--porcelain", "-z"]).await, "?? ideas é.txt\0");
            assert!(git_ok(&repo, &["for-each-ref", "refs/nb"]).await.is_empty());
            assert!(restore_thread_worktree(&repo, &worktree, &branch).await.is_err(), "never over an existing folder");
            assert!(restore_thread_worktree(&repo, &sandbox.path.join("elsewhere"), &branch).await.is_err());

            // Somebody deleted the folder by hand: the branch still has the commits.
            std::fs::remove_dir_all(&worktree).unwrap();
            restore_thread_worktree(&repo, &worktree, &branch).await.unwrap();
            std::fs::remove_dir_all(&worktree).unwrap();
            keep_thread_worktree(&repo, &worktree, &branch).await.unwrap();
            discard_thread_worktree(&repo, &worktree, &branch).await.unwrap();
            restore_thread_worktree(&repo, &worktree, &branch).await.unwrap();
            assert_eq!(std::fs::read_to_string(worktree.join("done.txt")).unwrap(), "committed\n");
        })
        .await;
    }

    /// A repository on `main` with a worktree for a thread, whose branch and folder come with it.
    async fn repo_with_worktree(sandbox: &TempDirGuard, project: &str) -> (PathBuf, CreatedThreadWorktree) {
        let repo = sandbox.path.join("repo");
        init_temp_repo(&repo).await;
        let folder = repo.join(project);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("app.txt"), "app\n").unwrap();
        git_ok(&repo, &["add", "-A"]).await;
        git_ok(&repo, &["commit", "-m", "app"]).await;
        let created = create_thread_worktree(&folder, "thr_0a1b2c3d", "Odd files", None).await.unwrap();
        (folder, created)
    }

    #[tokio::test]
    async fn a_merge_keeps_every_file_and_the_branch_the_project_was_on() {
        let sandbox = TempDirGuard::new("odd-files");
        with_test_worktrees_root(sandbox.path.join("worktrees"), async {
            let (project, wt) = repo_with_worktree(&sandbox, "packages/web").await;
            let folder = PathBuf::from(&wt.worktree_path);
            assert!(folder.ends_with("packages/web") && folder.join("app.txt").is_file());
            // Settings of the user that hide new files and quote unusual names.
            git_ok(&project, &["config", "status.showUntrackedFiles", "no"]).await;
            git_ok(&project, &["checkout", "-b", "mine"]).await;

            #[cfg(unix)]
            let names = ["[...slug].tsx", "naïve ünï.txt", "a -> b.txt", "\"quoted\".txt", "new\nline.txt"];
            #[cfg(windows)]
            let names = ["[...slug].tsx", "naïve ünï.txt"];
            for name in names {
                std::fs::write(folder.join(name), [0u8, 159, 146, 150]).unwrap();
            }
            git_ok(&folder, &["mv", "app.txt", "renamed app.txt"]).await;

            let status = inspect_thread_worktree(&project, &folder, &wt.branch, &wt.base_branch).await.unwrap();
            assert_eq!(status.dirty_files, names.len() + 1);
            for name in names {
                assert!(status.changed_files.contains(&format!("packages/web/{name}")), "{:?}", status.changed_files);
            }

            let merged = merge_thread_worktree(&project, &folder, &wt.branch, &wt.base_branch, false, None, nothing_first()).await.unwrap();
            assert!(merged.ok && merged.cleaned_up, "{}", merged.summary);
            assert_eq!(current_branch(&project).await.unwrap(), "mine");
            git_ok(&project, &["checkout", "main"]).await;
            for name in names {
                assert_eq!(std::fs::read(project.join(name)).unwrap(), [0u8, 159, 146, 150]);
            }
            assert!(project.join("renamed app.txt").is_file() && !project.join("app.txt").exists());
        })
        .await;
    }

    #[tokio::test]
    async fn a_merge_into_a_branch_that_only_origin_has_is_kept() {
        let sandbox = TempDirGuard::new("origin-only");
        let (origin, repo) = (sandbox.path.join("origin"), sandbox.path.join("repo"));
        init_temp_repo(&origin).await;
        git_ok(&origin, &["branch", "release"]).await;
        git_ok(&sandbox.path, &["clone", "-q", "origin", "repo"]).await;
        git_ok(&repo, &["config", "user.name", "NB Test"]).await;
        git_ok(&repo, &["config", "user.email", "nb-test@example.com"]).await;
        TEST_WORKTREES_ROOT
            .scope(sandbox.path.join("worktrees"), async {
                // The second time, the branch is there.
                for (id, file) in [("thr_00112233445566aa", "one.txt"), ("thr_00112233445566bb", "two.txt")] {
                    let created = create_thread_worktree(&repo, id, file, Some("origin/release")).await.unwrap();
                    let folder = PathBuf::from(&created.worktree_path);
                    std::fs::write(folder.join(file), "new\n").unwrap();
                    let merged = merge_thread_worktree(&repo, &folder, &created.branch, "origin/release", false, None, nothing_first())
                        .await
                        .unwrap();
                    assert!(merged.ok, "{}", merged.summary);
                    assert_eq!(git_ok(&repo, &["show", &format!("release:{file}")]).await, "new\n");
                    assert_eq!(current_branch(&repo).await.unwrap(), "main");
                }
            })
            .await;
    }

    #[tokio::test]
    async fn a_merge_without_a_git_name_says_how_to_set_one() {
        let sandbox = TempDirGuard::new("no-name");
        with_test_worktrees_root(sandbox.path.join("worktrees"), async {
            let (project, wt) = repo_with_worktree(&sandbox, "").await;
            for (key, value) in [("user.name", ""), ("user.email", ""), ("user.useConfigOnly", "true")] {
                git_ok(&project, &["config", key, value]).await;
            }
            let folder = PathBuf::from(&wt.worktree_path);
            std::fs::write(folder.join("work.txt"), "work").unwrap();
            let failed = merge_thread_worktree(&project, &folder, &wt.branch, "main", false, None, nothing_first()).await.unwrap_err();
            assert!(failed.to_string().contains("git config --global user.name"), "{failed}");
            assert!(folder.join("work.txt").is_file());
        })
        .await;
    }

    #[tokio::test]
    async fn a_merge_does_not_leave_work_in_another_repository_behind() {
        let sandbox = TempDirGuard::new("submodule");
        with_test_worktrees_root(sandbox.path.join("worktrees"), async {
            let library = sandbox.path.join("library");
            init_temp_repo(&library).await;
            let repo = sandbox.path.join("repo");
            init_temp_repo(&repo).await;
            let local = ["-c", "protocol.file.allow=always", "submodule", "--quiet"];
            git_ok(&repo, &[&local[..], &["add", &library.to_string_lossy(), "library"]].concat()).await;
            git_ok(&repo, &["commit", "-m", "library"]).await;
            let wt = create_thread_worktree(&repo, "thr_0a1b2c3d", "Library", None).await.unwrap();
            let folder = PathBuf::from(&wt.worktree_path);
            git_ok(&folder, &[&local[..], &["update", "--init"]].concat()).await;
            std::fs::write(folder.join("library/draft.txt"), "draft").unwrap();
            std::fs::write(folder.join("work.txt"), "work").unwrap();

            let merge = || merge_thread_worktree(&repo, &folder, &wt.branch, "main", false, None, nothing_first());
            let refused = merge().await.unwrap();
            assert!(!refused.ok && refused.summary.contains("the submodule `library` has changes"), "{}", refused.summary);
            assert!(!repo.join("work.txt").exists());

            std::fs::remove_file(folder.join("library/draft.txt")).unwrap();
            init_temp_repo(&folder.join("cloned")).await;
            let refused = merge().await.unwrap();
            assert!(!refused.ok && refused.summary.contains("`cloned` is a Git repository of its own"), "{}", refused.summary);

            std::fs::remove_dir_all(folder.join("cloned/.git")).unwrap();
            let merged = merge().await.unwrap();
            assert!(merged.ok, "{}", merged.summary);
            assert!(repo.join("work.txt").is_file() && repo.join("cloned").read_dir().unwrap().next().is_some());
            // git keeps a worktree with a submodule, which may hold commits that are nowhere else.
            assert!(!merged.cleaned_up && folder.is_dir());
        })
        .await;
    }

    #[tokio::test]
    async fn work_on_another_branch_is_not_left_behind_by_a_merge() {
        let sandbox = TempDirGuard::new("other-branch");
        with_test_worktrees_root(sandbox.path.join("worktrees"), async {
            let (project, wt) = repo_with_worktree(&sandbox, "").await;
            let folder = PathBuf::from(&wt.worktree_path);
            git_ok(&folder, &["checkout", "-b", "agents-own-branch"]).await;
            std::fs::write(folder.join("work.txt"), "work").unwrap();
            let refused = merge_thread_worktree(&project, &folder, &wt.branch, "main", false, None, nothing_first()).await.unwrap();
            assert!(!refused.ok && refused.summary.contains("agents-own-branch"), "{}", refused.summary);
            assert!(folder.join("work.txt").is_file());
        })
        .await;
    }

    #[tokio::test]
    async fn a_deleted_worktree_folder_comes_back_from_its_branch() {
        let sandbox = TempDirGuard::new("restore");
        with_test_worktrees_root(sandbox.path.join("worktrees"), async {
            let (project, wt) = repo_with_worktree(&sandbox, "packages/web").await;
            let folder = PathBuf::from(&wt.worktree_path);
            std::fs::write(folder.join("app.txt"), "changed\n").unwrap();
            git_ok(&folder, &["commit", "-am", "change"]).await;
            std::fs::remove_dir_all(sandbox.path.join("worktrees")).unwrap();

            restore_worktree(&project, &folder, &wt.branch).await.unwrap();
            assert_eq!(std::fs::read_to_string(folder.join("app.txt")).unwrap(), "changed\n");
            assert!(restore_worktree(&project, &sandbox.path.join("worktrees/gone"), "nb/no-such-branch").await.is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn only_a_folder_with_nothing_of_its_own_is_tidied_away() {
        let sandbox = TempDirGuard::new("tidy");
        with_test_worktrees_root(sandbox.path.join("worktrees"), async {
            let (project, wt) = repo_with_worktree(&sandbox, "").await;
            let folder = PathBuf::from(&wt.worktree_path);
            let tidy = || remove_idle_worktree(&project, &folder, &wt.branch, |_| false, async {});
            std::fs::write(folder.join(".gitignore"), "node_modules\n.env\n").unwrap();
            assert!(!tidy().await.unwrap(), "work that is not committed");
            git_ok(&folder, &["add", "-A"]).await;
            git_ok(&folder, &["commit", "-m", "ignore"]).await;
            std::fs::create_dir(folder.join("node_modules")).unwrap();
            std::fs::write(folder.join("node_modules/x.js"), "").unwrap();
            std::fs::write(folder.join(".env"), "KEY=1").unwrap();
            assert!(!tidy().await.unwrap(), "an ignored file that no build makes again");
            std::fs::remove_file(folder.join(".env")).unwrap();
            git_ok(&folder, &["checkout", "--detach"]).await;
            assert!(!tidy().await.unwrap(), "commits here may be on no branch");
            git_ok(&folder, &["checkout", &wt.branch]).await;

            assert!(tidy().await.unwrap() && !folder.exists());
            restore_worktree(&project, &folder, &wt.branch).await.unwrap();
            assert!(folder.join(".gitignore").is_file(), "the next message brings it back");
        })
        .await;
    }

    #[tokio::test]
    async fn a_copy_that_another_git_is_just_making_stops_no_other() {
        let sandbox = TempDirGuard::new("early");
        with_test_worktrees_root(sandbox.path.join("worktrees"), async {
            let (project, wt) = repo_with_worktree(&sandbox, "").await;
            let name = Path::new(&wt.worktree_path).file_name().unwrap();
            let file = project.join(".git/worktrees").join(name).join("commondir");
            let whole = std::fs::read(&file).unwrap();
            let making = || create_thread_worktree(&project, "thr_8899aabbccddeeff", "Next", None);

            std::fs::write(&file, "").unwrap();
            assert!(making().await.is_err_and(|e| e.to_string().contains("commondir")), "one that stays like that is told");
            let branches = || std::fs::read_dir(project.join(".git/refs/heads/nb")).unwrap().count();
            let before = branches();
            let written = async {
                // The first try makes the branch and then fails. Until the file is written, nothing can delete it.
                while branches() == before {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                tokio::time::sleep(Duration::from_millis(600)).await;
                std::fs::write(&file, &whole).unwrap();
            };
            let (made, ()) = tokio::join!(making(), written);
            assert!(Path::new(&made.unwrap().worktree_path).join("README.md").is_file());
        })
        .await;
    }

    #[tokio::test]
    async fn discarding_only_deletes_folders_made_for_worktrees() {
        let sandbox = TempDirGuard::new("discard");
        with_test_worktrees_root(sandbox.path.join("worktrees"), async {
            let (project, wt) = repo_with_worktree(&sandbox, "").await;
            let other = sandbox.path.join("my folder");
            std::fs::create_dir(&other).unwrap();
            std::fs::write(other.join("keep.txt"), "keep").unwrap();
            let (theirs, locked) = (sandbox.path.join("theirs"), sandbox.path.join("locked"));
            init_temp_repo(&theirs).await;
            std::fs::create_dir(theirs.join("part")).unwrap();
            git_ok(&project, &["worktree", "add", "--lock", "-b", "locked", &locked.to_string_lossy()]).await;
            for folder in [&other, &theirs, &theirs.join("part"), &project, &locked] {
                assert!(discard_thread_worktree(&project, folder, &wt.branch).await.is_err(), "{}", folder.display());
                assert!(folder.is_dir(), "{}", folder.display());
            }
            assert!(other.join("keep.txt").is_file());
            assert!(theirs.join(".git").is_dir() && project.join(".git").is_dir() && locked.join(".git").is_file());
            assert!(branch_exists(&project, &wt.branch).await);
        })
        .await;
    }
}
