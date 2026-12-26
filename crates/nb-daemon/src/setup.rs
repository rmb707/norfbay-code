//! What the first-run screen shows: which coding agents and model servers this computer has, and folders
//! that look like projects. Nothing here needs the internet.

use crate::orchestrator::{AppState, discover_all_providers};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig, git_version};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Mutex;

/// Coding agents a person may have installed or want to install.
struct Cli {
    id: &'static str,
    name: &'static str,
    driver: ProviderDriverKind,
    sign_in: &'static str,
}

const CLIS: [Cli; 4] = [
    Cli { id: "claude-code", name: "Claude Code", driver: ProviderDriverKind::ClaudeCli, sign_in: "claude auth login" },
    Cli { id: "codex", name: "OpenAI Codex", driver: ProviderDriverKind::CodexCli, sign_in: "codex login" },
    Cli { id: "cursor", name: "Cursor", driver: ProviderDriverKind::CursorCli, sign_in: "cursor-agent login" },
    Cli { id: "grok-cli", name: "Grok", driver: ProviderDriverKind::GrokAcp, sign_in: "grok login" },
];

/// Model servers people run themselves, at the address they use unless told otherwise.
const SERVERS: [(&str, &str); 2] = [("Ollama", "http://127.0.0.1:11434/v1"), ("LM Studio", "http://127.0.0.1:1234/v1")];

/// Where people keep code. Documents and Desktop are left out: on a Mac, looking there asks for permission.
const CODE_FOLDERS: [&str; 9] = ["Developer", "Projects", "projects", "Code", "code", "src", "dev", "repos", "workspace"];
const MAX_FOLDERS: usize = 6;

/// How long an agent gets to say whether it is signed in.
const PATIENCE: Duration = Duration::from_secs(8);

#[derive(Serialize)]
struct Agent {
    id: String,
    name: String,
    installed: bool,
    /// `None` when there is no way to tell.
    signed_in: Option<bool>,
    install: Option<&'static str>,
    sign_in: Option<&'static str>,
    /// Its program is here, but NB Code doesn't use it until the user picks it.
    to_add: bool,
}

#[derive(Serialize)]
struct Server {
    name: &'static str,
    base_url: &'static str,
    models: Vec<String>,
}

#[derive(Serialize)]
struct Folder {
    name: String,
    path: String,
}

#[derive(Serialize)]
struct Setup {
    agents: Vec<Agent>,
    servers: Vec<Server>,
    folders: Vec<Folder>,
    git_problem: Option<git_version::Problem>,
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/setup", get(setup))
}

async fn setup(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    // Looks again each time, so an agent installed a moment ago shows up without a restart.
    let providers = discover_all_providers();
    *state.providers.write().expect("providers lock") = providers.clone();

    let known = futures::future::join_all(CLIS.iter().map(|cli| {
        let found = providers.iter().find(|p| p.id == cli.id && p.enabled);
        async move {
            Agent {
                id: cli.id.into(),
                name: cli.name.into(),
                installed: found.is_some(),
                signed_in: match found {
                    Some(provider) => signed_in(provider).await,
                    None => None,
                },
                install: cli.driver.cli().and_then(|cli| cli.install),
                sign_in: Some(cli.sign_in),
                to_add: false,
            }
        }
    }));
    let others =
        providers.iter().filter(|p| p.enabled && p.provider_tier != "orchestrator" && CLIS.iter().all(|cli| cli.id != p.id)).map(|p| {
            Agent {
                id: p.id.clone(),
                name: p.display_name.clone(),
                installed: true,
                signed_in: None,
                install: None,
                sign_in: p.driver.cli().map(|cli| cli.sign_in),
                to_add: false,
            }
        });
    let found = crate::coding_agents::found(&providers).into_iter().map(|(id, name)| Agent {
        id,
        name,
        installed: true,
        signed_in: None,
        install: None,
        sign_in: None,
        to_add: true,
    });
    let servers = futures::future::join_all(SERVERS.iter().map(|(name, base_url)| models_at(name, base_url)));
    let (known, servers, git_problem) = tokio::join!(known, servers, git_problem());
    Json(Setup {
        agents: known.into_iter().chain(others).chain(found).collect(),
        servers: servers.into_iter().flatten().collect(),
        folders: std::env::home_dir().map(|home| recent_repositories(&home)).unwrap_or_default(),
        git_problem,
    })
}

static SIGNED_IN: Mutex<Option<(Instant, HashMap<String, Option<bool>>)>> = Mutex::const_new(None);

/// For when someone may just have signed in or out.
pub async fn forget_signed_in() {
    crate::provider_models::forget();
    *SIGNED_IN.lock().await = None;
}

/// What to type in a terminal to sign in and nothing else, for the agents that have a command for that.
pub fn sign_in_command(provider_id: &str) -> Option<&'static str> {
    CLIS.iter().find(|cli| cli.id == provider_id).map(|cli| cli.sign_in)
}

