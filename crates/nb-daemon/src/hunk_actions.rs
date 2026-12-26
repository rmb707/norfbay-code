//! Safe hunk-by-hunk diff actions (`/api/projects/{id}/git/revert-hunk`, `restore-hunk` and `stage-hunk`).
//! Every patch is strictly validated as a single-file, single-hunk unified diff whose paths stay inside the
//! repository, verified dry-run with `git apply --check` before touching the working tree or index, and returns
//! HTTP 409 Conflict when stale instead of partially applying or mutating files.

use crate::api::resolve_git_target_root;
use crate::file_editor;
use crate::git_diff::{invalidate_diff_cache, parse_hunk_header, repo_top, unquote};
use crate::orchestrator::AppState;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use nb_core::undone_parts::UndonePart;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

const STALE_MSG: &str = "The file changed in the meantime. Refresh and try again.";
const NO_PLACE_MSG: &str = "The lines around this part changed, so its place is gone. Copy its text and put it back by hand.";
const SEVERAL_PLACES_MSG: &str = "The file changed, and this part now fits in several places. Copy its text and put it back by hand.";

/// Two windows can undo and restore at once. Each has to see what the other did to the file and to the list.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/projects/{id}/git/revert-hunk", post(revert_hunk_api))
        .route("/api/projects/{id}/git/restore-hunk", post(restore_hunk_api))
        .route("/api/projects/{id}/git/undone-hunks", get(undone_hunks_api))
        .route("/api/projects/{id}/git/stage-hunk", post(stage_hunk_api))
}

#[derive(Debug, Deserialize)]
pub struct RevertHunkReq {
    pub thread_id: Option<String>,
    pub path: String,
    pub patch: String,
    #[serde(default)]
    pub staged: bool,
}

