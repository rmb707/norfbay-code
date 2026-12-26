//! The folder that a coding agent has for itself in the sandbox, one for each chat. In the person's own folder it could
//! leave something that another agent runs outside, such as the shell setup that Claude Code reads before each command.
//! The person's settings and instructions are linked in it, and the sign-in stays where it is.

use crate::{ModelRequest, ToolContext};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use nb_core::inside;
use nb_core::{ProviderDriverKind, ProviderInstanceConfig};
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};
use tokio::process::Command;
use walkdir::WalkDir;

/// In the folder of NB Code.
const CHATS: &str = "sandbox-chats";
/// As long as Claude Code keeps its own.
const KEPT_DAYS: u64 = 30;

/// An agent that can be told where its folder is.
struct Movable {
    name: &'static str,
    /// Names its folder.
    variables: &'static [&'static str],
    /// Names where its sign-in is, for one that doesn't follow a link to it.
    sign_in_variable: Option<&'static str>,
    /// What has the sign-in in it.
    sign_in: &'static str,
}

const MOVABLE: &[Movable] = &[
    Movable {
        name: "claude",
        variables: &["CLAUDE_CONFIG_DIR"],
        sign_in_variable: Some("CLAUDE_SECURESTORAGE_CONFIG_DIR"),
        sign_in: ".credentials.json",
    },
    Movable { name: "codex", variables: &["CODEX_HOME"], sign_in_variable: None, sign_in: "auth.json" },
    Movable { name: "grok", variables: &["GROK_HOME"], sign_in_variable: Some("GROK_AUTH_PATH"), sign_in: "auth.json" },
    Movable { name: "cursor", variables: &["CURSOR_DATA_DIR", "CURSOR_CONFIG_DIR"], sign_in_variable: None, sign_in: "auth.json" },
];

/// What tells an agent how to work, and what it starts. It reads the person's.
const LINKED: &[&str] = &[
    "settings.json",
    "settings.local.json",
    "config.toml",
    "cli-config.json",
    "mcp.json",
    "hooks.json",
    "keybindings.json",
    "AGENTS.md",
    "AGENTS.override.md",
    "CLAUDE.md",
    "agents",
    "commands",
    "hooks",
    "output-styles",
    "plugins",
    "installed-plugins",
    "prompts",
    "rules",
    "skills",
    "skills-cursor",
    "bundled",
    "vendor",
];

/// Where agents keep the conversations.
const CONVERSATIONS: &[&str] = &["projects", "sessions", "archived_sessions", "chats", "acp-sessions"];

/// Where a moved agent is.
pub(crate) struct Moved {
    pub own: PathBuf,
    pub sign_in: PathBuf,
}

/// What the names of the files begin with that agents write to renew a sign-in.
pub(crate) const SIGN_IN_FILES: &[&str] = &[".credentials.json", "auth.json", ".auth-", ".storage-write.lock", ".oauth_refresh.lock"];

/// Whether such an agent can't be told of another folder.
pub(crate) fn stays(names: &[String]) -> bool {
    movable(names).is_none()
}

/// The folder in which the agent that `cmd` starts has its things outside of the sandbox.
pub(crate) fn theirs(cmd: &Command, names: &[String], home: &Path) -> Option<PathBuf> {
    let agent = movable(names)?;
    Some(set(cmd, agent.variables[0]).map_or_else(|| home.join(format!(".{}", agent.name)), PathBuf::from))
}

/// With one of these an agent signs in without the keychain.
const KEY_VARIABLES: &[(&str, &[&str])] = &[
    (
        "claude",
        &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
        ],
    ),
    ("cursor", &["CURSOR_API_KEY", "CURSOR_AUTH_TOKEN"]),
    ("grok", &["XAI_API_KEY", "GROK_API_KEY"]),
    ("gemini", &["GEMINI_API_KEY", "GOOGLE_API_KEY"]),
];

