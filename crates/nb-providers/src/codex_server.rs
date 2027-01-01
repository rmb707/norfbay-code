//! Talks to one `codex app-server`: JSON-RPC messages, one on each line of its input and output.

use crate::away::Away;
use crate::cli_bridges::{check_codex_settings, codex_home, codex_server_args, escape_toml_string, has_own_server, set_account, text_of};
use crate::cli_process::{CliProcess, command_for, hold};
use crate::cli_status;
use crate::outside_commands::StepsAtWork;
use crate::sandbox::SandboxPolicy;
use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use nb_core::ProviderInstanceConfig;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};
use std::time::{Duration, SystemTime};
use tokio::process::Command;
use tokio::sync::{OnceCell, OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout, timeout_at};

/// The first Codex whose app server can do everything a reply here needs.
const OLDEST: (u32, u32) = (0, 150);

/// How long the server gets to say hello. It answers in well under a second when nothing is wrong.
const PATIENCE: Duration = Duration::from_secs(20);

/// How long any other answer may take. The longest is reopening a session with a long history.
const ANSWER: Duration = Duration::from_secs(120);

type Program = (PathBuf, Option<SystemTime>);

/// The versions found too old, so that a reply doesn't find out again. An update changes the file's date.
static TOO_OLD: LazyLock<Mutex<HashMap<Program, String>>> = LazyLock::new(Mutex::default);

/// This Codex can only be used through `codex exec`. Holds its version.
#[derive(Debug)]
pub(crate) struct TooOld(pub(crate) String);

impl std::fmt::Display for TooOld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Codex {} is older than {}.{}", self.0, OLDEST.0, OLDEST.1)
    }
}

impl std::error::Error for TooOld {}

/// The server went away. Holds what it printed on the side.
#[derive(Debug)]
pub(crate) struct Ended(pub(crate) String);

impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Ended {}

/// Codex understood a request and said no.
#[derive(Debug)]
pub(crate) struct Refused(pub(crate) String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

fn program_of(provider: &ProviderInstanceConfig) -> Result<Program> {
    let path = provider.find_program().map_err(anyhow::Error::msg)?;
    let changed = std::fs::metadata(&path).and_then(|file| file.modified()).ok();
    Ok((path, changed))
}

fn known_too_old(program: &Program) -> Option<String> {
    TOO_OLD.lock().unwrap_or_else(|e| e.into_inner()).get(program).cloned()
}

/// Whether a message sent while this Codex works reaches it at once. Assumed until a reply shows otherwise.
pub fn codex_takes_messages_while_it_works(provider: &ProviderInstanceConfig) -> bool {
    program_of(provider).is_ok_and(|program| known_too_old(&program).is_none())
}

/// The first version number in a text such as `codex-cli 0.179.0`.
fn version_in(text: &str) -> Option<&str> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.').find(|part| part.trim_matches('.').contains('.'))
}

fn is_too_old(version: &str) -> bool {
    let mut numbers = version.split('.').map_while(|part| part.parse::<u32>().ok());
    let version = (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0));
    // Codex built from its source calls itself 0.0.0.
    version != (0, 0) && version < OLDEST
}

/// With a stranger's files, nothing starts because of what the user saved in Codex, where NB Code would not hear of it: rules, hooks,
/// plugins and MCP servers can all end up in a file of the stranger. And that they trust the project there doesn't count for the
/// settings that came with the files.
fn leave_out_settings(provider: &ProviderInstanceConfig, cmd: &mut Command, folder: &Path) -> Result<Option<HomeForStrangers>> {
    let whole = folder.ancestors().filter(|around| *around == folder || around.join(".git").exists());
    let folders: BTreeSet<_> = whole.flat_map(|folder| folder.canonicalize().into_iter().chain([folder.into()])).collect();
    let trust = folders.iter().map(|folder| format!("\"{}\"={{trust_level=\"untrusted\"}}", escape_toml_string(&folder.to_string_lossy())));
    cmd.args(["-c", &format!("projects={{{}}}", trust.collect::<Vec<_>>().join(","))]);
    let Some(home) = codex_home(provider).filter(|home| home.exists()) else { return Ok(None) };
    anyhow::ensure!(has_own_server(provider) || !nb_core::agent_settings::codex_signs_in_with_keyring(&home)?, IN_KEYRING);
    let without = HomeForStrangers::new(&home).context("could not start Codex without its own hooks and rules")?;
    cmd.env("CODEX_HOME", &without.folder);
    Ok(Some(without))
}

/// What a reply needs of Codex's own folder: the sign-in, the conversations, and what the user wrote for every project.
const KEPT: [&str; 13] = [
    "AGENTS.md",
    "AGENTS.override.md",
    "archived_sessions",
    "auth.json",
    "auth.json.lock",
    "auth.lock",
    "installation_id",
    "models_cache.json",
    "session_index.jsonl",
    "session_index.jsonl.lock",
    "sessions",
    "thread-writer-locks",
    "version.json",
];

const SIGN_IN: &str = "auth.json";

/// Codex keeps the sign-in of each folder apart in the keyring.
const IN_KEYRING: &str = "Codex keeps its sign-in in this computer's keyring, where it only finds it with all of its settings. For a copy \
with someone else's files NB Code leaves out those that start programs. To use Codex there, write cli_auth_credentials_store = \"file\" in \
its config.toml and sign in again";

/// How many servers use each folder now.
static IN_USE: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

/// A folder that leads to these in Codex's own one, with only those of its settings that start nothing. Those can hold keys, so they
/// go with the last server that uses them.
struct HomeForStrangers {
    home: PathBuf,
    folder: PathBuf,
}

impl HomeForStrangers {
    fn new(home: &Path) -> Result<Self> {
        let settings = nb_core::agent_settings::of_codex_that_start_nothing(home)?;
        let name = nb_core::compute_call_digest("codex", &home.to_string_lossy(), None);
        let folder = nb_core::outside::settings_for_codex().join(name);
        let mut in_use = IN_USE.lock().unwrap_or_else(|e| e.into_inner());
        nb_core::files::private_folder(&folder)?;
        link_kept(home, &folder)?;
        // Codex may be reading them for another chat.
        nb_core::files::write_private(&folder.join("config.toml"), settings.as_bytes())?;
        *in_use.entry(folder.clone()).or_default() += 1;
        Ok(Self { home: home.into(), folder })
    }

