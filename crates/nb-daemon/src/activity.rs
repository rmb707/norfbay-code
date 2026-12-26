//! A record of who did what in NB Code, for a company that has to be able to look that up.
//!
//! It has the actions, not what was written: no prompts, no answers and no contents of files. What an agent ran and what
//! a person allowed is there, without anything that looks like a secret.
//!
//! Every entry is sealed with the one before it, so a changed or missing entry in the middle shows. Someone who can write
//! every file of this computer could make a whole new record. Against that helps sending it to another computer, which
//! happens within seconds when the company named a log system.

use crate::company;
use crate::metering::Whose;
use crate::orchestrator::{AppState, PendingUserInput};
use anyhow::{Context, Result, bail};
use axum::extract::Query;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{TimeDelta, Utc};
use nb_core::ProviderInstanceConfig;
use nb_providers::StreamEvent;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const DETAIL_CHARS: usize = 300;
const PAGE: usize = 100;
const SENT_AT_ONCE: usize = 500;
/// The same stranger knocking again and again is one entry in this time.
const KNOCKS: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct Entry {
    /// `sign_in`, `message`, `turn`, `tool`, `approval`, `change` or `refused`.
    pub kind: &'static str,
    pub what: String,
    pub detail: String,
    pub who: String,
    /// Which device it came from. Empty is this computer.
    pub from: String,
    /// An agent did it, for that person.
    pub agent: bool,
    pub project: String,
    pub thread: String,
    pub ok: bool,
}

impl Entry {
    /// Something `who` did here. Without a name, whoever uses this computer.
    pub fn of(who: &str) -> Self {
        let who = if who.is_empty() { person() } else { who.to_string() };
        let empty = String::new;
        Self {
            kind: "change",
            what: empty(),
            detail: empty(),
            who,
            from: empty(),
            agent: false,
            project: empty(),
            thread: empty(),
            ok: true,
        }
    }
}

/// The company account, or else the account on this computer.
fn person() -> String {
    company::email().or_else(|| std::env::var("USER").ok()).unwrap_or_else(|| "unknown".into())
}

struct Log(Connection);

static LOG: LazyLock<Mutex<Option<Log>>> = LazyLock::new(Mutex::default);
static SENDING: Mutex<Option<Value>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn file() -> PathBuf {
    nb_core::nb_home_dir().join("activity.db")
}

fn seal(before: &str, id: i64, body: &str) -> String {
    hex::encode(Sha256::digest(format!("{before}\n{id}\n{body}")))
}

impl Log {
    fn open(file: &std::path::Path) -> Result<Self> {
        let db = Connection::open(file).with_context(|| format!("could not open {}", file.display()))?;
        #[cfg(unix)]
        std::fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        Self::prepare(db)
    }