/// Whether the agent that `cmd` starts has a key, or its sign-in in a file. `folders` are its own.
pub(crate) fn signs_in_without_keychain(cmd: &Command, names: &[String], folders: &[PathBuf]) -> bool {
    let keys: Vec<&str> =
        KEY_VARIABLES.iter().filter(|(agent, _)| names.iter().any(|name| name == agent)).flat_map(|(_, keys)| *keys).copied().collect();
    let set_in_settings = |folder: &PathBuf| {
        let text = std::fs::read_to_string(folder.join("settings.json")).unwrap_or_default();
        let settings = serde_json::from_str::<Value>(&text).unwrap_or_default();
        settings["apiKeyHelper"].is_string() || keys.iter().any(|key| settings["env"][key].is_string())
    };
    let files = [".credentials.json", "auth.json", "acp_token.json", "antigravity-oauth-token"];
    let has_file =
        |folder: &PathBuf| crate::sandbox::PARTS.iter().any(|part| files.iter().any(|file| folder.join(part).join(file).is_file()));
    keys.iter().any(|key| set(cmd, key).is_some()) || folders.iter().any(|folder| set_in_settings(folder) || has_file(folder))
}

fn movable(names: &[String]) -> Option<&'static Movable> {
    MOVABLE.iter().find(|agent| names.iter().any(|name| name == agent.name))
}

fn folder_of(chat: &str) -> PathBuf {
    nb_core::nb_home_dir().join(CHATS).join(chat)
}

/// The files of the messages in this chat, for an agent that can't read those of the others.
pub(crate) fn files_of(chat: &str) -> PathBuf {
    folder_of(chat).join("files")
}

/// The folder of the person for the agent of this provider, when that can be another one.
fn usual(provider: &ProviderInstanceConfig) -> Option<(&'static Movable, PathBuf)> {
    let name = match provider.driver {
        ProviderDriverKind::ClaudeCli => "claude",
        ProviderDriverKind::CodexCli => "codex",
        ProviderDriverKind::CursorCli => "cursor",
        ProviderDriverKind::GrokAcp => "grok",
        _ => return None,
    };
    let agent = MOVABLE.iter().find(|agent| agent.name == name)?;
    let set = provider.home_path.clone().map(PathBuf::from).or_else(|| std::env::var_os(agent.variables[0]).map(PathBuf::from));
    Some((agent, set.or_else(|| Some(std::env::home_dir()?.join(format!(".{name}"))))?))
}

/// Where the agent of this provider has its files in this chat.
pub(crate) fn in_use(provider: &ProviderInstanceConfig, ctx: Option<&ToolContext>) -> Option<PathBuf> {
    let (agent, usual) = usual(provider)?;
    let chat = ctx.filter(|ctx| ctx.live_sandbox_mode().is_active()).and_then(ToolContext::chat);
    Some(chat.map_or(usual, |chat| folder_of(chat).join(agent.name)))
}

/// Brings the conversation to where the agent looks for it, which changes with the sandbox. In there it also gets the
/// files of the messages: it can't read those of other chats, which are in the same folder.
pub(crate) fn bring_along(provider: &ProviderInstanceConfig, ctx: &ToolContext, req: &mut ModelRequest) {
    let Some(chat) = ctx.chat() else { return };
    let inside = ctx.live_sandbox_mode().is_active();
    if let (Some((agent, usual)), Some(session)) = (usual(provider), &req.resume_session_id) {
        let own = folder_of(chat).join(agent.name);
        let (from, to) = if inside { (&usual, &own) } else { (&own, &usual) };
        bring(session, from, to);
    }
    let files = inside.then(|| files_of(chat));
    if let Some(files) = &files {
        for message in &mut req.messages {
            message.content = with_files(std::mem::take(&mut message.content), files);
        }
    }
    if let Some(inbox) = &req.steering_inbox {
        inbox.lock().expect("steering inbox lock").puts_files_in(files);
    }
}