    fn keep_sign_in(&self) {
        let _one_at_a_time = IN_USE.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = bring_back_sign_in(&self.home, &self.folder) {
            tracing::warn!("the sign-in that Codex renewed could not be kept: {e}");
        }
    }
}

impl Drop for HomeForStrangers {
    fn drop(&mut self) {
        self.keep_sign_in();
        let mut in_use = IN_USE.lock().unwrap_or_else(|e| e.into_inner());
        let count = in_use.entry(self.folder.clone()).or_default();
        *count = count.saturating_sub(1);
        if *count == 0 {
            let _ = std::fs::remove_file(self.folder.join("config.toml"));
        }
    }
}

/// A sign-in that was saved here under a new file doesn't reach Codex's own folder, and the old one ends with its first use. It goes
/// there when it is a newer one of the same account. Whoever signed out or in as someone else since wants it that way.
fn bring_back_sign_in(home: &Path, folder: &Path) -> std::io::Result<()> {
    let (own, here) = (home.join(SIGN_IN), folder.join(SIGN_IN));
    let read = |file: &Path| std::fs::read(file).ok().and_then(|text| Some((serde_json::from_slice::<Value>(&text).ok()?, text)));
    if here.is_symlink() {
        return Ok(());
    }
    let (Some((old, _)), Some((new, text))) = (read(&own), read(&here)) else { return Ok(()) };
    // Several people can share an account, so who signed in counts as well.
    let account = |sign_in: &Value| {
        let tokens = &sign_in["tokens"];
        let claims = URL_SAFE_NO_PAD.decode(tokens["id_token"].as_str()?.split('.').nth(1)?).ok()?;
        let person = serde_json::from_slice::<Value>(&claims).ok()?["sub"].as_str()?.to_string();
        Some((tokens["account_id"].as_str()?.to_string(), person))
    };
    let renewed = |sign_in: &Value| sign_in["last_refresh"].as_str().and_then(|at| at.parse::<chrono::DateTime<chrono::Utc>>().ok());
    if account(&new).is_some() && account(&new) == account(&old) && renewed(&new) > renewed(&old) {
        // Where a link leads, if it is one.
        nb_core::files::write_private(&own.canonicalize()?, &text)?;
    }
    Ok(())
}

