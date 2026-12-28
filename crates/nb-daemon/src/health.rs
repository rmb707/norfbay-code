//! Whether everything works, for the Health page and `nb doctor`, and the log people can read in the app.
use crate::orchestrator::AppState;
use axum::extract::{Query, State};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, TimeDelta, Utc};
use nb_core::access_key::Caller;
use nb_core::backup::Backup;
use nb_core::crashes::Entry;
use nb_core::git_version::Problem;
use nb_core::{ProviderInstanceConfig, load_user_settings, nb_home_dir, redact_text};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

/// Someone looks at the page while the agents are asked. Some of them ask their maker first.
const AGENT_PATIENCE: Duration = Duration::from_secs(12);
/// Backups and long chats need room, and macOS slows down below this.
const LOW_DISK: u64 = 5 << 30;
const FULL_DISK: u64 = 1 << 30;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Health {
    Ok,
    Warn,
    Bad,
    /// Not in use, which is fine.
    Off,
}

/// What helps, next to what is wrong.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "lowercase")]
enum Fix {
    /// To run in a terminal on NB Code's computer.
    Command(String),
    /// A section of the settings.
    Settings(&'static str),
    Backup,
    Link(String),
}

#[derive(Debug, Clone, Serialize)]
struct Check {
    id: String,
    title: String,
    state: Health,
    detail: String,
    fix: Option<Fix>,
    /// What the report says when the row itself could hold an address, a folder or a name.
    #[serde(skip)]
    public: Option<(String, String)>,
}

impl Check {
    fn new(id: &str, title: &str, state: Health, detail: impl Into<String>) -> Self {
        Self { id: id.into(), title: title.into(), state, detail: detail.into(), fix: None, public: None }
    }

    fn fix(self, fix: Fix) -> Self {
        Self { fix: Some(fix), ..self }
    }