    fn prepare(db: Connection) -> Result<Self> {
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS entries (id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL, seal TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS facts (name TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        Ok(Self(db))
    }

    fn fact(&self, name: &str) -> Result<Option<String>> {
        Ok(self.0.query_row("SELECT value FROM facts WHERE name = ?1", [name], |row| row.get(0)).optional()?)
    }

    fn set_fact(&self, name: &str, value: &str) -> Result<()> {
        self.0.execute("INSERT OR REPLACE INTO facts (name, value) VALUES (?1, ?2)", [name, value])?;
        Ok(())
    }

    fn last(&self) -> Result<(i64, String)> {
        let last = self.0.query_row("SELECT id, seal FROM entries ORDER BY id DESC LIMIT 1", [], |row| Ok((row.get(0)?, row.get(1)?)));
        match last.optional()? {
            Some(last) => Ok(last),
            None => self.start(),
        }
    }

    /// The entry before the first one that is still here.
    fn start(&self) -> Result<(i64, String)> {
        let start = self.fact("start")?;
        let read =
            start.as_deref().and_then(|start| start.split_once(' ')).and_then(|(id, seal)| Some((id.parse().ok()?, seal.to_string())));
        Ok(read.unwrap_or((0, String::new())))
    }

    fn add(&self, entry: &Entry) -> Result<()> {
        let at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let body = json!({
            "at": at, "kind": entry.kind, "what": entry.what, "detail": entry.detail, "who": entry.who, "from": entry.from,
            "agent": entry.agent, "project": entry.project, "thread": entry.thread, "ok": entry.ok,
        })
        .to_string();
        let turn = self.0.unchecked_transaction()?;
        let (last, before) = self.last()?;
        let id = last + 1;
        let row = params![id, at, entry.kind, body, seal(&before, id, &body)];
        self.0.execute("INSERT INTO entries (id, at, kind, body, seal) VALUES (?1, ?2, ?3, ?4, ?5)", row)?;
        Ok(turn.commit()?)
    }

    /// Takes out what is older than the company wants it kept.
    fn trim(&self, keep_days: u32) -> Result<()> {
        let until = (Utc::now() - TimeDelta::days(keep_days.into())).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let turn = self.0.unchecked_transaction()?;
        let old = self.0.query_row("SELECT id, seal FROM entries WHERE at < ?1 ORDER BY id DESC LIMIT 1", [until], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        });
        if let Some((id, seal)) = old.optional()? {
            self.set_fact("start", &format!("{id} {seal}"))?;
            self.0.execute("DELETE FROM entries WHERE id <= ?1", [id])?;
        }
        Ok(turn.commit()?)
    }

    fn each(&self, after: i64, most: usize, mut visit: impl FnMut(i64, String, String) -> Result<()>) -> Result<()> {
        let mut found = self.0.prepare("SELECT id, body, seal FROM entries WHERE id > ?1 ORDER BY id LIMIT ?2")?;
        let mut rows = found.query(params![after, most as i64])?;
        while let Some(row) = rows.next()? {
            visit(row.get(0)?, row.get(1)?, row.get(2)?)?;
        }
        Ok(())
    }

    /// How many entries there are, and the first one that doesn't follow from the one before.
    fn check(&self) -> Result<(usize, Option<i64>)> {
        let (mut last, mut before) = self.start()?;
        let (mut count, mut wrong) = (0, None);
        self.each(0, i64::MAX as usize, |id, body, sealed| {
            if wrong.is_none() && (id != last + 1 || sealed != seal(&before, id, &body)) {
                wrong = Some(id);
            }
            (last, before, count) = (id, sealed, count + 1);
            Ok(())
        })?;
        Ok((count, wrong))
    }

    /// The newest first, before an entry, of a kind and with some words in it.
    fn page(&self, before: i64, kind: &str, words: &str) -> Result<Vec<Value>> {
        let mut found = self.0.prepare(
            "SELECT id, body FROM entries WHERE id < ?1 AND (?2 = '' OR kind = ?2) AND (?3 = '' OR instr(lower(body), ?3) > 0) ORDER BY id DESC LIMIT ?4",
        )?;
        let rows = found.query_map(params![before, kind, words.to_lowercase(), PAGE as i64 + 1], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.map(|row| shown(row?)).collect()
    }
}

fn shown((id, body): (i64, String)) -> Result<Value> {
    let mut entry: Value = serde_json::from_str(&body)?;
    entry["id"] = id.into();
    Ok(entry)
}

fn with_log<T>(work: impl FnOnce(&Log) -> Result<T>) -> Result<T> {
    let mut log = lock(&LOG);
    if log.is_none() {
        *log = Some(Log::open(&file())?);
    }
    work(log.as_ref().expect("opened above"))
}

/// Writes an entry, where a record is kept. What goes wrong is in the log of the program, and stops nobody's work.
pub fn note(entry: Entry) {
    if company::activity().is_none() {
        return;
    }
    let entry = Entry { detail: tidy(&entry.detail), ..entry };
    if let Err(e) = with_log(|log| log.add(&entry)) {
        tracing::error!("the activity log could not be written: {e:#}");
        *lock(&SENDING) = Some(json!({ "problem": format!("The log could not be written: {e:#}") }));
    }
}

/// On one line, short, and without what looks like a secret.
fn tidy(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // Cut off afterwards, or half of a secret would not be known as one.
    let safe = nb_core::redact_text(&line);
    let mut short: String = safe.chars().take(DETAIL_CHARS).collect();
    if short.len() < safe.len() {
        short.push('…');
    }
    short
}

/// A request that may be worth an entry, once it is answered.
pub struct Asked {
    method: Method,
    path: String,
    named: Option<(&'static str, &'static str)>,
    /// These are for `access::guard` to fill in, with what it found to be true. What a request says about itself is not:
    /// anything on this computer could write someone else's name into the record.
    pub who: String,
    pub from: String,
    pub agent: bool,
    /// The request says that an agent asks. Whoever is let in has no reason to make that up.
    says_agent: bool,
}

impl Asked {
    pub fn new(method: &Method, path: &str, headers: &HeaderMap) -> Option<Self> {
        company::activity().map(|_| Self::about(method, path, headers))
    }

    pub(crate) fn about(method: &Method, path: &str, headers: &HeaderMap) -> Self {
        Self {
            method: method.clone(),
            // The address of an automation is its secret.
            path: if crate::webhooks::is_for_automation(path) { "/api/webhooks/…".into() } else { path.chars().take(200).collect() },
            named: name_of(method, path),
            who: String::new(),
            from: String::new(),
            agent: false,
            says_agent: headers.contains_key(crate::nb_mcp::ASKER_HEADER)
                || crate::access::from_agent_browser(headers, &nb_providers::shell_policy::own_port()),
        }
    }

    pub fn answered(self, let_in: bool, status: StatusCode) {
        // These two are open to everybody and check a secret of their own.
        let knocked = self.path == "/api/key/redeem" || self.path.starts_with("/api/webhooks/");
        if !let_in || (knocked && status.is_client_error()) {
            return self.refused();
        }
        // Until someone signs in, every open window asks in vain, which is not an attempt at anything.
        let Some((kind, what)) = self.named.filter(|_| status != StatusCode::FORBIDDEN || company::closed().is_none()) else { return };
        let parts: Vec<&str> = self.path.split('/').collect();
        let id_after = |name: &str| parts.iter().position(|part| *part == name).and_then(|at| parts.get(at + 1)).map(|id| id.to_string());
        note(Entry {
            kind,
            what: what.into(),
            detail: format!("{} {}", self.method, self.path),
            from: self.from,
            agent: self.agent || self.says_agent,
            project: id_after("projects").unwrap_or_default(),
            thread: id_after("threads").filter(|id| id.starts_with("thr_") || id.starts_with("t3_")).unwrap_or_default(),
            ok: status.is_success() || status.is_redirection() || status == StatusCode::SWITCHING_PROTOCOLS,
            // Whoever is let in is the person who signed in, on whichever of their devices.
            ..Entry::of("")
        });
    }

    fn refused(self) {
        static KNOCKED: Mutex<Vec<(Instant, String)>> = Mutex::new(Vec::new());
        let who = if self.who.is_empty() { "unknown".to_string() } else { self.who };
        if !is_new(&mut lock(&KNOCKED), format!("{who} {} {}", self.from, self.agent), Instant::now()) {
            return;
        }
        let detail = format!("{} {}", self.method, self.path);
        let (what, agent) = ("Refused a request".into(), self.agent);
        note(Entry { kind: "refused", what, detail, from: self.from, agent, ok: false, ..Entry::of(&who) });
    }
}

/// Whether this stranger didn't knock in the last minute.
fn is_new(knocked: &mut Vec<(Instant, String)>, who: String, now: Instant) -> bool {
    knocked.retain(|(at, _)| now.duration_since(*at) < KNOCKS);
    if knocked.iter().any(|(_, before)| *before == who) {
        return false;
    }
    knocked.push((now, who));
    true
}

/// What a request does, in the words of a person. Nothing for one that changes nothing worth a line, and for what has an
/// entry of its own. A new route that nobody named here is still recorded.
fn name_of(method: &Method, path: &str) -> Option<(&'static str, &'static str)> {
    let parts: Vec<&str> = path.strip_prefix("/api/")?.split('/').collect();
    if path.ends_with("/terminal/ws") {
        return Some(("change", "Opened a terminal"));
    }
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return matches!(parts[..], ["projects", _, "keys"] | ["automations", _, "address"]).then_some(("change", "Looked at a secret"));
    }
    let gone = *method == Method::DELETE;
    let change = |what| Some(("change", what));
    match parts[..] {
        // Its tools call the routes below. What agents do has its own entries, and so do answers and the company's settings.
        ["mcp"] | ["company", ..] | ["threads", _, "input"] | ["alerts", "threads", _, "answer"] => None,
        // Looking, drafting, reading aloud and what a window tells about itself.
        ["switchyard" | "voice" | "notify" | "app" | "stash" | "sidebar" | "auth" | "alerts" | "findings" | "team", ..]
        | ["skills", "expand" | "check" | "look"]
        | ["fs", ..]
        | ["files", "inline-edit"]
        | ["crew", "describe" | "drafts" | "read", ..]
        | ["computer", "observe" | "permissions"]
        | ["browser", "sessions" | "asks", ..]
        | ["threads", "pinned-order" | "rules"]
        | ["threads", _, "ack" | "ask" | "heard" | "predict-reply" | "compact"]
        | ["projects", _, "recall" | "team" | "pin" | "icon" | "obsidian-card" | "repowise" | "swarm" | "epoch" | "terminals", ..]
        | ["projects", _, "changes", ..]
        | ["projects", _, "git", "draft-message" | "pr-draft" | "stage" | "unstage" | "stage-hunk"]
        | ["updates", "notice" | "whats-new", ..]
        | ["usage", "prices", ..]
        | ["automations", "preview"]
        | ["tailscale", "sync"]
        // A browser that waits for its key asks again every two seconds, and anybody may have NB Code opened here.
        | ["key", "ask" | "open"]
        | ["phone", ..] => None,
        ["threads", _, "send" | "steer" | "btw" | "message" | "tell" | "goal" | "compare"]
        | ["threads", _, "queue", "send"]
        | ["projects", _, "lanes", _, "message"] => Some(("message", "Sent a message")),
        ["projects", _, "threads"] | ["threads", _, "fork"] => change("Started a thread"),
        ["threads", _, "stop"] | ["projects", _, "lanes", _, "cancel"] => change("Stopped an agent"),
        ["threads", _, "worktree", "merge"] | ["threads" | "projects", _, "lanes", _, "merge"] => change("Merged an agent's work"),
        ["threads", _, "worktree", "discard"] | ["projects", _, "lanes", _, "discard"] => change("Threw away an agent's work"),
        ["threads", _, "checkpoints", ..] => change("Went back to a checkpoint"),
        ["threads", _, "pull-requests", ..] | ["pull-requests", ..] | ["projects", _, "git", "pr"] => change("Worked on a pull request"),
        ["threads", _] if gone => change("Deleted a thread"),
        ["threads", ..] | ["thoughts", ..] => change("Changed a thread"),
        // Trying a key changes nothing.
        ["integrations", _, "test"] => None,
        ["integrations", "linear", _] => change("Worked on a Linear issue"),
        ["integrations", "gitlab"] => change(if gone { "Disconnected GitLab" } else { "Connected GitLab" }),
        ["integrations", "linear"] => change(if gone { "Disconnected Linear" } else { "Connected Linear" }),
        ["integrations", "slack"] => change(if gone { "Disconnected Slack" } else { "Connected Slack" }),
        ["jira", ..] if parts.len() == 1 => change(if gone { "Disconnected Jira" } else { "Connected Jira" }),
        ["jira", ..] | ["projects", _, "jira", ..] => change("Worked on a Jira issue"),
        ["projects"] | ["projects", "import-t3"] => change("Added a project"),
        ["projects", _] if gone => change("Removed a project"),
        ["projects", "apply-autonomy"] | ["projects", _, "git", "allow-programs"] => change("Changed what agents may do"),
        ["projects", _, "keys", _] => change(if gone { "Removed a project key" } else { "Saved a project key" }),
        ["projects", _, "actions", ..] | ["action-runs", ..] => change("Ran a project command"),
        ["projects", _, "git", "commit"] => change("Committed changes"),
        ["projects", _, "git", ..] => change("Changed files with Git"),
        ["projects", ..] => change("Changed a project"),
        ["settings", "providers", ..] => change("Changed a provider"),
        ["settings" | "usage" | "shortcuts" | "profiles" | "prompts" | "nbrouter" | "updates", ..] => change("Changed settings"),
        ["key", "redeem"] => change("Let a browser in"),
        ["devices", "link"] => change("Made a link that lets a browser in"),
        ["devices", _, "programs"] => change("Changed what may use this computer"),
        ["devices", _, "allow"] | ["account", "devices", _, "allow"] => change("Allowed a device"),
        ["devices", _] | ["account", "devices", _] => change("Removed a device"),
        ["account", "link"] => change("Changed NorfBay link"),
        ["account", "sign-in"] => None,
        ["tailscale", ..] => change("Changed access from other devices"),
        ["secrets" | "sign-ins", ..] => change("Used or changed saved secrets"),
        ["mcps", ..] => change("Changed a connector"),
        ["hooks", ..] => change("Changed a hook"),
        ["webhooks", "slack"] => Some(("message", "Sent a message from Slack")),
        ["automations", _, "run"] | ["webhooks", _] => change("Started an automation"),
        ["automations", ..] => change("Changed an automation"),
        ["coding-agents" | "crew" | "skills", ..] => change("Changed agents or skills"),
        ["computer", "act"] => change("Used a desktop"),
        ["storage", "restore"] => change("Restored a backup"),
        _ => change("Changed something"),
    }
}

/// The record of one turn of an agent.
pub struct Turn(Option<Entry>);

pub fn turn(state: &AppState, whose: &Whose<'_>, provider: &ProviderInstanceConfig, model: &str) -> Turn {
    if company::activity().is_none() {
        return Turn(None);
    }
    let project = project_name(state, whose.project_id);
    let entry = Entry { agent: true, project, thread: whose.thread_id.unwrap_or_default().into(), ..Entry::of("") };
    let detail = format!("{model} · {}", provider.display_name);
    note(Entry { kind: "turn", what: "Agent started".into(), detail, ..entry.clone() });
    Turn(Some(entry))
}

impl Turn {
    pub fn note(&self, event: &StreamEvent) {
        let (Some(entry), StreamEvent::ToolCall { name, arguments, .. }) = (&self.0, event) else { return };
        note(Entry { kind: "tool", what: name.chars().take(80).collect(), detail: aim_of(arguments), ..entry.clone() });
    }