fn link_kept(home: &Path, folder: &Path) -> Result<()> {
    bring_back_sign_in(home, folder)?;
    let sign_in = folder.join(SIGN_IN);
    if sign_in.exists() && !sign_in.is_symlink() {
        std::fs::remove_file(&sign_in)?;
    }
    let there = std::fs::read_dir(home)?.map(|entry| Ok(entry?.file_name())).collect::<std::io::Result<Vec<_>>>()?;
    let is_kept = |name: &std::ffi::OsString| {
        let name = name.to_string_lossy();
        // Its list of conversations. Two names for one database are safe only where SQLite follows links.
        KEPT.contains(&&*name) || cfg!(unix) && name.ends_with(".sqlite")
    };
    // A sign-in from here has to count everywhere, also the first one.
    for name in there.into_iter().filter(is_kept).chain([SIGN_IN.into(), "auth.lock".into()]) {
        match nb_core::files::link(&home.join(&name), &folder.join(&name)) {
            Err(e) if !matches!(e.kind(), std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::NotFound) => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

// Beyond 20 simultaneous turns the CPU cost per turn rose, and 200 starts
// at once overflowed Codex's request queue. Idle sessions count too.
pub const CODEX_CHATS_PER_SERVER: usize = 20;
static NEXT_REQUEST: AtomicI64 = AtomicI64::new(2);

fn request_id() -> i64 {
    NEXT_REQUEST.fetch_add(1, Ordering::Relaxed)
}

/// Only local, trusted work without a process sandbox reaches the pool.
/// Codex runs Git itself on thread/start, outside shell_environment_policy.
/// A guarded process therefore stays in the one folder its Git rules cover.
pub(crate) fn process_key(provider: &ProviderInstanceConfig, folder: &Path, guarded: bool, setup: &Value) -> Result<Value> {
    use sha2::{Digest, Sha256};
    check_codex_settings(provider)?;
    let home = codex_home(provider);
    let stamp = |name: &str| std::fs::metadata(home.as_ref()?.join(name)).ok()?.modified().ok();
    let (program, revision) = program_of(provider)?;
    let real = folder.canonicalize()?;
    anyhow::ensure!(folder.is_absolute() && real.is_dir() && !nb_core::outside::is_strangers(&real), "Invalid Codex working folder");
    let account = if has_own_server(provider) {
        let env = crate::cli_bridges::own_server_env(provider)?;
        Some(hex::encode(Sha256::digest(serde_json::to_vec(&env)?)))
    } else {
        None
    };
    Ok(json!({
        "provider":provider, "home":home, "account":account, "login":stamp("auth.json"), "settings":stamp("config.toml"),
        "program":program, "revision":revision, "cwd":guarded.then_some(folder), "real":guarded.then_some(real),
        "guarded":guarded, "kept_off":setup["kept_off"], "project":setup["project"],
    }))
}

pub(crate) fn group_key(process: &Value, limits: &Value) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(serde_json::to_vec(&(process, limits)).expect("JSON values")))
}

#[derive(Default)]
struct Retirement {
    flag: AtomicBool,
    changed: tokio::sync::Notify,
}

impl Retirement {
    async fn wait(&self) {
        let notified = self.changed.notified();
        if !self.flag.load(Ordering::Acquire) {
            notified.await;
        }
    }
}

struct Group {
    key: String,
    retired: Arc<Retirement>,
    path: PathBuf,
    runtime: tokio::runtime::Id,
    program: OnceCell<Running>,
}

struct Running {
    version: String,
    send: mpsc::UnboundedSender<CommandToServer>,
    reader: JoinHandle<()>,
}

// Only chat handles own a group. The reader owns neither a handle nor a
// sender, so dropping the last chat closes its pipe even on cancellation.
static GROUPS: Mutex<Vec<Weak<Group>>> = Mutex::new(Vec::new());

impl Group {
    // A launcher can stay the same file across an update. Retire older
    // versions the moment a handshake reports a new one.
    fn remember_version(&self, version: &str) {
        let mut groups = GROUPS.lock().unwrap_or_else(|e| e.into_inner());
        groups.retain(|weak| {
            weak.upgrade().is_some_and(|other| other.path != self.path || other.program.get().is_none_or(|p| p.version == version))
        });
    }

    fn for_chat(key: String, path: PathBuf) -> Arc<Self> {
        let runtime = tokio::runtime::Handle::current().id();
        let mut groups = GROUPS.lock().unwrap_or_else(|e| e.into_inner());
        groups.retain(|weak| weak.strong_count() != 0);
        for weak in groups.iter() {
            if weak.strong_count() < CODEX_CHATS_PER_SERVER
                && let Some(group) = weak.upgrade()
                && !group.retired.flag.load(Ordering::Acquire)
                && group.runtime == runtime
                && group.key == key
                && group.program.get().is_none_or(|p| !p.send.is_closed())
            {
                return group;
            }
        }
        let group = Arc::new(Self { key, path, runtime, retired: Arc::default(), program: OnceCell::new() });
        groups.push(Arc::downgrade(&group));
        group
    }
}

enum Connection {
    Private(CliProcess),
    Shared(Chat),
}

struct Chat {
    id: u64,
    group: Arc<Group>,
    messages: mpsc::UnboundedReceiver<Queued>,
    room: Arc<Semaphore>,
}

impl Chat {
    fn send(&self, command: CommandToServer) {
        let _ = self.group.program.get().expect("initialized before joining").send.send(command);
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.send(CommandToServer::Leave(self.id));
    }
}

// A lagging chat cannot hold up the pipe for all the others. Charge the
// decoded message, including storage for short deltas and nested objects.
const BACKLOG: usize = 16 * 1024 * 1024;

fn message_bytes(message: &Value) -> usize {
    let extra = match message {
        Value::String(text) => text.capacity(),
        Value::Array(values) => values.iter().map(message_bytes).sum(),
        Value::Object(fields) => fields.iter().map(|(key, value)| key.capacity() + 64 + message_bytes(value)).sum(),
        _ => 0,
    };
    size_of::<Value>() + extra
}

struct Queued {
    message: Value,
    // Keep the charge even if call() parks a notification while awaiting a response.
    _charge: Option<OwnedSemaphorePermit>,
}

struct Mailbox {
    folder: String,
    messages: mpsc::UnboundedSender<Queued>,
    room: Arc<Semaphore>,
}

enum CommandToServer {
    Join(u64, Mailbox, Option<String>),
    Write(u64, Value),
    Leave(u64),
}

const STOP_TIMEOUT: Duration = Duration::from_secs(3);

struct Closing {
    deadline: Instant,
    retried: bool,
}

// Only the reader mutates these maps. A client request id and a server
// request id may have the same value and still belong to different chats.
#[derive(Default)]
struct Routes {
    retired: Arc<Retirement>,
    closing: HashMap<String, Closing>,
    checks: HashMap<i64, String>,
    chats: HashMap<u64, Mailbox>,
    sessions: HashMap<String, u64>,
    turns: HashMap<String, String>,
    pending: HashMap<i64, (u64, String, String)>,
    goals: HashSet<String>,
    questions: HashMap<Value, (u64, String)>,
}

fn send(cli: &CliProcess, message: &Value) {
    cli.send(format!("{message}\n"));
}

fn refuse(cli: &CliProcess, id: &Value) {
    send(cli, &json!({"id":id,"error":{"code":-32602,"message":"Unknown Codex chat"}}));
}

impl Routes {
    async fn run(mut self, mut cli: CliProcess, mut commands: mpsc::UnboundedReceiver<CommandToServer>) {
        loop {
            let deadline = self.closing.values().map(|state| state.deadline).min();
            tokio::select! {
                () = tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => self.expired(&cli),
                command = commands.recv() => match command {
                    Some(CommandToServer::Join(chat, tx, resume)) => {
                        self.chats.insert(chat, tx);
                        // Only NB Code can name a session to resume. Reserve it before
                        // clearing a paused goal, and never replace a live owner.
                        if let Some(session) = resume {
                            self.sessions.entry(session).or_insert(chat);
                        }
                    }
                    Some(CommandToServer::Write(chat, message)) => self.write(&cli, chat, message),
                    Some(CommandToServer::Leave(chat)) => self.leave(&cli, chat),
                    None => break,
                },
                message = cli.next() => match message {
                    Ok(Some(message)) => self.route(&cli, message),
                    _ => {
                        // Mark the group dead before waking any chat for recovery.
                        commands.close();
                        return;
                    },
                }
            }
        }
    }

    fn deliver(&mut self, cli: &CliProcess, chat: u64, message: Value) {
        let Some(mailbox) = self.chats.get(&chat) else { return };
        let bytes = size_of::<Queued>() + message_bytes(&message);
        let Ok(charge) = mailbox.room.clone().try_acquire_many_owned(bytes.try_into().unwrap_or(u32::MAX)) else {
            mailbox.room.close();
            self.leave(cli, chat);
            return;
        };
        if mailbox.messages.send(Queued { message, _charge: Some(charge) }).is_err() {
            self.leave(cli, chat);
        }
    }

    fn write(&mut self, cli: &CliProcess, chat: u64, message: Value) {
        let Some(mailbox) = self.chats.get(&chat) else { return };
        let id = &message["id"];
        let Some(method) = message["method"].as_str() else {
            if self.questions.get(id).is_some_and(|(owner, _)| *owner == chat) {
                self.questions.remove(id);
                send(cli, &message);
            }
            return;
        };
        let session = text_of(&message["params"], "threadId");
        if self.closing.contains_key(session) {
            self.deliver(cli, chat, json!({"id":id,"error":{"message":"active writer closing"}}));
            return;
        }
        let allowed = match method {
            "account/read" | "config/read" | "thread/start" => true,
            _ => self.sessions.get(session) == Some(&chat),
        };
        let folder_ok = match message["params"].get("cwd") {
            Some(cwd) => cwd.as_str() == Some(&mailbox.folder),
            None => !matches!(method, "thread/start" | "thread/resume" | "turn/start"),
        };
        if !allowed || !folder_ok {
            self.deliver(cli, chat, json!({"id":id,"error":{"code":-32602,"message":"Unknown Codex chat"}}));
            return;
        }
        if let Some(id) = id.as_i64() {
            self.pending.insert(id, (chat, method.into(), session.into()));
            send(cli, &message);
        }
    }

    fn route(&mut self, cli: &CliProcess, message: Value) {
        let id = &message["id"];
        let Some(method) = message["method"].as_str() else {
            if let Some(session) = id.as_i64().and_then(|i| self.checks.remove(&i)) {
                self.checked(cli, &session, &message["result"]);
                return;
            }
            let Some((chat, method, requested)) = id.as_i64().and_then(|i| self.pending.remove(&i)) else { return };
            if method == "turn/start"
                && let Some(turn) = message["result"]["turn"]["id"].as_str()
            {
                if self.sessions.get(&requested) == Some(&chat) {
                    self.turns.insert(requested.clone(), turn.into());
                } else if self.closing.contains_key(&requested) {
                    self.turns.insert(requested.clone(), turn.into());
                    // Cancelled between writing turn/start and hearing its id.
                    send(cli, &json!({"id":request_id(),"method":"turn/interrupt","params":{"threadId":requested,"turnId":turn}}));
                    return;
                }
            }
            if matches!(method.as_str(), "thread/start" | "thread/resume")
                && let Some(session) = message["result"]["thread"]["id"].as_str()
            {
                if session.is_empty()
                    || (method == "thread/resume" && session != requested)
                    || *self.sessions.entry(session.into()).or_insert(chat) != chat
                {
                    self.deliver(cli, chat, json!({"id":id,"error":{"message":"Duplicate Codex session"}}));
                    return;
                }
                if !self.chats.contains_key(&chat) {
                    self.leave(cli, chat);
                    return;
                }
            }
            self.deliver(cli, chat, message);
            return;
        };
        let params = &message["params"];
        if method == "thread/started" && id.is_null() {
            let thread = &params["thread"];
            let parent = &thread["source"]["subAgent"]["thread_spawn"]["parent_thread_id"];
            if let Some(owner) = parent.as_str().and_then(|s| self.sessions.get(s)).copied()
                && let Some(child) = thread["id"].as_str()
            {
                self.sessions.entry(child.into()).or_insert(owner);
            }
            return;
        }
        let session = text_of(params, "threadId");
        if self.closing.contains_key(session) && id.is_null() {
            if method == "turn/completed" {
                self.turns.remove(session);
                self.check_commands(cli, session);
            } else if method == "turn/started" {
                let turn = text_of(&params["turn"], "id");
                self.turns.insert(session.into(), turn.into());
                send(cli, &json!({"id":request_id(),"method":"turn/interrupt","params":{"threadId":session,"turnId":turn}}));
            }
            return;
        }
        let Some(&chat) = self.sessions.get(session) else {
            if !id.is_null() {
                refuse(cli, id);
            }
            return;
        };
        if !id.is_null() {
            if self.questions.contains_key(id) {
                refuse(cli, id);
                self.questions.remove(id);
                return;
            }
            self.questions.insert(id.clone(), (chat, session.into()));
        } else {
            match method {
                "serverRequest/resolved" => {
                    let request = &params["requestId"];
                    if !self.questions.get(request).is_some_and(|(owner, s)| *owner == chat && s == session) {
                        return;
                    }
                    self.questions.remove(request);
                }
                "thread/goal/updated" if params["goal"]["status"] == "active" => {
                    self.goals.insert(session.into());
                }
                "thread/goal/updated" | "thread/goal/cleared" => {
                    self.goals.remove(session);
                }
                "turn/started" => {
                    self.turns.insert(session.into(), text_of(&params["turn"], "id").into());
                }
                "turn/completed" => {
                    self.turns.remove(session);
                }
                "item/started" | "item/completed" if params["item"]["type"] == "subAgentActivity" => {
                    let item = &params["item"];
                    if item["kind"] == "started"
                        && let Some(child) = item["agentThreadId"].as_str()
                    {
                        self.sessions.entry(child.into()).or_insert(chat);
                    }
                }
                _ => {}
            }
        }
        self.deliver(cli, chat, message);
    }

    fn check_commands(&mut self, cli: &CliProcess, session: &str) {
        let id = request_id();
        self.checks.insert(id, session.to_string());
        send(cli, &json!({"id":id,"method":"thread/backgroundTerminals/list","params":{"threadId":session}}));
    }

    fn finish(&mut self, cli: &CliProcess, session: &str) {
        self.closing.remove(session);
        self.checks.retain(|_, name| name != session);
        self.turns.remove(session);
        send(cli, &json!({"id":request_id(),"method":"thread/unsubscribe","params":{"threadId":session}}));
    }

    fn checked(&mut self, cli: &CliProcess, session: &str, result: &Value) {
        let Some(commands) = result["data"].as_array() else { return };
        if commands.is_empty() && result["nextCursor"].is_null() {
            if !self.turns.contains_key(session) && !self.starting(session) {
                self.finish(cli, session);
            }
        } else if self.closing.get_mut(session).is_some_and(|state| !std::mem::replace(&mut state.retried, true)) {
            // Only terminate Codex's scoped handles. A raw PID could already
            // have been reused by another chat by the time we see it.
            for process in commands.iter().filter_map(|command| command["processId"].as_str()) {
                send(
                    cli,
                    &json!({"id":request_id(),"method":"thread/backgroundTerminals/terminate",
                    "params":{"threadId":session,"processId":process}}),
                );
            }
            self.check_commands(cli, session);
        }
    }

    fn starting(&self, session: &str) -> bool {
        self.pending.values().any(|(_, method, target)| method == "turn/start" && target == session)
    }

    fn expired(&mut self, cli: &CliProcess) {
        let now = Instant::now();
        let overdue: Vec<_> = self.closing.iter().filter(|(_, state)| state.deadline <= now).map(|(s, _)| s.clone()).collect();
        for session in overdue {
            self.retired.flag.store(true, Ordering::Release);
            self.retired.changed.notify_waiters();
            if let Some(turn) = self.turns.get(&session) {
                send(cli, &json!({"id":request_id(),"method":"turn/interrupt","params":{"threadId":session,"turnId":turn}}));
            }
            send(cli, &json!({"id":request_id(),"method":"thread/backgroundTerminals/clean","params":{"threadId":session}}));
            self.finish(cli, &session);
        }
    }

    fn leave(&mut self, cli: &CliProcess, chat: u64) {
        self.chats.remove(&chat);
        self.questions.retain(|id, (owner, _)| {
            if *owner == chat {
                refuse(cli, id);
            }
            *owner != chat
        });
        let owned: Vec<_> = self.sessions.iter().filter(|(_, owner)| **owner == chat).map(|(s, _)| s.clone()).collect();
        for session in owned {
            self.sessions.remove(&session);
            if self.goals.remove(&session) {
                send(cli, &json!({"id":request_id(),"method":"thread/goal/set","params":{"threadId":session,"status":"paused"}}));
            }
            if let Some(turn) = self.turns.get(&session) {
                send(cli, &json!({"id":request_id(),"method":"turn/interrupt","params":{"threadId":session,"turnId":turn}}));
            }
            self.closing.insert(session.clone(), Closing { deadline: Instant::now() + STOP_TIMEOUT, retried: false });
            send(cli, &json!({"id":request_id(),"method":"thread/backgroundTerminals/clean","params":{"threadId":session}}));
            self.check_commands(cli, &session);
        }
    }
}

/// A private server or a single chat on a shared server.
pub(crate) struct CodexServer {
    connection: Connection,
    version: String,
    /// What arrived while an answer was awaited.
    held: VecDeque<Queued>,
    /// Its commands that are at work now.
    pub(crate) coming: StepsAtWork,
    /// Its folder where it has another one than the user's Codex. After `cli`, so that Codex has ended when this goes.
    home: Option<HomeForStrangers>,
}

impl CodexServer {
    pub(crate) async fn shared(provider: &ProviderInstanceConfig, folder: &Path, setup: &Value) -> Result<Self> {
        let guarded = setup["process"]["guarded"] == true;
        let key = group_key(&setup["process"], &setup["limits"]);
        let group = Group::for_chat(key, PathBuf::from(text_of(&setup["process"], "program")));
        let running = group
            .program
            .get_or_try_init(|| async {
                // Startup settings, hooks and trust must never come from the
                // first chat. The reader owns this directory until Codex exits.
                let neutral = if guarded {
                    None
                } else {
                    let path = std::env::temp_dir().join(nb_core::new_id("nb-codex"));
                    #[cfg_attr(windows, expect(unused_mut))]
                    let mut builder = std::fs::DirBuilder::new();
                    #[cfg(unix)]
                    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
                    builder.create(&path)?;
                    Some(nb_core::files::Temporary::made(path))
                };
                let cwd = neutral.as_deref().unwrap_or(folder);
                let server = Self::start(provider, cwd, guarded, &[], None, None).await?;
                let Connection::Private(cli) = server.connection else { unreachable!() };
                group.remember_version(&server.version);
                let (send, commands) = mpsc::unbounded_channel();
                let routes = Routes { retired: group.retired.clone(), ..Default::default() };
                let reader = tokio::spawn(async move {
                    routes.run(cli, commands).await;
                    drop(neutral);
                });
                Ok::<_, anyhow::Error>(Running { version: server.version, send, reader })
            })
            .await?;
        let id = NEXT_GEN.fetch_add(1, Ordering::Relaxed);
        let (tx, messages) = mpsc::unbounded_channel();
        let room = Arc::new(Semaphore::new(BACKLOG));
        let mailbox = Mailbox { folder: folder.to_string_lossy().into_owned(), messages: tx, room: room.clone() };
        running
            .send
            .send(CommandToServer::Join(id, mailbox, setup["session"].as_str().map(String::from)))
            .map_err(|_| Ended("Codex stopped".into()))?;
        Ok(Self {
            version: running.version.clone(),
            connection: Connection::Shared(Chat { id, group, messages, room }),
            coming: StepsAtWork::new(),
            held: VecDeque::new(),
            home: None,
        })
    }

    fn retired(&self) -> bool {
        matches!(&self.connection, Connection::Shared(chat) if chat.group.retired.flag.load(Ordering::Acquire))
    }

    pub(crate) fn overflowed(&self) -> bool {
        matches!(&self.connection, Connection::Shared(chat) if chat.room.is_closed())
    }

    pub(crate) fn needs_recovery(&self) -> bool {
        self.overflowed()
            || matches!(&self.connection, Connection::Shared(chat) if chat.group.program.get().is_some_and(|p| p.send.is_closed()))
    }

    async fn receive(&mut self) -> Result<Option<Queued>> {
        match &mut self.connection {
            Connection::Private(cli) => Ok(cli.next().await?.map(|message| Queued { message, _charge: None })),
            Connection::Shared(chat) => Ok(chat.messages.recv().await),
        }
    }

    fn notes(&self) -> String {
        match &self.connection {
            Connection::Private(cli) => cli.notes(),
            Connection::Shared(_) => String::new(),
        }
    }

    /// `guarded` keeps off the programs that the Git settings of the project in `folder` name, and `held` is there when it
    /// runs in a sandbox.
    pub(crate) async fn start(
        provider: &ProviderInstanceConfig,
        folder: &Path,
        guarded: bool,
        caller: &[(&str, String)],
        held: Option<SandboxPolicy>,
        away: Option<&Away>,
    ) -> Result<Self> {
        if let Some(away) = away {
            // With the account and settings it has there.
            let mut cmd = command_for(&Away::program_of(Some(away), provider)?);
            cmd.arg("app-server").current_dir(folder);
            let mut server = Self::of(CliProcess::start_at(Some(away), &mut cmd)?, None);
            let version = match timeout(PATIENCE, server.hello()).await {
                Ok(version) => version?,
                Err(_) => return Err(Ended(format!("it did not answer on {}. {}", away.label, server.notes())).into()),
            };
            if is_too_old(&version) {
                return Err(Ended(format!("version {version} on {} is too old. Update it there", away.label)).into());
            }
            return Ok(server);
        }
        let program = program_of(provider)?;
        if let Some(version) = known_too_old(&program) {
            return Err(TooOld(version).into());
        }
        let mut cmd = command_for(&program.0);
        cmd.arg("app-server").args(codex_server_args(provider)).current_dir(folder);
        // Do not inherit the caller of the daemon or its parent agent.
        for (name, _) in std::env::vars_os() {
            let upper = name.to_string_lossy().to_ascii_uppercase();
            if upper.starts_with("NB_CODE_") && upper != nb_core::started::AGENT {
                cmd.env_remove(name);
            }
        }
        set_account(provider, &mut cmd)?;
        cmd.envs(caller.iter().map(|(name, value)| (name, value)));
        let home = match nb_core::outside::is_strangers(folder) {
            true => leave_out_settings(provider, &mut cmd, folder)?,
            false => None,
        };
        // The sandbox has to know which folder Codex has.
        if let Some(policy) = held {
            hold(policy, &mut cmd, provider)?;
        }
        if guarded {
            nb_core::git::for_an_agent(nb_core::git::guard(&mut cmd, folder)).await?;
        }
        let mut server = Self::of(CliProcess::start(&mut cmd)?, home);
        let version = match timeout(PATIENCE, server.hello()).await {
            Ok(Ok(version)) => version,
            // Versions without an app server end at once, with an answer about something else.
            failed => {
                let printed = cli_status::ask(provider, &["--version"]).await.map(|answer| answer.printed);
                let printed = printed.unwrap_or_default();
                let Some(version) = version_in(&printed).filter(|version| is_too_old(version)) else {
                    return Err(match failed {
                        Ok(Err(error)) => error,
                        _ => Ended(format!("its server did not answer within {} seconds. {}", PATIENCE.as_secs(), server.notes())).into(),
                    });
                };
                version.to_string()
            }
        };
        if is_too_old(&version) {
            TOO_OLD.lock().unwrap_or_else(|e| e.into_inner()).insert(program, version.clone());
            return Err(TooOld(version).into());
        }
        server.version = version;
        Ok(server)
    }

    fn of(cli: CliProcess, home: Option<HomeForStrangers>) -> Self {
        Self { connection: Connection::Private(cli), version: String::new(), held: VecDeque::new(), coming: StepsAtWork::new(), home }
    }

    /// Introduces NB Code and returns the server's version.
    async fn hello(&mut self) -> Result<String> {
        let client = json!({ "name": "nb_code", "title": "NB Code", "version": env!("CARGO_PKG_VERSION") });
        // Questions, goals and background commands are still marked experimental.
        let hello = self.call("initialize", json!({ "clientInfo": client, "capabilities": { "experimentalApi": true } })).await?;
        self.write(&json!({ "method": "initialized" }));
        // Reads like `nb_code/0.179.0 (Ubuntu 24.4.0; x86_64) …`.
        let agent = hello["userAgent"].as_str().unwrap_or_default();
        Ok(version_in(agent).context("Codex did not say which version it is")?.to_string())
    }

    fn write(&self, message: &Value) {
        match &self.connection {
            Connection::Private(cli) => send(cli, message),
            Connection::Shared(chat) => chat.send(CommandToServer::Write(chat.id, message.clone())),
        }
    }

    /// Sends a request without waiting. Its answer comes with the other messages, under the returned id.
    pub(crate) fn request(&mut self, method: &str, params: Value) -> i64 {
        let id = if method == "initialize" { 1 } else { request_id() };
        self.write(&json!({ "id": id, "method": method, "params": params }));
        id
    }

    /// Sends a request and waits for its answer. Everything else that arrives is kept for `next`.
    pub(crate) async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.request(method, params);
        let deadline = Instant::now() + ANSWER;
        loop {
            let Ok(message) = timeout_at(deadline, self.receive()).await else {
                return Err(Ended(format!("it did not answer `{method}` within {} seconds. {}", ANSWER.as_secs(), self.notes())).into());
            };
            let Some(message) = message? else {
                return Err(Ended(self.last_words().await).into());
            };
            match answer_to(id, &message.message) {
                Some(answer) => return answer,
                None => self.held.push_back(message),
            }
        }
    }

    /// The next message, or `None` once the server is gone. Giving up on it early loses nothing.
    pub(crate) async fn next(&mut self) -> Result<Option<Value>> {
        let message = match self.held.pop_front() {
            Some(message) => Some(message),
            None => self.receive().await?,
        }
        .map(|queued| queued.message);
        if let Some(message) = message.as_ref().filter(|message| message["method"] == "item/completed") {
            self.coming.remove(text_of(&message["params"]["item"], "id"));
        }
        Ok(message)
    }

    /// Answers something the server asked.
    pub(crate) fn answer(&self, id: &Value, answer: Value) {
        self.write(&json!({ "id": id, "result": answer }));
    }

    /// Turns down a request NB Code has no use for, so that Codex doesn't wait for it.
    pub(crate) fn turn_down(&self, id: &Value, method: &str) {
        self.write(&json!({ "id": id, "error": { "code": -32601, "message": format!("NB Code does not support {method}") } }));
    }

    /// Why the server is gone, as far as it said so.
    pub(crate) async fn last_words(&mut self) -> String {
        match &mut self.connection {
            Connection::Private(cli) => cli.last_notes().await,
            Connection::Shared(chat) if chat.room.is_closed() => "This chat fell too far behind the Codex output.".into(),
            Connection::Shared(_) => "The shared Codex server stopped.".into(),
        }
    }

    /// Codex ends its commands itself, but not the `git` with which it looks for new plugins when it starts.
    pub(crate) async fn stop(self) {
        match self.connection {
            Connection::Private(cli) => cli.stop_with_helpers().await,
            Connection::Shared(chat) => {
                let group = chat.group.clone();
                drop(chat);
                // Explicit shutdown must reach the reader before the runtime
                // and its process reaper go away. Other chats never wait.
                if let Some(group) = Arc::into_inner(group)
                    && let Some(running) = group.program.into_inner()
                {
                    drop(running.send);
                    let _ = running.reader.await;
                }
            }
        }
    }
}