#[derive(Debug, Deserialize)]
pub struct RestoreHunkReq {
    pub thread_id: Option<String>,
    /// From the list of undone parts.
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct UndoneQuery {
    pub thread_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct StageHunkReq {
    pub thread_id: Option<String>,
    pub path: String,
    pub patch: String,
    #[serde(default)]
    pub unstage: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HunkError {
    NotFound(String),
    BadRequest(String),
    Forbidden(String),
    Stale(String),
    Internal(String),
}

impl IntoResponse for HunkError {
    fn into_response(self) -> Response {
        match self {
            Self::NotFound(msg) => (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": msg }))).into_response(),
            Self::BadRequest(msg) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": msg }))).into_response(),
            Self::Forbidden(msg) => (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": msg }))).into_response(),
            Self::Stale(msg) => (StatusCode::CONFLICT, Json(json!({ "ok": false, "stale": true, "error": msg }))).into_response(),
            Self::Internal(msg) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": msg }))).into_response(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ValidatedPatch {
    path: String,
    touched_paths: Vec<String>,
    normalized_patch: String,
}

fn validate_safe_rel_path(raw: &str) -> Result<String, HunkError> {
    if raw.contains('\0') {
        return Err(HunkError::Forbidden("Path contains a NUL byte.".into()));
    }
    if raw.is_empty() {
        return Err(HunkError::BadRequest("Patch path cannot be empty.".into()));
    }
    if raw.starts_with('/') || raw.contains('\\') {
        return Err(HunkError::Forbidden(format!("Path `{raw}` is outside the repository.")));
    }
    if raw.len() >= 2 && raw.as_bytes()[0].is_ascii_alphabetic() && raw.as_bytes()[1] == b':' {
        return Err(HunkError::Forbidden(format!("Path `{raw}` is outside the repository.")));
    }
    for segment in raw.split('/') {
        if segment == ".." {
            return Err(HunkError::Forbidden(format!("Path traversal in `{raw}` is not allowed.")));
        }
        if segment.eq_ignore_ascii_case(".git") {
            return Err(HunkError::Forbidden("Git metadata paths cannot be modified by hunk actions.".into()));
        }
    }
    Ok(raw.to_string())
}

/// Parses a single token from a `diff --git` line, handling git C-quoted strings.
fn take_git_token(input: &str) -> Option<(String, &str)> {
    let trimmed = input.trim_start_matches(' ');
    if trimmed.is_empty() {
        return None;
    }
    if let Some(after_open) = trimmed.strip_prefix('"') {
        let mut escaped = false;
        for (idx, ch) in after_open.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                let end = idx + 1;
                let token = unquote(&trimmed[..=end]);
                return Some((token, &trimmed[end + 1..]));
            }
        }
        return Some((unquote(trimmed), ""));
    }
    match trimmed.find(' ') {
        Some(idx) => Some((trimmed[..idx].to_string(), &trimmed[idx..])),
        None => Some((trimmed.to_string(), "")),
    }
}

/// Extracts and strips the `a/` and `b/` sides from a `diff --git <left> <right>` header line.
fn parse_diff_git_sides(rest: &str) -> Result<(String, String), HunkError> {
    let rest = rest.trim_end_matches('\r');
    // Fast symmetric case (handles unquoted filenames containing spaces, e.g. `a/run me.sh b/run me.sh`).
    if rest.starts_with("a/") && rest.len() >= 5 && !rest.len().is_multiple_of(2) {
        let mid = rest.len() / 2;
        if rest.as_bytes().get(mid) == Some(&b' ')
            && let Some(left) = rest[..mid].strip_prefix("a/")
            && let Some(right) = rest[mid + 1..].strip_prefix("b/")
            && left == right
        {
            return Ok((left.to_string(), right.to_string()));
        }
    }
    if rest.starts_with('"') {
        let (first, rem) = take_git_token(rest).ok_or_else(|| HunkError::BadRequest("Malformed diff --git header.".into()))?;
        let (second, _) = take_git_token(rem).ok_or_else(|| HunkError::BadRequest("Malformed diff --git header.".into()))?;
        let left = first.strip_prefix("a/").unwrap_or(&first).to_string();
        let right = second.strip_prefix("b/").unwrap_or(&second).to_string();
        return Ok((left, right));
    }
    if let Some((left_raw, right_raw)) = rest.split_once(" b/") {
        let left = left_raw.strip_prefix("a/").unwrap_or(left_raw).to_string();
        return Ok((left, right_raw.to_string()));
    }
    let mut parts = rest.split_whitespace();
    let Some(first) = parts.next() else {
        return Err(HunkError::BadRequest("Malformed diff --git header.".into()));
    };
    let left = first.strip_prefix("a/").unwrap_or(first).to_string();
    let Some(second) = parts.next() else {
        // Still validate traversal before reporting malformed header.
        validate_safe_rel_path(&left)?;
        return Err(HunkError::BadRequest("Malformed diff --git header.".into()));
    };
    let right = second.strip_prefix("b/").unwrap_or(second).to_string();
    Ok((left, right))
}

fn parse_header_path(raw: &str, prefix: &str) -> Result<Option<String>, HunkError> {
    let unquoted = unquote(raw.trim_end_matches(['\r', '\t']));
    if unquoted == "/dev/null" {
        return Ok(None);
    }
    let stripped = unquoted.strip_prefix(prefix).unwrap_or(&unquoted);
    validate_safe_rel_path(stripped).map(Some)
}

fn validate_single_hunk_patch(patch: &str, expected: &str) -> Result<ValidatedPatch, HunkError> {
    validate_safe_rel_path(expected)?;

    if patch.trim().is_empty() {
        return Err(HunkError::BadRequest("Patch cannot be empty.".into()));
    }
    if patch.contains('\u{fffd}') {
        return Err(HunkError::BadRequest("This part has letters that aren't UTF-8. Stage or discard the whole file instead.".into()));
    }

    let mut saw_diff_git = false;
    let mut saw_minus = false;
    let mut saw_plus = false;
    let mut hunk_count: usize = 0;
    let mut old_remaining: usize = 0;
    let mut new_remaining: usize = 0;

    let mut diff_git_right: Option<String> = None;
    let mut minus_path: Option<String> = None;
    let mut plus_path: Option<String> = None;
    let mut rename_to: Option<String> = None;
    let mut touched: Vec<String> = Vec::new();
    let mut push_touched = |path: String| {
        if !touched.contains(&path) {
            touched.push(path);
        }
    };

    for raw_line in patch.split_terminator('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);

        if old_remaining > 0 || new_remaining > 0 {
            match line.as_bytes().first() {
                Some(b' ') | None => {
                    old_remaining = old_remaining.saturating_sub(1);
                    new_remaining = new_remaining.saturating_sub(1);
                }
                Some(b'-') => {
                    old_remaining = old_remaining.saturating_sub(1);
                }
                Some(b'+') => {
                    new_remaining = new_remaining.saturating_sub(1);
                }
                Some(b'\\') => {}
                _ => {
                    if line.starts_with("diff --") {
                        return Err(HunkError::BadRequest("Patch must contain only a single file.".into()));
                    }
                    if parse_hunk_header(line).is_some() {
                        return Err(HunkError::BadRequest("Patch must contain only a single hunk.".into()));
                    }
                    return Err(HunkError::BadRequest("Malformed line inside diff hunk.".into()));
                }
            }
            continue;
        }

        if let Some((_, old_lines, _, new_lines)) = parse_hunk_header(line) {
            hunk_count += 1;
            if hunk_count > 1 {
                return Err(HunkError::BadRequest("Patch must contain only a single hunk.".into()));
            }
            old_remaining = old_lines;
            new_remaining = new_lines;
            continue;
        }

        if hunk_count > 0 {
            if line.starts_with('\\') {
                continue;
            }
            if line.starts_with("diff --") || line.starts_with("--- ") || line.starts_with("+++ ") {
                return Err(HunkError::BadRequest("Patch must contain only a single file.".into()));
            }
            if line.is_empty() {
                continue;
            }
            return Err(HunkError::BadRequest("Unexpected content after hunk body.".into()));
        }

        if let Some(rest) = line.strip_prefix("diff --git ") {
            if saw_diff_git {
                return Err(HunkError::BadRequest("Patch must contain only a single file.".into()));
            }
            saw_diff_git = true;
            let (left, right) = parse_diff_git_sides(rest)?;
            let left = validate_safe_rel_path(&left)?;
            let right = validate_safe_rel_path(&right)?;
            push_touched(left);
            push_touched(right.clone());
            diff_git_right = Some(right);
        } else if line.starts_with("diff --") {
            return Err(HunkError::BadRequest("Combined or unsupported diff headers are not supported for hunk actions.".into()));
        } else if let Some(rest) = line.strip_prefix("--- ") {
            if saw_minus {
                return Err(HunkError::BadRequest("Patch must contain only a single file.".into()));
            }
            saw_minus = true;
            if let Some(path) = parse_header_path(rest, "a/")? {
                push_touched(path.clone());
                minus_path = Some(path);
            }
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            if saw_plus {
                return Err(HunkError::BadRequest("Patch must contain only a single file.".into()));
            }
            saw_plus = true;
            if let Some(path) = parse_header_path(rest, "b/")? {
                push_touched(path.clone());
                plus_path = Some(path);
            }
        } else if let Some(rest) = line.strip_prefix("rename from ").or_else(|| line.strip_prefix("copy from ")) {
            let path = validate_safe_rel_path(&unquote(rest.trim_end_matches('\t')))?;
            push_touched(path);
        } else if let Some(rest) = line.strip_prefix("rename to ").or_else(|| line.strip_prefix("copy to ")) {
            let path = validate_safe_rel_path(&unquote(rest.trim_end_matches('\t')))?;
            push_touched(path.clone());
            rename_to = Some(path);
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            return Err(HunkError::BadRequest("Binary patches cannot be applied as hunks.".into()));
        }
    }

    if !saw_diff_git && !(saw_minus && saw_plus) {
        return Err(HunkError::BadRequest("Patch is missing unified diff file headers.".into()));
    }
    if hunk_count == 0 {
        return Err(HunkError::BadRequest("Patch must contain a unified diff hunk.".into()));
    }
    if old_remaining > 0 || new_remaining > 0 {
        return Err(HunkError::BadRequest("Patch hunk is incomplete.".into()));
    }

    let target_path = plus_path
        .or(rename_to)
        .or(minus_path)
        .or(diff_git_right)
        .ok_or_else(|| HunkError::BadRequest("Patch does not name a target file.".into()))?;

    if expected != target_path {
        return Err(HunkError::BadRequest(format!("Patch targets `{target_path}` instead of `{expected}`.")));
    }

    let mut normalized_patch = patch.to_string();
    if !normalized_patch.ends_with('\n') {
        normalized_patch.push('\n');
    }

    Ok(ValidatedPatch { path: target_path, touched_paths: touched, normalized_patch })
}

async fn git_with_stdin(top: &Path, args: &[&str], stdin_data: &[u8]) -> Result<std::process::Output, HunkError> {
    let mut cmd = nb_core::git::command(top, args).await.map_err(|error| HunkError::Internal(format!("Git could not start: {error}")))?;
    let git = nb_core::running::start(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()))
        .map_err(|error| HunkError::Internal(format!("Git could not start: {error}")))?;
    git.output(Some(stdin_data), Duration::from_secs(15)).await.map_err(|error| HunkError::Internal(format!("Git failed: {error}")))
}

/// Which version of the file a part is applied to.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    File,
    Staged,
    /// Both at once, which Git only does when they are the same.
    FileAndStaged,
}

/// What Git compares with in this place. Empty when there is no such file.
async fn text_in(top: &Path, path: &str, place: Place) -> Result<Vec<u8>, HunkError> {
    let blob = if place == Place::File {
        if let Ok(target) = std::fs::read_link(top.join(path)) {
            return Ok(target.to_string_lossy().into_owned().into_bytes());
        }
        // Through Git, because it can turn line endings and encodings into others.
        let hashed = git_with_stdin(top, &["hash-object", "-w", "--", path], b"").await?;
        String::from_utf8_lossy(&hashed.stdout).trim().to_string()
    } else {
        format!(":{path}")
    };
    if blob.is_empty() {
        return Ok(Vec::new());
    }
    let out = git_with_stdin(top, &["cat-file", "blob", &blob], b"").await?;
    Ok(if out.status.success() { out.stdout } else { Vec::new() })
}

/// The lines a part takes away and those it puts there, each with its line break.
struct Sides<'a> {
    before: Vec<&'a [u8]>,
    after: Vec<&'a [u8]>,
    /// The lines of the patch itself.
    body: &'a str,
}

fn sides(body: &str, old_lines: usize, new_lines: usize) -> Sides<'_> {
    let (mut before, mut after, mut end) = (Vec::new(), Vec::new(), 0);
    let mut lines = body.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        if !line.starts_with('\\') && before.len() == old_lines && after.len() == new_lines {
            break;
        }
        end += line.len();
        if line.starts_with('\\') {
            continue;
        }
        // An empty line of the patch is an empty line of the file that lost its space.
        let text = if matches!(line, "\n" | "\r\n") { line } else { &line[1..] };
        let ends_file = lines.peek().is_some_and(|next| next.starts_with('\\'));
        let text = if ends_file { text.strip_suffix('\n').unwrap_or(text) } else { text }.as_bytes();
        if !line.starts_with('+') {
            before.push(text);
        }
        if !line.starts_with('-') {
            after.push(text);
        }
    }
    Sides { before, after, body: &body[..end] }
}