    pub fn done(mut self, failed: Option<&anyhow::Error>) {
        let Some(entry) = self.0.take() else { return };
        let (what, detail) = failed.map_or(("Agent finished", String::new()), |why| ("Agent stopped", format!("{why:#}")));
        note(Entry { kind: "turn", what: what.into(), detail, ok: failed.is_none(), ..entry });
    }
}

/// A turn that is stopped from outside never comes to its end.
impl Drop for Turn {
    fn drop(&mut self) {
        let Some(entry) = self.0.take() else { return };
        note(Entry { kind: "turn", what: "Agent stopped".into(), detail: "Before it was done".into(), ok: false, ..entry });
    }
}

/// What a call is aimed at: a command, a file or an address. Never what it writes there.
fn aim_of(arguments: &str) -> String {
    let Ok(Value::Object(said)) = serde_json::from_str(arguments) else { return String::new() };
    let named = ["command", "cmd", "file_path", "path", "filePath", "notebook_path", "url", "pattern", "query"];
    let aim = named.iter().find_map(|name| match said.get(*name)? {
        Value::String(text) => Some(text.clone()),
        Value::Array(words) => Some(words.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
        _ => None,
    });
    aim.unwrap_or_default()
}

fn project_name(state: &AppState, id: &str) -> String {
    state.store.get_project(id).ok().flatten().map_or_else(|| id.to_string(), |project| project.title)
}

/// A person answered what an agent asked. What it wanted to do is in the question.
pub fn answered(state: &AppState, thread_id: &str, prompt: &PendingUserInput, answer: &str) {
    if company::activity().is_none() {
        return;
    }
    let project =
        state.store.get_thread(thread_id).ok().flatten().map(|thread| project_name(state, &thread.project_id)).unwrap_or_default();
    // One of the offered answers says what was decided. Something typed is what a person wrote, which isn't recorded.
    let chosen = prompt.options.iter().any(|option| option == answer) || nb_providers::permission::is_for_the_reply(answer);
    let what = if chosen { format!("Answered “{}”", answer.chars().take(80).collect::<String>()) } else { "Answered an agent".into() };
    note(Entry { kind: "approval", what, detail: prompt.question.clone(), project, thread: thread_id.into(), ..Entry::of("") });
}

/// How sending goes, for the settings.
pub fn sending() -> Option<Value> {
    lock(&SENDING).clone()
}

/// Sends new entries to the company's log system, and takes out old ones.
pub fn keep_up() {
    tokio::spawn(async {
        let (mut trimmed, mut failures) = (None::<Instant>, 0u32);
        loop {
            let pause = Duration::from_secs(5).min(company::every()) * 2u32.pow(failures.min(6));
            tokio::time::sleep(pause).await;
            let Some(settings) = company::activity() else { continue };
            if trimmed.is_none_or(|at| at.elapsed() > Duration::from_secs(3600)) {
                trimmed = Some(Instant::now());
                let done = tokio::task::spawn_blocking(move || with_log(|log| log.trim(settings.keep_days))).await;
                if let Ok(Err(e)) = done {
                    tracing::error!("old entries of the activity log could not be taken out: {e:#}");
                }
            }
            let Some(to) = settings.send_to else {
                *lock(&SENDING) = None;
                continue;
            };
            match send(&to, settings.send_token.as_deref()).await {
                Ok(true) => {
                    failures = 0;
                    *lock(&SENDING) = Some(json!({ "sent_at": Utc::now() }));
                }
                Ok(false) => failures = 0,
                Err(e) => {
                    failures += 1;
                    tracing::warn!("the activity log could not be sent: {e:#}");
                    *lock(&SENDING) = Some(json!({ "problem": format!("{e:#}") }));
                }
            }
        }
    });
}

/// Sends what the log system doesn't have yet. False when that is nothing. What can't be sent now is sent later.
async fn send(to: &str, token: Option<&str>) -> Result<bool> {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
        let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(20));
        client.build().expect("a plain client")
    });
    let (last, entries) = tokio::task::spawn_blocking(|| {
        with_log(|log| {
            let mut last = log.fact("sent")?.and_then(|id| id.parse().ok()).unwrap_or(0);
            let mut entries = vec![];
            log.each(last, SENT_AT_ONCE, |id, body, seal| {
                let mut entry = shown((id, body))?;
                entry["seal"] = seal.into();
                entries.push(entry);
                last = id;
                Ok(())
            })?;
            Ok((last, entries))
        })
    })
    .await??;
    if entries.is_empty() {
        return Ok(false);
    }
    let computer = crate::team::resolve_self_peer_id();
    let url = reqwest::Url::parse(to)?;
    // Splunk takes one event after the other and has its own word for a token.
    let splunk = url.path().contains("/services/collector");
    let body = if splunk {
        let event = |entry: &Value| json!({ "host": computer, "source": "nb-code", "sourcetype": "_json", "event": entry }).to_string();
        entries.iter().map(event).collect::<Vec<_>>().join("\n")
    } else {
        json!({ "app": "nb-code", "computer": computer, "entries": entries }).to_string()
    };
    let mut request = CLIENT.post(url).header(header::CONTENT_TYPE, "application/json").body(body);
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("{} {token}", if splunk { "Splunk" } else { "Bearer" }));
    }
    let answer = request.send().await.map_err(|e| e.without_url()).context("The log system can't be reached")?;
    if !answer.status().is_success() {
        bail!("The log system refused the entries (error {}).", answer.status().as_u16());
    }
    tokio::task::spawn_blocking(move || with_log(|log| log.set_fact("sent", &last.to_string()))).await??;
    Ok(true)
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/company/activity", get(list_api))
        .route("/api/company/activity/check", get(check_api))
        .route("/api/company/activity/export", get(export_api))
}