/// How long a server waits for the next message. A new one takes a second to start, and longer while the old
/// one still closes the session.
const LINGER: Duration = Duration::from_secs(20);

/// How often a waiting server is asked whether its commands still run.
const LOOK: Duration = Duration::from_secs(5);

/// Maximum idle kept Codex app-servers held simultaneously.
const MAX_KEPT: usize = 8;

static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

/// A server between two replies.
struct Waiting {
    generation: u64,
    kept_at: Instant,
    /// One of its helpers or commands goes on, or nobody has looked yet.
    works: bool,
    /// What it was started with. A reply that needs something else gets a new server.
    setup: Value,
    wanted: oneshot::Sender<()>,
    server: JoinHandle<Option<CodexServer>>,
}

/// The waiting servers by the thread they serve in NB Code.
static WAITING: LazyLock<Mutex<HashMap<String, Waiting>>> = LazyLock::new(Mutex::default);

fn waiting() -> MutexGuard<'static, HashMap<String, Waiting>> {
    WAITING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Keeps a server for the next message, and for as long as something it started still works. `helpers` are the
/// sessions of the helpers that do.
pub(crate) fn keep(server: CodexServer, chat: String, session: String, setup: Value, helpers: HashSet<String>) {
    // It can wait here for long, and meanwhile Codex elsewhere would use the old one, which ends with that.
    if server.retired() {
        return;
    }
    server.home.iter().for_each(HomeForStrangers::keep_sign_in);
    let mut waiting = waiting();
    let generation = NEXT_GEN.fetch_add(1, Ordering::Relaxed);
    let (wanted, wait) = oneshot::channel();
    let server = tokio::spawn(idle(server, chat.clone(), generation, session, helpers, wait));
    // Dropping `wanted` of an earlier one ends it.
    waiting.insert(chat, Waiting { generation, kept_at: Instant::now(), works: true, setup, wanted, server });
    make_room(&mut waiting);
}

