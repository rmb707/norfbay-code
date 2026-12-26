use crate::app_bundle;
use crate::orchestrator::AppState;
use crate::thread_worktrees::{finish, run_cmd};
use anyhow::{Context, Result, bail};
use chrono::Utc;
use nb_core::{
    ChangeBadgeKind, ProviderDriverKind, ProviderInstanceConfig, ReleaseEntry, ReleaseHighlight, ReleaseManifest, UpdatePreferences,
    current_app_version, current_release_entry, is_version_newer, load_embedded_manifest, load_user_settings, nb_home_dir,
    normalize_version, sanitize_model_id, save_user_settings,
};
use nb_providers::{discover_anthropic_models, discover_openai_models};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tokio::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliToolStatus {
    pub id: String,
    pub provider_id: String,
    pub name: String,
    pub installed: bool,
    pub binary_path: Option<String>,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub can_auto_update: bool,
    pub update_command_preview: String,
    pub source_label: String,
    pub status_note: Option<String>,
    pub last_checked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrontierModelOffer {
    pub provider_id: String,
    pub provider_name: String,
    pub model_id: String,
    pub display_name: String,
    pub source: String,
    pub context_window: Option<usize>,
    pub recommended: bool,
    /// Released since the last check, rather than an older model that was never added.
    #[serde(default)]
    pub is_new: bool,
}

impl FrontierModelOffer {
    fn key(&self) -> String {
        format!("{}::{}", self.provider_id, self.model_id.to_lowercase())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppUpdateStatus {
    pub current_version: String,
    /// None while nobody could tell.
    pub latest_version: Option<String>,
    /// Why the last check gave no answer.
    #[serde(default)]
    pub error: Option<String>,
    pub update_available: bool,
    pub commits_ahead: u32,
    pub source: String,
    pub install_mode: String,
    pub can_install: bool,
    pub git_dirty: bool,
    pub channel: String,
    pub feed_url: Option<String>,
    pub download_url: Option<String>,
    pub sha256: Option<String>,
    pub html_url: Option<String>,
    pub incoming_release: Option<ReleaseEntry>,
    pub status_note: Option<String>,
}

impl AppUpdateStatus {
    /// What is known without an answer from anywhere.
    fn unknown(channel: &str) -> Self {
        Self {
            current_version: current_app_version().into(),
            latest_version: None,
            error: None,
            update_available: false,
            commits_ahead: 0,
            source: "none".into(),
            install_mode: "manual".into(),
            can_install: false,
            git_dirty: false,
            channel: channel.into(),
            feed_url: None,
            download_url: None,
            sha256: None,
            html_url: None,
            incoming_release: None,
            status_note: None,
        }
    }

    /// Compares a published release with this version, and tells whether NB Code can install it itself.
    fn from_release(release: ReleaseEntry, source: &str, channel: &str) -> Self {
        let newer = is_version_newer(&release.version, current_app_version());
        let file = release.download_url.as_deref().unwrap_or("");
        let is_checked = release.sha256.as_deref().is_some_and(app_bundle::is_sha256)
            && app_bundle::is_safe_address(file)
            && app_bundle::is_release_version(&release.version);
        Self {
            latest_version: Some(release.version.clone()),
            update_available: newer,
            source: source.into(),
            install_mode: if is_checked { "release_bundle" } else { "manual" }.into(),
            can_install: newer && is_checked,
            download_url: release.download_url.clone(),
            sha256: release.sha256.clone(),
            html_url: release.html_url.clone().filter(|url| url.starts_with("https://")),
            status_note: (newer && !is_checked).then(|| "Download this version and install it yourself.".into()),
            incoming_release: newer.then_some(release),
            ..Self::unknown(channel)
        }
    }

    /// For someone who has the source. Building it from here needs a second worktree; others build it themselves.
    fn built_from_source(self, git_dirty: bool, has_staging: bool) -> Self {
        let by_hand = "To update, run git pull in the folder of NB Code, build it again as the README says, and restart it.";
        Self {
            install_mode: if has_staging { "source_rebuild" } else { "manual" }.into(),
            can_install: self.update_available && has_staging && !git_dirty,
            status_note: (self.update_available && !has_staging).then(|| by_hand.into()),
            git_dirty,
            html_url: self.html_url.filter(|_| has_staging),
            ..self
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdatesSummaryPayload {
    /// Empty before the first check.
    pub checked_at: String,
    pub checking: bool,
    pub preferences: UpdatePreferences,
    pub app: AppUpdateStatus,
    pub clis: Vec<CliToolStatus>,
    pub model_offers: Vec<FrontierModelOffer>,
    pub current_release: Option<ReleaseEntry>,
    pub changelog: Vec<ReleaseEntry>,
    pub should_show_whats_new: bool,
    pub pending_badge_count: usize,
    pub recently_added_models: HashMap<String, String>,
    /// How the last installation of an update went.
    pub last_install: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliUpdateExecution {
    pub id: String,
    pub name: String,
    pub ok: bool,
    pub previous_version: Option<String>,
    pub new_version: Option<String>,
    pub command: String,
    pub output: String,
    pub new_models_discovered: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppInstallResult {
    pub ok: bool,
    pub mode: String,
    pub target_version: String,
    pub restarting: bool,
    pub message: String,
    pub log: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct PersistedUpdateSnapshot {
    checked_at: String,
    app: Option<AppUpdateStatus>,
    clis: Vec<CliToolStatus>,
    model_offers: Vec<FrontierModelOffer>,
    /// Every model offered so far, to tell a release from an older model. None before the first check.
    #[serde(default)]
    seen_offers: Option<BTreeSet<String>>,
    #[serde(default)]
    recently_added_models: HashMap<String, String>,
}

/// Enough to choose from without burying the page.
const MAX_OFFERS: usize = 24;

static UPDATES_CACHE: OnceLock<RwLock<Option<(Instant, PersistedUpdateSnapshot)>>> = OnceLock::new();
static UPDATES_REFRESHING: AtomicBool = AtomicBool::new(false);
static NEWEST_CHECK: AtomicU64 = AtomicU64::new(0);

fn snapshot_file_path() -> PathBuf {
    nb_home_dir().join("updates-state.json")
}

fn load_persisted_snapshot() -> Option<PersistedUpdateSnapshot> {
    let raw = std::fs::read_to_string(snapshot_file_path()).ok()?;
    let mut snap: PersistedUpdateSnapshot = serde_json::from_str(&raw).ok()?;
    // Found by the version before this one, which may have offered the version now running.
    snap.app = snap.app.filter(|app| app.current_version == current_app_version());
    Some(snap)
}

fn save_persisted_snapshot(snap: &PersistedUpdateSnapshot) {
    if let Err(e) = nb_core::files::write(&snapshot_file_path(), snap) {
        tracing::warn!("the result of the update check was not saved: {e:#}");
    }
}

fn compute_should_show_whats_new(prefs: &UpdatePreferences) -> bool {
    if !prefs.show_whats_new_popups {
        return false;
    }
    let cur = current_app_version();
    prefs.last_seen_version.as_deref() != Some(cur)
}

fn build_summary(snap: PersistedUpdateSnapshot, checking: bool) -> UpdatesSummaryPayload {
    let cfg = load_user_settings();
    let prefs = cfg.updates;
    let manifest = load_embedded_manifest();
    let current_rel = current_release_entry();
    let app = snap.app.unwrap_or_else(|| AppUpdateStatus::unknown(&prefs.channel));

    let outdated_clis = snap.clis.iter().filter(|c| c.update_available).count();
    let app_pending = usize::from(app.update_available);
    let model_pending = usize::from(snap.model_offers.iter().any(|offer| offer.is_new));
    let pending_badge_count = app_pending + outdated_clis + model_pending;
    let should_show_whats_new = compute_should_show_whats_new(&prefs);

    UpdatesSummaryPayload {
        checked_at: snap.checked_at,
        checking,
        preferences: prefs,
        app,
        clis: snap.clis,
        model_offers: snap.model_offers,
        current_release: current_rel,
        changelog: manifest.releases,
        should_show_whats_new,
        pending_badge_count,
        recently_added_models: snap.recently_added_models,
        last_install: last_swap_result(),
    }
}

/// Fast SWR read of update status (`<2 ms` when cached/persisted).
/// Pass `force = true` to run a fresh concurrent live check right now.
pub async fn get_updates_status(state: Arc<AppState>, force: bool) -> UpdatesSummaryPayload {
    let lock = UPDATES_CACHE.get_or_init(|| RwLock::new(None));
    let prefs = load_user_settings().updates;
    let ttl = Duration::from_secs(prefs.check_interval_hours.clamp(1, 72) * 3600);

    if !force {
        if let Some((ts, snap)) = lock.read().ok().and_then(|g| g.clone()) {
            if prefs.auto_check_enabled && ts.elapsed() > ttl && !UPDATES_REFRESHING.swap(true, Ordering::SeqCst) {
                let bg = state.clone();
                tokio::spawn(async move {
                    let _ = refresh_updates_internal(bg).await;
                    UPDATES_REFRESHING.store(false, Ordering::SeqCst);
                });
            }
            return build_summary(snap, UPDATES_REFRESHING.load(Ordering::SeqCst));
        }

        if !prefs.auto_check_enabled {
            return build_summary(load_persisted_snapshot().unwrap_or_default(), false);
        }
        // After a restart: what the last check found, while a new one runs.
        if let Some(disk_snap) = load_persisted_snapshot() {
            if !UPDATES_REFRESHING.swap(true, Ordering::SeqCst) {
                let bg = state.clone();
                tokio::spawn(async move {
                    let _ = refresh_updates_internal(bg).await;
                    UPDATES_REFRESHING.store(false, Ordering::SeqCst);
                });
            }
            return build_summary(disk_snap, true);
        }
    }

    let snap = refresh_updates_internal(state).await;
    build_summary(snap, false)
}

/// Warms update checks asynchronously on daemon boot (never blocks startup).
pub fn warm_updates_background(state: Arc<AppState>) {
    if !load_user_settings().updates.auto_check_enabled {
        return;
    }
    if UPDATES_REFRESHING.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        let _ = refresh_updates_internal(state).await;
        UPDATES_REFRESHING.store(false, Ordering::SeqCst);
        tracing::info!("NB Code live CLI, Frontier model, and app update status warmed");
    });
}

/// Flags the offers released since `previous`, and returns every offer seen so far.
fn mark_new_offers(offers: &mut [FrontierModelOffer], previous: &PersistedUpdateSnapshot) -> BTreeSet<String> {
    let mut seen = previous.seen_offers.clone().unwrap_or_default();
    let waiting: HashSet<String> = previous.model_offers.iter().filter(|o| o.is_new).map(|o| o.key()).collect();
    for offer in offers {
        let key = offer.key();
        // The first check can't tell what is new in a CLI's back catalogue. The hubs carry only
        // models that were put there on purpose.
        let first_seen = !seen.contains(&key) && (previous.seen_offers.is_some() || offer.source.ends_with("_hub"));
        offer.is_new = first_seen || waiting.contains(&key);
        seen.insert(key);
    }
    seen
}

async fn refresh_updates_internal(state: Arc<AppState>) -> PersistedUpdateSnapshot {
    let this_check = NEWEST_CHECK.fetch_add(1, Ordering::SeqCst) + 1;
    let providers = state.providers.read().expect("providers lock").clone();
    let prefs = load_user_settings().updates;

    let (app, clis, mut model_offers) =
        tokio::join!(check_app_update(&prefs), check_all_clis(&providers), scan_frontier_model_offers(&providers),);

    let previous = load_persisted_snapshot().unwrap_or_default();
    let seen_offers = mark_new_offers(&mut model_offers, &previous);
    if prefs.auto_add_models {
        let released = model_offers.iter().filter(|offer| offer.is_new);
        let targets = released.map(|offer| (offer.provider_id.clone(), offer.model_id.clone())).collect();
        match add_models(&state, targets) {
            Ok(added) if added > 0 => model_offers.retain(|offer| !offer.is_new),
            Ok(_) => {}
            Err(e) => tracing::warn!("could not add new models: {e:#}"),
        }
    }
    model_offers.sort_by_key(|offer| !offer.is_new);
    model_offers.truncate(MAX_OFFERS);

    let snap = PersistedUpdateSnapshot {
        checked_at: Utc::now().to_rfc3339(),
        app: Some(app),
        clis,
        model_offers,
        seen_offers: Some(seen_offers),
        recently_added_models: load_persisted_snapshot().unwrap_or_default().recently_added_models,
    };

    // Checks can overlap, and a slow one may have asked before the channel was changed.
    if NEWEST_CHECK.load(Ordering::SeqCst) == this_check {
        if let Ok(mut w) = UPDATES_CACHE.get_or_init(|| RwLock::new(None)).write() {
            *w = Some((Instant::now(), snap.clone()));
        }
        save_persisted_snapshot(&snap);
    }
    snap
}

// ---------------------------------------------------------------------------
// 1. LIVE FRONTIER CLI VERSION MONITOR + 1-CLICK OFFICIAL UPDATERS
// ---------------------------------------------------------------------------

fn http_client(timeout_secs: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(format!("NB-Code/{}", current_app_version()))
        .build()
        .unwrap_or_default()
}

fn find_binary(candidates: &[String]) -> Option<PathBuf> {
    for c in candidates {
        // A bare name is looked up in PATH only, not in the folder NB Code happens to run in.
        let p = PathBuf::from(c);
        if p.is_absolute() && p.is_file() {
            return Some(p);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        // An empty entry in the PATH means the current folder.
        for dir in std::env::split_paths(&path_var).filter(|dir| dir.is_absolute()) {
            for c in candidates {
                if !c.contains(std::path::is_separator) {
                    let full = dir.join(c);
                    if full.is_file() {
                        return Some(full);
                    }
                }
            }
        }
    }
    None
}

pub async fn run_cmd_capture(bin: &Path, args: &[&str], envs: &[(&str, &str)], timeout_secs: u64) -> Result<(bool, String)> {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let output = nb_core::running::output(&mut cmd, Duration::from_secs(timeout_secs))
        .await
        .map_err(|error| anyhow::anyhow!("{} failed: {error}", bin.display()))?;
    let mut combined = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&stderr);
    }
    Ok((output.status.success(), combined.trim().to_string()))
}

fn home_dir() -> String {
    std::env::var("HOME").unwrap_or_else(|_| ".".into())
}

/// Who put a CLI on this computer, and so who has to update it.
#[derive(Debug, PartialEq)]
enum InstalledBy {
    Npm,
    Homebrew {
        brew: PathBuf,
        name: String,
    },
    /// Its own installer, or a file put there by hand.
    Itself,
}

fn installed_by(bin: &Path) -> InstalledBy {
    let real = std::fs::canonicalize(bin).unwrap_or_else(|_| bin.to_path_buf());
    let parts: Vec<&str> = real.iter().filter_map(|part| part.to_str()).collect();
    if parts.contains(&"node_modules") {
        return InstalledBy::Npm;
    }
    let homebrew = parts.iter().position(|part| matches!(*part, "Cellar" | "Caskroom"));
    match homebrew.and_then(|at| Some((at, parts.get(at + 1)?))) {
        Some((at, name)) => {
            InstalledBy::Homebrew { brew: parts[..at].iter().collect::<PathBuf>().join("bin/brew"), name: name.to_string() }
        }
        None => InstalledBy::Itself,
    }
}

async fn check_all_clis(providers: &[ProviderInstanceConfig]) -> Vec<CliToolStatus> {
    let find_bin_hint = |pid: &str| providers.iter().find(|p| p.id == pid).and_then(|p| p.binary_path.clone());
    let (claude, codex, cursor, muse, antigravity, grok) = tokio::join!(
        check_claude_cli(find_bin_hint("claude-code")),
        check_codex_cli(find_bin_hint("codex")),
        check_cursor_cli(find_bin_hint("cursor")),
        check_muse_cli(find_bin_hint("muse")),
        check_antigravity_cli(),
        check_grok_cli(find_bin_hint("grok")),
    );
    vec![claude, codex, cursor, muse, antigravity, grok]
}

/// Asks the maker of a tool for its newest version, but only when this computer has the tool.
async fn ask_for_newest(tool: &Option<PathBuf>, address: &str) -> Option<reqwest::Response> {
    tool.as_ref()?;
    http_client(6).get(address).send().await.ok().filter(|answer| answer.status().is_success())
}

async fn check_claude_cli(hint: Option<String>) -> CliToolStatus {
    let home = home_dir();
    let mut cands = Vec::new();
    if let Some(h) = hint {
        cands.push(h);
    }
    cands.push(format!("{home}/.local/bin/claude"));
    cands.push("/opt/homebrew/bin/claude".into());
    cands.push("/usr/local/bin/claude".into());
    cands.push("claude".into());

    let bin = find_binary(&cands);
    let installed_version = if let Some(ref b) = bin {
        run_cmd_capture(b, &["--version"], &[], 5)
            .await
            .ok()
            .filter(|(ok, _)| *ok)
            .map(|(_, s)| normalize_version(&s))
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    let releases = "https://storage.googleapis.com/claude-code-dist-86c565f3-f756-42ad-8dfa-d59b1c096819/claude-code-releases/latest";
    let mut latest = match ask_for_newest(&bin, releases).await {
        Some(resp) => resp.text().await.ok().map(|s| normalize_version(&s)).filter(|s| !s.is_empty()),
        None => None,
    };
    if latest.is_none()
        && let Some(resp) = ask_for_newest(&bin, "https://registry.npmjs.org/@anthropic-ai/claude-code/latest").await
        && let Ok(v) = resp.json::<Value>().await
    {
        latest = v.get("version").and_then(|x| x.as_str()).map(normalize_version);
    }

    let update_available = match (&latest, &installed_version) {
        (Some(lat), Some(cur)) => is_version_newer(lat, cur),
        _ => false,
    };
    let update_cmd = match bin.as_deref().map(installed_by) {
        Some(InstalledBy::Npm) => "npm install -g @anthropic-ai/claude-code@latest".to_string(),
        Some(InstalledBy::Homebrew { name, .. }) => format!("brew upgrade {name}"),
        _ => "claude update".to_string(),
    };

    let can_auto_update = installed_version.is_some();
    CliToolStatus {
        id: "claude-code".into(),
        provider_id: "claude-code".into(),
        name: "Claude Code".into(),
        installed: bin.is_some(),
        binary_path: bin.map(|b| b.display().to_string()),
        installed_version,
        latest_version: latest,
        update_available,
        can_auto_update,
        update_command_preview: update_cmd,
        source_label: "Anthropic Official Channel".into(),
        status_note: if update_available { Some("New Claude Code CLI release ready".into()) } else { None },
        last_checked_at: Utc::now().to_rfc3339(),
    }
}

async fn check_codex_cli(hint: Option<String>) -> CliToolStatus {
    let home = home_dir();
    let mut cands = Vec::new();
    if let Some(h) = hint {
        cands.push(h);
    }
    cands.push(format!("{home}/.local/bin/codex"));
    cands.push("/opt/homebrew/bin/codex".into());
    cands.push("/usr/local/bin/codex".into());
    cands.push("codex".into());

    let bin = find_binary(&cands);
    let installed_version = if let Some(ref b) = bin {
        run_cmd_capture(b, &["--version"], &[], 5)
            .await
            .ok()
            .filter(|(ok, _)| *ok)
            .map(|(_, s)| {
                let cleaned = s.strip_prefix("codex-cli").unwrap_or(&s).trim();
                normalize_version(cleaned)
            })
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    let latest = match ask_for_newest(&bin, "https://registry.npmjs.org/@openai/codex/latest").await {
        Some(resp) => resp.json::<Value>().await.ok().and_then(|v| v.get("version").and_then(|x| x.as_str()).map(normalize_version)),
        None => None,
    };

    let update_available = match (&latest, &installed_version) {
        (Some(lat), Some(cur)) => is_version_newer(lat, cur),
        _ => false,
    };

    let update_cmd = match bin.as_deref().map(installed_by) {
        Some(InstalledBy::Homebrew { name, .. }) => Some(format!("brew upgrade {name}")),
        Some(InstalledBy::Itself) => None,
        _ => Some("npm install -g @openai/codex@latest".to_string()),
    };
    let can_auto_update = installed_version.is_some() && update_cmd.is_some();
    CliToolStatus {
        id: "codex".into(),
        provider_id: "codex".into(),
        name: "OpenAI Codex".into(),
        installed: bin.is_some(),
        binary_path: bin.map(|b| b.display().to_string()),
        installed_version,
        latest_version: latest,
        update_available,
        can_auto_update,
        update_command_preview: update_cmd.unwrap_or_else(|| "Update it the way you installed it".into()),
        source_label: "npm @openai/codex".into(),
        status_note: if update_available { Some("New Codex CLI release ready".into()) } else { None },
        last_checked_at: Utc::now().to_rfc3339(),
    }
}

pub fn parse_cursor_install_latest(script: &str) -> Option<String> {
    let re_final = Regex::new(r#"FINAL_DIR="\$\{VERSIONS_DIR\}/([0-9]{4}\.[0-9]{2}\.[0-9]{2}-[a-zA-Z0-9]+)""#).ok()?;
    if let Some(cap) = re_final.captures(script) {
        return cap.get(1).map(|m| m.as_str().to_string());
    }
    let re_dl = Regex::new(r#"downloads\.cursor\.com/(?:lab|prod)/([0-9]{4}\.[0-9]{2}\.[0-9]{2}-[a-zA-Z0-9]+)/"#).ok()?;
    re_dl.captures(script).and_then(|cap| cap.get(1).map(|m| m.as_str().to_string()))
}

/// The version in Cursor's install path, such as `.../versions/2026.12.04-3564be9/cursor-agent`.
fn cursor_folder_version(bin: &Path) -> Option<String> {
    let real = std::fs::canonicalize(bin).ok()?;
    let folder = real.parent()?.file_name()?.to_str()?;
    folder.starts_with(|c: char| c.is_ascii_digit()).then(|| normalize_version(folder))
}

async fn check_cursor_cli(hint: Option<String>) -> CliToolStatus {
    let home = home_dir();
    let mut cands = Vec::new();
    // Prefer `agent` / `cursor-agent` over the IDE `cursor` wrapper script!
    if let Some(h) = hint
        && (h.ends_with("agent") || h.ends_with("cursor-agent"))
    {
        cands.push(h);
    }
    cands.push(format!("{home}/.local/bin/agent"));
    cands.push(format!("{home}/.local/bin/cursor-agent"));
    cands.push("agent".into());
    cands.push("cursor-agent".into());

    let bin = find_binary(&cands);
    // Its install folder is named after its version. Running it is the fallback, because it tests the
    // keychain on every start, and macOS shows a prompt when there isn't one it can use.
    let from_folder = bin.as_deref().and_then(cursor_folder_version);
    let installed_version = match (from_folder, &bin) {
        (None, Some(b)) => run_cmd_capture(b, &["--version"], &[], 10)
            .await
            .ok()
            .filter(|(ok, _)| *ok)
            .map(|(_, s)| normalize_version(&s))
            .filter(|s| !s.is_empty()),
        (known, _) => known,
    };

    let latest = match ask_for_newest(&bin, "https://cursor.com/install").await {
        Some(resp) => resp.text().await.ok().and_then(|body| parse_cursor_install_latest(&body)),
        None => None,
    };

    let update_available = match (&latest, &installed_version) {
        (Some(lat), Some(cur)) => is_version_newer(lat, cur),
        _ => false,
    };

    let can_auto_update = installed_version.is_some();
    CliToolStatus {
        id: "cursor".into(),
        provider_id: "cursor".into(),
        name: "Cursor Agent".into(),
        installed: bin.is_some(),
        binary_path: bin.map(|b| b.display().to_string()),
        installed_version,
        latest_version: latest,
        update_available,
        can_auto_update,
        update_command_preview: "agent update".into(),
        source_label: "Cursor Official Channel".into(),
        status_note: if update_available {
            Some("New Cursor Agent release ready — updates CLI & unlocks latest models".into())
        } else {
            None
        },
        last_checked_at: Utc::now().to_rfc3339(),
    }
}

pub fn parse_muse_version_output(raw: &str) -> String {
    // e.g. "Muse Code 1.5.1 (1.5.1-R11278.1)" -> "1.5.1-R11278.1"
    if let (Some(open), Some(close)) = (raw.find('('), raw.rfind(')'))
        && close > open + 1
    {
        return raw[open + 1..close].trim().to_string();
    }
    raw.split_whitespace().last().map(normalize_version).unwrap_or_default()
}

async fn check_muse_cli(hint: Option<String>) -> CliToolStatus {
    let home = home_dir();
    let mut cands = Vec::new();
    if let Some(h) = hint {
        cands.push(h);
    }
    cands.push(format!("{home}/.local/bin/muse"));
    cands.push("muse".into());

    let bin = find_binary(&cands);
    let installed_version = if let Some(ref b) = bin {
        run_cmd_capture(b, &["--version"], &[("MUSE_NO_AUTO_UPDATE", "1")], 5)
            .await
            .ok()
            .filter(|(ok, _)| *ok)
            .map(|(_, s)| parse_muse_version_output(&s))
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    let latest = match ask_for_newest(&bin, "https://api.meta.ai/muse-code/channels/muse-stable").await {
        Some(resp) => resp.json::<Value>().await.ok().and_then(|v| v.get("version").and_then(|x| x.as_str()).map(|s| s.trim().to_string())),
        None => None,
    };

    let update_available = match (&latest, &installed_version) {
        (Some(lat), Some(cur)) => is_version_newer(lat, cur),
        _ => false,
    };

    let can_auto_update = installed_version.is_some();
    CliToolStatus {
        id: "muse".into(),
        provider_id: "muse".into(),
        name: "Muse Code".into(),
        installed: bin.is_some(),
        binary_path: bin.map(|b| b.display().to_string()),
        installed_version,
        latest_version: latest,
        update_available,
        can_auto_update,
        update_command_preview: "MUSE_SYNC_UPDATE=1 MUSE_UPDATE_INTERVAL_SECONDS=0 muse --version".into(),
        source_label: "Meta Muse Official Channel".into(),
        status_note: if update_available { Some("New Meta Muse Code release ready".into()) } else { None },
        last_checked_at: Utc::now().to_rfc3339(),
    }
}

async fn check_antigravity_cli() -> CliToolStatus {
    let bin = nb_core::AntigravityCopy::find().map(|copy| copy.program).or_else(|| nb_core::find_cli("agy"));
    let installed_version = if let Some(ref b) = bin {
        run_cmd_capture(b, &["--version"], &[], 5)
            .await
            .ok()
            .filter(|(ok, _)| *ok)
            .map(|(_, s)| normalize_version(&s))
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    // Inspect Antigravity.app version if installed alongside the ACP binary
    let app_ver = tokio::process::Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleShortVersionString", "/Applications/Antigravity.app/Contents/Info.plist"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    let note = match (&installed_version, &app_ver) {
        (Some(v), Some(av)) => Some(format!("ACP binary v{v} · Antigravity.app v{av} (managed by Antigravity)")),
        (Some(v), None) => Some(format!("ACP binary v{v} active")),
        _ => Some("Install Antigravity to enable Gemini 4 Neon ACP".into()),
    };

    CliToolStatus {
        id: "antigravity".into(),
        provider_id: "antigravity".into(),
        name: "Antigravity ACP".into(),
        installed: bin.is_some(),
        binary_path: bin.map(|b| b.display().to_string()),
        installed_version: installed_version.clone(),
        latest_version: None,
        update_available: false,
        can_auto_update: false,
        update_command_preview: "Managed by Antigravity.app".into(),
        source_label: "Google Antigravity ACP".into(),
        status_note: note,
        last_checked_at: Utc::now().to_rfc3339(),
    }
}

async fn check_grok_cli(hint: Option<String>) -> CliToolStatus {
    let home = home_dir();
    let mut cands = Vec::new();
    if let Some(h) = hint {
        cands.push(h);
    }
    cands.push(format!("{home}/.grok/bin/grok"));
    cands.push("grok".into());

    let bin = find_binary(&cands);
    let mut installed_version = None;
    let mut latest_version = None;
    let mut update_available = false;

    if let Some(ref b) = bin {
        if let Ok((true, out)) = run_cmd_capture(b, &["update", "--check", "--json"], &[], 7).await
            && let Ok(v) = serde_json::from_str::<Value>(&out)
        {
            installed_version = v.get("currentVersion").and_then(|x| x.as_str()).map(normalize_version);
            latest_version = v.get("latestVersion").and_then(|x| x.as_str()).map(normalize_version);
            update_available = v.get("updateAvailable").and_then(|x| x.as_bool()).unwrap_or(false);
        }
        if installed_version.is_none()
            && let Ok((true, out)) = run_cmd_capture(b, &["--version"], &[], 4).await
        {
            let cleaned = out.strip_prefix("grok").unwrap_or(&out).trim();
            installed_version = Some(normalize_version(cleaned));
        }
    }

    let installed = bin.is_some();
    CliToolStatus {
        id: "grok".into(),
        provider_id: "grok".into(),
        name: "Grok CLI".into(),
        installed,
        binary_path: bin.map(|b| b.display().to_string()),
        installed_version,
        latest_version,
        update_available,
        can_auto_update: installed,
        update_command_preview: "grok update".into(),
        source_label: "xAI Official Channel".into(),
        status_note: if update_available {
            Some("New Grok CLI release ready".into())
        } else if !installed {
            Some("Optional CLI not installed".into())
        } else {
            None
        },
        last_checked_at: Utc::now().to_rfc3339(),
    }
}

fn find_npm_for_bin(bin_path: &Path) -> (PathBuf, Option<String>) {
    let mut path_prefixes = Vec::new();
    if let Some(parent) = bin_path.parent() {
        let npm = parent.join("npm");
        if npm.is_file() {
            path_prefixes.push(parent.display().to_string());
            let new_path = format!("{}:{}", path_prefixes.join(":"), std::env::var("PATH").unwrap_or_default());
            return (npm, Some(new_path));
        }
    }
    if let Ok(real) = std::fs::canonicalize(bin_path) {
        // e.g. ~/.local/lib/node-v26.../lib/node_modules/@openai/codex/bin/codex.js -> climb to bin/npm
        for anc in real.ancestors() {
            let candidate = anc.join("bin/npm");
            if candidate.is_file() {
                if let Some(p) = candidate.parent() {
                    path_prefixes.push(p.display().to_string());
                }
                let new_path = format!("{}:{}", path_prefixes.join(":"), std::env::var("PATH").unwrap_or_default());
                return (candidate, Some(new_path));
            }
        }
    }
    let home = home_dir();
    for fallback in [format!("{home}/.local/bin/npm"), "/opt/homebrew/bin/npm".into(), "/usr/local/bin/npm".into(), "npm".into()] {
        let p = PathBuf::from(&fallback);
        if p.is_file() {
            let new_path = p.parent().map(|dir| format!("{}:{}", dir.display(), std::env::var("PATH").unwrap_or_default()));
            return (p, new_path);
        }
    }
    (PathBuf::from("npm"), None)
}

/// Runs the official updater for one CLI, re-checks its version, and re-scans Frontier models!
pub async fn run_cli_update(state: Arc<AppState>, cli_id: &str) -> Result<CliUpdateExecution> {
    let current_status = get_updates_status(state.clone(), false).await;
    let tool = current_status.clis.iter().find(|c| c.id == cli_id).cloned().with_context(|| format!("Unknown CLI id: {cli_id}"))?;

    if !tool.installed {
        bail!("{} is not installed on this machine", tool.name);
    }
    if !tool.can_auto_update {
        bail!("{} is managed externally ({})", tool.name, tool.update_command_preview);
    }

    let bin = PathBuf::from(tool.binary_path.as_deref().unwrap_or(cli_id));
    let prev_ver = tool.installed_version.clone();
    let prev_model_count = current_status.model_offers.len() + current_status.recently_added_models.len();

    let npm_package = match cli_id {
        "claude-code" => "@anthropic-ai/claude-code@latest",
        _ => "@openai/codex@latest",
    };
    let (ok, output, cmd_str) = match (cli_id, installed_by(&bin)) {
        ("claude-code" | "codex", InstalledBy::Homebrew { brew, name }) => {
            let (ok, out) = run_cmd_capture(&brew, &["upgrade", &name], &[], 600).await?;
            (ok, out, format!("brew upgrade {name}"))
        }
        ("claude-code" | "codex", InstalledBy::Npm) => {
            let (npm, path_env) = find_npm_for_bin(&bin);
            let envs: Vec<(&str, &str)> = path_env.as_deref().map(|p| vec![("PATH", p)]).unwrap_or_default();
            let (ok, out) = run_cmd_capture(&npm, &["install", "-g", npm_package], &envs, 300).await?;
            (ok, out, format!("npm install -g {npm_package}"))
        }
        ("claude-code", InstalledBy::Itself) => {
            let (ok, out) = run_cmd_capture(&bin, &["update"], &[], 120).await?;
            (ok, out, format!("{} update", bin.display()))
        }
        ("cursor", _) => {
            let (ok, out) = run_cmd_capture(&bin, &["update"], &[], 120).await?;
            (ok, out, format!("{} update", bin.display()))
        }
        ("muse", _) => {
            let (ok, out) =
                run_cmd_capture(&bin, &["--version"], &[("MUSE_SYNC_UPDATE", "1"), ("MUSE_UPDATE_INTERVAL_SECONDS", "0")], 120).await?;
            (ok, out, "MUSE_SYNC_UPDATE=1 MUSE_UPDATE_INTERVAL_SECONDS=0 muse --version".into())
        }
        ("grok", _) => {
            let (ok, out) = run_cmd_capture(&bin, &["update"], &[], 120).await?;
            (ok, out, format!("{} update", bin.display()))
        }
        _ => bail!("NB Code can't update {} by itself.", tool.name),
    };

    crate::provider_models::forget();
    // Refresh full update & Frontier model discovery state right after CLI update!
    let refreshed = refresh_updates_internal(state).await;
    let new_ver = refreshed.clis.iter().find(|c| c.id == cli_id).and_then(|c| c.installed_version.clone());
    let new_models = (refreshed.model_offers.len() + refreshed.recently_added_models.len()).saturating_sub(prev_model_count);

    Ok(CliUpdateExecution {
        id: cli_id.into(),
        name: tool.name,
        ok,
        previous_version: prev_ver,
        new_version: new_ver,
        command: cmd_str,
        output: nb_core::redact_text(&output),
        new_models_discovered: new_models,
    })
}

pub async fn run_all_cli_updates(state: Arc<AppState>) -> Vec<CliUpdateExecution> {
    let status = get_updates_status(state.clone(), true).await;
    let mut results = Vec::new();
    for cli in status.clis.into_iter().filter(|c| c.installed && c.can_auto_update && c.update_available) {
        match run_cli_update(state.clone(), &cli.id).await {
            Ok(exec) => results.push(exec),
            Err(e) => results.push(CliUpdateExecution {
                id: cli.id,
                name: cli.name,
                ok: false,
                previous_version: cli.installed_version,
                new_version: None,
                command: cli.update_command_preview,
                output: e.to_string(),
                new_models_discovered: 0,
            }),
        }
    }
    results
}

// ---------------------------------------------------------------------------
// 2. LIVE FRONTIER MODEL DISCOVERY & CATALOG UPDATE OFFERS
// ---------------------------------------------------------------------------

fn is_frontier_family(id: &str) -> bool {
    let l = id.to_lowercase();
    l.starts_with("claude-")
        || l.starts_with("gpt-")
        || l.starts_with("o3")
        || l.starts_with("o4")
        || l.starts_with("gemini-")
        || l.starts_with("muse-")
        || l.starts_with("grok-")
        || l.starts_with("composer-")
}

/// Strips effort/speed suffixes (`-thinking-xhigh`, `-xhigh`, `-high`, `-fast`, etc.)
/// so effort variants of already-known Frontier models are never surfaced as "new models".
fn strip_effort_variant_suffix(id: &str) -> String {
    let mut s = id.trim().to_lowercase();
    for suffix in [
        "-thinking-xhigh-fast",
        "-thinking-high-fast",
        "-thinking-xhigh",
        "-thinking-high",
        "-thinking-low",
        "-thinking",
        "-xhigh-fast",
        "-high-fast",
        "-medium-fast",
        "-low-fast",
        "-xhigh",
        "-high",
        "-medium",
        "-low",
        "-fast",
        "-max",
    ] {
        if let Some(base) = s.strip_suffix(suffix) {
            s = base.to_string();
        }
    }
    s
}

/// Filters noisy per-speed/effort duplicates from CLI dumps while keeping every genuinely new Frontier model.
fn is_high_signal_model_offer(id: &str, known: &HashSet<String>) -> bool {
    let l = id.to_lowercase();
    if l.is_empty()
        || l == "auto"
        || l.contains("t3-oauth")
        || l.contains("embedding")
        || l.contains("realtime")
        || l.contains("transcribe")
        || l.contains("tts")
        || l.contains("whisper")
        || l.contains("moderation")
    {
        return false;
    }
    // Skip effort/speed variants (NB Code manages reasoning effort natively via its effort pill)
    for suffix in ["-fast", "-none", "-minimal", "-low", "-medium", "-high", "-xhigh", "-thinking", "-max"] {
        if l.ends_with(suffix) {
            return false;
        }
    }
    let base = strip_effort_variant_suffix(&l);
    if known.contains(&l) || known.contains(&base) {
        return false;
    }
    // Also skip dated snapshots of an already-known base model (e.g. `claude-opus-4-6-20260101`)
    if known.iter().any(|k| l.starts_with(&format!("{k}-202"))) {
        return false;
    }
    is_frontier_family(&l)
}

fn known_model_set(p: &ProviderInstanceConfig) -> HashSet<String> {
    let mut set: HashSet<String> = p.allowed_models.iter().map(|m| sanitize_model_id(m).to_lowercase()).collect();
    if !p.default_model.is_empty() {
        set.insert(sanitize_model_id(&p.default_model).to_lowercase());
    }
    // Include built-in default models for each provider so we only offer genuinely NEW models
    for id in builtin_known_ids_for(p) {
        set.insert(id.to_lowercase());
    }
    set
}

fn builtin_known_ids_for(p: &ProviderInstanceConfig) -> &'static [&'static str] {
    match p.driver {
        ProviderDriverKind::AntigravityAcp => &[
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-helium",
            "gemini-4-hydrogen",
            "gemini-pro-orchestrator-neon",
            "gemini-pro-orchestrator",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
        ],
        ProviderDriverKind::ClaudeCli | ProviderDriverKind::AnthropicApi => &[
            "claude-fable-5-2",
            "claude-opus-5-6",
            "claude-sonnet-5-6",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "claude-fable-5-1",
            "claude-fable-5",
            "claude-opus-5",
            "claude-opus-4-8",
            "claude-opus-4-7",
            "claude-opus-4-6",
            "claude-sonnet-5",
            "claude-sonnet-4-6",
            "claude-haiku-4-5",
            "claude-haiku-4-5-20251001",
        ],
        ProviderDriverKind::CodexCli => &[
            "gpt-6.3-astra",
            "gpt-6.2-astra",
            "gpt-6.2-sol",
            "gpt-6.1-sol",
            "gpt-6.1-terra",
            "gpt-6-astra",
            "gpt-6-sol",
            "gpt-6-luna",
            "gpt-5.6-sol",
            "gpt-5.6-terra",
            "gpt-5.6-luna",
        ],
        ProviderDriverKind::MuseCli => {
            &["muse-wonder-1.0", "muse-wonder-full-1.0", "muse-ember-1.1", "muse-ember-1.0", "muse-spark-1.3", "muse-spark-1.2"]
        }
        ProviderDriverKind::CursorCli => &[
            "grok-4.7",
            "grok-4.6",
            "composer-2.5",
            "grok-4.5",
            "gpt-6-luna",
            "muse-ember-1.1",
            "claude-fable-5-2",
            "claude-opus-5-6",
            "claude-sonnet-5-6",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "gemini-4-neon",
            "gemini-4-carbon",
            "gpt-5.6-sol",
        ],
        _ => &[],
    }
}

pub fn parse_cursor_models_output(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("available models") {
            continue;
        }
        if let Some((id, label)) = trimmed.split_once(" - ") {
            let clean_id = sanitize_model_id(id);
            let clean_label = label.trim().to_string();
            if !clean_id.is_empty() {
                out.push((clean_id, clean_label));
            }
        }
    }
    out
}

/// The models in Cursor's list. It has an entry per effort and speed, and often none for the plain
/// name, which the CLI accepts too.
fn cursor_base_models(raw: &str) -> Vec<String> {
    let mut bases: Vec<String> = Vec::new();
    for (id, _) in parse_cursor_models_output(raw) {
        let mut base = id.strip_prefix("cursor-").unwrap_or(&id).to_string();
        while let Some((head, word)) = base.rsplit_once('-') {
            if !["none", "minimal", "low", "medium", "high", "xhigh", "extra", "max", "thinking", "fast"].contains(&word) {
                break;
            }
            base = head.to_string();
        }
        if !bases.contains(&base) {
            bases.push(base);
        }
    }
    bases
}

async fn scan_frontier_model_offers(providers: &[ProviderInstanceConfig]) -> Vec<FrontierModelOffer> {
    let mut offers = Vec::new();
    let mut seen_pairs: HashSet<String> = HashSet::new();

    for p in providers.iter().filter(|p| p.enabled && p.provider_tier == "frontier") {
        let known = known_model_set(p);

        match p.driver {
            ProviderDriverKind::CursorCli => {
                let home = home_dir();
                let cands = vec![
                    p.binary_path.clone().unwrap_or_default(),
                    format!("{home}/.local/bin/agent"),
                    format!("{home}/.local/bin/cursor-agent"),
                    "agent".into(),
                ];
                let signed_in = Path::new(&home).join(".cursor/cli-config.json").is_file();
                if signed_in
                    && let Some(bin) = find_binary(&cands)
                    && let Ok((true, out)) = run_cmd_capture(&bin, &["models"], &[], 5).await
                {
                    for mid in cursor_base_models(&out) {
                        if !is_high_signal_model_offer(&mid, &known) {
                            continue;
                        }
                        let key = format!("{}::{}", p.id, mid.to_lowercase());
                        if seen_pairs.insert(key) {
                            offers.push(FrontierModelOffer {
                                provider_id: p.id.clone(),
                                provider_name: p.display_name.clone(),
                                model_id: mid.clone(),
                                context_window: nb_core::model_spec(&mid).map(|spec| spec.context_window as usize),
                                display_name: mid,
                                source: "cursor_cli".into(),
                                recommended: true,
                                is_new: false,
                            });
                        }
                    }
                }
            }
            ProviderDriverKind::ClaudeCli if nb_providers::cli_bridges::has_own_server(p) => {
                let Ok((base, tok)) = nb_providers::cli_bridges::own_server(p) else { continue };
                let client = http_client(5);
                let mut req = client.get(format!("{base}/v1/models"));
                if let Some(t) = tok {
                    req = req.header("x-api-key", &t).bearer_auth(&t);
                }
                if let Ok(resp) = req.send().await
                    && resp.status().is_success()
                    && let Ok(v) = resp.json::<Value>().await
                    && let Some(arr) = v.get("data").and_then(|d| d.as_array())
                {
                    for item in arr {
                        let Some(raw_id) = item.get("id").and_then(|x| x.as_str()) else {
                            continue;
                        };
                        let mid = sanitize_model_id(raw_id);
                        if !mid.to_lowercase().starts_with("claude-") || !is_high_signal_model_offer(&mid, &known) {
                            continue;
                        }
                        let key = format!("{}::{}", p.id, mid.to_lowercase());
                        if seen_pairs.insert(key) {
                            offers.push(FrontierModelOffer {
                                provider_id: p.id.clone(),
                                provider_name: p.display_name.clone(),
                                model_id: mid.clone(),
                                context_window: nb_core::model_spec(&mid).map(|spec| spec.context_window as usize),
                                display_name: mid,
                                source: "claude_hub".into(),
                                recommended: true,
                                is_new: false,
                            });
                        }
                    }
                }
            }
            ProviderDriverKind::CodexCli if nb_providers::cli_bridges::has_own_server(p) => {
                let Ok((base, tok)) = nb_providers::cli_bridges::own_server(p) else { continue };
                let client = http_client(5);
                let mut req = client.get(format!("{base}/v1/models"));
                if let Some(t) = tok {
                    req = req.bearer_auth(&t);
                }
                if let Ok(resp) = req.send().await
                    && resp.status().is_success()
                    && let Ok(v) = resp.json::<Value>().await
                    && let Some(arr) = v.get("data").and_then(|d| d.as_array())
                {
                    for item in arr {
                        let Some(raw_id) = item.get("id").and_then(|x| x.as_str()) else {
                            continue;
                        };
                        let mid = sanitize_model_id(raw_id);
                        let l = mid.to_lowercase();
                        if !(l.starts_with("gpt-") || l.starts_with("o3") || l.starts_with("o4"))
                            || !is_high_signal_model_offer(&mid, &known)
                        {
                            continue;
                        }
                        let key = format!("{}::{}", p.id, l);
                        if seen_pairs.insert(key) {
                            offers.push(FrontierModelOffer {
                                provider_id: p.id.clone(),
                                provider_name: p.display_name.clone(),
                                model_id: mid.clone(),
                                context_window: nb_core::model_spec(&mid).map(|spec| spec.context_window as usize),
                                display_name: mid,
                                source: "codex_hub".into(),
                                recommended: true,
                                is_new: false,
                            });
                        }
                    }
                }
            }
            ProviderDriverKind::AnthropicApi => {
                if let Ok(models) = discover_anthropic_models(p).await {
                    for m in models {
                        let Some(raw_id) = m.get("id").and_then(|x| x.as_str()) else {
                            continue;
                        };
                        let mid = sanitize_model_id(raw_id);
                        if !is_high_signal_model_offer(&mid, &known) {
                            continue;
                        }
                        let name = m.get("name").and_then(|x| x.as_str()).map(String::from).unwrap_or_else(|| mid.clone());
                        let ctx = m.get("context_window").and_then(|x| x.as_u64()).map(|n| n as usize);
                        let key = format!("{}::{}", p.id, mid.to_lowercase());
                        if seen_pairs.insert(key) {
                            offers.push(FrontierModelOffer {
                                provider_id: p.id.clone(),
                                provider_name: p.display_name.clone(),
                                model_id: mid,
                                display_name: name,
                                source: "anthropic_api".into(),
                                context_window: ctx,
                                recommended: true,
                                is_new: false,
                            });
                        }
                    }
                }
            }
            ProviderDriverKind::OpenAiCompat => {
                if let Ok(models) = discover_openai_models(p).await {
                    for m in models.into_iter().take(40) {
                        let mid = sanitize_model_id(&m.id);
                        if !is_high_signal_model_offer(&mid, &known) {
                            continue;
                        }
                        let key = format!("{}::{}", p.id, mid.to_lowercase());
                        if seen_pairs.insert(key) {
                            offers.push(FrontierModelOffer {
                                provider_id: p.id.clone(),
                                provider_name: p.display_name.clone(),
                                model_id: mid,
                                display_name: m.name,
                                source: "openai_api".into(),
                                context_window: m.context_window.map(|n| n as usize),
                                recommended: false,
                                is_new: false,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }

    offers
}

/// Adds one or all offered newly discovered Frontier models directly into the user's provider catalog.
pub async fn apply_frontier_model_offers(state: Arc<AppState>, targets: Vec<(String, String)>) -> Result<(usize, UpdatesSummaryPayload)> {
    let added = add_models(&state, targets)?;
    let summary = get_updates_status(state, true).await;
    Ok((added, summary))
}

/// Adds `(provider_id, model_id)` pairs to the providers' models and returns how many were missing.
fn add_models(state: &Arc<AppState>, targets: Vec<(String, String)>) -> Result<usize> {
    let mut cfg = nb_core::edit_user_settings();
    let current_providers = state.providers.read().expect("providers lock").clone();
    let now = Utc::now().to_rfc3339();
    let mut added_count = 0usize;
    let mut newly_added_keys = Vec::new();

    for (provider_id, raw_model_id) in targets {
        let clean_model = sanitize_model_id(&raw_model_id);
        if clean_model.is_empty() {
            continue;
        }
        let Some(base_prov) = current_providers.iter().find(|p| p.id == provider_id) else {
            continue;
        };
        if let Some(existing) = cfg.custom_providers.iter_mut().find(|p| p.id == provider_id) {
            if !existing.allowed_models.iter().any(|m| sanitize_model_id(m).eq_ignore_ascii_case(&clean_model)) {
                existing.allowed_models.push(clean_model.clone());
                added_count += 1;
                newly_added_keys.push(format!("{provider_id}::{clean_model}"));
            }
        } else {
            let mut cloned = base_prov.clone();
            if !cloned.allowed_models.iter().any(|m| sanitize_model_id(m).eq_ignore_ascii_case(&clean_model)) {
                cloned.allowed_models.push(clean_model.clone());
                cfg.custom_providers.push(cloned);
                added_count += 1;
                newly_added_keys.push(format!("{provider_id}::{clean_model}"));
            }
        }
    }

    if added_count > 0 {
        save_user_settings(&cfg)?;
        // Refresh in-memory providers so `/api/providers/:id/models` reflects the new models immediately
        if let Ok(mut w) = state.providers.write() {
            *w = crate::orchestrator::discover_all_providers();
        }
        state.list_changed();
        // Record recently added models for UI "New" pill
        let mut snap = load_persisted_snapshot().unwrap_or_default();
        for key in newly_added_keys {
            snap.recently_added_models.insert(key, now.clone());
        }
        save_persisted_snapshot(&snap);
    }
    Ok(added_count)
}

// ---------------------------------------------------------------------------
// 3. CUSTOM NB CODE SELF-UPDATER (Custom Feed + GitHub Releases + Git Source)
// ---------------------------------------------------------------------------

fn detect_repo_root() -> Option<PathBuf> {
    if let Ok(env_root) = std::env::var("NB_CODE_REPO_ROOT") {
        let p = PathBuf::from(env_root);
        if p.join(".git").exists() {
            return Some(p);
        }
    }
    if let Ok(cwd) = std::env::current_dir()
        && cwd.join(".git").exists()
        && cwd.join("crates/nb-daemon").is_dir()
    {
        return Some(cwd);
    }
    None
}

/// Where this build looks for new versions: any web address that serves a release manifest. Set when a
/// release is built, for people who can't read the source repository.
const BUILT_IN_FEED: Option<&str> = option_env!("NB_UPDATE_FEED");

async fn check_app_update(prefs: &UpdatePreferences) -> AppUpdateStatus {
    let repo_root = detect_repo_root();
    let git_dirty = match &repo_root {
        Some(root) => is_git_dirty(root).await,
        None => false,
    };
    let own_feed = prefs.custom_feed_url.trim();
    let feed = if own_feed.is_empty() { BUILT_IN_FEED.filter(|feed| !feed.is_empty()) } else { Some(own_feed) };
    let checked = match (feed, &repo_root) {
        (Some(feed), _) => check_feed(feed, &prefs.channel).await,
        (None, None) => check_github_releases(&prefs.channel, None, git_dirty).await,
        (None, Some(root)) => match check_github_releases(&prefs.channel, Some(root), git_dirty).await {
            Ok(status) => Ok(status),
            Err(_) => check_git_source_update(root, &prefs.channel, current_app_version(), git_dirty).await,
        },
    };
    checked.unwrap_or_else(|e| {
        tracing::warn!("could not check for a new version: {e:#}");
        AppUpdateStatus {
            // The causes are for the log. They name addresses and parts of the network code.
            error: Some(e.to_string()),
            feed_url: feed.map(String::from),
            git_dirty,
            ..AppUpdateStatus::unknown(&prefs.channel)
        }
    })
}

/// The newest release for a channel. Beta users also get stable releases.
fn release_for_channel(feed: Value, channel: &str) -> Result<ReleaseEntry> {
    if feed.get("releases").is_none() {
        return serde_json::from_value(feed).context("The update address does not list releases of NB Code.");
    }
    let manifest: ReleaseManifest = serde_json::from_value(feed).context("The update address does not list releases of NB Code.")?;
    let wanted = manifest.latest.get(channel).or_else(|| manifest.latest.get("stable"));
    let wanted = wanted.context("The update address names no newest release.")?;
    let found = manifest.releases.iter().find(|r| r.version == *wanted).cloned();
    found.with_context(|| format!("The update address names version {wanted} but doesn't describe it."))
}

async fn check_feed(feed: &str, channel: &str) -> Result<AppUpdateStatus> {
    if !app_bundle::is_safe_address(feed) {
        bail!("The update address has to start with https://");
    }
    let answer =
        http_client(10).get(feed).send().await.context("The update address could not be reached. Check your connection and try again.")?;
    if !answer.status().is_success() {
        bail!("The update address answered {}.", answer.status());
    }
    let feed_body = answer.json().await.context("The update address did not return a list of releases.")?;
    let release = release_for_channel(feed_body, channel)?;
    Ok(AppUpdateStatus { feed_url: Some(feed.into()), ..AppUpdateStatus::from_release(release, "feed", channel) })
}

async fn gh_auth_token() -> Option<String> {
    let out = tokio::time::timeout(
        Duration::from_secs(3),
        Command::new("gh").args(["auth", "token"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!tok.is_empty()).then_some(tok)
}

pub fn parse_release_highlights_from_markdown(body: &str) -> Vec<ReleaseHighlight> {
    // 1. Check for embedded structured JSON manifest block: <!-- nb-code-highlights: [...] -->
    if let Some(start) = body.find("<!-- nb-code-highlights:")
        && let Some(end) = body[start..].find("-->")
    {
        let raw_json = body[start + "<!-- nb-code-highlights:".len()..start + end].trim();
        if let Ok(parsed) = serde_json::from_str::<Vec<ReleaseHighlight>>(raw_json)
            && !parsed.is_empty()
        {
            return parsed;
        }
    }

    // 2. Fallback: parse markdown bullets (`- [NEW] Title: Summary` or `- **Title**: Summary`)
    let mut out = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) else {
            continue;
        };
        let rest = rest.trim();
        let (badge, remainder) = if let Some(r) = rest.strip_prefix("[NEW]") {
            (ChangeBadgeKind::New, r.trim())
        } else if let Some(r) = rest.strip_prefix("[HARNESS]") {
            (ChangeBadgeKind::Harness, r.trim())
        } else if let Some(r) = rest.strip_prefix("[IMPROVED]") {
            (ChangeBadgeKind::Improved, r.trim())
        } else if let Some(r) = rest.strip_prefix("[SECURITY]") {
            (ChangeBadgeKind::Security, r.trim())
        } else if let Some(r) = rest.strip_prefix("[FIX]") {
            (ChangeBadgeKind::Fix, r.trim())
        } else {
            (ChangeBadgeKind::Improved, rest)
        };
        let cleaned = remainder.replace("**", "");
        let (title, summary) = if let Some((t, s)) = cleaned.split_once(':') {
            (t.trim().to_string(), s.trim().to_string())
        } else {
            (cleaned.clone(), String::new())
        };
        if !title.is_empty() {
            out.push(ReleaseHighlight { badge, title, summary, action_section: None });
        }
        if out.len() >= 8 {
            break;
        }
    }
    out
}

fn github_repo() -> String {
    load_embedded_manifest().repo
}

/// Asks GitHub without signing in. Someone who works on NB Code itself (`source`) may need their own
/// GitHub sign-in to see releases, so it is only used there.
async fn github_get(url: &str, accept: &str, source: Option<&Path>) -> Result<(reqwest::Response, Option<String>)> {
    let client = http_client(10);
    let ask = |token: Option<&String>| {
        let request = client.get(url).header("Accept", accept);
        token.map_or(request.try_clone().expect("no body"), |token| request.bearer_auth(token)).send()
    };
    let lost = "GitHub could not be reached. Check your connection and try again.";
    let mut answer = ask(None).await.context(lost)?;
    let mut token = None;
    if source.is_some() && matches!(answer.status().as_u16(), 401 | 403 | 404) {
        token = gh_auth_token().await;
        if token.is_some() {
            answer = ask(token.as_ref()).await.context(lost)?;
        }
    }
    match answer.status().as_u16() {
        200..300 => Ok((answer, token)),
        // Sixty questions an hour for everyone behind one address.
        403 | 429 => bail!("GitHub got too many requests from your network. Try again in an hour."),
        404 => bail!("GitHub has no release of NB Code to offer right now. Try again later."),
        _ => bail!("GitHub has a problem ({}). Try again later.", answer.status()),
    }
}

/// The newest of GitHub's releases that belongs to the channel, with the file for this computer and the
/// address of its checksum. `signed_in` picks the addresses that work for a private repository.
fn pick_github_release(releases: &[Value], channel: &str, signed_in: bool) -> Option<(ReleaseEntry, Option<String>)> {
    let text = |value: &Value, key: &str| value[key].as_str().unwrap_or("").trim().to_string();
    let mut newest: Option<(&Value, String)> = None;
    for release in releases {
        let version = normalize_version(&text(release, "tag_name"));
        let is_offered = release["draft"] != true && (channel == "beta" || release["prerelease"] != true);
        if is_offered && !version.is_empty() && newest.as_ref().is_none_or(|(_, best)| is_version_newer(&version, best)) {
            newest = Some((release, version));
        }
    }
    let (release, version) = newest?;
    let address = |name: &str| {
        let asset = release["assets"].as_array()?.iter().find(|asset| asset["name"] == name)?;
        asset[if signed_in { "url" } else { "browser_download_url" }].as_str().map(String::from)
    };
    let names = release["assets"].as_array().into_iter().flatten().filter_map(|asset| asset["name"].as_str());
    let file = names.into_iter().find(|name| app_bundle::fits_this_computer(name));
    let body = text(release, "body");
    let title = text(release, "name");
    let entry = ReleaseEntry {
        released_at: text(release, "published_at").chars().take(10).collect(),
        channel: if release["prerelease"] == true { "beta" } else { "stable" }.into(),
        headline: if title.is_empty() { version.clone() } else { title },
        summary: body.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or("").into(),
        html_url: release["html_url"].as_str().map(String::from),
        download_url: file.and_then(address),
        sha256: None,
        git_commit: None,
        highlights: parse_release_highlights_from_markdown(&body),
        version,
    };
    Some((entry, file.and_then(|name| address(&format!("{name}.sha256")))))
}

async fn check_github_releases(channel: &str, source: Option<&Path>, git_dirty: bool) -> Result<AppUpdateStatus> {
    let list = format!("https://api.github.com/repos/{}/releases?per_page=20", github_repo());
    let (answer, token) = github_get(&list, "application/vnd.github+json", source).await?;
    let releases: Vec<Value> = answer.json().await.context("GitHub's answer could not be read. Try again later.")?;
    let (mut release, checksum) = pick_github_release(&releases, channel, token.is_some()).context("There is no published release yet.")?;
    if let Some(checksum) = checksum
        && is_version_newer(&release.version, current_app_version())
    {
        let (answer, _) = github_get(&checksum, "application/octet-stream", source).await?;
        release.sha256 = answer.text().await?.split_whitespace().next().map(String::from);
    }
    let status = AppUpdateStatus::from_release(release, "github_release", channel);
    if source.is_some() && status.update_available && !status.can_install {
        return Ok(status.built_from_source(git_dirty, has_staging()));
    }
    Ok(AppUpdateStatus { git_dirty, ..status })
}

async fn is_git_dirty(repo_root: &Path) -> bool {
    let status = run_cmd("git", repo_root, &["status", "--porcelain"], 15).await;
    status.is_ok_and(|status| status.success && !status.stdout.trim().is_empty())
}

/// Gets what is new on `main`. NB Code can be a project of its own, with an agent in the sandbox.
pub(crate) async fn fetch_main(repo_root: &Path, timeout_secs: u64) -> Result<()> {
    if nb_core::git::runs_inside(repo_root).await? {
        return crate::git_diff::git_fetch(repo_root, "origin", "+refs/heads/main:refs/remotes/origin/main").await;
    }
    let fetched = run_cmd("git", repo_root, &["fetch", "origin", "main", "--tags", "--quiet"], timeout_secs).await?;
    if fetched.success { Ok(()) } else { bail!("{}", fetched.stderr.trim()) }
}

async fn check_git_source_update(repo_root: &Path, channel: &str, current: &str, git_dirty: bool) -> Result<AppUpdateStatus> {
    if fetch_main(repo_root, 15).await.is_err() {
        bail!("The source repository could not be reached, so NB Code can't tell whether there is a new version.");
    }

    // Use compiled NB_BUILD_SHA when available so immutable ~/.nb-code/releases/current daemons
    // accurately report commits ahead even if the legacy checkout wasn't pulled yet.
    let compiled = format!("{}^{{commit}}", env!("NB_BUILD_SHA"));
    let is_here = run_cmd("git", repo_root, &["cat-file", "-e", &compiled], 15).await.is_ok_and(|asked| asked.success);
    let base_rev = if is_here { env!("NB_BUILD_SHA") } else { "HEAD" };
    let rev_range = format!("{base_rev}..origin/main");

    let ahead = run_cmd("git", repo_root, &["rev-list", "--count", &rev_range], 15).await?;
    let commits_ahead: u32 = ahead.stdout.trim().parse().unwrap_or(0);

    // Inspect remote `origin/main:releases/manifest.json` so incoming feature badges show up pre-install!
    let mut remote_entry: Option<ReleaseEntry> = None;
    let mut remote_version = current.to_string();
    if let Ok(shown) = run_cmd("git", repo_root, &["show", "origin/main:releases/manifest.json"], 15).await
        && let Ok(manifest) = serde_json::from_str::<ReleaseManifest>(&shown.stdout)
    {
        let target_ver = manifest.latest.get(channel).or_else(|| manifest.latest.get("stable")).cloned();
        if let Some(rel) = target_ver
            .as_deref()
            .and_then(|v| manifest.releases.iter().find(|r| r.version == v).cloned())
            .or_else(|| manifest.releases.into_iter().next())
        {
            remote_version = rel.version.clone();
            remote_entry = Some(rel);
        }
    }

    let version_newer = is_version_newer(&remote_version, current);
    let update_available = version_newer || commits_ahead > 0;

    // If commits are ahead without a version bump yet, synthesize clean commit highlights!
    if update_available
        && remote_entry.as_ref().is_none_or(|r| !is_version_newer(&r.version, current))
        && let Ok(log) = run_cmd("git", repo_root, &["log", "--pretty=format:%h	%s", "-n", "6", &rev_range], 15).await
        && log.success
    {
        let txt = log.stdout;
        let highlights: Vec<ReleaseHighlight> = txt
            .lines()
            .filter_map(|line| {
                let (sha, subj) = line.split_once('\t')?;
                let badge = if subj.starts_with("feat") {
                    ChangeBadgeKind::New
                } else if subj.starts_with("fix") {
                    ChangeBadgeKind::Fix
                } else if subj.contains("security") || subj.contains("oauth") {
                    ChangeBadgeKind::Security
                } else {
                    ChangeBadgeKind::Improved
                };
                Some(ReleaseHighlight { badge, title: subj.to_string(), summary: format!("Commit `{sha}`"), action_section: None })
            })
            .collect();
        if !highlights.is_empty() {
            remote_entry = Some(ReleaseEntry {
                version: if version_newer { remote_version.clone() } else { format!("{current}+{commits_ahead}") },
                released_at: Utc::now().format("%Y-%m-%d").to_string(),
                channel: channel.into(),
                headline: match commits_ahead {
                    1 => "1 change that this build does not have".into(),
                    n => format!("{n} changes that this build does not have"),
                },
                summary: String::new(),
                html_url: Some(format!("https://github.com/{}/commits/main", github_repo())),
                download_url: None,
                sha256: None,
                git_commit: None,
                highlights,
            });
        }
    }

    let status = AppUpdateStatus {
        latest_version: Some(if version_newer { remote_version } else { current.into() }),
        update_available,
        commits_ahead,
        source: "git_source".into(),
        html_url: Some(format!("https://github.com/{}/releases", github_repo())),
        incoming_release: update_available.then_some(remote_entry).flatten(),
        ..AppUpdateStatus::unknown(channel)
    };
    Ok(status.built_from_source(git_dirty, has_staging()))
}

fn has_staging() -> bool {
    std::env::var_os("NB_STAGING_DIR").is_some()
}

/// Executes a custom NB Code app update (either Release Bundle with SHA-256 verification +
/// checkpoint/auto-resume of active agents, or Blue/Green Staging Swap).
pub async fn install_app_update(state: Arc<AppState>) -> Result<AppInstallResult> {
    static INSTALLING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let Ok(_installing) = INSTALLING.try_lock() else {
        bail!("An update is already being installed.");
    };
    let busy = state.active_run_count();
    let busy_lanes = state.store.count_running_lanes();
    let summary = get_updates_status(state.clone(), true).await;
    let app = summary.app;
    if let Some(error) = app.error {
        bail!("{error}");
    }
    if !app.update_available {
        return Ok(AppInstallResult {
            ok: true,
            mode: app.install_mode,
            target_version: app.current_version,
            restarting: false,
            message: "NB Code is already up to date.".into(),
            log: String::new(),
        });
    }

    let target = app.latest_version.unwrap_or_default();
    if app.install_mode == "release_bundle"
        && let (Some(url), Some(sha256)) = (app.download_url, app.sha256)
    {
        let is_private = url.starts_with("https://api.github.com/");
        let github_token = if is_private { gh_auth_token().await } else { None };
        return app_bundle::install(&state, app_bundle::Release { version: target, url, sha256, github_token }).await;
    }

    if app.install_mode == "source_rebuild" {
        let root = detect_repo_root().context("Git source checkout not found")?;
        return install_from_source(&root, &target, busy, busy_lanes).await;
    }

    bail!(
        "NB Code can't install this version by itself. Download it from {}",
        app.html_url.unwrap_or_else(|| "the place you got NB Code from".into())
    )
}

async fn install_from_source(repo_root: &Path, target_version: &str, busy_chats: usize, busy_lanes: usize) -> Result<AppInstallResult> {
    let home = home_dir();
    let rich_path = format!(
        "{home}/.local/bin:{home}/.cargo/bin:/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:{home}/.bun/bin:/usr/bin:/bin:/usr/sbin:/sbin:{}",
        std::env::var("PATH").unwrap_or_default()
    );
    let path_env = [("PATH", rich_path.as_str())];
    let mut logs = Vec::new();

    // NEVER build or mutate live repo_root in place!
    // Always sync, build, and smoke-test on isolated :7338 inside the secondary staging worktree,
    // then hand off to detached safe-swap.sh with LKG snapshot + post-swap verification + auto-rollback.
    let staging_dir = std::env::var("NB_STAGING_DIR")
        .map(PathBuf::from)
        .context("Building an update from source needs NB_STAGING_DIR: a second worktree of this repository")?;
    let staging_s = staging_dir.display().to_string();

    if staging_dir.join(".git").exists() && is_git_dirty(&staging_dir).await {
        bail!("Staging worktree at {staging_s} has uncommitted work in progress — refusing to overwrite it (live NB Code untouched).");
    }

    if let Err(error) = fetch_main(repo_root, 60).await {
        bail!("git fetch failed (live untouched):\n{error:#}");
    }
    logs.push("$ git fetch origin main".to_string());

    if !staging_dir.join(".git").exists() {
        // From the sandbox, Git only gets to a folder that is there.
        std::fs::create_dir_all(&staging_dir)?;
        let args = ["worktree", "add", "-B", "staging", &staging_s, "origin/main"];
        let git = nb_core::git::command_writing_to(&staging_dir, repo_root, &args).await?;
        let added = finish("git", git, &args, 60).await?;
        logs.push(format!("$ git worktree add -B staging {staging_s} origin/main\n{}{}", added.stdout, added.stderr));
        if !added.success {
            bail!("Failed to create staging worktree (live untouched):\n{}", added.stderr.trim());
        }
    } else {
        let own = run_cmd("git", &staging_dir, &["rev-list", "--count", "origin/main..HEAD"], 15).await?;
        if !own.success || own.stdout.trim() != "0" {
            bail!(
                "Staging worktree at {staging_s} has commits that are not on main, and updating would drop them. Push them to main or move them to another branch first (live NB Code untouched)."
            );
        }
        let moved = run_cmd("git", &staging_dir, &["checkout", "-B", "staging", "origin/main"], 30).await?;
        logs.push(format!("$ git -C {staging_s} checkout -B staging origin/main\n{}{}", moved.stdout, moved.stderr));
        if !moved.success {
            bail!("Failed to sync staging worktree to origin/main (live untouched):\n{}", moved.stderr.trim());
        }
    }

    // Automatically rebuild native Tauri desktop binary too if src-tauri changed since current build
    let compiled_sha = env!("NB_BUILD_SHA");
    let desktop_changed = if compiled_sha != "unknown" {
        run_cmd("git", &staging_dir, &["diff", "--name-only", compiled_sha, "HEAD", "--", "apps/web/src-tauri"], 15)
            .await
            .is_ok_and(|changed| changed.success && !changed.stdout.trim().is_empty())
    } else {
        false
    };

    // Run full isolated staging build + 8-point smoke gate on :7338 (live :7337 stays 100% untouched!)
    let staging_script = staging_dir.join("scripts/staging-test.sh");
    let swap_script = staging_dir.join("scripts/safe-swap.sh");
    if !staging_script.is_file() || !swap_script.is_file() {
        bail!("Staging Blue/Green scripts missing in {staging_s}/scripts (live untouched)");
    }

    let mut stage_args: Vec<&str> = vec!["--skip-tests"];
    if desktop_changed {
        stage_args.push("--desktop");
    }
    let (ok_stage, stage_out) = run_cmd_capture(&staging_script, &stage_args, &path_env, 1800).await?;
    logs.push(format!("$ {} {}\n{stage_out}", staging_script.display(), stage_args.join(" ")));
    if !ok_stage {
        bail!("Isolated staging build/smoke check failed — live NB Code was NOT touched:\n{stage_out}");
    }

    // Hand off to detached checkpoint-and-resume safe-swap.sh (creates new session, checkpoints
    // active chats & lanes, saves LKG, swaps, verifies landing on :7337, auto-resumes all runs,
    // and auto-rolls back on any failure).
    let mut swap_args: Vec<&str> = vec!["--checkpoint-resume", "--detach"];
    if desktop_changed {
        swap_args.push("--desktop");
    }
    let (ok_arm, arm_out) = run_cmd_capture(&swap_script, &swap_args, &path_env, 30).await?;
    logs.push(format!("$ {} {}\n{arm_out}", swap_script.display(), swap_args.join(" ")));
    if !ok_arm {
        bail!("Failed to arm safe-swapper (live untouched):\n{arm_out}");
    }

    let message = if busy_chats > 0 || busy_lanes > 0 {
        format!(
            "Verified NB Code v{target_version} on isolated staging (:7338) — checkpointing {busy_chats} active chat(s) / {busy_lanes} lane(s) and swapping now with automatic resume & rollback."
        )
    } else {
        format!("Verified NB Code v{target_version} on isolated staging (:7338) — atomic swap with auto-rollback landing now.")
    };

    Ok(AppInstallResult {
        ok: true,
        mode: "blue_green_staging".into(),
        target_version: target_version.into(),
        restarting: busy_chats == 0 && busy_lanes == 0,
        message,
        log: logs.join("\n\n"),
    })
}

fn last_swap_result() -> Option<Value> {
    serde_json::from_slice(&std::fs::read(nb_home_dir().join("last-swap-result.json")).ok()?).ok()
}

/// Returns live Blue/Green swapper status (armed watcher PID, active lock, and last landing/rollback receipt).
pub fn get_swap_status() -> Value {
    let pid_alive = |path: &Path| -> Option<u32> {
        let raw = std::fs::read_to_string(path).ok()?;
        let pid: u32 = raw.trim().parse().ok()?;
        #[cfg(unix)]
        let ok = std::process::Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        #[cfg(windows)]
        let ok = {
            use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
            use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
            // SAFETY: queries exit code and closes handle immediately.
            unsafe {
                let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if handle.is_null() {
                    false
                } else {
                    let mut code = 0u32;
                    let res = GetExitCodeProcess(handle, &mut code) != 0 && code == STILL_ACTIVE as u32;
                    CloseHandle(handle);
                    res
                }
            }
        };
        ok.then_some(pid)
    };
    let watcher_pid = pid_alive(&nb_home_dir().join("safe-swap.pid"));
    let lock_pid = pid_alive(&nb_home_dir().join("swap.lock"));
    let has_lkg = nb_home_dir().join("releases/previous/nbd").is_file();

    serde_json::json!({
        "ok": true,
        "build_sha": env!("NB_BUILD_SHA"),
        "watcher_armed": watcher_pid.is_some(),
        "watcher_pid": watcher_pid,
        "swapping_now": lock_pid.is_some(),
        "has_lkg_rollback": has_lkg,
        "last_swap": last_swap_result(),
    })
}

/// Persists update preferences (auto-check, channel, custom feed URL, What's New popups).
pub fn save_update_preferences(prefs: UpdatePreferences) -> Result<UpdatePreferences> {
    let mut cfg = nb_core::edit_user_settings();
    let mut clean = prefs;
    clean.check_interval_hours = clean.check_interval_hours.clamp(1, 72);
    if clean.channel != "stable" && clean.channel != "beta" {
        clean.channel = "stable".into();
    }
    clean.custom_feed_url = clean.custom_feed_url.trim().to_string();
    if !clean.custom_feed_url.is_empty() && !app_bundle::is_safe_address(&clean.custom_feed_url) {
        bail!("The update address has to start with https://");
    }
    cfg.updates = clean.clone();
    save_user_settings(&cfg)?;
    Ok(clean)
}

/// Marks a version's What's New feature change popup as acknowledged so it won't auto-pop again.
pub fn acknowledge_whats_new(version: Option<String>) -> Result<UpdatePreferences> {
    let mut cfg = nb_core::edit_user_settings();
    cfg.updates.last_seen_version = Some(version.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| current_app_version().to_string()));
    save_user_settings(&cfg)?;
    Ok(cfg.finish().updates)
}

/// Dismisses the floating update notice banner for a specific version/badge until a newer one arrives.
pub fn dismiss_update_notice(version: String) -> Result<UpdatePreferences> {
    let mut cfg = nb_core::edit_user_settings();
    cfg.updates.dismissed_notice_version = Some(version);
    save_user_settings(&cfg)?;
    Ok(cfg.finish().updates)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_check_that_fails_says_what_to_do() {
        use axum::{http::StatusCode, routing::get};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let page = |status: u16| get(move || async move { StatusCode::from_u16(status).unwrap() });
        let site = axum::Router::new().route("/full", page(403)).route("/down", page(502)).route("/ok", page(200));
        let server = tokio::spawn(async move { axum::serve(listener, site).await });
        let ask = async |path: &str| github_get(&format!("{base}{path}"), "*/*", None).await.map(|_| ()).map_err(|e| e.to_string());
        assert!(ask("/ok").await.is_ok());
        for (path, says) in [("/full", "too many requests"), ("/none", "no release"), ("/down", "502 Bad Gateway")] {
            let error = ask(path).await.unwrap_err();
            assert!(error.contains(says) && error.contains("Try again"), "{error}");
        }
        server.abort();
        let _ = server.await;
        assert_eq!(ask("/ok").await.unwrap_err(), "GitHub could not be reached. Check your connection and try again.");
    }

    #[cfg(unix)]
    #[test]
    fn cursor_version_comes_from_its_folder_without_running_it() {
        let root = std::env::temp_dir().join(nb_core::new_id("nb-cursor"));
        let folder = root.join("versions/2026.12.15-99da7c2");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("cursor-agent"), "").unwrap();
        std::os::unix::fs::symlink(folder.join("cursor-agent"), root.join("agent")).unwrap();
        std::fs::write(root.join("cursor-agent"), "").unwrap();
        let (linked, plain) = (cursor_folder_version(&root.join("agent")), cursor_folder_version(&root.join("cursor-agent")));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(linked, Some(normalize_version("2026.12.15-99da7c2")));
        assert_eq!(plain, None);
    }

    #[test]
    fn parses_cursor_install_script_version() {
        let sample = r#"
DOWNLOAD_URL="https://downloads.cursor.com/lab/2026.12.15-99da7c2/${OS}/${ARCH}/agent-cli-package.tar.gz"
FINAL_DIR="${VERSIONS_DIR}/2026.12.15-99da7c2"
"#;
        assert_eq!(parse_cursor_install_latest(sample).as_deref(), Some("2026.12.15-99da7c2"));
    }

    #[test]
    fn a_cli_is_updated_by_whoever_installed_it() {
        let by = |path: &str| installed_by(Path::new(path));
        assert_eq!(by("/opt/homebrew/lib/node_modules/@openai/codex/bin/codex.js"), InstalledBy::Npm);
        assert_eq!(by("/home/ann/.local/share/claude/versions/2.1.0"), InstalledBy::Itself);
        for path in ["/opt/homebrew/Caskroom/codex/0.9/codex-aarch64", "/opt/homebrew/Cellar/codex/0.9/bin/codex"] {
            let brew = PathBuf::from("/opt/homebrew/bin/brew");
            assert_eq!(by(path), InstalledBy::Homebrew { brew, name: "codex".into() });
        }
    }

    #[test]
    fn programs_are_not_taken_from_the_current_folder() {
        assert!(Path::new("Cargo.toml").is_file(), "tests run in the crate's folder");
        assert_eq!(find_binary(&["Cargo.toml".to_string()]), None);
    }

    fn release(version: &str, url: Option<&str>, sha256: Option<&str>) -> Value {
        serde_json::json!({ "version": version, "released_at": "2027-01-01", "headline": "h", "download_url": url,
            "sha256": sha256, "html_url": "javascript:alert(1)" })
    }

    #[test]
    fn only_a_checked_and_newer_release_can_be_installed() {
        let sum = "a".repeat(64);
        let offer = |version: &str, url: Option<&str>, sha256: Option<&str>| {
            let entry = serde_json::from_value(release(version, url, sha256)).unwrap();
            AppUpdateStatus::from_release(entry, "feed", "stable")
        };
        let file = Some("https://x.example/a.tgz");
        let good = offer("99.0.0", file, Some(&sum));
        assert!(good.update_available && good.can_install && good.install_mode == "release_bundle");
        assert_eq!(good.html_url, None, "only web addresses are shown as links");
        for (url, sha256) in [(file, None), (file, Some("abc")), (Some("http://x.example/a.tgz"), Some(sum.as_str())), (None, None)] {
            let status = offer("99.0.0", url, sha256);
            assert!(status.update_available && !status.can_install && status.status_note.is_some());
        }
        assert!(!offer("99.0.0/../..", file, Some(&sum)).can_install);
        for old in ["0.0.1", current_app_version()] {
            let status = offer(old, file, Some(&sum));
            assert!(!status.update_available && !status.can_install && status.incoming_release.is_none());
        }
    }

    #[tokio::test]
    async fn nobody_is_asked_about_a_tool_that_is_not_installed() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let address = format!("http://{}", server.local_addr().unwrap());
        assert!(ask_for_newest(&None, &address).await.is_none());
        assert!(server.accept().is_err(), "it was asked");
        let installed = Some(PathBuf::from("claude"));
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), ask_for_newest(&installed, &address)).await;
        assert!(server.accept().is_ok(), "nobody asked for an installed tool");
    }

    #[test]
    fn building_from_source_is_offered_only_where_it_can_work() {
        let found = |update_available| AppUpdateStatus { update_available, ..AppUpdateStatus::unknown("stable") };
        let ready = found(true).built_from_source(false, true);
        assert!(ready.can_install && ready.install_mode == "source_rebuild" && ready.status_note.is_none());
        assert!(!found(true).built_from_source(true, true).can_install, "uncommitted changes");
        let by_hand = found(true).built_from_source(false, false);
        assert!(!by_hand.can_install && by_hand.install_mode == "manual");
        assert!(by_hand.status_note.unwrap().contains("git pull"));
        assert_eq!(found(false).built_from_source(false, false).status_note, None);
    }

    #[test]
    fn a_feed_gives_the_release_of_the_chosen_channel() {
        let feed = serde_json::json!({
            "latest": { "stable": "1.0.0", "beta": "1.1.0-beta.1" },
            "releases": [release("1.1.0-beta.1", None, None), release("1.0.0", None, None)],
        });
        assert_eq!(release_for_channel(feed.clone(), "stable").unwrap().version, "1.0.0");
        assert_eq!(release_for_channel(feed, "beta").unwrap().version, "1.1.0-beta.1");
        assert_eq!(release_for_channel(release("2.0.0", None, None), "stable").unwrap().version, "2.0.0");
        for wrong in [
            serde_json::json!({ "latest": { "stable": "3.0.0" }, "releases": [release("1.0.0", None, None)] }),
            serde_json::json!({ "releases": [] }),
            serde_json::json!({ "error": "not found" }),
            serde_json::json!([]),
        ] {
            assert!(release_for_channel(wrong, "stable").is_err());
        }
    }

    #[test]
    fn picks_the_newest_github_release_for_the_channel() {
        let file = format!("NB-Code-v1-macos-{}.tar.gz", if cfg!(target_arch = "x86_64") { "x64" } else { "arm64" });
        let github = |tag: &str, prerelease: bool| {
            let asset = |name: String| serde_json::json!({ "name": name, "url": format!("api/{name}"), "browser_download_url": format!("web/{name}") });
            serde_json::json!({ "tag_name": tag, "name": "", "prerelease": prerelease, "draft": false, "body": "# T\n\nGood things.",
                "published_at": "2027-01-02T03:04:05Z", "assets": [asset(format!("{file}.sha256")), asset(file.clone())] })
        };
        let mut releases = vec![github("v1.1.9", false), github("v1.2.0", false), github("v1.3.0-beta.1", true), github("v9.0.0", false)];
        releases[3]["draft"] = true.into();
        let (stable, checksum) = pick_github_release(&releases, "stable", false).unwrap();
        assert_eq!((stable.version.as_str(), stable.headline.as_str(), stable.summary.as_str()), ("1.2.0", "1.2.0", "Good things."));
        if cfg!(target_os = "macos") {
            assert_eq!(stable.download_url, Some(format!("web/{file}")));
            assert_eq!(checksum, Some(format!("web/{file}.sha256")));
            assert_eq!(pick_github_release(&releases, "stable", true).unwrap().1, Some(format!("api/{file}.sha256")));
        } else {
            assert_eq!((stable.download_url, checksum), (None, None), "there is no app for this system");
        }
        assert_eq!(pick_github_release(&releases, "beta", false).unwrap().0.version, "1.3.0-beta.1");
        assert!(pick_github_release(&[], "stable", false).is_none());
    }

    #[test]
    fn parses_muse_version_string() {
        assert_eq!(parse_muse_version_output("Muse Code 1.5.1 (1.5.1-R11278.1)"), "1.5.1-R11278.1");
    }

    #[test]
    fn parses_cursor_models_listing() {
        let raw = "Available models\n\nauto - Auto (default)\ncomposer-2.5 - Composer 2.5\nclaude-opus-5-thinking-high - Claude Opus 5 1M Thinking\n";
        let models = parse_cursor_models_output(raw);
        assert_eq!(models.len(), 3);
        assert_eq!(models[1].0, "composer-2.5");
        assert_eq!(models[2].1, "Claude Opus 5 1M Thinking");
    }

    #[test]
    fn cursor_effort_variants_are_one_model() {
        let raw = "Available models\n\nauto - Auto\ngpt-7-sol-none - GPT-7 Sol None\ngpt-7-sol-xhigh-fast - GPT-7 Sol Extra High Fast\ncursor-grok-4.6-high - Grok 4.6\ngpt-5.5-extra-high - GPT-5.5 Extra High\nclaude-4.6-opus-max-thinking - Opus\n";
        assert_eq!(cursor_base_models(raw), ["auto", "gpt-7-sol", "grok-4.6", "gpt-5.5", "claude-4.6-opus"]);
        let known = HashSet::from(["gpt-6-sol".to_string()]);
        assert!(is_high_signal_model_offer("gpt-7-sol", &known));
        assert!(!is_high_signal_model_offer("gpt-6-sol-none", &known));
    }

    #[test]
    fn only_models_released_since_the_last_check_are_new() {
        let offer = |model: &str, source: &str| FrontierModelOffer {
            provider_id: "p".into(),
            provider_name: "P".into(),
            model_id: model.into(),
            display_name: model.into(),
            source: source.into(),
            context_window: None,
            recommended: true,
            is_new: false,
        };
        let check = |offers: Vec<FrontierModelOffer>, previous: &PersistedUpdateSnapshot| {
            let mut offers = offers;
            let seen_offers = Some(mark_new_offers(&mut offers, previous));
            PersistedUpdateSnapshot { model_offers: offers, seen_offers, ..Default::default() }
        };
        let new = |snap: &PersistedUpdateSnapshot| -> Vec<String> {
            snap.model_offers.iter().filter(|o| o.is_new).map(|o| o.model_id.clone()).collect()
        };
        let old = || offer("gpt-5.1", "cursor_cli");
        let first = check(vec![old(), offer("claude-opus-6", "claude_hub")], &Default::default());
        assert_eq!(new(&first), ["claude-opus-6"]);
        // The CLI doesn't answer, then answers again: its old models are still old.
        let silent = check(vec![], &first);
        let release = check(vec![old(), offer("gpt-7-sol", "cursor_cli")], &silent);
        assert_eq!(new(&release), ["gpt-7-sol"]);
        let still_waiting = check(vec![old(), offer("gpt-7-sol", "cursor_cli")], &release);
        assert_eq!(new(&still_waiting), ["gpt-7-sol"]);
    }

    #[test]
    fn parses_markdown_and_json_release_badges() {
        let md = "- [NEW] Live CLI Monitor: Checks all Frontier CLIs.\n- [SECURITY] OAuth 2.1 PKCE: Strict Keychain auth.";
        let parsed = parse_release_highlights_from_markdown(md);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].badge, ChangeBadgeKind::New);
        assert_eq!(parsed[0].title, "Live CLI Monitor");
        assert_eq!(parsed[1].badge, ChangeBadgeKind::Security);
    }
}