    fn in_report(self, title: &str, detail: &str) -> Self {
        Self { public: Some((title.into(), detail.into())), ..self }
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/health/checks", get(health)).route("/api/logs", get(logs))
}

async fn health(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let checks = checks(Some(state)).await;
    let crashes = tokio::task::spawn_blocking(crate::crashes::entries).await.unwrap_or_default();
    Json(json!({ "checks": checks, "report": report(&checks), "crashes": crashes, "checked_at": Utc::now() }))
}

/// Without a running NB Code, everything that can be told from outside.
async fn checks(state: Option<Arc<AppState>>) -> Vec<Check> {
    let providers = match &state {
        Some(state) => state.providers.read().expect("providers lock").clone(),
        None => crate::orchestrator::discover_all_providers(),
    };
    let on_disk = tokio::task::spawn_blocking({
        let state = state.clone();
        move || {
            let chats = match &state {
                Some(state) => running_chats(state),
                None => chats_on_disk(&nb_home_dir()),
            };
            let browser = nb_providers::browser::discover_real_chrome_binary().is_some();
            (chats, disk(nb_core::backup::free_bytes(&nb_home_dir())), browser, damaged_settings())
        }
    });
    let (on_disk, git, agents, devices, updates) =
        tokio::join!(on_disk, crate::setup::git_problem(), agents(&providers), devices(), updates(state.clone()));
    let mut all = vec![app(state.as_deref())];
    match on_disk {
        Ok((chats, disk, browser, settings)) => {
            all.push(chats);
            all.extend(settings);
            all.push(disk);
            all.push(git_check(git));
            all.extend(agents);
            all.extend(nb_providers::agent_home::changed_sign_ins().iter().map(|file| changed_sign_in(file)));
            all.push(browser_check(browser));
        }
        Err(error) => all.push(Check::new("chats", "Chats", Health::Bad, format!("They could not be checked: {error}"))),
    }
    all.push(devices);
    all.extend(updates);
    all
}

fn app(state: Option<&AppState>) -> Check {
    let version = env!("CARGO_PKG_VERSION");
    let Some(state) = state else {
        return Check::new("app", "NB Code", Health::Bad, format!("Version {version} is installed but not running. Open NB Code."));
    };
    // macOS keeps an app from the keychain and the screen when it outlives the login session it was started in.
    if state.aqua_health.snapshot().needs_respawn {
        return Check::new(
            "app",
            "NB Code",
            Health::Warn,
            "macOS logged you in again since NB Code was opened, so saved keys may not be readable. Quit NB Code and open it again.",
        );
    }
    Check::new("app", "NB Code", Health::Ok, format!("Version {version}, running for {}", span(Utc::now() - *STARTED)))
}

/// When this process started. `main` reads it first.
pub static STARTED: LazyLock<DateTime<Utc>> = LazyLock::new(Utc::now);

/// A length of time. Clock times would be wrong for who looks from another time zone.
fn span(time: TimeDelta) -> String {
    let (count, unit) = match time.num_minutes() {
        ..1 => return "less than a minute".into(),
        minutes @ 1..60 => (minutes, "minute"),
        minutes @ 60..1440 => (minutes / 60, "hour"),
        minutes => (minutes / 1440, "day"),
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{} MB", bytes / 1_000_000),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

fn backed_up(newest: Option<&Backup>) -> String {
    newest.map_or("no backup yet".into(), |backup| format!("backed up {} ago", span(Utc::now() - backup.created_at)))
}

/// Every backup is read through for damage, so a new one says that the file is sound.
fn running_chats(state: &AppState) -> Check {
    let backups = state.store.backups();
    let last = backed_up(backups.first());
    if let Some(recovery) = state.store.recovery() {
        let what = match &recovery.restored {
            Some(backup) => format!(
                "The file was damaged when NB Code started. It went back to the backup from {} ago",
                span(Utc::now() - backup.created_at)
            ),
            None => "The file was damaged when NB Code started, and there was no backup, so the history starts again".into(),
        };
        let kept = format!("{what}. The damaged file was kept as {}.", recovery.damaged_file.display());
        return Check::new("chats", "Chats", Health::Warn, kept).in_report("Chats", &format!("{what}."));
    }
    if let Some(problem) = state.store.backup_problem() {
        return Check::new("chats", "Chats", Health::Warn, format!("The last backup failed: {problem}"))
            .fix(Fix::Backup)
            .in_report("Chats", "The last backup failed");
    }
    if let Err(error) = state.store.latest_thread_route() {
        return Check::new("chats", "Chats", Health::Bad, format!("They can't be read: {error:#}"))
            .in_report("Chats", "They can't be read");
    }
    let bytes = state.store.file().and_then(|file| std::fs::metadata(file).ok()).map_or(0, |file| file.len());
    let old = backups.first().is_none_or(|newest| Utc::now() - newest.created_at > TimeDelta::days(3));
    let check = Check::new("chats", "Chats", if old { Health::Warn } else { Health::Ok }, format!("{}, {last}", size(bytes)));
    if old { check.fix(Fix::Backup) } else { check }
}

fn chats_on_disk(home: &Path) -> Check {
    let file = home.join("nb-code.sqlite");
    let Ok(found) = std::fs::metadata(&file) else {
        return Check::new("chats", "Chats", Health::Off, "None yet");
    };
    match nb_core::backup::check(&file) {
        Ok(()) => Check::new("chats", "Chats", Health::Ok, format!("{}, no damage found", size(found.len()))),
        Err(error) => Check::new(
            "chats",
            "Chats",
            Health::Bad,
            format!("The file is damaged: {error:#}. NB Code goes back to the newest backup when it starts."),
        ),
    }
}

fn damaged_settings() -> Vec<Check> {
    let mut found = Vec::new();
    if !nb_core::settings::unread_settings().is_empty() {
        let detail = "The settings file was damaged, so the standard settings are in use. A copy of the damaged one is kept next to it.";
        found.push(Check::new("settings", "Settings", Health::Warn, detail));
    }
    let keys = nb_core::shortcuts::shortcuts().problems;
    if !keys.is_empty() {
        let count = if keys.len() == 1 { "One line".into() } else { format!("{} lines", keys.len()) };
        found.push(
            Check::new("shortcuts", "Shortcuts", Health::Warn, format!("{count} in shortcuts.json can't be used"))
                .fix(Fix::Settings("shortcuts")),
        );
    }
    found
}

fn disk(free: Option<u64>) -> Check {
    let Some(free) = free else { return Check::new("disk", "Disk space", Health::Warn, "Unknown: the system didn't say") };
    let left = format!("{} free", size(free));
    match free {
        0..FULL_DISK => Check::new(
            "disk",
            "Disk space",
            Health::Bad,
            format!("{left}. New messages may not be saved. Delete something large, then try again."),
        ),
        FULL_DISK..LOW_DISK => Check::new("disk", "Disk space", Health::Warn, format!("{left}. Make room soon, or backups will stop.")),
        _ => Check::new("disk", "Disk space", Health::Ok, left),
    }
}

fn git_check(problem: Option<Problem>) -> Check {
    let Some(Problem { what, command }) = problem else { return Check::new("git", "Git", Health::Ok, "Installed") };
    Check::new("git", "Git", Health::Bad, format!("Changes, undo and worktrees need it. {what}")).fix(Fix::Command(command.into()))
}

fn browser_check(found: bool) -> Check {
    if found {
        return Check::new("browser", "Browser", Health::Ok, "Ready");
    }
    Check::new("browser", "Browser", Health::Warn, "Google Chrome isn't installed. Agents need it to look at web pages.")
        .fix(Fix::Link("https://www.google.com/chrome/".into()))
}

async fn agents(providers: &[ProviderInstanceConfig]) -> Vec<Check> {
    let used: Vec<_> = providers.iter().filter(|provider| provider.enabled && provider.provider_tier != "orchestrator").collect();
    if used.is_empty() {
        return vec![
            Check::new("agents", "Agents", Health::Bad, "None is set up, so nothing can answer yet.").fix(Fix::Settings("providers")),
        ];
    }
    futures::future::join_all(used.into_iter().map(agent)).await
}

fn changed_sign_in(file: &Path) -> Check {
    let what = "An agent in the sandbox put another sign-in in the place of yours";
    let detail = format!("{what} in {}. NB Code kept yours. If the agent says that you are signed out, sign in again.", file.display());
    Check::new(&format!("sign-in {}", file.display()), "Sign-in", Health::Warn, detail).in_report("Sign-in", &format!("{what}."))
}

async fn agent(provider: &ProviderInstanceConfig) -> Check {
    let id = format!("agent:{}", provider.id);
    let cli = provider.driver.cli();
    let answer = tokio::time::timeout(AGENT_PATIENCE, crate::provider_models::check(provider)).await;
    let (check, public) = match answer {
        Ok(Ok((detail, _))) => (Check::new(&id, &provider.display_name, Health::Ok, detail), "Ready"),
        Ok(Err(error)) => {
            let why = format!("{error:#}");
            let (fix, public) = match &cli {
                Some(cli) if provider.find_program().is_err() => (cli.install.map(|command| Fix::Command(command.into())), "Not installed"),
                Some(cli) if why.contains(cli.sign_in) => (Some(Fix::Command(cli.sign_in.into())), "Signed out"),
                _ => (None, "Doesn't work"),
            };
            let check = Check::new(&id, &provider.display_name, Health::Bad, why);
            (check.fix(fix.unwrap_or(Fix::Settings("providers"))), public)
        }
        Err(_) => (
            Check::new(&id, &provider.display_name, Health::Warn, format!("No answer within {} seconds", AGENT_PATIENCE.as_secs())),
            "Slow to answer",
        ),
    };
    // The name of a connection someone added, and what its server says, can tell where they work.
    match cli {
        Some(cli) => check.in_report(cli.name, public),
        None => check.in_report("Models with a key or on a server", public),
    }
}

async fn devices() -> Check {
    let settings = load_user_settings();
    let found = tokio::time::timeout(Duration::from_secs(6), nb_core::discover_tailscale_status(&settings, 7337)).await;
    let (id, title) = ("devices", "Other devices");
    match found {
        Ok(status) if status.connected => Check::new(id, title, Health::Ok, "Tailscale is connected"),
        Ok(status) if status.installed && settings.tailscale_bind_enabled => {
            Check::new(id, title, Health::Warn, "Tailscale is off, so your phone and other computers can't reach NB Code.")
                .fix(Fix::Command("tailscale up".into()))
        }
        Ok(status) if status.installed => Check::new(id, title, Health::Off, "Tailscale is installed but off"),
        Ok(_) => Check::new(id, title, Health::Off, "Not set up. With Tailscale, your phone and other computers can use NB Code.")
            .fix(Fix::Settings("tailscale")),
        Err(_) => Check::new(id, title, Health::Warn, "Tailscale doesn't answer. Quit it and open it again."),
    }
}

async fn updates(state: Option<Arc<AppState>>) -> Option<Check> {
    let updates = crate::updater::get_updates_status(state?, false).await;
    let older: Vec<&str> = updates.clis.iter().filter(|cli| cli.installed && cli.update_available).map(|cli| cli.name.as_str()).collect();
    let look = Fix::Settings("updates");
    Some(if updates.app.update_available {
        // Nothing is broken before it is installed.
        let version = updates.app.latest_version.unwrap_or_default();
        Check::new("updates", "Updates", Health::Ok, format!("NB Code {version} is ready to install")).fix(look)
    } else if let Some(error) = updates.app.error {
        Check::new("updates", "Updates", Health::Warn, format!("The last check failed: {error}"))
            .fix(look)
            .in_report("Updates", "The last check failed")
    } else if !older.is_empty() {
        Check::new("updates", "Updates", Health::Ok, format!("There is a newer version of {}", older.join(", "))).fix(look)
    } else if updates.app.latest_version.is_none() {
        Check::new("updates", "Updates", Health::Off, "Not checked yet").fix(look)
    } else {
        Check::new("updates", "Updates", Health::Ok, "Everything is up to date")
    })
}

/// To paste where others read it: no names, folders, addresses or anything from a chat.
fn report(checks: &[Check]) -> String {
    let mut text = format!(
        "NB Code {} on {} {}\n{}\n\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        Utc::now().format("%Y-%m-%d %H:%M UTC")
    );
    for check in checks {
        let mark = match check.state {
            Health::Ok => "ok  ",
            Health::Warn => "look",
            Health::Bad => "bad ",
            Health::Off => "off ",
        };
        let (title, detail) = check.public.as_ref().map_or((&check.title, &check.detail), |(title, detail)| (title, detail));
        text += &format!("{mark}  {title}: {detail}\n");
    }
    text
}

pub(crate) async fn checks_json() -> Vec<Value> {
    checks(None).await.into_iter().map(|check| json!(check)).collect()
}

/// For a terminal: the same rows, with what to do under those that need something. Returns whether nothing is broken.
pub async fn doctor(base_url: &str) -> (String, bool) {
    let client = Caller::new(reqwest::Client::builder().connect_timeout(Duration::from_secs(2)).timeout(Duration::from_secs(40)));
    let running = async {
        let checks = client.ok()?.get(format!("{base_url}/api/health/checks"));
        checks.send().await.ok()?.json::<Value>().await.ok()
    }
    .await;
    let (rows, crashes) = match running {
        Some(mut answer) if answer["checks"].is_array() => (
            serde_json::from_value(answer["checks"].take()).unwrap_or_default(),
            serde_json::from_value(answer["crashes"].take()).unwrap_or_default(),
        ),
        _ => (checks_json().await, nb_core::crashes::saved(&nb_home_dir())),
    };
    let mut text = String::new();
    for row in &rows {
        let mark = match row["state"].as_str() {
            Some("ok") => "✓",
            Some("bad") => "✗",
            Some("warn") => "!",
            _ => "–",
        };
        text += &format!("{mark} {}: {}\n", row["title"].as_str().unwrap_or_default(), row["detail"].as_str().unwrap_or_default());
        let value = row["fix"]["value"].as_str().unwrap_or_default();
        match row["fix"]["kind"].as_str() {
            Some("command") => text += &format!("    Run: {value}\n"),
            Some("link") => text += &format!("    Get it: {value}\n"),
            Some("settings") if row["state"] == "bad" || row["state"] == "warn" => text += "    Look at it in NB Code, under Settings.\n",
            _ => {}
        }
    }
    (text + &crash_lines(&crashes), rows.iter().all(|row| row["state"] != "bad"))
}

const SHOWN_CRASHES: usize = 20;

fn crash_lines(crashes: &[Entry]) -> String {
    if crashes.is_empty() {
        return "\nCrashes and errors of NB Code: none recorded\n".into();
    }
    let mut text = "\nCrashes and errors of NB Code, newest first:\n".to_string();
    for entry in crashes.iter().take(SHOWN_CRASHES) {
        text += &format!("\n{}", entry.report());
    }
    if let Some(more @ 1..) = crashes.len().checked_sub(SHOWN_CRASHES) {
        text += &format!("\n{more} more, under Settings, Health.\n");
    }
    text
}

/// How much of the log is kept here, for when nobody writes it to a file.
const KEPT_LINES: usize = 3_000;
const READ_BYTES: u64 = 1 << 20;

static RECENT: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// Prints the log and remembers its end.
pub struct LogWriter;

impl Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
        recent.extend(String::from_utf8_lossy(bytes).lines().map(String::from));
        let too_many = recent.len().saturating_sub(KEPT_LINES);
        recent.drain(..too_many);
        std::io::stdout().write_all(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        std::io::stdout().flush()
    }
}

/// The end of the file the desktop app writes, which also has what went wrong before the last start.
fn log_file() -> Option<Vec<String>> {
    let mut file = std::fs::File::open(nb_home_dir().join("logs/nbd.log")).ok()?;
    let about = file.metadata().ok()?;
    if DateTime::<Utc>::from(about.modified().ok()?) < *STARTED {
        return None;
    }
    let start = about.len().saturating_sub(READ_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    // The first line is cut off in the middle.
    Some(text.lines().skip(usize::from(start > 0)).map(String::from).collect())
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct LogEntry {
    at: Option<DateTime<Utc>>,
    level: &'static str,
    text: String,
}

fn without_colours(line: &str) -> String {
    let mut plain = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find("\u{1b}[") {
        plain += &rest[..start];
        let code = &rest[start + 2..];
        rest = code.find(|c: char| c.is_ascii_alphabetic()).map_or("", |end| &code[end + 1..]);
    }
    plain + rest
}

/// Lines without a time belong to the entry before them, such as the rest of a crash.
fn entries(lines: impl IntoIterator<Item = String>) -> Vec<LogEntry> {
    // Before it's taken apart, because a key goes over many lines.
    let log = lines.into_iter().map(|line| without_colours(&line)).collect::<Vec<_>>().join("\n");
    let mut found: Vec<LogEntry> = Vec::new();
    for line in nb_core::redact_private_keys(&log).lines() {
        let start = line.split_once(' ').and_then(|(time, rest)| Some((time.parse::<DateTime<Utc>>().ok()?, rest.trim_start())));
        match (start, found.last_mut()) {
            (Some((at, rest)), _) => {
                let (level, text) = rest.split_once(' ').unwrap_or((rest, ""));
                let level = match level {
                    "ERROR" => "error",
                    "WARN" => "warning",
                    "INFO" => "info",
                    _ => "detail",
                };
                found.push(LogEntry { at: Some(at), level, text: text.trim_start().into() });
            }
            (None, Some(last)) if last.at.is_some() && !line.starts_with("thread '") => {
                last.text.push('\n');
                last.text += line;
            }
            _ if line.trim().is_empty() => {}
            _ => {
                let level = if line.contains("panicked at") { "error" } else { "info" };
                found.push(LogEntry { at: None, level, text: line.into() });
            }
        }
    }
    found
}

#[derive(Deserialize)]
struct LogQuery {
    #[serde(default)]
    level: String,
    #[serde(default)]
    q: String,
}

const SHOWN_ENTRIES: usize = 500;

fn chosen(all: Vec<LogEntry>, query: &LogQuery, home: Option<&str>) -> Vec<LogEntry> {
    let levels: &[&str] = match query.level.as_str() {
        "error" => &["error"],
        "warning" => &["error", "warning"],
        "detail" => &["error", "warning", "info", "detail"],
        _ => &["error", "warning", "info"],
    };
    let wanted = query.q.trim().to_lowercase();
    let mut found: Vec<LogEntry> = all
        .into_iter()
        .rev()
        .filter(|entry| levels.contains(&entry.level) && entry.text.to_lowercase().contains(&wanted))
        .take(SHOWN_ENTRIES)
        .map(|mut entry| {
            entry.text = redact_text(&entry.text);
            if let Some(home) = home {
                entry.text = entry.text.replace(home, "~");
            }
            entry
        })
        .collect();
    found.reverse();
    found
}

async fn logs(Query(query): Query<LogQuery>) -> impl IntoResponse {
    let found = tokio::task::spawn_blocking(move || {
        let lines = log_file().unwrap_or_else(|| RECENT.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect());
        let home = std::env::home_dir().filter(|home| home.components().count() > 1).map(|home| home.display().to_string());
        chosen(entries(lines), &query, home.as_deref())
    });
    Json(json!({ "entries": found.await.unwrap_or_default() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_key_in_the_log_is_no_row_of_single_lines() {
        let key = crate::orchestrator::tests::made_up_key();
        for log in [key.clone(), key.lines().map(|line| format!("2026-01-02T03:04:05.120Z  INFO nbd: {line}\n")).collect()] {
            let all = entries(log.lines().map(String::from));
            assert!(all.len() > 50 && all.iter().all(|entry| !entry.text.contains("NotAKey")), "{all:?}");
        }
    }

    #[test]
    fn disk_space_is_judged_and_shown_in_gigabytes() {
        assert_eq!(disk(Some(48_300_000_000)).detail, "48.3 GB free");
        assert_eq!(disk(Some(48_300_000_000)).state, Health::Ok);
        assert_eq!(disk(Some(3 << 30)).state, Health::Warn);
        assert_eq!(disk(Some(200 << 20)).state, Health::Bad);
        assert_eq!(disk(None).state, Health::Warn, "unknown is not fine");
    }

    #[test]
    fn time_is_told_as_a_length() {
        let after = |minutes: i64| span(TimeDelta::minutes(minutes));
        assert_eq!([after(-5), after(1), after(59)], ["less than a minute", "1 minute", "59 minutes"]);
        assert_eq!([after(60), after(1439), after(1440), after(5000)], ["1 hour", "23 hours", "1 day", "3 days"]);
    }

    #[tokio::test]
    async fn an_agent_that_is_missing_comes_with_the_command_that_installs_it() {
        let claude = json!({ "id": "claude-code", "display_name": "Claude for Northwind Ltd", "driver": "claude_cli", "enabled": true,
            "is_open_weight": false, "default_model": "m", "allowed_models": [], "binary_path": "/no/such/claude" });
        let claude: ProviderInstanceConfig = serde_json::from_value(claude).unwrap();
        if claude.find_program().is_ok() {
            // Installed on this computer, so nothing is missing.
            return;
        }
        let check = agent(&claude).await;
        assert_eq!(check.state, Health::Bad);
        assert!(matches!(check.fix, Some(Fix::Command(ref command)) if command.contains("claude")), "{:?}", check.fix);
        let text = report(&[check]);
        assert!(text.contains("Claude Code: Not installed"), "{text}");
        assert!(!text.contains("Northwind"), "names stay out of the report: {text}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn antigravity_is_the_same_program_for_the_check_and_for_its_models() {
        use std::os::unix::fs::PermissionsExt;
        // It has a place of its own, so it isn't on the path and has no address in the settings.
        let home = nb_core::AntigravityCopy::home();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::create_dir_all(home.join("1/antigravity-acp")).unwrap();
        let program = home.join("bin/antigravity");
        let script = r#"#!/bin/sh
echo "$0 $*" >> "$(dirname "$0")/../asked"
while read -r line; do
    id=${line#*\"id\":}; id=${id%%[,\}]*}
    case "$line" in
    *'"session/new"'*) said='{"sessionId":"s","models":{"currentModelId":"gemini-4-neon","availableModels":[{"modelId":"gemini-4-neon","name":"Neon"},{"modelId":"gemini-new-9","name":"New"}]}}';;
    *) said='{}';;
    esac
    echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$said}"
done
"#;
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_file(home.join("asked"));

        let antigravity: ProviderInstanceConfig = serde_json::from_value(serde_json::json!({
            "id": "own-antigravity", "display_name": "Antigravity", "driver": "antigravity_acp", "enabled": true, "is_open_weight": false,
            "default_model": "gemini-4-neon", "allowed_models": [],
        }))
        .unwrap();
        assert_eq!(antigravity.find_program(), Ok(program.clone()));
        let check = agent(&antigravity).await;
        let listed = crate::provider_models::list(&antigravity, None).await;
        assert!(listed.live && listed.error.is_none(), "{:?}", listed.error);
        assert_eq!((check.state, check.detail.as_str()), (Health::Ok, "Signed in · 2 models"));
        assert_eq!(listed.models.len(), 2);
        let asked = std::fs::read_to_string(home.join("asked")).unwrap();
        assert!(asked.lines().all(|line| line.starts_with(&format!("{} acp --gemini-dir", program.display()))), "{asked}");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[tokio::test]
    async fn nothing_set_up_is_a_problem_with_a_way_out() {
        let rows = agents(&[]).await;
        assert_eq!((rows[0].state, rows[0].fix.clone()), (Health::Bad, Some(Fix::Settings("providers"))));
    }

    #[test]
    fn chats_are_checked_without_a_running_app() {
        let home = std::env::temp_dir().join(nb_core::new_id("doctor"));
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(chats_on_disk(&home).state, Health::Off);
        drop(nb_core::Store::open(&home.join("nb-code.sqlite")).unwrap());
        assert_eq!(chats_on_disk(&home).state, Health::Ok);
        std::fs::write(home.join("nb-code.sqlite"), "this is not a database, only text that is long enough").unwrap();
        assert_eq!(chats_on_disk(&home).state, Health::Bad);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_log_is_read_by_entry_and_hides_secrets_and_folders() {
        let log = "\u{1b}[2m2026-01-05T08:00:00.5Z\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m nb_daemon: started in /home/sam/code\n\
            2026-01-05T08:00:01Z ERROR nb_daemon::api: could not send\n  caused by: no network\n\
            2026-01-05T08:00:02Z DEBUG nb_daemon: token=ghp_abcdefghijklmnopqrstuvwxyz0123456789\n\
            thread 'main' panicked at src/main.rs:1:\nno room left";
        let all = entries(log.lines().map(String::from));
        assert_eq!(all.iter().map(|entry| entry.level).collect::<Vec<_>>(), ["info", "error", "detail", "error", "info"]);
        assert_eq!(all[1].text, "nb_daemon::api: could not send\n  caused by: no network");
        let look = |level: &str, q: &str| chosen(all.clone(), &LogQuery { level: level.into(), q: q.into() }, Some("/home/sam"));
        assert_eq!(look("", "started")[0].text, "nb_daemon: started in ~/code");
        assert_eq!(look("error", "").len(), 2);
        assert_eq!(look("", "NETWORK").len(), 1);
        assert!(!look("detail", "token")[0].text.contains("ghp_"));
    }
}