/// Lets go of those that have waited longest for nothing.
fn make_room(waiting: &mut HashMap<String, Waiting>) {
    while waiting.len() > MAX_KEPT {
        let oldest = waiting.iter().filter(|(_, w)| !w.works).min_by_key(|(_, w)| w.kept_at).map(|(chat, _)| chat.clone());
        let Some(chat) = oldest else { return };
        waiting.remove(&chat);
    }
}

pub(crate) fn works(chat: &str) -> Option<bool> {
    waiting().get(chat).map(|waiting| waiting.works)
}

/// Notes whether a waiting server still works on something.
fn note_work(chat: &str, generation: u64, works: bool) {
    let mut waiting = waiting();
    if let Some(waiting) = waiting.get_mut(chat).filter(|w| w.generation == generation) {
        waiting.works = works;
    }
    make_room(&mut waiting);
}

/// Release only this chat's idle server. Dropping its request channel ends the idle task.
/// The generation check in idle keeps a later session independent.
pub(crate) fn release_idle_chat(chat: &str) {
    let mut kept = waiting();
    if kept.get(chat).is_some_and(|entry| !entry.works) {
        kept.remove(chat);
    }
}

/// Evicts idle kept Codex app-servers under host memory pressure.
pub(crate) async fn evict_idle(aggressive: bool) -> usize {
    let min_age = if aggressive { Duration::from_secs(3) } else { Duration::from_secs(15) };
    let now = Instant::now();
    let victims: Vec<Waiting> = {
        let mut waiting = waiting();
        let keys: Vec<String> = waiting
            .iter()
            .filter(|(_, w)| !w.works && now.saturating_duration_since(w.kept_at) >= min_age)
            .map(|(k, _)| k.clone())
            .collect();
        keys.into_iter().filter_map(|k| waiting.remove(&k)).collect()
    };
    let count = victims.len();
    for Waiting { wanted, server, .. } in victims {
        drop(wanted);
        let _ = server.await;
    }
    count
}