async fn work<T: Send + 'static>(work: impl FnOnce(&Log) -> Result<T> + Send + 'static) -> Result<T, Response> {
    let done = tokio::task::spawn_blocking(move || with_log(work)).await.map_err(anyhow::Error::from).and_then(|done| done);
    done.map_err(|e| crate::api::fail(StatusCode::INTERNAL_SERVER_ERROR, format!("The activity log can't be read: {e:#}")))
}

#[derive(Deserialize)]
struct Wanted {
    #[serde(default)]
    before: Option<i64>,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    q: String,
}

async fn list_api(Query(wanted): Query<Wanted>) -> Result<Json<Value>, Response> {
    let mut rows = work(move |log| log.page(wanted.before.unwrap_or(i64::MAX), &wanted.kind, wanted.q.trim())).await?;
    let more = rows.len() > PAGE;
    rows.truncate(PAGE);
    Ok(Json(json!({ "rows": rows, "more": more })))
}

async fn check_api() -> Result<Json<Value>, Response> {
    let (count, wrong) = work(Log::check).await?;
    Ok(Json(json!({ "count": count, "wrong": wrong })))
}

#[derive(Deserialize)]
struct Export {
    #[serde(default)]
    format: String,
}

const COLUMNS: [&str; 11] = ["id", "at", "who", "from", "agent", "kind", "what", "detail", "project", "thread", "ok"];