/// Where a part may go.
#[derive(Clone, Copy)]
enum Spot<'a> {
    /// Only where the patch says.
    Exact,
    /// Lines may have moved since it was taken out. The hash is that of the file it left.
    Moved(&'a str),
}

#[derive(Debug)]
struct Fitted {
    /// It has the whole file around the part and starts at the first line. So Git refuses when anything up to the part
    /// changed since the file was read, and can't move it to other lines that read the same.
    patch: Vec<u8>,
    /// The file with it.
    result: Vec<u8>,
}

/// The part at its place in this text.
fn fit(patch: &str, text: &[u8], reverse: bool, place: Place, spot: Spot) -> Result<Fitted, HunkError> {
    let stale = || HunkError::Stale(STALE_MSG.into());
    let (header, rest) = patch.split_at(patch.find("\n@@ ").ok_or_else(stale)? + 1);
    let (line, body) = rest.split_once('\n').ok_or_else(stale)?;
    let (old_start, old_lines, new_start, new_lines) = parse_hunk_header(line).ok_or_else(stale)?;
    let sides = sides(body, old_lines, new_lines);
    let (from, to) = if reverse { (&sides.after, &sides.before) } else { (&sides.before, &sides.after) };
    if from.is_empty() {
        return match spot {
            _ if text.is_empty() => Ok(Fitted { patch: patch.into(), result: to.concat() }),
            Spot::Exact => Err(stale()),
            Spot::Moved(_) => Err(HunkError::Stale(NO_PLACE_MSG.into())),
        };
    }
    // The commit a submodule is at. That is no text in a file.
    if from[0].starts_with(b"Subproject commit ") {
        return Ok(Fitted { patch: patch.into(), result: Vec::new() });
    }

    let lines: Vec<&[u8]> = text.split_inclusive(|byte| *byte == b'\n').collect();
    // Only staging looks at the version before the changes above this part.
    let exact = if place == Place::Staged && !reverse { old_start } else { new_start }.max(1) - 1;
    let fits = |at: usize| lines.get(at..at + from.len()) == Some(from);
    let at = match spot {
        Spot::Exact => fits(exact).then_some(exact).ok_or_else(stale)?,
        Spot::Moved(left_as) if fits(exact) && left_as == hash(text) => exact,
        Spot::Moved(_) => {
            let mut places = (0..lines.len()).filter(|at| fits(*at));
            // Someone may have put it back already. Then these are other lines that read the same.
            let is_back = !to.is_empty() && lines.get(exact..exact + to.len()) == Some(to);
            match (places.next(), places.next()) {
                (Some(only), None) if !is_back => only,
                (Some(_), _) => return Err(HunkError::Stale(SEVERAL_PLACES_MSG.into())),
                (None, _) => return Err(HunkError::Stale(NO_PLACE_MSG.into())),
            }
        }
    };

    let (above, below) = (&lines[..at], &lines[at + from.len()..]);
    let around = above.len() + below.len();
    let range = |lines: usize| format!("{},{lines}", usize::from(lines > 0));
    let mut whole = format!("{header}@@ -{} +{} @@\n", range(around + old_lines), range(around + new_lines)).into_bytes();
    let unchanged = |whole: &mut Vec<u8>, lines: &[&[u8]]| {
        for line in lines {
            whole.push(b' ');
            whole.extend_from_slice(line);
            if !line.ends_with(b"\n") {
                whole.extend_from_slice(b"\n\\ No newline at end of file\n");
            }
        }
    };
    unchanged(&mut whole, above);
    whole.extend_from_slice(sides.body.as_bytes());
    unchanged(&mut whole, below);
    Ok(Fitted { patch: whole, result: [above.concat(), to.concat(), below.concat()].concat() })
}