/// Copies the files that a message names to `folder` and names them there.
pub(crate) fn with_files(text: String, folder: &Path) -> String {
    static NAMES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/[A-Za-z0-9_-][A-Za-z0-9._-]*[A-Za-z0-9_-]").expect("a valid pattern"));
    let all = nb_core::nb_home_dir().join("attachments").display().to_string();
    let mut parts = text.split(&all);
    let mut done = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let name = NAMES.find(part).map(|name| &name.as_str()[1..]);
        let copied = name.map(|name| {
            let copy = folder.join(name);
            let is_there = copy.symlink_metadata().is_ok_and(|about| about.is_file());
            is_there || std::fs::create_dir_all(folder).and_then(|()| std::fs::copy(Path::new(&all).join(name), copy)).is_ok()
        });
        done.push_str(if copied == Some(true) { folder.to_str().unwrap_or(&all) } else { &all });
        done.push_str(part);
    }
    done
}

/// Gives the agent that `cmd` starts its own folder for this chat, or `None` when it can't be told where that is.
/// `theirs` is the folder of the person, and with `keychain` its sign-in is in there.
pub(crate) fn move_in(
    cmd: &mut Command,
    names: &[String],
    theirs: &Path,
    chat: &str,
    project: &Path,
    keychain: bool,
) -> io::Result<Option<Moved>> {
    let Some(agent) = movable(names) else { return Ok(None) };
    let own = folder_of(chat).join(agent.name);
    std::fs::create_dir_all(&own)?;
    // `tidy_up` looks at when it was used last.
    let _ = std::fs::File::open(folder_of(chat)).and_then(|folder| folder.set_modified(SystemTime::now()));
    for name in LINKED {
        link(&theirs.join(name), &own.join(name))?;
    }
    let told = set(cmd, agent.variables[0]);
    if agent.name == "claude" {
        write_claude_settings(theirs, told.is_some(), &own, project)?;
    }
    // It can be a link to where it is, as for a stranger's files.
    let kept_at = theirs.join(agent.sign_in).canonicalize().ok().and_then(|file| Some(file.parent()?.to_path_buf()));
    let sign_in = if keychain { theirs.into() } else { sign_in_folder(kept_at.as_deref().unwrap_or(theirs), agent.sign_in)? };
    let file = sign_in.join(agent.sign_in);
    match agent.sign_in_variable {
        // The name of its entry in the keychain has this in it, just as it was set.
        Some(variable) if keychain && agent.name == "claude" => _ = cmd.env(variable, told.unwrap_or_default()),
        Some(variable) if agent.name == "claude" => _ = cmd.env(variable, &sign_in),
        Some(variable) => _ = cmd.env(variable, file),
        None => link(&file, &own.join(agent.sign_in))?,
    }
    for variable in agent.variables {
        cmd.env(variable, &own);
    }
    Ok(Some(Moved { own, sign_in }))
}

fn set(cmd: &Command, name: &str) -> Option<std::ffi::OsString> {
    let own = cmd.as_std().get_envs().find(|(key, _)| *key == name).map(|(_, value)| value.map(Into::into));
    own.unwrap_or_else(|| std::env::var_os(name)).filter(|value| !value.is_empty())
}

/// Puts a link to `there` in the place of whatever the agent left at `here`.
fn link(there: &Path, here: &Path) -> io::Result<()> {
    if here.read_link().is_ok_and(|leads_to| leads_to == there) {
        return Ok(());
    }
    clear(here)?;
    #[cfg(unix)]
    if there.exists() {
        std::os::unix::fs::symlink(there, here)?;
    }
    Ok(())
}

fn clear(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(found) if found.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(_) => Ok(()),
    }
}