async fn export_api(Query(export): Query<Export>) -> Result<Response, Response> {
    let csv = export.format != "jsonl";
    let text = work(move |log| {
        let mut text = if csv { format!("{},seal\n", COLUMNS.join(",")) } else { String::new() };
        log.each(0, i64::MAX as usize, |id, body, seal| {
            let mut entry = shown((id, body))?;
            entry["seal"] = seal.into();
            if csv {
                text.push_str(&COLUMNS.iter().chain([&"seal"]).map(|name| cell(&entry[*name])).collect::<Vec<_>>().join(","));
            } else {
                text.push_str(&entry.to_string());
            }
            text.push('\n');
            Ok(())
        })?;
        Ok(text)
    })
    .await?;
    let (kind, ending) = if csv { ("text/csv; charset=utf-8", "csv") } else { ("application/x-ndjson", "jsonl") };
    let name = format!("attachment; filename=\"nb-code-activity-{}.{ending}\"", Utc::now().format("%Y-%m-%d"));
    note(Entry { what: "Exported the activity log".into(), ..Entry::of("") });
    Ok(([(header::CONTENT_TYPE, kind.to_string()), (header::CONTENT_DISPOSITION, name)], text).into_response())
}

/// A table program would run a cell that begins like a formula.
fn cell(value: &Value) -> String {
    let text = value.as_str().map_or_else(|| value.to_string(), String::from);
    let safe = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{text}") } else { text };
    format!("\"{}\"", safe.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(entries: usize) -> Log {
        let log = Log::prepare(Connection::open_in_memory().unwrap()).unwrap();
        for i in 0..entries {
            log.add(&Entry { what: format!("Did {i}"), ..Entry::of("sam@acme.internal") }).unwrap();
        }
        log
    }

    #[test]
    fn a_changed_or_missing_entry_shows() {
        let whole = log(5);
        assert_eq!(whole.check().unwrap(), (5, None));
        let changed = log(5);
        changed.0.execute("UPDATE entries SET body = replace(body, 'Did 2', 'Did nothing') WHERE id = 3", []).unwrap();
        assert_eq!(changed.check().unwrap(), (5, Some(3)));
        let missing = log(5);
        missing.0.execute("DELETE FROM entries WHERE id = 3", []).unwrap();
        assert_eq!(missing.check().unwrap(), (4, Some(4)));
        let beginning = log(5);
        beginning.0.execute("DELETE FROM entries WHERE id < 3", []).unwrap();
        assert_eq!(beginning.check().unwrap(), (3, Some(3)));
    }

    #[test]
    fn old_entries_go_and_the_rest_still_holds_together() {
        let log = log(5);
        log.0.execute("UPDATE entries SET at = '2001-01-01T00:00:00.000Z' WHERE id <= 2", []).unwrap();
        log.trim(30).unwrap();
        assert_eq!(log.check().unwrap(), (3, None));
        log.0.execute("UPDATE entries SET at = '2001-01-01T00:00:00.000Z'", []).unwrap();
        log.trim(30).unwrap();
        log.add(&Entry::of("sam@acme.internal")).unwrap();
        assert_eq!(log.check().unwrap(), (1, None), "an empty log goes on where it was");
        assert_eq!(log.last().unwrap().0, 6);
    }

    #[test]
    fn it_can_be_searched_in_pages() {
        let log = log(PAGE + 5);
        let first = log.page(i64::MAX, "", "").unwrap();
        assert_eq!((first.len(), first[0]["what"].as_str()), (PAGE + 1, Some("Did 104")));
        assert_eq!(log.page(6, "", "").unwrap().len(), 5);
        assert_eq!(log.page(i64::MAX, "change", "DID 77").unwrap().len(), 1);
        assert!(log.page(i64::MAX, "tool", "").unwrap().is_empty());
        assert!(log.page(i64::MAX, "", "' OR 1=1 --").unwrap().is_empty());
    }

    #[test]
    fn it_says_what_was_done_but_not_what_was_written() {
        assert_eq!(aim_of(r#"{"command":"git push","description":"x"}"#), "git push");
        assert_eq!(aim_of(r#"{"file_path":"/a/b.rs","content":"all of it"}"#), "/a/b.rs");
        assert_eq!(aim_of(r#"{"prompt":"a private thought"}"#), "");
        assert_eq!(aim_of("not json"), "");
        let secret = format!("sk-ant-api03-{}", "a1B2".repeat(20));
        assert!(!tidy(&format!("curl -H 'x-api-key: {secret}' {}", "x".repeat(400))).contains("a1B2a1B2"));
        assert!(tidy(&"x".repeat(400)).chars().count() == DETAIL_CHARS + 1);
    }

    #[test]
    fn requests_have_names_and_a_new_one_is_not_missed() {
        let named = |method: Method, path: &str| name_of(&method, path).map(|(_, what)| what);
        assert_eq!(named(Method::POST, "/api/threads/thr_1/send"), Some("Sent a message"));
        assert_eq!(named(Method::DELETE, "/api/threads/thr_1"), Some("Deleted a thread"));
        assert_eq!(named(Method::GET, "/api/projects/p/terminal/ws"), Some("Opened a terminal"));
        assert_eq!(named(Method::PUT, "/api/projects/p/keys/TOKEN"), Some("Saved a project key"));
        assert_eq!(named(Method::DELETE, "/api/jira"), Some("Disconnected Jira"));
        assert_eq!(named(Method::PUT, "/api/integrations/slack"), Some("Connected Slack"));
        assert_eq!(named(Method::POST, "/api/integrations/linear/sync"), Some("Worked on a Linear issue"));
        assert_eq!(named(Method::POST, "/api/integrations/linear/test"), None);
        assert_eq!(named(Method::GET, "/api/threads/thr_1/state"), None);
        assert_eq!(named(Method::POST, "/api/threads/thr_1/ack"), None);
        assert_eq!(named(Method::POST, "/api/files/inline-edit"), None, "a draft changes nothing");
        assert_eq!(named(Method::POST, "/api/projects/p/git/revert-hunk"), Some("Changed files with Git"));
        assert_eq!(named(Method::POST, "/api/something/new"), Some("Changed something"));
        assert_eq!(named(Method::POST, "/api/key/ask"), None);
        assert_eq!(named(Method::POST, "/api/key/open"), None);
        assert_eq!(named(Method::POST, "/api/key/redeem"), Some("Let a browser in"));
        assert_eq!(named(Method::POST, "/api/devices/link"), Some("Made a link that lets a browser in"));
        assert_eq!(named(Method::DELETE, "/api/devices/here"), Some("Removed a device"));
    }

    #[test]
    fn a_stranger_who_knocks_all_the_time_is_one_entry_a_minute() {
        let (mut knocked, start) = (vec![], Instant::now());
        let mut knock = |who: &str, second: u64| is_new(&mut knocked, who.into(), start + Duration::from_secs(second));
        assert!(knock("unknown", 0) && knock("guest@example.com phone", 1));
        assert!(!knock("unknown", 2) && !knock("guest@example.com phone", 3), "also when two take turns");
        assert!(knock("unknown", 61));
    }

    #[test]
    fn a_table_program_runs_nothing() {
        assert_eq!(cell(&json!("=1+1")), "\"'=1+1\"");
        assert_eq!(cell(&json!("say \"hi\", Sam")), "\"say \"\"hi\"\", Sam\"");
        assert_eq!(cell(&json!(true)), "\"true\"");
    }
}