fn hash(text: &[u8]) -> String {
    format!("{:x}", Sha256::digest(text))
}

/// Git tries the whole patch first, so a part that doesn't fit changes nothing. Returns a hash of the file as it is then.
async fn apply_hunk(root: &Path, patch: &str, path: &str, place: Place, reverse: bool, spot: Spot<'_>) -> Result<String, HunkError> {
    let validated = validate_single_hunk_patch(patch, path)?;
    let top = repo_top(root).await.map_err(|error| HunkError::BadRequest(format!("{error:#}")))?;
    let (folder, touched) = (top.clone(), validated.touched_paths);
    tokio::task::spawn_blocking(move || {
        touched.iter().try_for_each(|rel| {
            let place = folder.join(rel);
            // Git changes a link itself and never writes through it, so only the folder around it matters.
            let checked = if place.is_symlink() { place.parent().unwrap_or(&folder) } else { &place };
            file_editor::place_inside(&folder, checked).map(drop).map_err(HunkError::Forbidden)
        })
    })
    .await
    .map_err(|error| HunkError::Internal(format!("Could not look at the file: {error}")))??;

    let text = text_in(&top, path, place).await?;
    let fitted = fit(&validated.normalized_patch, &text, reverse, place, spot)?;
    apply_fitted(&top, path, &fitted, place, reverse).await?;
    invalidate_diff_cache(root);
    Ok(hash(&fitted.result))
}

async fn apply_fitted(top: &Path, path: &str, fitted: &Fitted, place: Place, reverse: bool) -> Result<(), HunkError> {
    let mut args = vec!["apply", "--whitespace=nowarn"];
    match place {
        Place::File => {}
        Place::Staged => args.push("--cached"),
        Place::FileAndStaged => {
            // It goes by the time of a file here, and takes one that was written again for a changed one. This says that
            // other files changed too, which doesn't matter.
            git_with_stdin(top, &["update-index", "-q", "--refresh"], b"").await?;
            args.push("--index");
        }
    }
    if reverse {
        args.push("--reverse");
    }
    args.push("-");
    let done = match place {
        Place::Staged => git_with_stdin(top, &args, &fitted.patch).await?,
        _ => nb_core::git::changing(&[path.into()], git_with_stdin(top, &args, &fitted.patch)).await?,
    };
    done.status.success().then_some(()).ok_or_else(|| HunkError::Stale(STALE_MSG.into()))
}

/// Takes a part out of the file, and a staged one also out of what is staged. Returns a hash of what is left.
pub(crate) async fn revert_hunk(root: &Path, patch: &str, path: &str, staged: bool) -> Result<String, HunkError> {
    let place = if staged { Place::FileAndStaged } else { Place::File };
    let result = apply_hunk(root, patch, path, place, true, Spot::Exact).await;
    // Git takes a part out of both places only when they hold the same file.
    if staged && matches!(result, Err(HunkError::Stale(_))) && has_unstaged_changes(root, path).await {
        return Err(HunkError::Stale("This file also has changes that aren't staged. Unstage this part first.".into()));
    }
    result
}

/// Puts a part back that `revert_hunk` took out. Says whether it is staged again, which needs a file without other changes.
pub(crate) async fn restore_hunk(root: &Path, part: &UndonePart) -> Result<bool, HunkError> {
    let staged = part.staged && !has_unstaged_changes(root, &part.path).await;
    let place = if staged { Place::FileAndStaged } else { Place::File };
    let restored = apply_hunk(root, &part.patch, &part.path, place, false, Spot::Moved(&part.left_as)).await;
    if matches!(&restored, Err(HunkError::Stale(why)) if why == NO_PLACE_MSG) && is_there(root, part).await {
        return Ok(false);
    }
    restored.map(|_| staged)
}

/// Whether the file has the part at its place, because someone else put it back or NB Code ended in the middle.
async fn is_there(root: &Path, part: &UndonePart) -> bool {
    let Ok(top) = repo_top(root).await else { return false };
    let Ok(text) = text_in(&top, &part.path, Place::File).await else { return false };
    fit(&part.patch, &text, true, Place::File, Spot::Exact).is_ok()
}

async fn has_unstaged_changes(root: &Path, path: &str) -> bool {
    let Ok(top) = repo_top(root).await else { return false };
    let args = ["--literal-pathspecs", "diff", "--quiet", "--", path];
    git_with_stdin(&top, &args, b"").await.is_ok_and(|out| !out.status.success())
}

/// Stages a part, or takes it out of what is staged. The file itself stays as it is.
pub(crate) async fn stage_hunk(root: &Path, patch: &str, path: &str, unstage: bool) -> Result<(), HunkError> {
    apply_hunk(root, patch, path, Place::Staged, unstage, Spot::Exact).await.map(drop)
}