/// Returns the server once a reply wants it.
async fn idle(
    mut server: CodexServer,
    chat: String,
    generation: u64,
    session: String,
    mut helpers: HashSet<String>,
    mut wanted: oneshot::Receiver<()>,
) -> Option<CodexServer> {
    let since = Instant::now();
    // Once at the start, so that a server without work can make room for others.
    let mut look = since;
    let mut asked = None;
    let mut lost = false;
    let retired = match &server.connection {
        Connection::Shared(chat) => Some(chat.group.retired.clone()),
        Connection::Private(_) => None,
    };
    let wait = async {
        if let Some(retired) = retired {
            retired.wait().await;
        } else {
            std::future::pending().await
        }
    };
    tokio::pin!(wait);
    loop {
        let works = tokio::select! {
            () = &mut wait => break,
            wanted = &mut wanted => {
                if wanted.is_ok() { return Some(server); }
                if matches!(server.connection, Connection::Shared(_)) { server.stop().await; }
                return None;
            }
            message = server.next(), if !lost => {
                let Ok(Some(message)) = message else {
                    if !server.needs_recovery() { break }
                    // A waiting chat will resume on demand. Do not revive idle helpers.
                    lost = true;
                    helpers.clear();
                    continue;
                };
                let item = &message["params"]["item"];
                if let Some(answer) = asked.and_then(|id| answer_to(id, &message)) {
                    asked = None;
                    answer.is_ok_and(|list| list["data"].as_array().is_some_and(|commands| !commands.is_empty()))
                } else if let (Some(id), Some(method)) = (message.get("id"), message["method"].as_str()) {
                    // A helper asks for something, and there is no reply in which the user could answer.
                    server.turn_down(id, method);
                    continue;
                } else {
                    if item["type"] == "subAgentActivity" && item["kind"] != "started" {
                        helpers.remove(item["agentThreadId"].as_str().unwrap_or_default());
                        if helpers.is_empty() {
                            look = Instant::now();
                        }
                    }
                    continue;
                }
            }
            () = sleep_until(look) => {
                if !lost && helpers.is_empty() && asked.is_none() {
                    asked = Some(server.request("thread/backgroundTerminals/list", json!({ "threadId": session })));
                    look = Instant::now() + ANSWER;
                    continue;
                }
                asked = None;
                !helpers.is_empty()
            }
        };
        look = (Instant::now() + LOOK).max(since + LINGER);
        note_work(&chat, generation, works);
        if works || since.elapsed() < LINGER {
            continue;
        }
        // Otherwise a reply wants it, or it had to make room. `wanted` says which.
        if waits_no_longer(&chat, generation) {
            server.stop().await;
            return None;
        }
    }
    waits_no_longer(&chat, generation);
    None
}

