//! What changed in a project, seen four ways: not committed yet, by one reply, on the whole branch, or in one
//! commit. The list of files comes first and the text of a file only when someone looks at it, so thousands of
//! changed files open as fast as three.

use crate::api::{fail, resolve_git_target_root};
use crate::git_diff::{
    DIFF, DiffHunk, LeftOut, changed_files, git_list_branches, git_read, is_merging, left_out, new_files, parse_hunk_header,
    parse_unified_hunks, patches_by_file, repo_top, section_path, stats_by_file, untracked_entry,
};
use crate::orchestrator::AppState;
use anyhow::{Context, Result, bail};
use axum::Json;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use nb_core::inside;
use nb_core::{Project, Thread};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};

/// Text of one file's changes that is sent to the page.
const MOST_OF_A_FILE: usize = 8 * 1024 * 1024;
/// How much of the new files is read to count their lines.
const MOST_COUNTED: u64 = 512 * 1024 * 1024;
/// How much of the new files one search reads. There is a search for every pause in typing.
const MOST_SEARCHED: usize = 128 * 1024 * 1024;
const FIND_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Uncommitted,
    /// The reply after this checkpoint, or the last one.
    Reply(Option<String>),
    Branch,
    Commit(String),
}

impl Source {
    pub fn parse(text: Option<&str>) -> Result<Self> {
        let text = text.unwrap_or_default();
        Ok(match text.split_once(':').unwrap_or((text, "")) {
            ("" | "uncommitted", "") => Self::Uncommitted,
            ("reply", "") => Self::Reply(None),
            ("reply", id) => Self::Reply(Some(id.to_string())),
            ("branch", "") => Self::Branch,
            ("commit", sha) if sha.len() >= 4 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()) => Self::Commit(sha.to_string()),
            _ => bail!("Unknown changes: {text}"),
        })
    }
}

/// Where to look: a project's folder, or a thread's own copy of it.
pub struct Place {
    pub root: PathBuf,
    pub project: Project,
    pub thread: Option<Thread>,
}

pub fn place(state: &AppState, project_id: &str, thread_id: Option<&str>) -> Option<Place> {
    let project = state.store.get_project(project_id).ok()??;
    let root = resolve_git_target_root(state, &project, thread_id);
    let thread = thread_id.and_then(|id| state.store.get_thread(id).ok()?);
    Some(Place { root, project, thread })
}