impl From<anyhow::Error> for HunkError {
    fn from(error: anyhow::Error) -> Self {
        Self::Internal(format!("{error:#}"))
    }
}

fn gone() -> HunkError {
    HunkError::NotFound("This project doesn't exist anymore.".into())
}

pub async fn revert_hunk_api(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
    Json(req): Json<RevertHunkReq>,
) -> Result<Response, HunkError> {
    let project = state.store.get_project(&id)?.ok_or_else(gone)?;
    let thread = req.thread_id.as_deref();
    let root = resolve_git_target_root(&state, &project, thread);
    let _alone = ONE_AT_A_TIME.lock().await;
    // On the list first: nothing leaves the file that can't come back.
    let part = UndonePart { id: nb_core::new_id("part"), path: req.path, patch: req.patch, staged: req.staged, left_as: String::new() };
    state.store.keep_undone_part(&id, thread, &part)?;
    match revert_hunk(&root, &part.patch, &part.path, part.staged).await {
        Ok(left_as) => state.store.undone_part_left_as(&part.id, &left_as)?,
        // Git may have come far enough, so it stays on the list.
        Err(error @ HunkError::Internal(_)) => return Err(error),
        Err(error) => {
            state.store.forget_undone_part(&part.id)?;
            return Err(error);
        }
    }
    let undone = state.store.undone_parts(&id, thread)?;
    Ok(Json(json!({ "ok": true, "diff": crate::changes::uncommitted(&root).await, "undone": undone })).into_response())
}

pub async fn restore_hunk_api(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
    Json(req): Json<RestoreHunkReq>,
) -> Result<Response, HunkError> {
    let project = state.store.get_project(&id)?.ok_or_else(gone)?;
    let thread = req.thread_id.as_deref();
    let root = resolve_git_target_root(&state, &project, thread);
    let _alone = ONE_AT_A_TIME.lock().await;
    let part =
        state.store.undone_part(&id, thread, &req.id)?.ok_or_else(|| HunkError::NotFound("This part was already brought back.".into()))?;
    let staged = restore_hunk(&root, &part).await?;
    state.store.forget_undone_part(&part.id)?;
    let undone = state.store.undone_parts(&id, thread)?;
    let diff = crate::changes::uncommitted(&root).await;
    Ok(Json(json!({ "ok": true, "diff": diff, "undone": undone, "staged": staged })).into_response())
}

pub async fn undone_hunks_api(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<UndoneQuery>,
) -> Result<Response, HunkError> {
    let undone = state.store.undone_parts(&id, query.thread_id.as_deref())?;
    Ok(Json(json!({ "undone": undone })).into_response())
}