/// Takes a server off the list, unless it is no longer the one there.
fn waits_no_longer(chat: &str, generation: u64) -> bool {
    let mut waiting = waiting();
    let is_there = waiting.get(chat).is_some_and(|w| w.generation == generation);
    if is_there {
        waiting.remove(chat);
    }
    is_there
}

/// The server that waits for this thread's next message, if it fits.
pub(crate) async fn take(chat: &str, setup: &Value) -> Option<CodexServer> {
    let found = waiting().remove(chat)?;
    // Otherwise dropping `wanted` ends it.
    let mut previous = found.setup;
    // A single chat can change modes without losing its terminals. Before
    // changing policy it must leave the list of programs others may join.
    let changed = previous["limits"] != setup["limits"];
    if changed {
        previous["limits"] = setup["limits"].clone();
    }
    if previous != *setup {
        return None;
    }
    found.wanted.send(()).ok()?;
    let mut server = found.server.await.ok()??;
    if server.retired() {
        return None;
    }
    if changed && let Connection::Shared(chat) = &server.connection {
        let mut groups = GROUPS.lock().unwrap_or_else(|e| e.into_inner());
        if Arc::strong_count(&chat.group) != 1 {
            return None;
        }
        groups.retain(|g| !g.ptr_eq(&Arc::downgrade(&chat.group)));
    }
    // What happened between the replies belongs to neither.
    server.held.clear();
    Some(server)
}

