//! Shared configuration and keychain helpers for optional external integrations (GitLab, Linear, Slack).
//!
//! Configuration lives in `~/.nb-code/integrations.json` (private 0600 JSON, separate from `settings.json`
//! so older versions never wipe unknown fields). Secrets NEVER appear in JSON — they live exclusively in
//! `nb_core::keychain`.

use crate::api::fail;
use crate::code_host::Repo;
use crate::orchestrator::AppState;
use anyhow::Result;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use nb_core::keychain;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

pub const GITLAB_KEYCHAIN_SERVICE: &str = "dev.nbcode.integration.gitlab";
pub const GITLAB_TOKEN_ACCOUNT: &str = "token";

pub const LINEAR_KEYCHAIN_SERVICE: &str = "dev.nbcode.integration.linear";
pub const LINEAR_API_KEY_ACCOUNT: &str = "api_key";

pub const SLACK_KEYCHAIN_SERVICE: &str = "dev.nbcode.integration.slack";
pub const SLACK_SIGNING_SECRET_ACCOUNT: &str = "signing_secret";
pub const SLACK_BOT_TOKEN_ACCOUNT: &str = "bot_token";
pub const SLACK_APP_TOKEN_ACCOUNT: &str = "app_token";

fn default_gitlab_host() -> String {
    "gitlab.com".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GitLabConfig {
    pub enabled: bool,
    #[serde(default = "default_gitlab_host")]
    pub host: String,
    #[serde(default)]
    pub viewer: Option<String>,
}

impl Default for GitLabConfig {
    fn default() -> Self {
        Self { enabled: false, host: default_gitlab_host(), viewer: None }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinearConfig {
    pub enabled: bool,
    pub default_team_id: Option<String>,
    pub viewer: Option<String>,
    /// Optional per-project Linear team overrides: NB Code project_id -> Linear team_id.
    #[serde(default)]
    pub project_teams: BTreeMap<String, String>,
}

fn default_slack_mode() -> String {
    "socket".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SlackConfig {
    pub enabled: bool,
    /// `"socket"` (outbound WebSocket, zero firewall/tunnel setup) or `"webhook"` (Events API HTTP).
    #[serde(default = "default_slack_mode")]
    pub mode: String,
    /// Explicit owner-configured allowlist of Slack user IDs (e.g. `U0123ABC`). Empty = deny all.
    pub allowed_users: Vec<String>,
    /// Explicit owner-configured allowlist of Slack channel IDs (e.g. `C0123ABC` or `D0123ABC`). Empty = deny all.
    pub allowed_channels: Vec<String>,
    pub default_project_id: Option<String>,
    /// Optional per-channel project routing: Slack channel_id -> NB Code project_id.
    #[serde(default)]
    pub channel_projects: BTreeMap<String, String>,
    pub workspace: Option<String>,
}

impl Default for SlackConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: default_slack_mode(),
            allowed_users: Vec::new(),
            allowed_channels: Vec::new(),
            default_project_id: None,
            channel_projects: BTreeMap::new(),
            workspace: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IntegrationsConfig {
    pub gitlab: GitLabConfig,
    pub linear: LinearConfig,
    pub slack: SlackConfig,
}

fn config_path() -> PathBuf {
    nb_core::nb_home_dir().join("integrations.json")
}

/// Normalizes a hostname such as `https://gitlab.example.com/` -> `gitlab.example.com`.
pub fn normalize_host(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let without_scheme = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://")).unwrap_or(&lower);
    without_scheme.split('/').next().unwrap_or_default().trim().to_string()
}

pub fn load() -> IntegrationsConfig {
    let mut cfg: IntegrationsConfig = nb_core::files::read(&config_path());
    let host = normalize_host(&cfg.gitlab.host);
    cfg.gitlab.host = if host.is_empty() { default_gitlab_host() } else { host };
    cfg
}

pub fn update(change: impl FnOnce(&mut IntegrationsConfig)) -> Result<IntegrationsConfig> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut cfg = load();
    change(&mut cfg);
    let host = normalize_host(&cfg.gitlab.host);
    cfg.gitlab.host = if host.is_empty() { default_gitlab_host() } else { host };
    nb_core::files::write(&config_path(), &cfg)?;
    Ok(cfg)
}

// The keychain can take seconds, or wait for a person. Everything else goes on meanwhile.

pub async fn read_secret(service: &'static str, account: &'static str) -> Option<String> {
    let read = tokio::task::spawn_blocking(move || keychain::read(service, Some(account))).await;
    read.ok()?.ok().flatten().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

pub async fn write_secret(service: &'static str, account: &'static str, value: &str) -> Result<()> {
    let value = value.trim().to_string();
    tokio::task::spawn_blocking(move || keychain::write(service, account, &value)).await?
}

pub async fn delete_secret(service: &'static str, account: &'static str) -> Result<bool> {
    tokio::task::spawn_blocking(move || keychain::delete(service, Some(account))).await?
}

pub fn redacted_error(status: StatusCode, message: impl AsRef<str>) -> Response {
    fail(status, nb_core::redact_text(message.as_ref()))
}

const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DetectedIntegration {
    pub id: String,
    pub name: String,
    /// `"builtin"` or `"catalog"`
    pub kind: &'static str,
    pub reason: String,
    pub connected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

fn read_small_text(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// Parses remote URLs directly from `.git/config` without spawning git or executing hooks.
pub fn git_remote_hosts(workspace_root: &Path) -> Vec<String> {
    let git_path = workspace_root.join(".git");
    let config_path = if git_path.is_dir() {
        git_path.join("config")
    } else if let Some(pointer) = read_small_text(&git_path)
        && let Some(dir) = pointer.lines().next().and_then(|l| l.strip_prefix("gitdir:"))
    {
        let resolved = PathBuf::from(dir.trim());
        let base = if resolved.is_absolute() { resolved } else { workspace_root.join(resolved) };
        let direct = base.join("config");
        if direct.is_file() { direct } else { base.join("..").join("..").join("config") }
    } else {
        return Vec::new();
    };
    let Some(text) = read_small_text(&config_path) else {
        return Vec::new();
    };
    let mut hosts = BTreeSet::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("url")
            && let Some(raw) = rest.trim_start().strip_prefix('=')
            && let Some(repo) = Repo::from_remote_public(raw.trim())
        {
            hosts.insert(repo.host);
        }
    }
    hosts.into_iter().collect()
}

/// Fast read-only scan of a project's git remotes and top-level manifests to suggest native integrations.
pub fn detect_in_workspace(workspace_root: &Path) -> Vec<DetectedIntegration> {
    let mut out: Vec<DetectedIntegration> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut push = |id: &str, name: &str, kind: &'static str, reason: String, host: Option<String>| {
        if seen.insert(id.to_string()) {
            out.push(DetectedIntegration { id: id.into(), name: name.into(), kind, reason, connected: false, host });
        }
    };

    for host in git_remote_hosts(workspace_root) {
        if host == "github.com" || host.ends_with(".ghe.com") {
            push("github", "GitHub", "builtin", format!("Git remote uses {host}"), Some(host));
        } else if host.split('.').any(|part| part.starts_with("gitlab")) {
            push("gitlab", "GitLab", "builtin", format!("Git remote uses {host}"), Some(host));
        }
    }

    if workspace_root.join(".github").is_dir() {
        push("github", "GitHub", "builtin", "Found .github/ workflows".into(), Some("github.com".into()));
    }
    if workspace_root.join(".gitlab-ci.yml").is_file() {
        push("gitlab", "GitLab", "builtin", "Found .gitlab-ci.yml".into(), None);
    }
    if workspace_root.join("wrangler.toml").is_file()
        || workspace_root.join("wrangler.jsonc").is_file()
        || workspace_root.join("wrangler.json").is_file()
    {
        push("cloudflare", "Cloudflare", "catalog", "Found Wrangler config".into(), None);
    }
    if workspace_root.join("prisma").join("schema.prisma").is_file() {
        push("postgres", "Postgres", "catalog", "Found Prisma schema".into(), None);
    }
    if ["playwright.config.ts", "playwright.config.js", "playwright.config.mjs"].iter().any(|f| workspace_root.join(f).is_file()) {
        push("playwright", "Playwright", "catalog", "Found Playwright config".into(), None);
    }

    let mut manifests = String::new();
    for file in ["package.json", "Cargo.toml", "pyproject.toml", "requirements.txt", "docker-compose.yml", "compose.yml"] {
        if let Some(content) = read_small_text(&workspace_root.join(file)) {
            manifests.push('\n');
            manifests.push_str(&content.to_ascii_lowercase());
        }
    }
    if !manifests.is_empty() {
        if manifests.contains("\"@cloudflare/") || manifests.contains("wrangler") {
            push("cloudflare", "Cloudflare", "catalog", "Uses Cloudflare SDK".into(), None);
        }
        if manifests.contains("\"stripe\"") || manifests.contains("\"@stripe/") || manifests.contains("stripe =") {
            push("stripe", "Stripe", "catalog", "Uses Stripe SDK".into(), None);
        }
        if manifests.contains("\"@sentry/") || manifests.contains("sentry-sdk") || manifests.contains("sentry =") {
            push("sentry", "Sentry", "catalog", "Uses Sentry error tracking".into(), None);
        }
        if manifests.contains("\"@linear/") || manifests.contains("linear-sdk") {
            push("linear", "Linear", "builtin", "Uses Linear SDK".into(), None);
        }
        if manifests.contains("\"@slack/") || manifests.contains("slack_sdk") || manifests.contains("slack-bolt") {
            push("slack", "Slack", "builtin", "Uses Slack SDK".into(), None);
        }
        if manifests.contains("\"pg\"")
            || manifests.contains("\"postgres\"")
            || manifests.contains("psycopg")
            || manifests.contains("postgres:")
        {
            push("postgres", "Postgres", "catalog", "Uses PostgreSQL".into(), None);
        }
        if manifests.contains("\"@playwright/") || manifests.contains("\"playwright\"") {
            push("playwright", "Playwright", "catalog", "Uses Playwright".into(), None);
        }
    }

    out
}

async fn detect_project_integrations_api(State(state): State<Arc<AppState>>, AxumPath(id): AxumPath<String>) -> Response {
    let project = match state.store.get_project(&id) {
        Ok(Some(p)) => p,
        Ok(None) => return fail(StatusCode::NOT_FOUND, "Project not found."),
        Err(err) => return redacted_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let root = PathBuf::from(&project.workspace_root);
    let mut detected = tokio::task::spawn_blocking(move || detect_in_workspace(&root)).await.unwrap_or_default();
    let cfg = load();
    let mcp_cards = state.mcp.list_connectors();
    let gh_signed_in = if detected.iter().any(|d| d.id == "github") { crate::github::is_signed_in_cached().await } else { false };
    let gl_connected = cfg.gitlab.enabled
        && (read_secret(GITLAB_KEYCHAIN_SERVICE, GITLAB_TOKEN_ACCOUNT).await.is_some()
            || (cfg.gitlab.host == "gitlab.com" && state.mcp.has_saved_token("gitlab")));
    let lin_connected = cfg.linear.enabled
        && (read_secret(LINEAR_KEYCHAIN_SERVICE, LINEAR_API_KEY_ACCOUNT).await.is_some() || state.mcp.has_saved_token("linear"));
    let slk_connected = cfg.slack.enabled && read_secret(SLACK_KEYCHAIN_SERVICE, SLACK_BOT_TOKEN_ACCOUNT).await.is_some();

    for item in &mut detected {
        item.connected = match item.id.as_str() {
            "github" => gh_signed_in,
            "gitlab" => gl_connected,
            "linear" => lin_connected,
            "slack" => slk_connected,
            other => mcp_cards
                .iter()
                .any(|c| c.id == other && c.enabled && (c.keychain_connected || c.status == "connected" || c.status == "native_ready")),
        };
    }
    Json(json!({ "project_id": project.id, "project_title": project.title, "detected": detected })).into_response()
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/projects/{id}/integrations/detect", get(detect_project_integrations_api))
        .merge(crate::github::integration_routes())
        .merge(super::gitlab::routes())
        .merge(super::linear::routes())
        .merge(super::slack_bridge::routes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_host_strips_scheme_and_path() {
        assert_eq!(normalize_host("https://GitLab.Example.com/api/v4"), "gitlab.example.com");
        assert_eq!(normalize_host("HTTPS://GITLAB.COM/"), "gitlab.com");
        assert_eq!(normalize_host("http://gitlab.local:8443/"), "gitlab.local:8443");
        assert_eq!(normalize_host("  gitlab.com "), "gitlab.com");
        assert_eq!(normalize_host(""), "");
    }

    #[test]
    fn detects_project_integrations_from_git_remotes_and_manifests() {
        let dir = std::env::temp_dir().join(format!("nb-detect-{}", nb_core::new_id("t")));
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".git/config"), "[remote \"origin\"]\n\turl = git@gitlab.acme.internal:eng/app.git\n").unwrap();
        std::fs::write(dir.join("wrangler.toml"), "name = \"worker\"\n").unwrap();
        std::fs::write(dir.join("package.json"), r#"{"dependencies":{"stripe":"^14","@sentry/node":"^8","pg":"^8"}}"#).unwrap();

        let found = detect_in_workspace(&dir);
        let ids: Vec<&str> = found.iter().map(|d| d.id.as_str()).collect();
        assert!(
            ids.contains(&"gitlab")
                && ids.contains(&"cloudflare")
                && ids.contains(&"stripe")
                && ids.contains(&"sentry")
                && ids.contains(&"postgres"),
            "{ids:?}"
        );
        assert_eq!(found.iter().find(|d| d.id == "gitlab").unwrap().host.as_deref(), Some("gitlab.acme.internal"));

        let empty = std::env::temp_dir().join(format!("nb-detect-empty-{}", nb_core::new_id("t")));
        std::fs::create_dir_all(&empty).unwrap();
        assert!(detect_in_workspace(&empty).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&empty);
    }
}
