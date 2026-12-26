//! Prompts kept for later: Markdown files a person saved from the message box, next to the ones Claude Code and
//! Codex keep in folders of their own.

use crate::api::fail;
use crate::fleet_harness::custom_commands;
use crate::orchestrator::AppState;
use anyhow::{Context, Result, bail};
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::io::Write as _;
use std::path::{self, PathBuf};
use std::sync::Arc;

const MAX_PROMPT_BYTES: usize = 200_000;
const MAX_NAME_CHARS: usize = 40;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/prompts", get(list_api).post(save_api)).route("/api/prompts/{name}", delete(delete_api))
}

pub fn folder() -> PathBuf {
    nb_core::nb_home_dir().join("prompts")
}

#[derive(Deserialize)]
struct ListQuery {
    cwd: Option<String>,
}

async fn list_api(Query(q): Query<ListQuery>) -> Response {
    let prompts = tokio::task::spawn_blocking(move || custom_commands(q.cwd.as_deref())).await.unwrap_or_default();
    Json(json!({ "prompts": prompts })).into_response()
}

#[derive(Deserialize)]
struct SaveReq {
    text: String,
}

async fn save_api(Json(req): Json<SaveReq>) -> Response {
    match save(&folder(), &req.text) {
        Ok(name) => Json(json!({ "name": name })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("The prompt was not saved: {e:#}")),
    }
}

async fn delete_api(Path(name): Path<String>) -> Response {
    match remove(&folder(), &name) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// Saves the text under a name made from its first words, which is free to be changed in the folder.
fn save(folder: &path::Path, text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        bail!("there is no text to save.");
    }
    if text.len() > MAX_PROMPT_BYTES {
        bail!("it is longer than {} KB.", MAX_PROMPT_BYTES / 1000);
    }
    std::fs::create_dir_all(folder).with_context(|| format!("{} can't be created", folder.display()))?;
    let base = name_for(text);
    for n in 1..1000 {
        let name = if n == 1 { base.clone() } else { format!("{base}-{n}") };
        let path = folder.join(format!("{name}.md"));
        match std::fs::File::create_new(&path) {
            Ok(mut file) => {
                file.write_all(format!("{text}\n").as_bytes()).with_context(|| format!("{} can't be written", path.display()))?;
                return Ok(name);
            }
            // Saving the same prompt twice doesn't leave two of them.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if std::fs::read_to_string(&path).is_ok_and(|saved| saved.trim() == text) {
                    return Ok(name);
                }
            }
            Err(e) => return Err(e).with_context(|| format!("{} can't be written", path.display())),
        }
    }
    bail!("there are too many prompts with this beginning.")
}

/// The first words, in the form `/name` can be typed.
fn name_for(text: &str) -> String {
    let first = text.lines().find(|line| line.chars().any(char::is_alphanumeric)).unwrap_or("");
    let mut name = String::new();
    for word in first.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()) {
        if !name.is_empty() && name.len() + word.len() >= MAX_NAME_CHARS {
            break;
        }
        name = if name.is_empty() { word.into() } else { format!("{name}-{word}") };
    }
    name.truncate(MAX_NAME_CHARS);
    if name.is_empty() { "prompt".into() } else { name.to_lowercase() }
}

fn remove(folder: &path::Path, name: &str) -> Result<()> {
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
        bail!("There is no saved prompt with this name.");
    }
    match std::fs::remove_file(folder.join(format!("{name}.md"))) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other.with_context(|| format!("The prompt could not be deleted from {}", folder.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_is_named_after_its_first_words() {
        assert_eq!(name_for("Review the diff for bugs, then fix them.\nBe strict."), "review-the-diff-for-bugs-then-fix-them");
        assert_eq!(name_for("\n## Write a plan\n"), "write-a-plan");
        assert_eq!(name_for("計画を書いて"), "prompt");
        assert_eq!(name_for(&"x".repeat(90)).len(), MAX_NAME_CHARS);
    }

    #[test]
    fn saving_never_replaces_another_prompt_and_deleting_stays_in_the_folder() {
        let home = std::env::temp_dir().join(nb_core::new_id("nb-prompts"));
        let folder = home.join("prompts");
        assert_eq!(save(&folder, "Review it\nstrictly").unwrap(), "review-it");
        assert_eq!(save(&folder, "Review it\nkindly").unwrap(), "review-it-2");
        assert_eq!(save(&folder, " Review it\nstrictly ").unwrap(), "review-it", "the same prompt again");
        assert_eq!(std::fs::read_to_string(folder.join("review-it.md")).unwrap(), "Review it\nstrictly\n");
        assert!(save(&folder, " \n").unwrap_err().to_string().contains("no text"));

        std::fs::write(home.join("other.md"), "keep").unwrap();
        for outside in ["../other", "", "/etc/hosts", "a/b"] {
            assert!(remove(&folder, outside).is_err(), "{outside}");
        }
        remove(&folder, "review-it").unwrap();
        remove(&folder, "review-it").unwrap();
        assert!(home.join("other.md").exists() && !folder.join("review-it.md").exists());
        std::fs::remove_dir_all(home).unwrap();
    }
}