/// Whether something Codex started for this thread may still run.
pub fn has_codex_server(chat: &str) -> bool {
    waiting().contains_key(chat)
}

/// Ends the server that waits for this thread's next message, with everything it started.
pub async fn end_codex_server(chat: &str) {
    let found = waiting().remove(chat);
    if let Some(Waiting { wanted, server, .. }) = found {
        drop(wanted);
        let _ = server.await;
    }
}

/// Ends every server that waits for a message, before the app goes away.
pub async fn end_codex_servers() {
    let chats: Vec<String> = waiting().keys().cloned().collect();
    for chat in chats {
        end_codex_server(&chat).await;
    }
}

/// The answer in `message`, if it answers request `id`.
pub(crate) fn answer_to(id: i64, message: &Value) -> Option<Result<Value>> {
    if message["id"] != id || message.get("method").is_some() {
        return None;
    }
    Some(match message.get("error") {
        Some(error) => Err(Refused(error["message"].as_str().unwrap_or("Codex refused without a reason").to_string()).into()),
        None => Ok(message["result"].clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_newer_sign_in_of_the_same_account_comes_back() {
        let root = std::env::temp_dir().join(nb_core::new_id("nb-codex-sign-in"));
        let (home, folder) = (root.join("home"), root.join("without"));
        for folder in [&home, &folder] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let sign_in = |who: &str, day: u32| {
            let id = format!("x.{}.x", URL_SAFE_NO_PAD.encode(json!({ "sub": who }).to_string()));
            let account = if who.is_empty() { Value::Null } else { json!("shared") };
            let tokens = json!({ "account_id": account, "id_token": id });
            json!({ "last_refresh": format!("2026-12-{day:02}T00:00:00.5Z"), "tokens": tokens }).to_string()
        };
        let key = r#"{"OPENAI_API_KEY":"made-up"}"#.to_string();
        for (own, here, comes_back) in [
            (Some(sign_in("a", 1)), sign_in("a", 2), true),
            (Some(sign_in("a", 2)), sign_in("a", 1), false),
            (Some(sign_in("b", 1)), sign_in("a", 2), false),
            (Some(sign_in("", 1)), sign_in("", 2), false),
            (Some(key.clone()), sign_in("a", 2), false),
            (Some(sign_in("a", 1)), key, false),
            (Some(sign_in("a", 1)), "{\"last_refr".into(), false),
            (None, sign_in("a", 2), false),
        ] {
            let _ = std::fs::remove_file(home.join(SIGN_IN));
            own.iter().for_each(|own| std::fs::write(home.join(SIGN_IN), own).unwrap());
            let _ = std::fs::remove_file(folder.join(SIGN_IN));
            std::fs::write(folder.join(SIGN_IN), &here).unwrap();
            // The next start then takes the one that counts.
            link_kept(&home, &folder).unwrap();
            let counts = if comes_back { Some(here) } else { own };
            assert_eq!(std::fs::read_to_string(home.join(SIGN_IN)).ok(), counts);
            assert_eq!(std::fs::read_to_string(folder.join(SIGN_IN)).ok(), counts);
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