pub async fn stage_hunk_api(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>, Json(req): Json<StageHunkReq>) -> Response {
    let Ok(Some(project)) = state.store.get_project(&id) else {
        return HunkError::NotFound("This project doesn't exist anymore.".into()).into_response();
    };
    let root = resolve_git_target_root(&state, &project, req.thread_id.as_deref());
    match stage_hunk(&root, &req.patch, &req.path, req.unstage).await {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true, "diff": crate::changes::uncommitted(&root).await }))).into_response(),
        Err(err) => err.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_diff::parse_unified_hunks;
    use crate::git_diff::tests::repo_with;

    fn undone(patch: &str, path: &str, staged: bool, left_as: &str) -> UndonePart {
        UndonePart { id: "part_1".into(), path: path.into(), patch: patch.into(), staged, left_as: left_as.into() }
    }

    fn two_hunk_file_base() -> String {
        (1..=24).map(|i| format!("line {i}\n")).collect()
    }

    #[tokio::test]
    async fn revert_only_hunk_two_then_undo_restores_it() {
        let base = two_hunk_file_base();
        let repo = repo_with("hunk-revert-undo", &[("sample.txt", &base)]);
        let edited = base.replace("line 2\n", "line 2 edited\n").replace("line 22\n", "line 22 edited\n");
        repo.write("sample.txt", &edited);

        let raw_diff = repo.run_git(&["diff"]);
        let hunks = parse_unified_hunks(&raw_diff, false);
        assert_eq!(hunks.len(), 2);

        // Revert only hunk 2 while preserving hunk 1 verbatim.
        revert_hunk(&repo.path, &hunks[1].patch_text, "sample.txt", false).await.unwrap();
        let after_revert = repo.read("sample.txt").unwrap();
        assert!(after_revert.contains("line 2 edited\n"));
        assert!(after_revert.contains("line 22\n"));
        assert!(!after_revert.contains("line 22 edited\n"));

        // Undo the revert and verify hunk 2 returns cleanly.
        restore_hunk(&repo.path, &undone(&hunks[1].patch_text, "sample.txt", false, "")).await.unwrap();
        assert_eq!(repo.read("sample.txt").unwrap(), edited);
    }

    #[tokio::test]
    async fn stale_hunk_returns_conflict_without_modifying_file() {
        let base = two_hunk_file_base();
        let repo = repo_with("hunk-stale", &[("sample.txt", &base)]);
        let edited = base.replace("line 2\n", "line 2 first\n");
        repo.write("sample.txt", &edited);

        let hunks = parse_unified_hunks(&repo.run_git(&["diff"]), false);
        assert_eq!(hunks.len(), 1);

        // Modify the same line on disk so the captured hunk is now stale.
        let newer = base.replace("line 2\n", "line 2 concurrent edit\n");
        repo.write("sample.txt", &newer);

        let err = revert_hunk(&repo.path, &hunks[0].patch_text, "sample.txt", false).await.unwrap_err();
        assert!(matches!(err, HunkError::Stale(_)), "expected Stale, got {err:?}");
        assert_eq!(repo.read("sample.txt").unwrap(), newer, "file must remain untouched");
    }

    /// Two blocks that read the same, and only one of them was changed.
    #[tokio::test]
    async fn a_part_never_lands_in_another_block_that_reads_the_same() {
        let block = "start\n  one\n  two\n  three\nend\n";
        let filler: String = (1..=10).map(|n| format!("filler {n}\n")).collect();
        let base = format!("{block}{filler}{block}");
        let repo = repo_with("hunk-twins", &[("a.txt", &base)]);
        let added = "start\n  one\n  two\n  new\n  three\nend\n";
        repo.write("a.txt", &format!("{added}{filler}{added}"));
        let hunks = parse_unified_hunks(&repo.run_git(&["diff"]), false);
        assert_eq!(hunks.len(), 2);

        // Undone twice from a list that is out of date: the second time there is nothing to undo at this place.
        revert_hunk(&repo.path, &hunks[1].patch_text, "a.txt", false).await.unwrap();
        let once = format!("{added}{filler}{block}");
        assert_eq!(repo.read("a.txt").unwrap(), once);
        let again = revert_hunk(&repo.path, &hunks[1].patch_text, "a.txt", false).await.unwrap_err();
        assert!(matches!(again, HunkError::Stale(_)), "{again:?}");
        assert_eq!(repo.read("a.txt").unwrap(), once);

        // Staging the second of two leaves the first one alone.
        repo.write("a.txt", &format!("{added}{filler}{added}"));
        stage_hunk(&repo.path, &hunks[1].patch_text, "a.txt", false).await.unwrap();
        assert_eq!(repo.run_git(&["show", ":a.txt"]), format!("{block}{filler}{added}"));
    }

    #[tokio::test]
    async fn an_emptied_file_comes_back_once() {
        let repo = repo_with("hunk-emptied", &[("a.txt", "one\ntwo\n")]);
        repo.write("a.txt", "");
        let hunks = parse_unified_hunks(&repo.run_git(&["diff"]), false);
        revert_hunk(&repo.path, &hunks[0].patch_text, "a.txt", false).await.unwrap();
        assert!(revert_hunk(&repo.path, &hunks[0].patch_text, "a.txt", false).await.is_err());
        assert_eq!(repo.read("a.txt").unwrap(), "one\ntwo\n");
        restore_hunk(&repo.path, &undone(&hunks[0].patch_text, "a.txt", false, "")).await.unwrap();
        assert_eq!(repo.read("a.txt").unwrap(), "");
    }

    #[tokio::test]
    async fn stage_and_unstage_single_hunk_leaves_other_hunk_unstaged() {
        let base = two_hunk_file_base();
        let repo = repo_with("hunk-stage-unstage", &[("sample.txt", &base)]);
        let edited = base.replace("line 2\n", "line 2 edited\n").replace("line 22\n", "line 22 edited\n");
        repo.write("sample.txt", &edited);

        let hunks = parse_unified_hunks(&repo.run_git(&["diff"]), false);
        assert_eq!(hunks.len(), 2);

        stage_hunk(&repo.path, &hunks[0].patch_text, "sample.txt", false).await.unwrap();
        let staged = repo.run_git(&["diff", "--cached"]);
        let unstaged = repo.run_git(&["diff"]);
        assert!(staged.contains("line 2 edited"));
        assert!(!staged.contains("line 22 edited"));
        assert!(unstaged.contains("line 22 edited"));
        assert!(!unstaged.contains("line 2 edited"));

        stage_hunk(&repo.path, &hunks[0].patch_text, "sample.txt", true).await.unwrap();
        assert!(repo.run_git(&["diff", "--cached"]).trim().is_empty());
        let unstaged_after = repo.run_git(&["diff"]);
        assert!(unstaged_after.contains("line 2 edited"));
        assert!(unstaged_after.contains("line 22 edited"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn nothing_is_written_through_a_link() {
        use std::os::unix::fs::symlink;
        let repo = repo_with("hunk-symlink", &[("a.txt", "one\n")]);
        let outside = std::env::temp_dir().join(nb_core::new_id("nb-hunk-outside"));
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "keep\n").unwrap();
        symlink(outside.join("secret.txt"), repo.path.join("file")).unwrap();
        symlink(&outside, repo.path.join("folder")).unwrap();

        let patch = |path: &str| format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-pwned\n+keep\n");
        let through_file = revert_hunk(&repo.path, &patch("file"), "file", false).await.unwrap_err();
        let through_folder = revert_hunk(&repo.path, &patch("folder/secret.txt"), "folder/secret.txt", false).await.unwrap_err();
        let after = std::fs::read_to_string(outside.join("secret.txt")).unwrap();
        std::fs::remove_dir_all(&outside).unwrap();
        assert!(matches!(through_file, HunkError::Stale(_)), "{through_file:?}");
        assert!(matches!(through_folder, HunkError::Forbidden(_)), "{through_folder:?}");
        assert_eq!(after, "keep\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_that_points_elsewhere_now_can_be_put_back() {
        let repo = repo_with("hunk-relink", &[("a.txt", "one\n")]);
        std::os::unix::fs::symlink("a.txt", repo.path.join("link")).unwrap();
        repo.run_git(&["add", "link"]);
        repo.run_git(&["commit", "-qm", "Link"]);
        std::fs::remove_file(repo.path.join("link")).unwrap();
        std::os::unix::fs::symlink("/somewhere/else", repo.path.join("link")).unwrap();
        let hunks = parse_unified_hunks(&repo.run_git(&["diff"]), false);
        revert_hunk(&repo.path, &hunks[0].patch_text, "link", false).await.unwrap();
        assert_eq!(std::fs::read_link(repo.path.join("link")).unwrap(), Path::new("a.txt"));
    }

    #[tokio::test]
    async fn a_staged_part_leaves_the_file_too_unless_it_has_other_changes() {
        let repo = repo_with("hunk-staged", &[("a.txt", "one\ntwo\n")]);
        repo.write("a.txt", "one\nTWO\n");
        repo.run_git(&["add", "a.txt"]);
        let hunks = parse_unified_hunks(&repo.run_git(&["diff", "--cached"]), true);

        repo.write("a.txt", "ONE\nTWO\n");
        let refused = revert_hunk(&repo.path, &hunks[0].patch_text, "a.txt", true).await.unwrap_err();
        assert!(matches!(&refused, HunkError::Stale(why) if why.contains("Unstage")), "{refused:?}");
        assert_eq!(repo.read("a.txt").unwrap(), "ONE\nTWO\n");

        repo.write("a.txt", "one\nTWO\n");
        revert_hunk(&repo.path, &hunks[0].patch_text, "a.txt", true).await.unwrap();
        assert!(repo.run_git(&["status", "--porcelain"]).is_empty());
        assert!(restore_hunk(&repo.path, &undone(&hunks[0].patch_text, "a.txt", true, "")).await.unwrap());
        assert_eq!(repo.run_git(&["status", "--porcelain"]).trim(), "M  a.txt");
    }

    #[tokio::test]
    async fn hunk_error_maps_to_expected_http_statuses() {
        use axum::body::to_bytes;
        let stale_resp = HunkError::Stale(STALE_MSG.into()).into_response();
        assert_eq!(stale_resp.status(), StatusCode::CONFLICT);
        let stale_body = to_bytes(stale_resp.into_body(), 1 << 16).await.unwrap();
        let stale_json: serde_json::Value = serde_json::from_slice(&stale_body).unwrap();
        assert_eq!(stale_json["ok"], json!(false));
        assert_eq!(stale_json["stale"], json!(true));
        assert_eq!(HunkError::Forbidden("no".into()).into_response().status(), StatusCode::FORBIDDEN);
        assert_eq!(HunkError::BadRequest("bad".into()).into_response().status(), StatusCode::BAD_REQUEST);
        assert_eq!(HunkError::NotFound("gone".into()).into_response().status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn path_traversal_and_git_paths_are_forbidden() {
        let cases = [
            "diff --git a/../secret.txt b/../secret.txt\n--- a/../secret.txt\n+++ b/../secret.txt\n@@ -1 +1 @@\n-a\n+b\n",
            "diff --git a/../../escape.txt b/../../escape.txt\n--- a/../../escape.txt\n+++ b/../../escape.txt\n@@ -1 +1 @@\n-a\n+b\n",
            "--- /etc/passwd\n+++ /etc/passwd\n@@ -1 +1 @@\n-a\n+b\n",
            "diff --git a/.git/config b/.git/config\n--- a/.git/config\n+++ b/.git/config\n@@ -1 +1 @@\n-a\n+b\n",
            "diff --git a/.GIT/hooks/pre-commit b/.GIT/hooks/pre-commit\n--- a/.GIT/hooks/pre-commit\n+++ b/.GIT/hooks/pre-commit\n@@ -1 +1 @@\n-a\n+b\n",
        ];
        for patch in cases {
            let err = validate_single_hunk_patch(patch, "a.txt").unwrap_err();
            assert!(matches!(err, HunkError::Forbidden(_)), "expected Forbidden for:\n{patch}\ngot: {err:?}");
        }
    }

    #[test]
    fn malformed_multi_hunk_multi_file_and_mismatched_patches_return_bad_request() {
        let single_hunk = "\
diff --git a/a.txt b/a.txt
--- a/a.txt
+++ b/a.txt
@@ -1 +1 @@
-old
+new
";
        assert_eq!(validate_single_hunk_patch(single_hunk, "a.txt").unwrap().path, "a.txt");

        let mismatch = validate_single_hunk_patch(single_hunk, "b.txt").unwrap_err();
        assert!(matches!(mismatch, HunkError::BadRequest(_)), "expected BadRequest, got {mismatch:?}");

        let bad_cases = [
            "",
            "   \n  ",
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n", // no @@ hunk
            "@@ -1 +1 @@\n-old\n+new\n",                              // no file header
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b\n@@ -10 +10 @@\n-c\n+d\n", // 2 hunks
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-c\n+d\n", // 2 files
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-caf\u{fffd}\n+cafe\n", // replacement char
        ];
        for patch in bad_cases {
            let err = validate_single_hunk_patch(patch, "a.txt").unwrap_err();
            assert!(matches!(err, HunkError::BadRequest(_)), "expected BadRequest for:\n{patch}\ngot: {err:?}");
        }
    }

    fn changed_block(label: &str, before: &str, after: &str) -> (crate::git_diff::tests::TempGitRepo, Vec<crate::git_diff::DiffHunk>) {
        let repo = repo_with(label, &[("a.txt", before)]);
        repo.write("a.txt", after);
        let hunks = parse_unified_hunks(&repo.run_git(&["diff"]), false);
        (repo, hunks)
    }

    #[tokio::test]
    async fn undone_parts_come_back_after_an_agent_added_a_line_above() {
        let base: String = (1..=60).map(|n| format!("line {n}\n")).collect();
        let edited = base.replace("line 5\n", "line 5\nnew\n").replace("line 30\n", "").replace("line 55\n", "LINE 55\n");
        let (repo, hunks) = changed_block("hunk-moved", &base, &edited);
        assert_eq!(hunks.len(), 3);
        let mut parts = Vec::new();
        for _ in &hunks {
            // The list is read again after each one, so the line numbers are those of now.
            let now = parse_unified_hunks(&repo.run_git(&["diff"]), false).remove(0);
            let left_as = revert_hunk(&repo.path, &now.patch_text, "a.txt", false).await.unwrap();
            parts.push(undone(&now.patch_text, "a.txt", false, &left_as));
        }
        assert_eq!(repo.read("a.txt").unwrap(), base);
        repo.write("a.txt", &format!("from an agent\n{base}"));
        for part in &parts {
            restore_hunk(&repo.path, part).await.unwrap();
        }
        assert_eq!(repo.read("a.txt").unwrap(), format!("from an agent\n{edited}"));
    }

    #[tokio::test]
    async fn an_undone_part_never_guesses_its_place() {
        let block = "start\n  one\n  two\n  three\nend\n";
        let changed = "start\n  one\n  two\n  new\n  three\nend\n";
        let filler: String = (1..=10).map(|n| format!("filler {n}\n")).collect();
        let edited = format!("{block}{filler}{changed}");
        let (repo, hunks) = changed_block("hunk-guess", &format!("{block}{filler}{block}"), &edited);
        let left_as = revert_hunk(&repo.path, &hunks[0].patch_text, "a.txt", false).await.unwrap();
        let part = undone(&hunks[0].patch_text, "a.txt", false, &left_as);

        // Nothing else changed, so it is the second block, although the first one reads the same.
        restore_hunk(&repo.path, &part).await.unwrap();
        assert_eq!(repo.read("a.txt").unwrap(), edited);
        revert_hunk(&repo.path, &hunks[0].patch_text, "a.txt", false).await.unwrap();

        for (now, why) in [
            (format!("above\n{block}{filler}{block}"), SEVERAL_PLACES_MSG),
            (format!("{filler}{}", block.replace("two", "2")), NO_PLACE_MSG),
            (String::new(), NO_PLACE_MSG),
            // It is back already, and only the other block could still take it.
            (edited.clone(), SEVERAL_PLACES_MSG),
        ] {
            repo.write("a.txt", &now);
            assert_eq!(restore_hunk(&repo.path, &part).await, Err(HunkError::Stale(why.into())));
            assert_eq!(repo.read("a.txt").unwrap(), now);
        }
        let back = edited.replacen("two", "2", 1);
        repo.write("a.txt", &back);
        restore_hunk(&repo.path, &part).await.unwrap();
        assert_eq!(repo.read("a.txt").unwrap(), back, "it is back already, and stays there once");
    }

    /// Between reading the file and changing it, an agent moves the lines, so that others that read the same are there.
    #[tokio::test]
    async fn a_file_that_changes_in_the_last_moment_is_left_alone() {
        let block = "start\n  one\n  new\n  two\nend\n";
        let base = format!("{block}x\n").replace("  new\n", "");
        let (repo, hunks) = changed_block("hunk-race", &base, &format!("{block}x\n"));
        let text = text_in(&repo.path, "a.txt", Place::File).await.unwrap();
        let fitted = fit(&hunks[0].patch_text, &text, true, Place::File, Spot::Exact).unwrap();
        assert_eq!(fitted.result, base.as_bytes());
        for now in [format!("{block}{block}x\n"), format!("above\n{block}x\n"), format!("{block}{block}{block}x\n")] {
            repo.write("a.txt", &now);
            let refused = apply_fitted(&repo.path, "a.txt", &fitted, Place::File, true).await;
            assert_eq!(refused, Err(HunkError::Stale(STALE_MSG.into())));
            assert_eq!(repo.read("a.txt").unwrap(), now);
        }
        // What an agent wrote below it stays.
        repo.write("a.txt", &format!("{block}x\nbelow\n"));
        apply_fitted(&repo.path, "a.txt", &fitted, Place::File, true).await.unwrap();
        assert_eq!(repo.read("a.txt").unwrap(), format!("{base}below\n"));
    }

    /// First the part that isn't staged, then the staged one. The file is newer than Git's record of it, and yet the same.
    #[tokio::test]
    async fn a_staged_part_can_be_undone_after_one_that_was_not_staged() {
        let base = two_hunk_file_base();
        let repo = repo_with("hunk-both", &[("a.txt", &base)]);
        let first = base.replace("line 2\n", "line 2 edited\n");
        repo.write("a.txt", &first);
        repo.run_git(&["add", "a.txt"]);
        repo.write("a.txt", &first.replace("line 22\n", "line 22 edited\n"));
        let staged = parse_unified_hunks(&repo.run_git(&["diff", "--cached"]), true).remove(0);
        let not_staged = parse_unified_hunks(&repo.run_git(&["diff"]), false).remove(0);
        tokio::time::sleep(Duration::from_millis(1_200)).await;

        revert_hunk(&repo.path, &not_staged.patch_text, "a.txt", false).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        let left_as = revert_hunk(&repo.path, &staged.patch_text, "a.txt", true).await.unwrap();
        assert_eq!(repo.read("a.txt").unwrap(), base);
        assert!(repo.run_git(&["status", "--porcelain"]).is_empty());

        // With other changes in the file it comes back into the file only.
        repo.write("a.txt", &format!("above\n{base}"));
        assert!(!restore_hunk(&repo.path, &undone(&staged.patch_text, "a.txt", true, &left_as)).await.unwrap());
        assert_eq!(repo.read("a.txt").unwrap(), format!("above\n{first}"));
    }

    #[tokio::test]
    async fn the_rest_of_the_file_keeps_every_byte() {
        let numbered = |end: &str| (1..=20).map(|n| format!("line {n}{end}")).collect::<String>();
        let files: [Vec<u8>; 4] = [
            numbered("\r\n").into_bytes(),
            format!("{}last", numbered("\n")).into_bytes(),
            [numbered("\n").as_bytes(), b"caf\xe9\n"].concat(),
            format!("\r\n\n{}\r\n\n", numbered("\n")).into_bytes(),
        ];
        for base in files {
            let repo = repo_with("hunk-bytes", &[("other.txt", "x\n")]);
            let file = repo.path.join("a.txt");
            std::fs::write(&file, &base).unwrap();
            repo.run_git(&["add", "."]);
            repo.run_git(&["commit", "-qm", "Bytes"]);
            let at = base.windows(6).position(|six| six == b"line 9").unwrap();
            let edited = [&base[..at], b"LINE 9", &base[at + 6..]].concat();
            std::fs::write(&file, &edited).unwrap();
            let hunks = parse_unified_hunks(&repo.run_git(&["diff"]), false);
            let left_as = revert_hunk(&repo.path, &hunks[0].patch_text, "a.txt", false).await.unwrap();
            assert_eq!(std::fs::read(&file).unwrap(), base);
            assert_eq!(left_as, hash(&base));
            restore_hunk(&repo.path, &undone(&hunks[0].patch_text, "a.txt", false, &left_as)).await.unwrap();
            assert_eq!(std::fs::read(&file).unwrap(), edited);
        }
    }
}