/// The maker's own command to install one of these agents.
pub fn install_command(provider_id: &str) -> Option<&'static str> {
    CLIS.iter().find(|cli| cli.id == provider_id).and_then(|cli| cli.driver.cli()?.install)
}

/// Whether the providers that can tell are signed in. Asking takes a moment, so an answer counts for a while.
pub async fn signed_in_agents(providers: &[ProviderInstanceConfig]) -> HashMap<String, Option<bool>> {
    let mut known = SIGNED_IN.lock().await;
    if let Some((asked, answers)) = &*known
        && asked.elapsed() < Duration::from_secs(60)
    {
        return answers.clone();
    }
    let used = providers.iter().filter(|p| p.enabled && p.provider_tier != "orchestrator" && p.driver != ProviderDriverKind::AcpAgent);
    let asking = used.map(|p| async move { (p.id.clone(), signed_in(p).await) });
    let answers: HashMap<_, _> = futures::future::join_all(asking).await.into_iter().collect();
    *known = Some((Instant::now(), answers.clone()));
    answers
}

async fn signed_in(provider: &ProviderInstanceConfig) -> Option<bool> {
    let provider = provider.clone();
    // It goes on after that, so that whoever asks next gets the answer.
    let asking = tokio::spawn(async move { nb_providers::signed_in(&provider).await });
    tokio::time::timeout(PATIENCE, asking).await.ok()?.ok()?
}

pub(crate) async fn git_problem() -> Option<git_version::Problem> {
    // On a Mac without the developer tools, running `git` itself opens an installer window.
    let has_tools = !cfg!(target_os = "macos") || output("xcode-select", &["-p"]).await.is_some_and(|out| out.status.success());
    let program = if has_tools { "git" } else { "/opt/homebrew/bin/git" };
    match output(program, &["--version"]).await.filter(|out| out.status.success()) {
        Some(out) => git_version::Problem::too_old(&String::from_utf8_lossy(&out.stdout)),
        None => Some(git_version::Problem::missing()),
    }
}

async fn output(program: &str, args: &[&str]) -> Option<std::process::Output> {
    let run = tokio::process::Command::new(program).args(args).stdin(Stdio::null()).kill_on_drop(true).output();
    tokio::time::timeout(Duration::from_secs(6), run).await.ok()?.ok()
}

async fn models_at(name: &'static str, base_url: &'static str) -> Option<Server> {
    let client = reqwest::Client::builder().timeout(Duration::from_millis(800)).build().ok()?;
    let reply: Value = client.get(format!("{base_url}/models")).send().await.ok()?.json().await.ok()?;
    let models = chat_models(&reply);
    (!models.is_empty()).then_some(Server { name, base_url, models })
}

fn chat_models(reply: &Value) -> Vec<String> {
    let listed = reply["data"].as_array().into_iter().flatten();
    listed.filter_map(|m| m["id"].as_str()).filter(|id| !id.contains("embed")).map(String::from).collect()
}

/// Git repositories in the usual places, the one used last first.
fn recent_repositories(home: &Path) -> Vec<Folder> {
    let mut found: Vec<(SystemTime, Folder)> = Vec::new();
    for parent in CODE_FOLDERS {
        for entry in std::fs::read_dir(home.join(parent)).into_iter().flatten().flatten() {
            let path = entry.path();
            // Rewritten by every commit, checkout and `git status`.
            let Ok(used) = std::fs::metadata(path.join(".git/index")).and_then(|index| index.modified()) else {
                continue;
            };
            let folder = Folder { name: entry.file_name().to_string_lossy().into(), path: path.display().to_string() };
            // `Code` and `code` are the same folder on most Macs.
            if !found.iter().any(|(_, seen)| seen.path.eq_ignore_ascii_case(&folder.path)) {
                found.push((used, folder));
            }
        }
    }
    found.sort_by_key(|(used, _)| std::cmp::Reverse(*used));
    found.into_iter().take(MAX_FOLDERS).map(|(_, folder)| folder).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_models_that_can_chat_are_offered() {
        let reply = json!({ "data": [{ "id": "qwen3:8b" }, { "id": "nomic-embed-text" }, {}] });
        assert_eq!(chat_models(&reply), ["qwen3:8b"]);
        assert!(chat_models(&json!({ "error": "no" })).is_empty());
    }

    #[test]
    fn finds_repositories_and_nothing_else() {
        let home = std::env::temp_dir().join(nb_core::new_id("setup"));
        std::fs::create_dir_all(home.join("Projects/shop/.git")).unwrap();
        std::fs::write(home.join("Projects/shop/.git/index"), "").unwrap();
        std::fs::create_dir_all(home.join("Projects/holiday-photos")).unwrap();
        let names: Vec<_> = recent_repositories(&home).into_iter().map(|f| f.name).collect();
        assert_eq!(names, ["shop"]);
        assert!(recent_repositories(&home.join("nobody")).is_empty());
        std::fs::remove_dir_all(&home).unwrap();
    }
}