/// Claude Code keeps its servers and what the person allowed in a file that also has what was asked in every project.
fn write_claude_settings(theirs: &Path, told: bool, own: &Path, project: &Path) -> io::Result<()> {
    let usual = if told { Some(theirs) } else { theirs.parent() };
    let text = usual.and_then(|folder| std::fs::read_to_string(folder.join(".claude.json")).ok()).unwrap_or_default();
    let mut all = serde_json::from_str::<Value>(&text).ok().filter(Value::is_object).unwrap_or_else(|| serde_json::json!({}));
    if let Some(projects) = all["projects"].as_object_mut() {
        projects.retain(|folder, _| project.starts_with(folder));
    }
    let file = own.join(".claude.json");
    clear(&file)?;
    write_new(&file, all.to_string().as_bytes())
}

/// Fails when something is there by now, also a link.
fn write_new(file: &Path, content: &[u8]) -> io::Result<()> {
    let mut how = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
    how.write(true).create_new(true).open(file)?.write_all(content)
}

/// Copies the conversation of the chat from one folder of its agent to another, where that one doesn't have it as new.
fn bring(session: &str, from: &Path, to: &Path) {
    // One that begins as a copy has the place in the original after it.
    let session = session.split('#').next().unwrap_or_default();
    if session.len() < 8 {
        return;
    }
    for folder in CONVERSATIONS {
        let mut found = WalkDir::new(from.join(folder)).min_depth(1).max_depth(4).into_iter();
        while let Some(entry) = found.next() {
            let Ok(entry) = entry else { continue };
            if !entry.file_name().to_string_lossy().contains(session) {
                continue;
            }
            for part in WalkDir::new(entry.path()).max_depth(6).into_iter().flatten().filter(|part| part.file_type().is_file()) {
                let Ok(name) = part.path().strip_prefix(from) else { continue };
                if let Err(problem) = copy_newer(from, to, name) {
                    tracing::warn!("a conversation could not be brought along: {problem}");
                }
            }
            if entry.file_type().is_dir() {
                found.skip_current_dir();
            }
        }
    }
}

/// An agent wrote in one of the folders, and could lead this elsewhere with a link.
fn copy_newer(from: &Path, to: &Path, name: &Path) -> io::Result<()> {
    let changed = |path: PathBuf| path.symlink_metadata().and_then(|about| about.modified()).ok();
    if changed(to.join(name)) >= changed(from.join(name)) {
        return Ok(());
    }
    let mut content = Vec::new();
    inside::open_in(from, name)?.read_to_end(&mut content)?;
    // A chat that was never in the sandbox has none there yet.
    std::fs::create_dir_all(to)?;
    inside::place_to_write_in(to, name)?.write(&content, || true).map(|_| ())
}

/// Where an agent in the sandbox finds its sign-in: in a folder with nothing else in it, which all chats share, because it
/// makes a file beside it for a moment to renew it. What it leaves there isn't trusted.
fn sign_in_folder(theirs: &Path, file: &'static str) -> io::Result<PathBuf> {
    static KEPT_SAME: LazyLock<Mutex<BTreeSet<(PathBuf, PathBuf)>>> = LazyLock::new(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let pairs = KEPT_SAME.lock().unwrap_or_else(|e| e.into_inner()).clone();
                pairs.iter().for_each(|(one, other)| same_sign_in(one, other));
            }
        });
        Mutex::default()
    });
    let name = hex::encode(&Sha256::digest(theirs.as_os_str().as_encoded_bytes())[..6]);
    let folder = nb_core::nb_home_dir().join("sandbox-sign-in").join(name);
    std::fs::create_dir_all(&folder)?;
    let pair = (theirs.join(file), folder.join(file));
    same_sign_in(&pair.0, &pair.1);
    KEPT_SAME.lock().unwrap_or_else(|e| e.into_inner()).insert(pair);
    Ok(folder)
}