/// Two states of the files.
struct Span {
    from: String,
    /// Missing: the files as they are now, new ones included.
    to: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct FileChange {
    pub path: String,
    /// The name before a rename.
    pub old_path: Option<String>,
    /// Git's letters: "M", "A", "D", "R", or "??" for a new file git doesn't know.
    pub status: String,
    pub staged: bool,
    pub unstaged: bool,
    /// Both sides of a merge changed it and nobody has chosen yet.
    pub conflict: bool,
    pub binary: bool,
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Changes {
    /// Top folder of the repository. File paths are relative to it.
    pub root: String,
    /// The project's folder in the repository, ending in a slash. Empty at the top.
    pub folder: String,
    pub branch: String,
    pub head_sha: String,
    /// What a branch is compared with.
    pub base: Option<String>,
    pub total_additions: usize,
    pub total_deletions: usize,
    pub staged_count: usize,
    pub unstaged_count: usize,
    pub files: Vec<FileChange>,
    /// Why the changes could not be read. Without this an empty list means nothing changed.
    pub problem: Option<String>,
    pub not_a_repo: bool,
    /// A merge waits for its commit. Unstaging everything would end it.
    pub merging: bool,
    #[serde(flatten)]
    pub left_out: LeftOut,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct FilePatch {
    /// The whole change, when it can't be staged in parts.
    pub patch: String,
    pub hunks: Vec<DiffHunk>,
    pub binary: bool,
    /// `patch` or `hunks` leaves some of the change out.
    pub truncated: bool,
}

/// Which files changed since the last commit.
pub async fn uncommitted(root: &Path) -> Changes {
    match list(root, None, false).await {
        Ok(changes) => changes,
        Err(error) => unreadable(root, &error).await,
    }
}

async fn unreadable(root: &Path, error: &anyhow::Error) -> Changes {
    let reason = format!("{error:#}");
    let not_a_repo = reason.contains("not a git repository");
    let left_out = left_out(root).await;
    Changes {
        root: root.display().to_string(),
        problem: Some(if not_a_repo { "This folder isn't a Git repository.".into() } else { reason }),
        not_a_repo,
        left_out,
        ..Default::default()
    }
}

/// The branch this one came from, as people call it, and the commit where they parted.
pub async fn branch_start(root: &Path, thread: Option<&Thread>) -> Result<(String, String)> {
    let branches = git_list_branches(root).await?;
    let base = thread.and_then(|thread| thread.worktree_base_branch.clone()).or(branches.default_branch);
    let base = base.context("NB Code can't tell which branch this one came from.")?;
    let base = base.strip_prefix("origin/").unwrap_or(&base);
    let mut start: Option<(String, String)> = None;
    for (name, full) in
        [(format!("origin/{base}"), format!("refs/remotes/origin/{base}")), (base.to_string(), format!("refs/heads/{base}"))]
    {
        if name == branches.current {
            continue; // Compared with itself, a branch has nothing.
        }
        let Ok(common) = git_read(root, &["merge-base", "HEAD", &full]).await else { continue };
        let common = common.trim().to_string();
        // The later one: with an outdated copy of the base, other people's work would look like part of this branch.
        let later = match &start {
            Some((_, other)) => *other != common && git_read(root, &["merge-base", "--is-ancestor", other, &common]).await.is_ok(),
            None => true,
        };
        if later {
            start = Some((if branches.current == base { name } else { base.to_string() }, common));
        }
    }
    start.with_context(|| format!("There is nothing to compare {} with yet.", branches.current))
}

/// The two states a source compares, and the name of the branch it starts from. No states for changes that
/// aren't committed, which are staged and not staged at once.
async fn span(state: &AppState, place: &Place, source: &Source) -> Result<(Option<Span>, Option<String>)> {
    Ok(match source {
        Source::Uncommitted => (None, None),
        Source::Branch => {
            let (base, from) = branch_start(&place.root, place.thread.as_ref()).await?;
            (Some(Span { from, to: None }), Some(base))
        }
        Source::Commit(sha) => {
            let parent = git_read(&place.root, &["rev-parse", "--verify", "--quiet", &format!("{sha}^")]).await;
            let from = match parent {
                Ok(parent) => parent,
                // The first commit is compared with nothing.
                Err(_) => git_read(&place.root, &["hash-object", "-t", "tree", "--stdin"]).await?,
            };
            (Some(Span { from: from.trim().to_string(), to: Some(sha.clone()) }), None)
        }
        Source::Reply(id) => {
            let thread = place.thread.as_ref().context("Open a chat to see what its replies changed.")?;
            let replies = state.store.list_replies(&thread.id, 200)?;
            let at = replies.iter().position(|reply| id.as_ref().is_none_or(|id| reply.id == *id));
            let at = at.context("This reply changed nothing that NB Code could record.")?;
            let to = match (&replies[at].after_tree, at) {
                (Some(tree), _) => tree.clone(),
                (None, 0) => crate::checkpoints::quick_tree(&place.root, false).await?,
                // Never recorded, so up to where the next reply began.
                (None, _) => replies[at - 1].before_tree.clone(),
            };
            (Some(Span { from: replies[at].before_tree.clone(), to: Some(to) }), None)
        }
    })
}

fn diff_args<'a>(span: Option<&'a Span>, ignore_whitespace: bool, extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["--literal-pathspecs"];
    args.extend(DIFF);
    if ignore_whitespace {
        args.push("--ignore-all-space");
    }
    args.extend(extra);
    if let Some(span) = span {
        args.push(&span.from);
        args.extend(span.to.as_deref());
    }
    args.push("--");
    args
}

async fn list(root: &Path, span: Option<&Span>, ignore_whitespace: bool) -> Result<Changes> {
    let top = repo_top(root).await?;
    let (mut files, folder, branch, head, merging, left_out) = tokio::join!(
        async {
            match span {
                Some(span) => compared_files(&top, span, ignore_whitespace).await,
                None => uncommitted_files(&top, ignore_whitespace).await,
            }
        },
        git_read(root, &["rev-parse", "--show-prefix"]),
        git_read(&top, &["branch", "--show-current"]),
        git_read(&top, &["rev-parse", "--short", "HEAD"]),
        is_merging(&top),
        left_out(root),
    );
    if let Ok(files) = &mut files {
        files.sort_by(|a, b| a.path.cmp(&b.path));
    }
    let files = files.map_err(|error| match span {
        Some(_) if format!("{error:#}").contains("bad object") => anyhow::anyhow!("These changes are no longer kept in the repository."),
        _ => error,
    })?;
    Ok(Changes {
        root: top.display().to_string(),
        folder: folder?.trim_end_matches('\n').to_string(),
        branch: branch.unwrap_or_default().trim().to_string(),
        head_sha: head.unwrap_or_default().trim().to_string(),
        total_additions: files.iter().map(|file| file.additions).sum(),
        total_deletions: files.iter().map(|file| file.deletions).sum(),
        staged_count: files.iter().filter(|file| file.staged).count(),
        unstaged_count: files.iter().filter(|file| file.unstaged).count(),
        files,
        merging,
        left_out,
        ..Default::default()
    })
}

async fn uncommitted_files(top: &Path, ignore_whitespace: bool) -> Result<Vec<FileChange>> {
    let has_head = git_read(top, &["rev-parse", "--verify", "--quiet", "HEAD"]).await.is_ok();
    // Before the first commit there is nothing to compare with but the empty index.
    let args = diff_args(None, ignore_whitespace, &[if has_head { "HEAD" } else { "--cached" }, "--numstat", "-z"]);
    let (changed, stats) = tokio::join!(changed_files(top), git_read(top, &args));
    // Git counts nothing at all when it can't read one of the files. The list is right without the counts.
    let stats = stats_by_file(&stats.unwrap_or_default());
    let files = changed?.into_iter().map(|file| {
        let (untracked, conflict) = (file.untracked(), file.conflict());
        let (additions, deletions, binary) = stats.get(&file.path).copied().unwrap_or_default();
        FileChange {
            status: format!("{}{}", file.index, file.worktree).trim().to_string(),
            staged: !untracked && !conflict && file.index != ' ',
            unstaged: untracked || conflict || file.worktree != ' ',
            path: file.path,
            old_path: file.old_path,
            conflict,
            binary,
            additions,
            deletions,
        }
    });
    measured(top, files.collect()).await
}

async fn compared_files(top: &Path, span: &Span, ignore_whitespace: bool) -> Result<Vec<FileChange>> {
    let how_much = diff_args(Some(span), ignore_whitespace, &["--raw", "--numstat", "-z"]);
    let only_which = diff_args(Some(span), ignore_whitespace, &["--raw", "-z"]);
    let which = async {
        match git_read(top, &how_much).await {
            // One file that can't be read, see `uncommitted_files`.
            Err(_) => git_read(top, &only_which).await,
            read => read,
        }
    };
    let (raw, new) = tokio::join!(which, async {
        match span.to {
            None => new_files(top, &[]).await,
            Some(_) => Ok(Vec::new()),
        }
    });
    let mut files = listed_files(&raw?);
    files.extend(new?.into_iter().map(|path| FileChange { path, status: "??".into(), ..Default::default() }));
    measured(top, files).await
}

/// Reads `git diff --raw --numstat -z`: first how every file changed, then how many lines.
fn listed_files(raw: &str) -> Vec<FileChange> {
    let mut files = Vec::new();
    let mut entries = raw.split('\0');
    let mut counts = String::new();
    while let Some(entry) = entries.next() {
        let Some(meta) = entry.strip_prefix(':') else {
            counts = std::iter::once(entry).chain(entries).collect::<Vec<_>>().join("\0");
            break;
        };
        // A similarity follows the letter of a rename.
        let status: String = meta.rsplit(' ').next().unwrap_or_default().chars().take(1).collect();
        let old_path = if matches!(status.as_str(), "R" | "C") { entries.next().map(String::from) } else { None };
        let path = entries.next().unwrap_or_default().to_string();
        files.push(FileChange { path, old_path, status, ..Default::default() });
    }
    let stats = stats_by_file(&counts);
    for file in &mut files {
        (file.additions, file.deletions, file.binary) = stats.get(&file.path).copied().unwrap_or_default();
    }
    files
}

/// Counts the lines of new files, which git leaves out.
async fn measured(top: &Path, mut files: Vec<FileChange>) -> Result<Vec<FileChange>> {
    let top = top.to_path_buf();
    Ok(tokio::task::spawn_blocking(move || {
        let mut room = MOST_COUNTED;
        for file in files.iter_mut().filter(|file| file.status == "??") {
            (file.additions, file.binary) = lines_of(&top.join(&file.path), &mut room).unwrap_or_default();
        }
        files
    })
    .await?)
}

/// How many lines a file has, and whether it isn't text.
fn lines_of(path: &Path, room: &mut u64) -> std::io::Result<(usize, bool)> {
    let place = inside::place_of_link(path)?;
    if place.link().is_some() {
        return Ok((1, false));
    }
    let file = place.open()?;
    if !file.metadata()?.is_file() {
        return Ok((0, false));
    }
    let mut file = file.take(*room);
    let mut part = vec![0; 64 * 1024];
    let (mut lines, mut last) = (0, b'\n');
    loop {
        let read = file.read(&mut part)?;
        if read == 0 {
            return Ok((lines + usize::from(last != b'\n'), false));
        }
        *room -= read as u64;
        if lines == 0 && part[..read.min(8000)].contains(&0) {
            return Ok((0, true));
        }
        lines += part[..read].iter().filter(|byte| **byte == b'\n').count();
        last = part[read - 1];
    }
}

/// The text of the changes to `paths`. A renamed file needs its earlier name among them too.
async fn patches(root: &Path, span: Option<&Span>, paths: &[String], ignore_whitespace: bool) -> Result<HashMap<String, FilePatch>> {
    let top = &repo_top(root).await?;
    let read = |span: Option<&'_ Span>, extra: &'static [&'static str]| {
        let args: Vec<String> =
            diff_args(span, ignore_whitespace, extra).into_iter().map(String::from).chain(paths.iter().cloned()).collect();
        async move {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            Ok::<_, anyhow::Error>(patches_by_file(&git_read(top, &args).await?, MOST_OF_A_FILE))
        }
    };
    let mut found: HashMap<String, FilePatch> = HashMap::new();
    let whole = |(text, truncated): (String, bool)| FilePatch { binary: is_binary(&text), patch: text, truncated, ..Default::default() };
    let new: Vec<String> = if let Some(span) = span {
        found.extend(read(Some(span), &[]).await?.into_iter().map(|(path, patch)| (path, whole(patch))));
        match span.to {
            Some(_) => Vec::new(),
            None => new_files(top, paths).await?,
        }
    } else {
        let (changed, staged, unstaged) = tokio::join!(changed_files(top), read(None, &["--cached"]), read(None, &[]));
        let (mut staged, mut unstaged) = (staged?, unstaged?);
        let mut new = Vec::new();
        for file in changed?.into_iter().filter(|file| paths.contains(&file.path)) {
            if file.untracked() {
                new.push(file.path);
            } else if file.conflict() {
                found.insert(file.path.clone(), whole(unstaged.remove(&file.path).unwrap_or_default()));
            } else {
                let mut parts = FilePatch::default();
                for (side, is_staged) in [(&mut staged, true), (&mut unstaged, false)] {
                    if let Some((text, cut)) = side.remove(&file.path) {
                        parts.binary |= is_binary(&text);
                        parts.truncated |= cut;
                        parts.hunks.extend(parse_unified_hunks(&text, is_staged));
                    }
                }
                for (index, hunk) in parts.hunks.iter_mut().enumerate() {
                    hunk.hunk_index = index;
                }
                found.insert(file.path, parts);
            }
        }
        new
    };
    for path in new {
        let folder = top.clone();
        let name = path.clone();
        let (patch, _, binary, truncated) = tokio::task::spawn_blocking(move || untracked_entry(&folder, &name, MOST_OF_A_FILE)).await?;
        found.insert(path, FilePatch { patch, binary, truncated, ..Default::default() });
    }
    Ok(found)
}

fn is_binary(section: &str) -> bool {
    let head = section.split("\n@@").next().unwrap_or_default();
    head.lines().any(|line| line.starts_with("Binary files ") || line == "GIT binary patch")
}

#[derive(Debug, Default, PartialEq, Serialize)]
struct Found {
    /// How often each file has the text in the lines of its change. Files without it are left out.
    files: BTreeMap<String, usize>,
    /// There was too much to read all of it.
    partial: bool,
}

async fn find(root: &Path, span: Option<&Span>, needle: &str, ignore_whitespace: bool) -> Result<Found> {
    let top = &repo_top(root).await?;
    let needle = &needle.to_lowercase();
    let mut found = Found::default();
    let sides: &[&[&str]] = if span.is_some() { &[&[]] } else { &[&["--cached"], &[]] };
    for side in sides {
        count_in_diff(top, &diff_args(span, ignore_whitespace, side), needle, &mut found.files).await?;
    }
    if span.is_none_or(|span| span.to.is_none()) {
        let new = new_files(top, &[]).await?;
        let (top, needle) = (top.clone(), needle.clone());
        // Goes away with this request, which the page drops as soon as someone types on.
        let asked = Arc::new(());
        let still_asked = Arc::downgrade(&asked);
        let more = tokio::task::spawn_blocking(move || find_in_new(&top, new, &needle, MOST_SEARCHED, &still_asked)).await?;
        found.files.extend(more.files);
        found.partial = more.partial;
    }
    Ok(found)
}

/// Looks through files Git doesn't know, until it has read `room` bytes or nobody waits for the answer anymore.
fn find_in_new(top: &Path, paths: Vec<String>, needle: &str, mut room: usize, asked: &Weak<()>) -> Found {
    let mut found = Found::default();
    for path in paths {
        let size = std::fs::symlink_metadata(top.join(&path)).map_or(0, |meta| meta.len());
        if asked.strong_count() == 0 || size.min(MOST_OF_A_FILE as u64) > room as u64 {
            found.partial = true;
            break;
        }
        let (patch, ..) = untracked_entry(top, &path, MOST_OF_A_FILE);
        room = room.saturating_sub(patch.len());
        let count = patch.lines().skip(3).map(|line| matches_in(line, needle)).sum();
        if count > 0 {
            found.files.insert(path, count);
        }
    }
    found
}

/// `needle` in lower case, in a line of a patch without its first character.
fn matches_in(line: &str, needle: &str) -> usize {
    match line.as_bytes().first() {
        Some(b'+' | b'-' | b' ') => line[1..].to_lowercase().matches(needle).count(),
        _ => 0,
    }
}

async fn count_in_diff(top: &Path, args: &[&str], needle: &str, counts: &mut BTreeMap<String, usize>) -> Result<()> {
    let mut git = nb_core::git::command(top, args).await?;
    git.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut tries = nb_core::running::Tries::default();
    loop {
        let done = count_once(&mut git, needle, counts).await?;
        if !tries.again(&git, &done).await {
            return Ok(());
        }
    }
}

/// Without what Git printed, which is counted already.
async fn count_once(git: &mut tokio::process::Command, needle: &str, counts: &mut BTreeMap<String, usize>) -> Result<Output> {
    let mut child = nb_core::running::start(git)?;
    let problems = nb_core::running::beginning(child.stderr.take().context("git has no error output")?, 8 * 1024);
    let mut lines = BufReader::with_capacity(256 * 1024, child.stdout.take().context("git has no output")?);
    let reading = async {
        let (mut line, mut head, mut path) = (Vec::new(), String::new(), None);
        // What is left of the current part. Inside it a removed line may look like the start of a file.
        let (mut old, mut new) = (0, 0);
        while lines.read_until(b'\n', &mut line).await? > 0 {
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end_matches(['\n', '\r']);
            if (old, new) == (0, 0) {
                if let Some((_, old_lines, _, new_lines)) = parse_hunk_header(text) {
                    (old, new) = (old_lines, new_lines);
                    path = path.or_else(|| section_path(&head));
                } else if text.starts_with("diff --") {
                    (head, path) = (format!("{text}\n"), None);
                } else {
                    head.push_str(text);
                    head.push('\n');
                }
            } else {
                let kind = text.as_bytes().first().copied().unwrap_or(b' ');
                old -= usize::from(matches!(kind, b' ' | b'-')).min(old);
                new -= usize::from(matches!(kind, b' ' | b'+')).min(new);
                let count = matches_in(text, needle);
                if let (Some(path), 1..) = (&path, count) {
                    *counts.entry(path.clone()).or_default() += count;
                }
            }
            line.clear();
        }
        Ok::<_, anyhow::Error>(child.wait().await?)
    };
    let both = async { tokio::try_join!(reading, async { Ok(problems.await?) }) };
    let (status, stderr) = tokio::time::timeout(FIND_TIMEOUT, both).await.context("Searching the changes took too long.")??;
    Ok(Output { status, stdout: Vec::new(), stderr })
}

#[derive(Deserialize)]
pub struct ChangesQuery {
    thread_id: Option<String>,
    from: Option<String>,
    #[serde(default)]
    ignore_whitespace: bool,
}

pub async fn list_api(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>, Query(query): Query<ChangesQuery>) -> Response {
    match read(&state, &id, query.thread_id.as_deref(), query.from.as_deref(), query.ignore_whitespace).await {
        Some(changes) => Json(changes).into_response(),
        None => gone(),
    }
}

fn gone() -> Response {
    fail(StatusCode::NOT_FOUND, "This project doesn't exist anymore.")
}

/// The list of changed files, or in `problem` why there is none. `None` without such a project.
pub async fn read(
    state: &AppState,
    project_id: &str,
    thread_id: Option<&str>,
    from: Option<&str>,
    ignore_whitespace: bool,
) -> Option<Changes> {
    let place = place(state, project_id, thread_id)?;
    let reading = async {
        let (span, base) = span(state, &place, &Source::parse(from)?).await?;
        Ok::<_, anyhow::Error>(Changes { base, ..list(&place.root, span.as_ref(), ignore_whitespace).await? })
    };
    Some(match reading.await {
        Ok(changes) => changes,
        Err(error) => unreadable(&place.root, &error).await,
    })
}

/// The text of the changes to `paths`, by path.
pub async fn read_patches(
    state: &AppState,
    place: &Place,
    from: Option<&str>,
    paths: &[String],
    ignore_whitespace: bool,
) -> Result<HashMap<String, FilePatch>> {
    let (span, _) = span(state, place, &Source::parse(from)?).await?;
    patches(&place.root, span.as_ref(), paths, ignore_whitespace).await
}

#[derive(Deserialize)]
pub struct PatchesReq {
    #[serde(flatten)]
    of: ChangesQuery,
    paths: Vec<String>,
}

pub async fn patches_api(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>, Json(req): Json<PatchesReq>) -> Response {
    let Some(place) = place(&state, &id, req.of.thread_id.as_deref()) else { return gone() };
    match read_patches(&state, &place, req.of.from.as_deref(), &req.paths, req.of.ignore_whitespace).await {
        Ok(patches) => Json(json!({ "patches": patches })).into_response(),
        Err(error) => fail(StatusCode::BAD_REQUEST, format!("{error:#}")),
    }
}

#[derive(Deserialize)]
pub struct FindQuery {
    thread_id: Option<String>,
    from: Option<String>,
    #[serde(default)]
    ignore_whitespace: bool,
    q: String,
}

pub async fn find_api(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>, Query(query): Query<FindQuery>) -> Response {
    let Some(place) = place(&state, &id, query.thread_id.as_deref()) else { return gone() };
    let finding = async {
        if query.q.is_empty() {
            return Ok(Found::default());
        }
        let (span, _) = span(&state, &place, &Source::parse(query.from.as_deref())?).await?;
        find(&place.root, span.as_ref(), &query.q, query.ignore_whitespace).await
    };
    match finding.await {
        Ok(found) => Json(found).into_response(),
        Err(error) => fail(StatusCode::BAD_REQUEST, format!("{error:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_diff::tests::{TempGitRepo, names, repo_with, repo_with_warnings};

    /// What `list` says about each file: path, letters, lines added and removed.
    async fn listed(repo: &TempGitRepo, span: Option<&Span>) -> Vec<(String, String, usize, usize)> {
        let changes = list(&repo.path, span, false).await.unwrap();
        changes.files.into_iter().map(|file| (file.path, file.status, file.additions, file.deletions)).collect()
    }

    fn row(path: &str, status: &str, additions: usize, deletions: usize) -> (String, String, usize, usize) {
        (path.into(), status.into(), additions, deletions)
    }

    #[test]
    fn a_source_is_read_from_its_name() {
        assert_eq!(Source::parse(None).unwrap(), Source::Uncommitted);
        assert_eq!(Source::parse(Some("reply:ckpt_1")).unwrap(), Source::Reply(Some("ckpt_1".into())));
        assert_eq!(Source::parse(Some("commit:abc123")).unwrap(), Source::Commit("abc123".into()));
        for wrong in ["commit:--output=x", "commit:", "HEAD", "branch:main"] {
            assert!(Source::parse(Some(wrong)).is_err(), "{wrong}");
        }
    }

    #[tokio::test]
    async fn uncommitted_changes_are_listed_and_their_text_is_read_on_demand() {
        let repo = repo_with("list", &[("a.txt", "one\ntwo\n"), ("logo.png", "PNG\0one"), ("old.txt", "1\n2\n3\n4\n")]);
        repo.write("a.txt", "one\nTWO\n");
        repo.write("logo.png", "PNG\0two");
        repo.write("dir/[new].txt", "x\ny");
        repo.run_git(&["mv", "old.txt", "renamed file.txt"]);
        let rows = listed(&repo, None).await;
        assert_eq!(
            rows,
            [row("a.txt", "M", 1, 1), row("dir/[new].txt", "??", 2, 0), row("logo.png", "M", 0, 0), row("renamed file.txt", "R", 0, 0)]
        );

        let paths = names(&["a.txt", "dir/[new].txt", "logo.png", "renamed file.txt", "old.txt", "same.txt"]);
        let patches = patches(&repo.path, None, &paths, false).await.unwrap();
        assert!(patches["a.txt"].hunks[0].patch_text.contains("+TWO"));
        assert!(patches["dir/[new].txt"].patch.contains("+x\n+y\n\\ No newline"));
        assert!(patches["logo.png"].binary && patches["logo.png"].hunks.is_empty());
        assert!(!patches.contains_key("same.txt"));
        crate::hunk_actions::stage_hunk(&repo.path, &patches["a.txt"].hunks[0].patch_text, "a.txt", false).await.unwrap();
        let changes = list(&repo.path, None, false).await.unwrap();
        assert_eq!((changes.staged_count, changes.unstaged_count), (2, 2));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_file_that_cannot_be_read_does_not_hide_the_others() {
        use std::os::unix::fs::PermissionsExt;
        let repo = repo_with("locked", &[("a.txt", "one\n"), ("locked.txt", "one\n")]);
        let before = Span { from: repo.run_git(&["rev-parse", "HEAD"]).trim().to_string(), to: None };
        repo.write("a.txt", "two\n");
        repo.write("locked.txt", "two and more\n");
        std::fs::set_permissions(repo.path.join("locked.txt"), std::fs::Permissions::from_mode(0o000)).unwrap();
        for span in [None, Some(&before)] {
            let files: Vec<_> = listed(&repo, span).await.into_iter().map(|(path, status, ..)| (path, status)).collect();
            assert_eq!(files, [("a.txt".into(), "M".into()), ("locked.txt".to_string(), "M".to_string())]);
            assert!(patches(&repo.path, span, &names(&["a.txt"]), false).await.unwrap().contains_key("a.txt"));
            let error = patches(&repo.path, span, &names(&["locked.txt"]), false).await.unwrap_err();
            assert!(format!("{error:#}").contains("locked.txt"), "{error:#}");
        }
    }

    #[tokio::test]
    async fn a_commit_is_compared_with_the_one_before_it() {
        let repo = repo_with("commit", &[("a.txt", "one\n"), ("name.txt", "1\n2\n3\n4\n5\n")]);
        let first = repo.run_git(&["rev-parse", "HEAD"]).trim().to_string();
        repo.run_git(&["mv", "name.txt", "new name.txt"]);
        repo.write("new name.txt", "1\n2\n3\n4\n5\n6\n");
        repo.run_git(&["commit", "-qam", "second"]);
        repo.write("a.txt", "not part of it\n");
        let span = Span { from: first.clone(), to: Some("HEAD".into()) };
        assert_eq!(listed(&repo, Some(&span)).await, [row("new name.txt", "R", 1, 0)]);
        let patches = patches(&repo.path, Some(&span), &names(&["new name.txt", "name.txt"]), false).await.unwrap();
        assert!(patches["new name.txt"].patch.contains("rename from name.txt") && patches["new name.txt"].patch.contains("+6"));

        let gone = Span { from: "1".repeat(40), to: Some(first) };
        let error = list(&repo.path, Some(&gone), false).await.unwrap_err();
        assert_eq!(error.to_string(), "These changes are no longer kept in the repository.");
    }

    #[tokio::test]
    async fn a_branch_shows_its_commits_and_what_is_not_committed_yet() {
        let repo = repo_with("branch", &[("a.txt", "one\n"), ("b.txt", "one\n")]);
        assert!(branch_start(&repo.path, None).await.is_err(), "there is only the main branch");
        repo.run_git(&["checkout", "-qb", "feature"]);
        repo.write("a.txt", "one\ntwo\n");
        repo.run_git(&["commit", "-qam", "Change a"]);
        // Someone else's work on the main branch is not part of this one.
        repo.run_git(&["checkout", "-q", "main"]);
        repo.write("b.txt", "theirs\n");
        repo.run_git(&["commit", "-qam", "Change b"]);
        repo.run_git(&["checkout", "-q", "feature"]);
        repo.write("c.txt", "new\n");
        let (base, from) = branch_start(&repo.path, None).await.unwrap();
        assert_eq!(base, "main");
        let span = Span { from, to: None };
        assert_eq!(listed(&repo, Some(&span)).await, [row("a.txt", "M", 1, 0), row("c.txt", "??", 1, 0)]);
        let patches = patches(&repo.path, Some(&span), &names(&["a.txt", "c.txt"]), false).await.unwrap();
        assert!(patches["a.txt"].patch.contains("+two") && patches["c.txt"].patch.contains("+new"));
    }

    #[tokio::test]
    async fn an_outdated_copy_of_the_base_is_not_used() {
        let repo = repo_with("outdated", &[("a.txt", "one\n")]);
        let old = repo.run_git(&["rev-parse", "HEAD"]).trim().to_string();
        repo.write("a.txt", "pulled\n");
        repo.run_git(&["commit", "-qam", "Someone else's"]);
        let new = repo.run_git(&["rev-parse", "HEAD"]).trim().to_string();
        repo.run_git(&["update-ref", "refs/remotes/origin/main", &new]);
        repo.run_git(&["checkout", "-qb", "feature"]);
        repo.run_git(&["branch", "-qf", "main", &old]);
        assert_eq!(branch_start(&repo.path, None).await.unwrap(), ("main".into(), new.clone()));
        repo.run_git(&["update-ref", "refs/remotes/origin/main", &old]);
        repo.run_git(&["branch", "-qf", "main", &new]);
        assert_eq!(branch_start(&repo.path, None).await.unwrap(), ("main".into(), new));
        // On the main branch itself: what isn't pushed yet.
        repo.run_git(&["checkout", "-q", "main"]);
        assert_eq!(branch_start(&repo.path, None).await.unwrap(), ("origin/main".into(), old));
    }

    #[tokio::test]
    async fn text_is_found_in_every_changed_file() {
        let repo = repo_with("find", &[("a.txt", "one\ntwo\n"), ("b.txt", "-- a/x\nkeep\n"), ("c.txt", "needle\n")]);
        repo.write("a.txt", "one\nNeedle and needle\n");
        repo.run_git(&["add", "a.txt"]);
        // A removed line that looks like the start of a file.
        repo.write("b.txt", "keep\nneedle\n");
        repo.write("new.txt", "needle\nother\nneedle");
        let found = find(&repo.path, None, "NEEDLE", false).await.unwrap();
        assert_eq!(
            found,
            Found { files: BTreeMap::from([("a.txt".into(), 2), ("b.txt".into(), 1), ("new.txt".into(), 2)]), partial: false }
        );
        let from = repo.run_git(&["rev-parse", "HEAD"]).trim().to_string();
        assert_eq!(find(&repo.path, Some(&Span { from, to: None }), "needle", false).await.unwrap(), found);
    }

    #[tokio::test]
    async fn many_warnings_do_not_stop_a_search() {
        let repo = repo_with_warnings("find-warnings");
        let found = find(&repo.path, None, "needle", false).await.unwrap();
        assert_eq!((found.files.len(), found.files.values().sum::<usize>(), found.partial), (1000, 1000, false));
        assert_eq!(list(&repo.path, None, false).await.unwrap().files.len(), 1000);
    }

    #[tokio::test]
    async fn a_search_ends_with_its_budget_or_with_the_person_who_asked() {
        let repo = repo_with("find-budget", &[("old.txt", "one\n")]);
        for name in ["a.txt", "b.txt", "c.txt"] {
            repo.write(name, &"needle\n".repeat(100));
        }
        repo.write("data.bin", &"\0".repeat(5000));
        let asked = Arc::new(());
        let search =
            |room, asked: &Weak<()>| find_in_new(&repo.path, names(&["data.bin", "a.txt", "b.txt", "c.txt"]), "needle", room, asked);
        let all = search(5000, &Arc::downgrade(&asked));
        assert_eq!((all.files.len(), all.partial), (3, false), "what isn't text costs nothing");
        // The first file still fits, the second doesn't.
        repo.write("data.bin", "");
        let some = search(1000, &Arc::downgrade(&asked));
        assert_eq!((some.files.into_iter().collect::<Vec<_>>(), some.partial), (vec![("a.txt".to_string(), 100)], true));
        assert!(search(5000, &Weak::new()).files.is_empty());
    }

    #[tokio::test]
    async fn what_a_reply_left_behind_stays_as_it_was() {
        let repo = repo_with("reply", &[("a.txt", "one\n")]);
        let before = crate::checkpoints::capture_workspace_snapshot(&repo.path).await.unwrap().unwrap().tree_sha;
        repo.write("a.txt", "one\nby the agent\n");
        repo.write("new.txt", "by the agent\n");
        let after = crate::checkpoints::current_tree(&repo.path, true).await.unwrap();
        repo.write("a.txt", "edited later by hand\n");
        repo.run_git(&["gc", "-q", "--prune=now"]);
        let span = Span { from: before, to: Some(after) };
        assert_eq!(listed(&repo, Some(&span)).await, [row("a.txt", "M", 1, 0), row("new.txt", "A", 1, 0)]);
        assert_eq!(repo.run_git(&["diff", "--cached", "--name-only"]), "", "the user's index is not touched");
    }

    #[tokio::test]
    async fn thousands_of_files_and_a_huge_one_are_read_quickly() {
        let repo = repo_with("many", &[("a.txt", "one\n")]);
        for at in 0..3000 {
            repo.write(&format!("src/{}/file{at}.txt", at % 50), "one\ntwo\n");
        }
        repo.write("huge.txt", &"a line of a huge file\n".repeat(250_000));
        let start = std::time::Instant::now();
        let changes = list(&repo.path, None, false).await.unwrap();
        assert_eq!((changes.files.len(), changes.total_additions), (3001, 256_000));
        let huge = patches(&repo.path, None, &names(&["huge.txt"]), false).await.unwrap().remove("huge.txt").unwrap();
        assert!(!huge.truncated && huge.patch.len() > 5_000_000);
        assert!(start.elapsed() < Duration::from_secs(15), "{:?}", start.elapsed());
    }
}
