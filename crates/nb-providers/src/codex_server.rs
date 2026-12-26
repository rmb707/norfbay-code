//! Talks to one `codex app-server`: JSON-RPC messages, one on each line of its input and output.

use crate::away::Away;
use crate::cli_bridges::{codex_home, codex_server_args, escape_toml_string, has_own_server, set_account, text_of};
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
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};
use tokio::process::Command;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout, timeout_at};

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

/// A running app server. Dropping it stops it with every command it started.
pub(crate) struct CodexServer {
    cli: CliProcess,
    requests: i64,
    /// What arrived while an answer was awaited.
    held: VecDeque<Value>,
    /// Its commands that are at work now.
    pub(crate) coming: StepsAtWork,
    /// Its folder where it has another one than the user's Codex. After `cli`, so that Codex has ended when this goes.
    home: Option<HomeForStrangers>,
}

impl CodexServer {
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
                Err(_) => return Err(Ended(format!("it did not answer on {}. {}", away.label, server.cli.notes())).into()),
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
                        _ => {
                            Ended(format!("its server did not answer within {} seconds. {}", PATIENCE.as_secs(), server.cli.notes())).into()
                        }
                    });
                };
                version.to_string()
            }
        };
        if is_too_old(&version) {
            TOO_OLD.lock().unwrap_or_else(|e| e.into_inner()).insert(program, version.clone());
            return Err(TooOld(version).into());
        }
        Ok(server)
    }

    fn of(cli: CliProcess, home: Option<HomeForStrangers>) -> Self {
        Self { cli, requests: 0, held: VecDeque::new(), coming: StepsAtWork::new(), home }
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
        self.cli.send(format!("{message}\n"));
    }

    /// Sends a request without waiting. Its answer comes with the other messages, under the returned id.
    pub(crate) fn request(&mut self, method: &str, params: Value) -> i64 {
        self.requests += 1;
        self.write(&json!({ "id": self.requests, "method": method, "params": params }));
        self.requests
    }

    /// Sends a request and waits for its answer. Everything else that arrives is kept for `next`.
    pub(crate) async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.request(method, params);
        let deadline = Instant::now() + ANSWER;
        loop {
            let Ok(message) = timeout_at(deadline, self.cli.next()).await else {
                return Err(Ended(format!("it did not answer `{method}` within {} seconds. {}", ANSWER.as_secs(), self.cli.notes())).into());
            };
            let Some(message) = message? else {
                return Err(Ended(self.cli.last_notes().await).into());
            };
            match answer_to(id, &message) {
                Some(answer) => return answer,
                None => self.held.push_back(message),
            }
        }
    }

    /// The next message, or `None` once the server is gone. Giving up on it early loses nothing.
    pub(crate) async fn next(&mut self) -> Result<Option<Value>> {
        let message = match self.held.pop_front() {
            Some(message) => Some(message),
            None => self.cli.next().await?,
        };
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
        self.cli.last_notes().await
    }

    /// Codex ends its commands itself, but not the `git` with which it looks for new plugins when it starts.
    pub(crate) async fn stop(self) {
        self.cli.stop_with_helpers().await;
    }

    /// Whether a command Codex started in this session still runs, such as a dev server.
    async fn runs_commands(&mut self, session: &str) -> bool {
        let list = self.call("thread/backgroundTerminals/list", json!({ "threadId": session })).await;
        list.is_ok_and(|list| list["data"].as_array().is_some_and(|commands| !commands.is_empty()))
    }
}

/// How long a server waits for the next message. A new one takes a second to start, and longer while the old
/// one still closes the session.
const LINGER: Duration = Duration::from_secs(20);

/// How often a waiting server is asked whether its commands still run.
const LOOK: Duration = Duration::from_secs(5);

/// A server between two replies.
struct Waiting {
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
    server.home.iter().for_each(HomeForStrangers::keep_sign_in);
    let mut waiting = waiting();
    let (wanted, wait) = oneshot::channel();
    let server = tokio::spawn(idle(server, chat.clone(), session, helpers, wait));
    waiting.insert(chat, Waiting { setup, wanted, server });
}

/// Returns the server once a reply wants it.
async fn idle(
    mut server: CodexServer,
    chat: String,
    session: String,
    mut helpers: HashSet<String>,
    mut wanted: oneshot::Receiver<()>,
) -> Option<CodexServer> {
    let since = Instant::now();
    let mut look = tokio::time::interval_at(since + LINGER, LOOK);
    loop {
        tokio::select! {
            asked = &mut wanted => return asked.is_ok().then_some(server),
            message = server.next() => {
                let Ok(Some(message)) = message else { break };
                let item = &message["params"]["item"];
                if let (Some(id), Some(method)) = (message.get("id"), message["method"].as_str()) {
                    // A helper asks for something, and there is no reply in which the user could answer.
                    server.turn_down(id, method);
                } else if item["type"] == "subAgentActivity" && item["kind"] != "started" {
                    helpers.remove(item["agentThreadId"].as_str().unwrap_or_default());
                }
            }
            _ = look.tick() => {
                if helpers.is_empty() && !server.runs_commands(&session).await {
                    // Without its entry a reply asked for the server just now.
                    if waiting().remove(&chat).is_none() {
                        return wanted.await.ok().map(|()| server);
                    }
                    server.stop().await;
                    return None;
                }
            }
        }
    }
    waiting().remove(&chat);
    None
}

/// The server that waits for this thread's next message, if it fits.
pub(crate) async fn take(chat: &str, setup: &Value) -> Option<CodexServer> {
    let found = waiting().remove(chat)?;
    // Otherwise dropping `wanted` ends it.
    if found.setup != *setup {
        return None;
    }
    found.wanted.send(()).ok()?;
    let mut server = found.server.await.ok()??;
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