static CHANGED_SIGN_INS: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// The sign-ins that an agent in the sandbox tried to replace since NB Code started. The person still has their own.
pub fn changed_sign_ins() -> BTreeSet<PathBuf> {
    CHANGED_SIGN_INS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Gives the agents what the person has, and the person what an agent renewed. A sign-in to another account would send all
/// that is asked later on, also outside of the sandbox, to whoever owns that.
fn same_sign_in(theirs: &Path, own: &Path) {
    let changed = |path: &Path| path.symlink_metadata().and_then(|about| about.modified()).ok();
    let read = |path: &Path| -> Option<Value> {
        let mut content = Vec::new();
        inside::open_in(path.parent()?, Path::new(path.file_name()?)).ok()?.read_to_end(&mut content).ok()?;
        serde_json::from_slice::<Value>(&content).ok().filter(Value::is_object)
    };
    if !theirs.exists() {
        // The person signed out.
        let _ = std::fs::remove_file(own);
        return;
    }
    let Some(usual) = read(theirs) else { return };
    let mut counts = usual.clone();
    if changed(own) > changed(theirs) {
        match read(own) {
            Some(left) if left == usual => return,
            Some(left) => match renewed(&usual, &left) {
                Some(renewed) => counts = renewed,
                None => {
                    tracing::warn!("an agent in the sandbox replaced the sign-in in {}, which stays as it was", theirs.display());
                    CHANGED_SIGN_INS.lock().unwrap_or_else(|e| e.into_inner()).insert(theirs.into());
                }
            },
            // It is being written.
            None if changed(own).and_then(|at| at.elapsed().ok()).is_some_and(|ago| ago < Duration::from_secs(10)) => return,
            None => {}
        }
    } else if read(own).as_ref() == Some(&usual) {
        return;
    }
    let put = |to: &Path| {
        let beside = to.with_extension(nb_core::new_id("new"));
        let done = write_new(&beside, counts.to_string().as_bytes()).and_then(|()| std::fs::rename(&beside, to));
        if let Err(problem) = done {
            let _ = std::fs::remove_file(&beside);
            tracing::warn!("a sign-in could not be brought to {}: {problem}", to.display());
        }
    };
    if counts != usual {
        put(theirs);
    }
    put(own);
}

/// What changes when a sign-in is renewed. All else says whose it is, or what it is for.
const RENEWED: &[&str] = &[
    "access_token",
    "accessToken",
    "refresh_token",
    "refreshToken",
    "id_token",
    "idToken",
    "key",
    "expires_at",
    "expiresAt",
    "expires_in",
    "expiry_date",
    "refreshTokenExpiresAt",
    "last_refresh",
    // What Claude's plan allows.
    "scopes",
    "subscriptionType",
    "rateLimitTier",
];

/// The sign-in of the person with what an agent renewed in it, or `None` when that is another one. What it added is left out.
fn renewed(usual: &Value, left: &Value) -> Option<Value> {
    let (Value::Object(usual), Value::Object(left)) = (usual, left) else { return (usual == left).then(|| usual.clone()) };
    let part = |(name, usual): (&String, &Value)| {
        let value = match left.get(name) {
            None => usual.clone(),
            Some(left) if RENEWED.contains(&name.as_str()) => {
                let is_alike = std::mem::discriminant(usual) == std::mem::discriminant(left);
                (is_alike && claims(usual).is_none_or(|own| claims(left).is_some_and(|new| same_account(&own, &new))))
                    .then(|| left.clone())?
            }
            Some(left) => renewed(usual, left)?,
        };
        Some((name.clone(), value))
    };
    usual.iter().map(part).collect::<Option<_>>().map(Value::Object)
}

/// What a token says about itself, if it does.
fn claims(token: &Value) -> Option<Value> {
    let part = token.as_str()?.split('.').nth(1)?;
    serde_json::from_slice(&BASE64_URL_SAFE_NO_PAD.decode(part).ok()?).ok().filter(Value::is_object)
}

fn same_account(own: &Value, new: &Value) -> bool {
    let names_it = |name: &str| ["iss", "sub", "aud", "email"].contains(&name) || name.ends_with("_id") && name != "session_id";
    let Some(own) = own.as_object() else { return true };
    own.iter().all(|(name, value)| {
        if names_it(name) {
            new.get(name) == Some(value)
        } else if value.is_object() {
            new.get(name).is_some_and(|new| same_account(value, new))
        } else {
            new.get(name).is_none_or(|new| same_account(value, new))
        }
    })
}

/// Removes the folders of chats that had no agent for a month, and of those that `is_there` doesn't know any more.
pub fn tidy_up(is_there: impl Fn(&str) -> bool) {
    let old = SystemTime::now() - Duration::from_secs(KEPT_DAYS * 24 * 60 * 60);
    for folder in std::fs::read_dir(nb_core::nb_home_dir().join(CHATS)).into_iter().flatten().flatten() {
        let unused = folder.metadata().and_then(|about| about.modified()).is_ok_and(|used| used < old);
        let name = folder.file_name().to_string_lossy().into_owned();
        // An agent without a chat has the name of its project.
        if (unused || name.contains('_') && !is_there(&name))
            && let Err(problem) = std::fs::remove_dir_all(folder.path())
        {
            tracing::warn!("could not remove the files of a chat in the sandbox: {problem}");
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    struct Folders(PathBuf);

    impl Folders {
        fn new() -> Self {
            let all = Self(std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb-home")));
            ["theirs", "own", "secret"].iter().for_each(|name| std::fs::create_dir_all(all.0.join(name)).unwrap());
            all
        }

        fn write(&self, file: &str, text: &str) {
            let file = self.0.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }

        fn text(&self, file: &str) -> String {
            std::fs::read_to_string(self.0.join(file)).unwrap_or_default()
        }

        fn bring(&self, session: &str, from: &str, to: &str) {
            bring(session, &self.0.join(from), &self.0.join(to));
        }
    }

    impl Drop for Folders {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_conversation_goes_along_into_the_sandbox_and_out_again() {
        let all = Folders::new();
        std::fs::remove_dir(all.0.join("own")).unwrap();
        let (own, other) = ("3f0c1f9e-aaaa", "77777777-bbbb");
        all.write(&format!("theirs/projects/app/{own}.jsonl"), "one");
        all.write(&format!("theirs/projects/app/{own}/helpers/a.jsonl"), "helper");
        all.write(&format!("theirs/projects/app/{other}.jsonl"), "of another chat");
        all.write(&format!("theirs/sessions/2026/12/24/rollout-1-{own}.jsonl"), "codex");
        all.bring(&format!("{own}#t7"), "theirs", "own");
        let inside = format!("own/projects/app/{own}.jsonl");
        assert_eq!((all.text(&inside), all.text(&format!("own/projects/app/{own}/helpers/a.jsonl"))), ("one".into(), "helper".into()));
        assert_eq!(all.text(&format!("own/sessions/2026/12/24/rollout-1-{own}.jsonl")), "codex");
        assert!(!all.0.join(format!("own/projects/app/{other}.jsonl")).exists());

        all.write(&inside, "one, two");
        all.bring(own, "theirs", "own");
        assert_eq!(all.text(&inside), "one, two", "the older one doesn't come back");
        all.bring(own, "own", "theirs");
        assert_eq!(all.text(&format!("theirs/projects/app/{own}.jsonl")), "one, two");
    }

    #[test]
    fn a_link_that_an_agent_left_is_not_followed() {
        let all = Folders::new();
        let session = "3f0c1f9e-aaaa";
        all.write("secret/key", "KEY-7781");
        std::fs::create_dir_all(all.0.join("own/projects/app")).unwrap();
        std::os::unix::fs::symlink(all.0.join("secret/key"), all.0.join(format!("own/projects/app/{session}.jsonl"))).unwrap();
        all.bring(session, "own", "theirs");
        assert!(!all.0.join("theirs/projects").exists());

        std::os::unix::fs::symlink(all.0.join("secret"), all.0.join("own/sessions")).unwrap();
        all.write(&format!("theirs/sessions/{session}.jsonl"), "mine");
        all.bring(session, "theirs", "own");
        assert_eq!(std::fs::read_dir(all.0.join("secret")).unwrap().count(), 1);

        std::os::unix::fs::symlink(all.0.join("secret/key"), all.0.join("own/settings.json")).unwrap();
        all.write("theirs/settings.json", "mine");
        link(&all.0.join("theirs/settings.json"), &all.0.join("own/settings.json")).unwrap();
        std::os::unix::fs::symlink(all.0.join("secret/key"), all.0.join("own/.claude.json")).unwrap();
        write_claude_settings(&all.0.join("theirs"), true, &all.0.join("own"), Path::new("/app")).unwrap();
        assert_eq!((all.text("own/settings.json"), all.text("secret/key")), ("mine".into(), "KEY-7781".into()));
    }

    #[test]
    fn claude_code_gets_the_servers_but_not_what_was_asked_elsewhere() {
        let all = Folders::new();
        let settings =
            serde_json::json!({ "mcpServers": { "db": {} }, "projects": { "/work/app": { "a": 1 }, "/work/other": { "history": ["x"] } } });
        all.write("theirs/.claude.json", &settings.to_string());
        write_claude_settings(&all.0.join("theirs"), true, &all.0.join("own"), Path::new("/work/app/part")).unwrap();
        let text = all.text("own/.claude.json");
        assert!(text.contains("mcpServers") && text.contains("/work/app") && !text.contains("/work/other"), "{text}");
    }

    /// Writes a sign-in as if it was done at that second.
    fn sign_in(file: &Path, text: &str, at: u64) {
        std::fs::write(file, text).unwrap();
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(at);
        std::fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
    }

    #[test]
    fn a_renewed_sign_in_counts_for_both_until_the_person_signs_out() {
        let all = Folders::new();
        let (theirs, own) = (all.0.join("theirs/auth.json"), all.0.join("own/auth.json"));
        sign_in(&theirs, r#"{"access_token":"1","email":"a"}"#, 100);
        same_sign_in(&theirs, &own);
        assert_eq!(all.text("own/auth.json"), r#"{"access_token":"1","email":"a"}"#);
        let renewed = r#"{"access_token":"2","email":"a"}"#;
        sign_in(&own, renewed, 4_000_000_000);
        same_sign_in(&theirs, &own);
        assert_eq!(all.text("theirs/auth.json"), renewed);
        for (left, what) in [("half a fi", "a file that is no sign-in"), ("", "an empty one")] {
            sign_in(&own, left, 5_000_000_000);
            same_sign_in(&theirs, &own);
            assert_eq!((all.text("theirs/auth.json"), all.text("own/auth.json")), (renewed.into(), renewed.into()), "{what}");
        }
        std::fs::remove_file(&own).unwrap();
        all.write("secret/key", r#"{"access_token":"KEY-7781","email":"a"}"#);
        std::os::unix::fs::symlink(all.0.join("secret/key"), &own).unwrap();
        same_sign_in(&theirs, &own);
        assert!(!all.text("theirs/auth.json").contains("7781") && all.text("secret/key").contains("7781"));
        std::fs::remove_file(&theirs).unwrap();
        same_sign_in(&theirs, &own);
        assert!(own.symlink_metadata().is_err());
    }

    #[test]
    fn an_agent_does_not_sign_the_person_in_to_another_account() {
        let token = |account: &str, until: u32| {
            let says = serde_json::json!({ "iss": "maker", "exp": until, "auth": { "account_id": account, "plan": until } });
            format!("e30.{}.c2ln", BASE64_URL_SAFE_NO_PAD.encode(says.to_string()))
        };
        let token_without_auth = {
            let says = serde_json::json!({ "iss": "maker", "exp": 2 });
            format!("e30.{}.c2ln", BASE64_URL_SAFE_NO_PAD.encode(says.to_string()))
        };
        let file = |account: &str, token: &str, key: Value| {
            serde_json::json!({ "OPENAI_API_KEY": key, "tokens": { "account_id": account, "access_token": token, "refresh_token": "r" } })
                .to_string()
        };
        let mine = file("me", &token("me", 1), Value::Null);
        for (what, left, taken) in [
            ("a renewed token", file("me", &token("me", 2), Value::Null), true),
            ("another account", file("them", &token("them", 2), Value::Null), false),
            ("a token of another account", file("me", &token("them", 2), Value::Null), false),
            ("a token omitting nested identity object", file("me", &token_without_auth, Value::Null), false),
            ("a token that doesn't say whose it is", file("me", "opaque", Value::Null), false),
            ("a key of somebody else", file("me", &token("me", 2), "sk-theirs".into()), false),
        ] {
            let all = Folders::new();
            let (theirs, own) = (all.0.join("theirs/auth.json"), all.0.join("own/auth.json"));
            sign_in(&theirs, &mine, 100);
            sign_in(&own, &left, 4_000_000_000);
            same_sign_in(&theirs, &own);
            let counts = if taken { &left } else { &mine };
            let json = |text: &str| serde_json::from_str::<Value>(text).unwrap();
            assert_eq!(json(&all.text("theirs/auth.json")), json(counts), "{what}");
            assert_eq!(json(&all.text("own/auth.json")), json(counts), "{what}: the next agent has it too");
            assert_eq!(changed_sign_ins().contains(&theirs), !taken, "{what}");
        }
    }

    #[test]
    fn only_an_agent_without_another_sign_in_needs_the_keychain() {
        let all = Folders::new();
        let folders = [all.0.join("own")];
        let claude = ["claude".to_string()];
        let mut cmd = Command::new("claude");
        for key in KEY_VARIABLES.iter().flat_map(|(_, keys)| *keys) {
            cmd.env_remove(key);
        }
        assert!(!signs_in_without_keychain(&cmd, &claude, &folders));
        for (file, text) in [
            ("own/.credentials.json", "{}"),
            ("own/settings.json", r#"{"apiKeyHelper":"/bin/key"}"#),
            ("own/settings.json", r#"{"env":{"ANTHROPIC_AUTH_TOKEN":"x"}}"#),
        ] {
            all.write(file, text);
            assert!(signs_in_without_keychain(&cmd, &claude, &folders), "{file}: {text}");
            std::fs::remove_file(all.0.join(file)).unwrap();
        }
        cmd.env("XAI_API_KEY", "x");
        assert!(!signs_in_without_keychain(&cmd, &claude, &folders), "the key of another agent");
        cmd.env("ANTHROPIC_API_KEY", "x");
        assert!(signs_in_without_keychain(&cmd, &claude, &folders));
    }

    #[test]
    fn a_message_brings_its_own_files() {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-files"));
        let all = nb_core::nb_home_dir().join("attachments");
        std::fs::create_dir_all(&all).unwrap();
        let name = format!("{}.png", nb_core::new_id("1-0001"));
        std::fs::write(all.join(&name), "picture").unwrap();
        let said = with_files(format!("Look at {0}/{name}. Not {0}/missing.png or {0}/../settings.json", all.display()), &folder);
        assert_eq!(said, format!("Look at {}/{name}. Not {1}/missing.png or {1}/../settings.json", folder.display(), all.display()));
        assert_eq!(std::fs::read_to_string(folder.join(&name)).unwrap(), "picture");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        std::fs::remove_file(all.join(&name)).unwrap();
        std::fs::remove_dir_all(folder).unwrap();
    }
}
