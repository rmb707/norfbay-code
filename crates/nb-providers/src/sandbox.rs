//! The sandbox of the operating system around what agents run: macOS Seatbelt or bubblewrap on Linux.
//! Commands then write only in the project, can't read keys, and offline reach no network. A mode
//! that can't be enforced here is an error and never a command that runs without it.

use crate::agent_home::{self, Moved};
use crate::{local_ports, seal::Seal};
use nb_core::SandboxMode;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};
use tokio::process::Command;

#[cfg(target_os = "macos")]
const SEATBELT: &str = "/usr/bin/sandbox-exec";

/// Where build tools keep what they download, each with the variable that tells it. A project has its own, among its
/// temporary files: what a command changed in the usual ones would run outside with the next `npx` or `cargo build`.
const CACHES: &[(&str, &str)] = &[
    ("XDG_CACHE_HOME", "xdg"),
    ("npm_config_cache", "npm"),
    // pnpm has its store in there.
    ("PNPM_HOME", "pnpm"),
    ("YARN_CACHE_FOLDER", "yarn"),
    ("BUN_INSTALL_CACHE_DIR", "bun"),
    ("DENO_DIR", "deno"),
    ("PLAYWRIGHT_BROWSERS_PATH", "playwright"),
    ("PUPPETEER_CACHE_DIR", "puppeteer"),
    ("CYPRESS_CACHE_FOLDER", "cypress"),
    ("electron_config_cache", "electron"),
    ("CARGO_HOME", "cargo"),
    // The list of known modules is in there, and so is what `go install` makes.
    ("GOPATH", "go"),
    ("GOMODCACHE", "go-modules"),
    ("GOCACHE", "go-build"),
    ("PIP_CACHE_DIR", "pip"),
    ("UV_CACHE_DIR", "uv"),
    ("GRADLE_USER_HOME", "gradle"),
    ("NUGET_PACKAGES", "nuget"),
    ("COMPOSER_CACHE_DIR", "composer"),
    ("PUB_CACHE", "pub"),
    ("CP_HOME_DIR", "cocoapods"),
    ("CCACHE_DIR", "ccache"),
    ("CLANG_MODULE_CACHE_PATH", "clang"),
];

/// Where keys and sign-ins are kept, under the home folder.
const SECRETS: &[&str] = &[
    ".ssh",
    ".aws",
    ".azure",
    ".gnupg",
    ".kube",
    ".nb-code",
    ".password-store",
    ".config/gcloud",
    ".config/gh",
    ".config/op",
    ".local/share/keyrings",
    KEYCHAINS,
    // Browsers keep one signed in to everything, also to NB Code.
    ".mozilla",
    ".cache/chromium",
    ".cache/google-chrome",
    ".cache/microsoft-edge",
    ".cache/mozilla",
    ".config/BraveSoftware",
    ".config/chromium",
    ".config/google-chrome",
    ".config/google-chrome-beta",
    ".config/google-chrome-unstable",
    ".config/microsoft-edge",
    ".config/opera",
    ".config/vivaldi",
    ".librewolf",
    ".thunderbird",
    ".var/app",
    ".zen",
    "snap/brave",
    "snap/chromium",
    "snap/firefox",
    "Library/Application Support/Arc",
    "Library/Application Support/BraveSoftware",
    "Library/Application Support/Chromium",
    "Library/Application Support/Firefox",
    "Library/Application Support/Google",
    "Library/Application Support/LibreWolf",
    "Library/Application Support/Microsoft Edge",
    "Library/Application Support/Orion",
    "Library/Application Support/Vivaldi",
    "Library/Application Support/com.operasoftware.Opera",
    "Library/Application Support/zen",
    "Library/Caches/Arc",
    "Library/Caches/BraveSoftware",
    "Library/Caches/Chromium",
    "Library/Caches/Firefox",
    "Library/Caches/Google",
    "Library/Caches/Microsoft Edge",
    "Library/Caches/Vivaldi",
    "Library/Caches/com.apple.Safari",
    "Library/Containers/com.apple.Safari",
    "Library/Group Containers/io.tailscale.ipn.macos",
    "Library/Cookies",
    "Library/HTTPStorages",
    "Library/Safari",
    "Library/WebKit",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".claude/.credentials.json",
    ".codex/auth.json",
    ".config/git/credentials",
    ".docker/config.json",
    // Whoever reaches Docker can start anything outside.
    ".docker/desktop",
    ".docker/run",
    ".colima",
    ".orbstack/run",
    ".rd",
    // Sign-ins of agents, which their own agent gets in another way.
    ".claude.json",
    ".codex/.credentials.json",
    ".config/cursor/auth.json",
    ".config/github-copilot",
    ".config/goose/secrets.yaml",
    ".cursor/auth.json",
    ".factory/auth.json",
    ".gemini/oauth_creds.json",
    ".gemini/acp_token.json",
    ".gemini/antigravity-oauth-token",
    ".gemini/antigravity/antigravity-oauth-token",
    ".gemini/antigravity-acp/acp_token.json",
    ".gemini/antigravity-acp/antigravity-oauth-token",
    ".gemini/antigravity-cli/antigravity-oauth-token",
    ".grok/auth.json",
    ".local/share/amp/secrets.json",
    ".local/share/opencode/auth.json",
    ".local/share/opencode/mcp-auth.json",
    ".muse/auth.json",
    ".qwen/oauth_creds.json",
    ".git-credentials",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".Xauthority",
];
const KEYCHAINS: &str = "Library/Keychains";
/// What was said in other chats, in the folder of an agent.
const CONVERSATIONS: &[&str] = &[
    "projects",
    "sessions",
    "archived_sessions",
    "chats",
    "acp-sessions",
    "history.jsonl",
    "file-history",
    "shell-snapshots",
    "shell_snapshots",
    "paste-cache",
];
/// In the folder of NB Code, the temporary files of each project.
const TEMPS: &str = "sandbox";

/// What a variable that holds a key has in its name, and what those of a coding agent's own model begin with.
const SECRET_WORDS: &[&str] =
    &["TOKEN", "SECRET", "PASSWORD", "PASSWD", "PASSPHRASE", "CREDENTIAL", "API_KEY", "ACCESS_KEY", "PRIVATE_KEY"];
const MODEL_VARIABLES: &[&str] =
    &["ANTHROPIC_", "CLAUDE_", "OPENAI_", "CODEX_", "CURSOR_", "GEMINI_", "GOOGLE_", "GROK_", "XAI_", "META_", "MUSE_"];

/// What an agent is given to read from NB Code's own folder.
const SHOWN: &[&str] = &["skills", nb_core::git::HOOK_FOLDERS];
/// And what only a coding agent needs to start NB Code's tools.
const SHOWN_TO_AGENTS: &[&str] = &["releases", "runtime"];

/// What an agent writes in the folder of the person when it can't be told of another one: its conversations, its log and
/// its sign-in. What it starts and what tells it how to work isn't among them.
const WRITTEN: &[&str] = &[
    "annotations",
    "auth.json",
    "acp_token.json",
    "antigravity-oauth-token",
    "brain",
    "chats",
    "conversation_summaries.db",
    "conversations",
    "crashes",
    "history",
    "implicit",
    "log",
    "oauth_creds.json",
    "sessions",
    "storage",
];
/// Antigravity has more than one folder in its own.
pub(crate) const PARTS: &[&str] = &["", "antigravity", "antigravity-acp", "antigravity-cli"];

/// Where these name their folder, for one that isn't in the usual place.
const AGENT_HOMES: &[(&str, &str)] = &[
    ("claude", "CLAUDE_CONFIG_DIR"),
    ("codex", "CODEX_HOME"),
    ("gemini", "GEMINI_HOME"),
    ("grok", "GROK_HOME"),
    ("cursor", "CURSOR_DATA_DIR"),
];

/// What Git reads in its folder that names a program or another folder. A settings file with `.lock` takes the place of the
/// other one when somebody changes it. On Linux only what is there already can be closed.
const GIT_STARTS: &[&str] = &["hooks", "config", "config.lock", "config.worktree", "config.worktree.lock", "commondir"];
/// With these Git also takes commits and files from another repository.
const GIT_BORROWS: &[&str] = &["objects/info/alternates", "objects/info/http-alternates"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxBackend {
    Seatbelt,
    Bubblewrap,
    None,
}

/// What this computer can enforce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SandboxStatus {
    pub available: bool,
    pub backend: SandboxBackend,
    pub backend_label: String,
    pub supports_network_offline: bool,
    /// Why something of it is missing.
    pub reason: Option<String>,
}

impl SandboxStatus {
    #[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
    fn full(backend: SandboxBackend, label: &str) -> Self {
        Self { available: true, backend, backend_label: label.into(), supports_network_offline: true, reason: None }
    }

    fn missing(reason: String) -> Self {
        Self {
            available: false,
            backend: SandboxBackend::None,
            backend_label: "None".into(),
            supports_network_offline: false,
            reason: Some(reason),
        }
    }

    /// Why a mode can't be had here.
    fn refuses(&self, mode: SandboxMode) -> Option<String> {
        let why = || self.reason.clone().unwrap_or_default();
        if mode.is_active() && !self.available {
            Some(format!("This computer has no sandbox to run it in: {}. Install one, or turn the sandbox off for this project", why()))
        } else if mode.is_offline() && !self.supports_network_offline {
            Some(format!("This computer can't keep a command off the network: {}. Choose another sandbox for this project", why()))
        } else {
            None
        }
    }

    /// What a new project gets when `wanted` is the usual choice: a computer without a sandbox would refuse every command.
    pub fn usual(&self, wanted: SandboxMode) -> SandboxMode {
        if self.refuses(wanted).is_some() { SandboxMode::Off } else { wanted }
    }
}

/// Looked up once, because it starts programs.
pub fn sandbox_status() -> &'static SandboxStatus {
    static STATUS: OnceLock<SandboxStatus> = OnceLock::new();
    STATUS.get_or_init(|| {
        let status = look_up_status();
        nb_core::outside::set_has_sandbox(status.available);
        status
    })
}

#[cfg(target_os = "macos")]
fn look_up_status() -> SandboxStatus {
    if Path::new(SEATBELT).exists() {
        SandboxStatus::full(SandboxBackend::Seatbelt, "macOS Seatbelt")
    } else {
        SandboxStatus::missing(format!("{SEATBELT} is missing"))
    }
}

#[cfg(target_os = "linux")]
fn look_up_status() -> SandboxStatus {
    let try_it = |more: &[&str]| -> Result<(), String> {
        let bwrap = linux::bwrap().ok_or("bubblewrap is not installed")?;
        let mut cmd = std::process::Command::new(bwrap);
        cmd.args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--perms", "0000", "--tmpfs", "/tmp"]);
        cmd.args(linux::NAMESPACES).args(more);
        let done =
            cmd.args(["--", "true"]).stdin(std::process::Stdio::null()).output().map_err(|e| format!("bubblewrap doesn't start: {e}"))?;
        let said = String::from_utf8_lossy(&done.stderr).trim().to_string();
        if done.status.success() { Ok(()) } else { Err(format!("bubblewrap doesn't work here ({said})")) }
    };
    if let Err(problem) = try_it(&[]) {
        return SandboxStatus::missing(problem);
    }
    let missing = match linux::version() {
        ..4 => Some("this Linux is older than 6.7, so agents can still reach your other programs and maybe the desktop, and end them"),
        4..6 => Some("this Linux is older than 6.12, so agents can still end your other programs and maybe reach the desktop"),
        6.. => None,
    };
    let full = SandboxStatus { reason: missing.map(Into::into), ..SandboxStatus::full(SandboxBackend::Bubblewrap, "Linux bubblewrap") };
    match try_it(&["--unshare-net"]) {
        Ok(()) => full,
        Err(problem) => {
            let reason = full.reason.iter().cloned().chain([problem]).collect::<Vec<_>>().join(". And ");
            SandboxStatus { supports_network_offline: false, reason: Some(reason), ..full }
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn look_up_status() -> SandboxStatus {
    SandboxStatus::missing("there is none for this system yet".into())
}

/// What a command or an agent may do.
#[derive(Debug, Clone)]
pub struct SandboxPolicy {
    mode: SandboxMode,
    folder: PathBuf,
    seal: Option<Seal>,
    /// The names under which a coding agent keeps its own things. `None` for a command.
    agent: Option<Vec<String>>,
    /// The chat that it works for.
    chat: Option<String>,
    /// Whether it can have its sign-in in the keychain of the Mac.
    keychain: bool,
    /// Ports of this computer that stay open for it, whoever listens there.
    ports: BTreeSet<u16>,
    /// Set for a Git of NB Code itself.
    git: Option<nb_core::git::Inside>,
}

/// The rules in the order in which they count: a later one overrides those before it. All paths are real ones.
#[derive(Default)]
struct Plan {
    /// Folders to write in that have hidden ones in them, for a project that is the whole home folder.
    writable_around: Vec<PathBuf>,
    /// Folders with secrets that have something in them which is needed.
    hidden_around: Vec<PathBuf>,
    /// What can be read in those.
    shown: Vec<PathBuf>,
    writable: Vec<PathBuf>,
    closed: Vec<PathBuf>,
    open: Vec<PathBuf>,
    /// What starts programs later on, outside of the sandbox.
    kept: Vec<PathBuf>,
    /// The folders around those in a Git folder, which have to stay where they are.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pinned: BTreeSet<PathBuf>,
    hidden: Vec<PathBuf>,
    /// What it can write in one of `kept` all the same: files and folders whose path begins like this.
    unlocked: Vec<PathBuf>,
    /// Its folder for temporary files, which stays for the next command of the project.
    temp: Option<PathBuf>,
    /// It has its sign-in in the keychain. It then can read and change every entry that `security` may.
    keychain: bool,
    /// Where other programs of this computer listen.
    ports: BTreeSet<u16>,
    /// By which NB Code knows what runs in here.
    marks: Vec<String>,
}

impl SandboxPolicy {
    pub fn new(mode: SandboxMode, folder: PathBuf) -> Self {
        Self { mode, folder, seal: None, agent: None, chat: None, keychain: false, ports: BTreeSet::new(), git: None }
    }

    pub fn with_seal(mut self, seal: Option<Seal>) -> Self {
        self.seal = seal;
        self
    }

    pub fn with_ports(mut self, ports: impl IntoIterator<Item = u16>) -> Self {
        self.ports.extend(ports);
        self
    }

    /// For an agent that has its sign-in in the keychain, unless there is another one.
    pub(crate) fn with_keychain(mut self, needed: bool) -> Self {
        self.keychain = needed;
        self
    }

    pub(crate) fn in_chat(mut self, chat: Option<&str>) -> Self {
        self.chat = chat.map(Into::into);
        self
    }

    /// For a coding agent as a whole, which keeps its sessions and its sign-in under these names.
    pub(crate) fn for_agent(mut self, names: &[&str]) -> Self {
        self.agent = Some(names.iter().map(|name| name.to_string()).collect());
        self
    }

    /// Puts `cmd` into the sandbox. Its folder, arguments and variables have to be set before.
    pub fn apply(&self, cmd: &mut Command) -> io::Result<()> {
        if let Some(problem) = sandbox_status().refuses(self.mode) {
            return Err(io::Error::new(ErrorKind::Unsupported, problem));
        }
        if self.mode.is_offline() && self.agent.is_some() {
            let problem = "This agent needs the internet to think, so it can't work in the Offline sandbox. Choose Workspace for this chat, or a model that NB Code runs itself";
            return Err(io::Error::new(ErrorKind::Unsupported, problem));
        }
        if !self.mode.is_active() && (self.seal.is_none() || !crate::seal::can_seal()) {
            return Ok(());
        }
        let mut plan = self.plan(cmd)?;
        if self.mode.is_active() {
            if let Some(names) = &self.agent
                && let Some(theirs) = agent_home::theirs(cmd, names, &std::env::home_dir().unwrap_or_default())
            {
                let chat = self.chat.clone().unwrap_or_else(|| self.short_name());
                plan.move_in(agent_home::move_in(cmd, names, &theirs, &chat, &self.folder, plan.keychain)?, &theirs);
            }
            for name in ["SSH_AUTH_SOCK", "SSH_AGENT_PID", "DBUS_SESSION_BUS_ADDRESS"] {
                cmd.env_remove(name);
            }
            // What was set for this command it needs. The rest comes from wherever NB Code was started.
            let given: Vec<_> = cmd.as_std().get_envs().map(|(name, _)| name.to_os_string()).collect();
            for (name, _) in std::env::vars_os().filter(|(name, _)| !given.contains(name)) {
                if self.is_secret(&name.to_string_lossy()) {
                    cmd.env_remove(name);
                }
            }
            #[cfg(target_os = "macos")]
            {
                let name = format!("nb-code-{}", self.short_name());
                plan.open.push(mac_temporary_folder(&name)?);
                cmd.env("DIRHELPER_USER_DIR_SUFFIX", name);
                plan.shown.push(mac_mktemp(cmd)?);
            }
            if let Some(temp) = &plan.temp {
                // bubblewrap puts it there.
                let temp = if cfg!(target_os = "linux") { Path::new("/tmp") } else { temp };
                // Claude Code has a name of its own for it.
                cmd.envs(["TMPDIR", "TMP", "TEMP", "CLAUDE_CODE_TMPDIR"].map(|name| (name, temp)));
                cmd.envs(CACHES.iter().map(|(name, folder)| (name, temp.join("caches").join(folder))));
                cmd.env("MAVEN_ARGS", format!("-Dmaven.repo.local={}", temp.join("caches/maven").display()));
            }
        }
        self.enforce(plan, cmd)
    }

    fn short_name(&self) -> String {
        name_of(&self.folder)
    }

    fn is_secret(&self, variable: &str) -> bool {
        let of_its_model = self.agent.is_some() && MODEL_VARIABLES.iter().any(|start| variable.starts_with(start));
        !of_its_model && SECRET_WORDS.iter().any(|word| variable.to_ascii_uppercase().contains(word))
    }

    fn plan(&self, cmd: &Command) -> io::Result<Plan> {
        let mut plan = Plan::default();
        if let Some(seal) = &self.seal {
            plan.closed = seal.closed.iter().map(|path| real(path)).collect();
            plan.open = seal.open.iter().map(|path| real(path)).collect();
        }
        if !self.mode.is_active() {
            return Ok(plan);
        }
        let own_home = std::env::home_dir().ok_or_else(|| io::Error::new(ErrorKind::NotFound, "there is no home folder"))?;
        // A command that is told of another home doesn't get to say where the keys are.
        let told_home = variable(cmd, "HOME").filter(|home| *home != own_home);
        let nb_home = nb_core::nb_home_dir();

        let temp = nb_home.join(TEMPS).join(self.short_name());
        // A link in its place would open what it leads to.
        if temp.is_symlink() {
            std::fs::remove_file(&temp)?;
        }
        std::fs::create_dir_all(&temp)?;
        // `tidy_up` looks at when it was used last.
        let _ = std::fs::File::open(&temp).and_then(|folder| folder.set_modified(SystemTime::now()));
        let project = real(&self.folder);
        plan.writable = vec![project.clone()];
        plan.open.push(real(&temp));
        let git = git_folder(&self.folder);
        if let Some(git) = &git {
            plan.keep(git, what_git_starts(git).into_iter().chain(GIT_BORROWS.iter().map(|file| git.join(file))));
        }
        let skip: Vec<PathBuf> = SECRETS
            .iter()
            .map(|secret| real(&own_home.join(secret)))
            .chain([real(&nb_home)])
            .filter(|path| path.starts_with(&project))
            .collect();
        for git in repositories_in(&project, &skip) {
            if is_folder(&git) {
                plan.keep(&project, what_git_starts(&git));
            } else {
                plan.keep(&project, [git]);
            }
        }
        plan.pinned.remove(&project);
        // In a worktree this is a file that says where the Git folder is.
        plan.kept.extend(Some(project.join(".git")).filter(|link| link.symlink_metadata().is_ok_and(|about| about.is_file())));
        // Git never makes this one here, and it would lead it to another folder. macOS keeps it from being made, and Linux
        // with one that leads nowhere else. Don't follow links or read non-files, which could hang on a FIFO or device.
        let leads_away = |stray: &PathBuf| {
            let Ok(about) = stray.symlink_metadata() else { return false };
            !about.is_file() || std::fs::read(stray).ok().as_deref() != Some(b".\n")
        };
        for stray in git.iter().map(|git| git.join("commondir")).filter(leads_away) {
            if stray.symlink_metadata().is_ok_and(|about| about.is_dir()) {
                std::fs::remove_dir_all(stray)?;
            } else {
                std::fs::remove_file(stray)?;
            }
        }
        if let Some(inside) = &self.git {
            plan.open.extend(inside.writes.iter().map(|folder| real(folder)));
            let stays = |path: &PathBuf| !inside.removes_copy || !git.iter().any(|git| path.starts_with(git.join("worktrees")));
            plan.kept.retain(stays);
            plan.pinned.retain(stays);
        }
        plan.writable.extend(git);

        let (mut agents_own, mut installed) = (Vec::new(), None::<PathBuf>);
        if let Some(names) = &self.agent {
            let told_homes: Vec<PathBuf> = AGENT_HOMES
                .iter()
                .filter(|(agent, _)| names.iter().any(|name| name == agent))
                .filter_map(|(_, var)| variable(cmd, var))
                .map(|path| real(&path))
                .collect();
            let homes = told_homes.iter().cloned().chain(names.iter().flat_map(|name| folders_of(&own_home, name)));
            agents_own = homes.map(|path| real(&path)).filter(|own| own.is_dir()).collect();
            // What an agent leaves in there, another one would run outside of the sandbox.
            plan.kept.extend(agents_own.iter().cloned());
            // Claude Code keeps the servers it starts in a file of its own.
            plan.kept.extend(names.iter().map(|name| real(&own_home.join(format!(".{name}.json")))));
            if agent_home::stays(names) {
                let parts = agents_own.iter().flat_map(|own| PARTS.iter().map(move |part| own.join(part)));
                plan.unlocked = parts.flat_map(|part| WRITTEN.iter().map(move |name| part.join(name))).collect();
            }
            // Most keep their versions in a folder that is theirs to write.
            let program = Path::new(cmd.as_std().get_program()).canonicalize().ok();
            installed = program.and_then(|program| program.parent().map(Into::into));
            let active_homes = if told_homes.is_empty() { &agents_own } else { &told_homes };
            plan.keychain = self.keychain && cfg!(target_os = "macos") && !agent_home::signs_in_without_keychain(cmd, names, active_homes);
            if plan.keychain {
                // A sign-in that was renewed goes back to where it was. A new one is of no use when the old one stays.
                plan.unlocked.push(real(&own_home.join(KEYCHAINS)).join("login.keychain-db"));
            }
        }

        let shown_to_agents = if self.agent.is_some() { SHOWN_TO_AGENTS } else { &[] };
        plan.shown = SHOWN
            .iter()
            .chain(shown_to_agents)
            .map(|part| real(&nb_home.join(part)))
            .chain(installed)
            // Codex has one there for a stranger's files.
            .chain(agents_own.iter().filter(|own| own.starts_with(&nb_home)).cloned())
            // What the person put into the messages of this chat.
            .chain(self.chat.iter().map(|chat| real(&agent_home::files_of(chat))))
            // Such as those of its helpers. They have the same history.
            .chain(git_folder(&self.folder).iter().flat_map(|git| copies_of(git)))
            .filter(|part| part.exists())
            .collect();

        let in_homes =
            [Some(&own_home), told_home.as_ref()].into_iter().flatten().flat_map(|home| SECRETS.iter().map(|secret| home.join(secret)));
        let told_nb_home = variable(cmd, "NB_CODE_HOME");
        let usual = [".claude", ".codex", ".cursor", ".grok"].map(|agent| own_home.join(agent));
        let agents = AGENT_HOMES.iter().filter_map(|(_, var)| variable(cmd, var)).chain(usual);
        let conversations = agents.flat_map(|agent| CONVERSATIONS.iter().map(move |part| agent.join(part)));
        let secrets = in_homes.chain([nb_home]).chain(told_nb_home).chain(conversations);
        let mut secrets: Vec<PathBuf> = secrets.map(|path| real(&path)).collect();
        // Tailscale keeps the state of its local service there.
        #[cfg(target_os = "macos")]
        secrets.push(real(Path::new("/Library/Tailscale")));
        // A coding agent reads its own sign-in.
        let keychains = plan.keychain.then(|| real(&own_home.join(KEYCHAINS)));
        secrets.retain(|secret| Some(secret) != keychains.as_ref() && !agents_own.iter().any(|own| secret.starts_with(own)));
        secrets.sort();
        // What is in a hidden folder is hidden with it.
        secrets.dedup_by(|inner, outer| inner.starts_with(outer));
        let needed: Vec<&PathBuf> = plan.writable.iter().chain(&plan.open).collect();
        (plan.hidden_around, plan.hidden) = secrets.into_iter().partition(|secret| needed.iter().any(|path| path.starts_with(secret)));
        (plan.writable_around, plan.writable) =
            plan.writable.into_iter().partition(|path| plan.hidden_around.iter().any(|secret| secret.starts_with(path)));
        plan.temp = Some(real(&temp));
        plan.marks = self.chat.iter().cloned().chain([self.short_name()]).collect();
        if !self.mode.is_offline() {
            plan.ports = self.ports_of_others(cmd, &agents_own, &own_home)?;
        }
        Ok(plan)
    }

    /// What `cmd` isn't let through to on this computer.
    fn ports_of_others(&self, cmd: &Command, agents_own: &[PathBuf], own_home: &Path) -> io::Result<BTreeSet<u16>> {
        const LARGEST: u64 = 1024 * 1024;
        let named = |text: &str| local_ports::named_in(text).collect::<Vec<_>>();
        let own_port = crate::shell_policy::own_port().parse().ok();
        let mut open = self.ports.clone();
        open.extend(named_around(std::env::vars_os().map(|(_, value)| value), own_port));
        if let Some(names) = &self.agent {
            // Its model, its tools and the servers it is connected to can be on this computer. An agent can't change where
            // that is written.
            open.extend(own_port);
            open.extend(cmd.as_std().get_envs().filter_map(|(_, value)| value).flat_map(|value| named(&value.to_string_lossy())));
            let read =
                |path: PathBuf| path.metadata().is_ok_and(|file| file.len() < LARGEST).then(|| std::fs::read_to_string(path).ok())?;
            let settings = agents_own.iter().flat_map(|own| ["settings.json", "config.toml", "mcp.json"].map(|file| own.join(file)));
            open.extend(settings.filter_map(read).flat_map(|text| named(&text)));
            // This one also has what was said in earlier chats.
            let all = names.iter().filter_map(|name| read(own_home.join(format!(".{name}.json"))));
            let servers = all.filter_map(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
            open.extend(servers.flat_map(|all| named(&all["mcpServers"].to_string())));
        }
        let mut others = local_ports::of_others(&real(&self.folder), &open)?;
        // A command has no key for NB Code, and no business there. The tools of an agent show their ticket.
        others.extend(own_port.filter(|port| !open.contains(port)));
        Ok(others)
    }
}

/// What the variables NB Code was started with say is on this computer, such as a proxy. They can also name NB Code itself,
/// which that doesn't open to a command.
fn named_around(values: impl IntoIterator<Item = std::ffi::OsString>, own_port: Option<u16>) -> Vec<u16> {
    let named = values.into_iter().flat_map(|value| local_ports::named_in(&value.to_string_lossy()).collect::<Vec<_>>());
    named.filter(|port| Some(*port) != own_port).collect()
}

impl Plan {
    /// Closes these files of a Git folder, and keeps the folders around them in their places.
    fn keep(&mut self, git: &Path, files: impl IntoIterator<Item = PathBuf>) {
        for file in files {
            self.pinned.extend(file.ancestors().skip(1).take_while(|folder| folder.starts_with(git)).map(Into::into));
            self.kept.push(file);
        }
    }

    /// For an agent with a folder of its own. In that of the person it only renews its sign-in.
    fn move_in(&mut self, moved: Option<Moved>, theirs: &Path) {
        let Some(moved) = moved else { return };
        self.open.push(real(&moved.own));
        self.hidden.extend(CONVERSATIONS.iter().map(|part| real(&theirs.join(part))));
        let sign_in = real(&moved.sign_in);
        if sign_in == real(theirs) {
            self.unlocked.extend(agent_home::SIGN_IN_FILES.iter().map(|file| sign_in.join(file)));
        } else {
            self.open.push(sign_in);
        }
    }
}

/// The worktrees of a repository. Any folder can be named in there, so it is one only when it has the file that Git makes
/// in it. In NB Code's own folder only those count that NB Code made.
fn copies_of(git: &Path) -> Vec<PathBuf> {
    let nb_home = real(&nb_core::nb_home_dir());
    let copies = folders_in(&git.join("worktrees")).into_iter().filter_map(|own| {
        let entry = PathBuf::from(std::fs::read_to_string(own.join("gitdir")).ok()?.trim());
        let copy = entry.parent()?.canonicalize().ok()?;
        let leads_back = own_folder_of(&copy)? == own && entry.file_name()? == ".git";
        let is_ours = !copy.starts_with(&nb_home) || copy.strip_prefix(nb_home.join("worktrees")).is_ok_and(|name| name != Path::new(""));
        (leads_back && is_ours && !nb_home.starts_with(&copy)).then_some(copy)
    });
    copies.collect()
}

/// Where Git has what belongs to the worktree at `copy`. That is written in a file there.
fn own_folder_of(copy: &Path) -> Option<PathBuf> {
    let entry = copy.join(".git");
    let link = entry.symlink_metadata().ok()?.is_file().then(|| std::fs::read_to_string(&entry).ok())??;
    copy.join(link.strip_prefix("gitdir:")?.trim()).canonicalize().ok()
}

/// The Git folder that a command in `dir` writes to when it commits. A file can point to any folder, so for a worktree it
/// counts only when Git has written down the way back. A link can too, and Git never makes one.
fn git_folder(dir: &Path) -> Option<PathBuf> {
    let top = dir.canonicalize().ok()?.ancestors().find(|dir| dir.join(".git").symlink_metadata().is_ok())?.to_path_buf();
    let entry = top.join(".git");
    let kind = entry.symlink_metadata().ok()?;
    if kind.is_dir() {
        return Some(entry);
    }
    let own = own_folder_of(&top)?;
    let back = own.join(std::fs::read_to_string(own.join("gitdir")).ok()?.trim()).canonicalize().ok()?;
    let common = own.parent().filter(|folder| folder.ends_with("worktrees"))?.parent()?;
    (back == entry).then(|| common.into())
}

/// Whether there is a folder, and no link to one: an agent can lead that anywhere.
fn is_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|about| about.is_dir())
}

/// The folders in this one, without links.
fn folders_in(folder: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(folder).ok().filter(|_| is_folder(folder)).into_iter().flatten().flatten();
    all.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).map(|entry| entry.path()).collect()
}

/// What in a Git folder makes a later `git status` start a program, also by leading it to another folder.
fn what_git_starts(git: &Path) -> Vec<PathBuf> {
    // A submodule has a Git folder of its own in there, below its name, which can have slashes in it.
    let mut whole = vec![git.to_path_buf()];
    let mut look = folders_in(&git.join("modules"));
    while let Some(folder) = look.pop() {
        let is_one = folder.join("HEAD").symlink_metadata().is_ok();
        let has_none = |inner: &PathBuf| is_one && ["hooks", "logs", "objects", "refs"].iter().any(|name| inner.ends_with(name));
        look.extend(folders_in(&folder).into_iter().filter(|inner| !has_none(inner)));
        whole.extend(is_one.then_some(folder));
    }
    let copies = folders_in(&git.join("worktrees"));
    let copies =
        copies.iter().flat_map(|own| ["commondir", "gitdir", "config.worktree", "config.worktree.lock"].map(|file| own.join(file)));
    whole.iter().flat_map(|git| GIT_STARTS.iter().map(move |file| git.join(file))).chain(copies).collect()
}

/// The `.git` of each repository inside of a project, as far as they are there already. There is no limit, because an agent
/// could make as many folders as it takes to reach one. What was installed or built, or is hidden from the agent, isn't looked at.
fn repositories_in(folder: &Path, skip: &[PathBuf]) -> Vec<PathBuf> {
    let (mut found, mut look) = (Vec::new(), vec![folder.to_path_buf()]);
    while let Some(at) = look.pop() {
        for entry in std::fs::read_dir(&at).into_iter().flatten().flatten() {
            let (name, kind, path) = (entry.file_name(), entry.file_type(), entry.path());
            if name == ".git" {
                found.extend((at != folder).then_some(path));
            } else if kind.is_ok_and(|kind| kind.is_dir())
                && !["node_modules", "target", ".venv"].iter().any(|big| name == *big)
                && !skip.contains(&path)
            {
                look.push(path);
            }
        }
    }
    found
}

/// For what is kept for the project in `folder`.
pub(crate) fn name_of(folder: &Path) -> String {
    hex::encode(Sha256::digest(real(folder).as_os_str().as_encoded_bytes()))[..12].into()
}

/// Where the sandbox of `folder` keeps its writable temporary folder on this computer.
#[cfg(test)]
pub(crate) fn temp_folder(folder: &Path) -> PathBuf {
    nb_core::nb_home_dir().join(TEMPS).join(name_of(folder))
}

/// The name of a service that there is none of. The rules of the sandbox around a program allow it.
#[cfg(target_os = "macos")]
fn mark(name: &str) -> String {
    format!("dev.nb-code.sandbox.{name}")
}

/// Whether a program is in the sandbox of this chat, or of the project with this `name_of`. No program can change that.
pub(crate) fn is_in(pid: i32, name: &str) -> bool {
    is_in_any(pid, &[name])
}

#[cfg(target_os = "macos")]
pub(crate) fn is_in_any(pid: i32, names: &[impl AsRef<str>]) -> bool {
    unsafe extern "C" {
        fn sandbox_check(pid: libc::pid_t, operation: *const libc::c_char, filter: libc::c_int, ...) -> libc::c_int;
    }
    const GLOBAL_NAME: libc::c_int = 2;
    let allows = |name: &str| {
        let name = std::ffi::CString::new(mark(name)).unwrap_or_default();
        // SAFETY: both end with a zero, and the call only answers.
        unsafe { sandbox_check(pid, c"mach-lookup".as_ptr(), GLOBAL_NAME, name.as_ptr()) == 0 }
    };
    // A program in no sandbox may ask for everything.
    !allows("none") && names.iter().any(|name| allows(name.as_ref()))
}

/// An empty folder that is mounted for it.
#[cfg(target_os = "linux")]
fn mark(name: &str) -> PathBuf {
    Path::new("/run/nb-code").join(name)
}

#[cfg(target_os = "linux")]
pub(crate) fn is_in_any(pid: i32, names: &[impl AsRef<str>]) -> bool {
    let Ok(mounts) = std::fs::read_to_string(format!("/proc/{pid}/mountinfo")) else { return false };
    names.iter().any(|name| mounts.contains(&format!(" {} ", mark(name.as_ref()).display())))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn is_in_any(_: i32, _: &[impl AsRef<str>]) -> bool {
    false
}

/// Puts a Git that NB Code starts into the sandbox of the agents whose files it reads and writes.
pub fn for_git(git: &mut Command, inside: &nb_core::git::Inside) -> io::Result<()> {
    let nb_core::outside::Sandbox { folder, mode, ports } = inside.sandbox.clone();
    let mode = if inside.is_online { mode } else { SandboxMode::WorkspaceWriteOffline };
    let policy = SandboxPolicy { git: Some(inside.clone()), ..SandboxPolicy::new(mode, folder) };
    policy.with_ports(ports).apply(git)
}

/// Removes the temporary files of projects where nothing ran for a week, and what Git didn't need for as long.
pub fn tidy_up() {
    let week_ago = SystemTime::now() - Duration::from_secs(7 * 24 * 60 * 60);
    let folders =
        [TEMPS, nb_core::git::HOOK_FOLDERS, nb_core::git::own_repository::FOLDER].map(|folder| nb_core::nb_home_dir().join(folder));
    for folder in folders.into_iter().flat_map(std::fs::read_dir).flatten().flatten() {
        if folder.metadata().and_then(|data| data.modified()).is_ok_and(|used| used < week_ago)
            && let Err(problem) = std::fs::remove_dir_all(folder.path())
        {
            tracing::warn!("could not remove old temporary files: {problem}");
        }
    }
}

/// Where a coding agent keeps its things.
fn folders_of(home: &Path, name: &str) -> Vec<PathBuf> {
    let places = [".config", ".local/share", ".local/state"].map(|place| home.join(place).join(name));
    std::iter::once(home.join(format!(".{name}"))).chain(places).collect()
}

/// A variable that holds a path, as the command will see it.
fn variable(cmd: &Command, name: &str) -> Option<PathBuf> {
    let own = cmd.as_std().get_envs().find(|(key, _)| *key == name).map(|(_, value)| value.map(Into::into));
    own.unwrap_or_else(|| std::env::var_os(name)).filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// The path without links in it, also for what isn't there yet.
fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => real(parent).join(name),
        _ => path.into(),
    })
}

/// What an agent in the sandbox hears when it wants to see or use a desktop.
pub const NO_DESKTOP: &str = "This chat works in a sandbox, and a desktop is outside of it. Web pages still work. If the task needs it, say so: only the person can turn the sandbox off for this chat, with Sandbox under the message box.";

/// Says why a command failed when the sandbox may be the reason. Agents otherwise try the same thing in other ways.
pub(crate) fn hint(mode: SandboxMode, said: &str) -> Option<&'static str> {
    let says = |words: &[&str]| words.iter().any(|words| said.contains(words));
    if !mode.is_active() {
        None
    } else if says(&["sandbox_apply", "No usable sandbox"]) {
        // Such as `swift build` or a browser that tests start.
        Some(
            "This chat runs in a sandbox, and no other one starts inside of it. Turn off the tool's own, such as with `swift build --disable-sandbox`, or `--no-sandbox` for Chromium.",
        )
    } else if says(&["LogStoreManifest.plist", "xcodebuild: error:"]) {
        Some(
            "This chat runs in a sandbox, and Xcode doesn't build in it, because it writes in folders of all projects. `swift build --disable-sandbox` works. If the task needs Xcode, say so: only the person can turn the sandbox off, with Sandbox under the message box.",
        )
    } else if says(&["failed to sign the data", "failed to write commit object"]) {
        Some(
            "This chat runs in a sandbox, and the person's keys for signing are outside of it. Commit with `git commit --no-gpg-sign` and say in your reply that the commit isn't signed. NB Code signs what the person commits or merges in the app.",
        )
    } else if !mode.is_offline()
        && says(&["Permission denied (publickey", "could not read Username", "Host key verification failed", "gh auth login"])
    {
        Some(
            "This chat runs in a sandbox, and the person's sign-ins are outside of it, so `git push` and `gh` don't work here. Commit your work. NB Code pushes it when you open or update a pull request with the tool `nb_pull_request_act`, or the person does it under Changes.",
        )
    } else if mode.is_offline() {
        let refused = ["Operation not permitted", "Permission denied", "Read-only file system"];
        let cut_off = ["resolve host", "Network is unreachable", "nodename nor servname", "ENOTFOUND", "name resolution"];
        (says(&refused) || says(&cut_off)).then_some(
            "This chat runs in the Offline sandbox: no network, no keys, and writing only in the project and $TMPDIR. If the task needs more, say so: only the person can change it, with Sandbox under the message box.",
        )
    } else {
        says(&["Operation not permitted", "Permission denied", "Read-only file system", "EPERM", "EACCES"]).then_some(
            "This chat runs in a sandbox: no keys such as ~/.ssh, writing only in the project and $TMPDIR, and none of the programs that already listen on this computer. Git's settings and hooks stay as they are. If the task needs more, say so: only the person can change it, with Sandbox under the message box. A local database needs its port under Local ports there.",
        )
    }
}

#[cfg(target_os = "macos")]
impl SandboxPolicy {
    fn enforce(&self, plan: Plan, cmd: &mut Command) -> io::Result<()> {
        let inner = cmd.as_std();
        let mut wrapped = Command::new(SEATBELT);
        wrapped.arg("-p").arg(self.profile(&plan)).arg(inner.get_program()).args(inner.get_args());
        for (name, value) in inner.get_envs() {
            match value {
                Some(value) => wrapped.env(name, value),
                None => wrapped.env_remove(name),
            };
        }
        if let Some(folder) = inner.get_current_dir() {
            wrapped.current_dir(folder);
        }
        *cmd = wrapped;
        Ok(())
    }

    /// The last rule that fits decides.
    fn profile(&self, plan: &Plan) -> String {
        // Closed to begin with: a list of what is dangerous would never be complete. A folder that is only sealed isn't.
        let mut rules = String::from(if self.mode.is_active() { MAC_BASE } else { "(version 1)\n(allow default)\n" });
        let mut rule = |verb: &str, what: &str, paths: &[PathBuf]| {
            for path in paths {
                rules.push_str(&format!("({verb} (subpath {}))\n", quoted(path)));
                if !what.is_empty() {
                    rules.push_str(&format!("({what} (path-ancestors {}))\n", quoted(path)));
                }
            }
        };
        // Otherwise a folder could be moved away together with the one it is in.
        const STAYS: &str = "deny file-write-unlink";
        if self.mode.is_active() {
            rule("allow file-write*", "", &plan.writable_around);
            rule("deny file-read* file-write*", "", &plan.hidden_around);
            rule("allow file-read*", "allow file-read-metadata", &plan.shown);
            rule("allow file-read* file-write*", "allow file-read-metadata", &plan.writable);
        }
        rule("deny file-write*", STAYS, &plan.closed);
        rule("allow file-read* file-write*", "allow file-read-metadata", &plan.open);
        rule("deny file-write*", STAYS, &plan.kept);
        rule("deny file-read* file-write*", STAYS, &plan.hidden);
        if self.mode.is_active() {
            rules.push_str(MAC_DEVICES);
            for name in &plan.marks {
                rules.push_str(&format!("(allow mach-lookup (global-name {}))\n", quoted(Path::new(&mark(name)))));
            }
            // With a link in the place of a folder, the next command could write where that leads.
            for folder in [&plan.writable_around, &plan.writable, &plan.open].into_iter().flatten() {
                let stays = [("literal", folder), ("path-ancestors", folder)].map(|(which, path)| format!("({which} {})", quoted(path)));
                rules.push_str(&format!("(deny file-write-unlink {})\n", stays.join(" ")));
            }
            for path in &plan.unlocked {
                rules.push_str(&format!("(allow file-read* file-write* (prefix {}))\n", quoted(path)));
            }
            if plan.keychain {
                rules.push_str(MAC_KEYCHAIN);
            }
            let sockets: Vec<PathBuf> = [&plan.writable_around, &plan.writable, &plan.open].into_iter().flatten().cloned().collect();
            rules.push_str(&self.connections(&sockets, &plan.ports));
        }
        rules
    }

    /// Programs outside do what they are told through a socket, such as Docker or a terminal.
    fn connections(&self, writable: &[PathBuf], ports: &BTreeSet<u16>) -> String {
        let own = |way: &str| writable.iter().map(|path| format!(" ({way} unix-socket (subpath {}))", quoted(path))).collect::<String>();
        if self.mode.is_offline() {
            return format!("(allow network*{}{})\n", own("local"), own("remote"));
        }
        let names = "(literal \"/private/var/run/mDNSResponder\") (literal \"/private/var/run/syslog\")";
        // Every address of this computer is `localhost` here.
        let ports: String = ports.iter().map(|port| format!("(deny network-outbound (remote ip \"localhost:{port}\"))\n")).collect();
        format!(
            "{MAC_NETWORK}(allow network*)\n(deny network-outbound (remote unix-socket))\n(allow network-outbound {names}{})\n{ports}",
            own("remote")
        )
    }
}

/// What every program needs. All else is closed, such as the settings of other apps, the screen, the clipboard and what
/// starts programs. A service is only in here when a tool didn't work without it.
#[cfg(target_os = "macos")]
const MAC_BASE: &str = r#"(version 1)
(deny default)
(allow process-exec process-fork)
(allow signal process-info* mach-priv-task-port (target same-sandbox))
(allow sysctl-read)
(allow system-socket)
(allow pseudo-tty)
(allow ipc-posix-sem)
(allow ipc-posix-shm*)
(allow user-preference-read)
(allow iokit-open (iokit-registry-entry-class "RootDomainUserClient"))
(allow file-read* file-ioctl (subpath "/"))
(allow mach-lookup
    (global-name "com.apple.FSEvents")
    (global-name "com.apple.PowerManagement.control")
    (global-name "com.apple.bsd.dirhelper")
    (global-name "com.apple.cfprefsd.agent")
    (global-name "com.apple.cfprefsd.daemon")
    (global-name "com.apple.logd")
    (global-name "com.apple.system.DirectoryService.libinfo_v1")
    (global-name "com.apple.system.logger")
    (global-name "com.apple.system.notification_center")
    (global-name "com.apple.system.opendirectoryd.libinfo")
    (global-name "com.apple.system.opendirectoryd.membership"))
"#;

/// Names of other computers, and whether their certificates are good.
#[cfg(target_os = "macos")]
const MAC_NETWORK: &str = r#"(allow mach-lookup
    (global-name "com.apple.SystemConfiguration.DNSConfiguration")
    (global-name "com.apple.SystemConfiguration.configd")
    (global-name "com.apple.TrustEvaluationAgent")
    (global-name "com.apple.networkd")
    (global-name "com.apple.ocspd")
    (global-name "com.apple.trustd")
    (global-name "com.apple.trustd.agent"))
"#;

#[cfg(target_os = "macos")]
const MAC_KEYCHAIN: &str = "(allow mach-lookup (global-name \"com.apple.SecurityServer\") (global-name \"com.apple.securityd.xpc\"))\n";

/// A terminal is somebody else's, also to read what is typed there, unless a command of the sandbox opened it.
#[cfg(target_os = "macos")]
const MAC_DEVICES: &str = r##"(allow file-write* (literal "/dev/null") (literal "/dev/zero") (literal "/dev/ptmx") (literal "/dev/dtracehelper") (literal "/dev/tty") (regex #"^/dev/fd/"))
(deny file-read* file-write* file-ioctl (regex #"^/dev/ttys"))
(allow file-read* file-write* file-ioctl (require-all (regex #"^/dev/ttys") (extension "com.apple.sandbox.pty")))
"##;

/// A plain `mktemp` writes where every program of the person does.
#[cfg(target_os = "macos")]
const MKTEMP: &str = r#"() { case "$*" in *XXX*|*-p*) command mktemp "$@";; *) command mktemp -p "$TMPDIR" "$@";; esac; }"#;

/// Makes this a function of every shell that `cmd` starts. bash and `sh` take them from the environment, and zsh reads a
/// file in the folder that this returns.
#[cfg(target_os = "macos")]
fn mac_mktemp(cmd: &mut Command) -> io::Result<PathBuf> {
    const REST: &str = "if [ -n \"$NB_CODE_ZDOTDIR\" ]; then ZDOTDIR=$NB_CODE_ZDOTDIR; else unset ZDOTDIR; fi
[ ! -f \"${ZDOTDIR:-$HOME}/.zshenv\" ] || . \"${ZDOTDIR:-$HOME}/.zshenv\"
";
    let folder = nb_core::nb_home_dir().join("sandbox-shell");
    let text = format!("mktemp{MKTEMP}\n{REST}");
    let file = folder.join(".zshenv");
    if std::fs::read_to_string(&file).ok().as_ref() != Some(&text) {
        std::fs::create_dir_all(&folder)?;
        // Another shell can read it at the same moment.
        let draft = folder.join(nb_core::new_id("new"));
        std::fs::write(&draft, text)?;
        std::fs::rename(draft, &file)?;
    }
    if let Some(theirs) = variable(cmd, "ZDOTDIR") {
        cmd.env("NB_CODE_ZDOTDIR", theirs);
    }
    cmd.env("ZDOTDIR", &folder).env("BASH_FUNC_mktemp%%", MKTEMP);
    Ok(real(&folder))
}

/// Swift and others ask the system for a folder and don't look at `$TMPDIR`. With this name in the environment they get one
/// of their own in it. Apple's own programs don't look at that either, so `mktemp` needs its `-p`.
#[cfg(target_os = "macos")]
fn mac_temporary_folder(name: &str) -> io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let mut path = vec![0u8; 1024];
    // SAFETY: the size is that of the buffer, and the system ends what it writes there with a zero.
    unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, path.as_mut_ptr().cast(), path.len()) };
    let path = std::ffi::CStr::from_bytes_until_nul(&path).ok().and_then(|path| path.to_str().ok()).filter(|path| !path.is_empty());
    let folder = real(Path::new(path.ok_or_else(|| io::Error::new(ErrorKind::NotFound, "this Mac names no folder for temporary files"))?));
    let own = folder.join(name);
    // Other programs of the person write around it, but none in the sandbox.
    if !is_folder(&own) {
        match std::fs::DirBuilder::new().mode(0o700).create(&own) {
            Ok(()) => {}
            Err(problem) if problem.kind() == ErrorKind::AlreadyExists && is_folder(&own) => {}
            Err(problem) => return Err(problem),
        }
    }
    Ok(own)
}

#[cfg(target_os = "macos")]
fn quoted(path: &Path) -> String {
    format!("\"{}\"", path.display().to_string().replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(target_os = "linux")]
impl SandboxPolicy {
    fn enforce(&self, plan: Plan, cmd: &mut Command) -> io::Result<()> {
        let bwrap = linux::bwrap().ok_or_else(|| io::Error::new(ErrorKind::NotFound, "bubblewrap is not installed any more"))?;
        let inner = cmd.as_std();
        let mut wrapped = Command::new(bwrap);
        let mut mounts = linux::Mounts::new(&mut wrapped)?;
        if let Some(temp) = &plan.temp {
            mounts.cmd.args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]);
            mounts.bind_to("--bind", temp, Path::new("/tmp"));
            // Services listen there that start programs outside of the sandbox.
            mounts.hide("0555", &["/run".into()]);
            mounts.bind("--ro-bind", &linux::NEEDED_FROM_RUN.map(PathBuf::from));
            plan.marks.iter().for_each(|name| mounts.cover("0555", &mark(name)));
            mounts.bind("--bind", &plan.writable_around);
            mounts.hide("0555", &plan.hidden_around);
            mounts.show(&plan.shown);
            mounts.bind("--bind", &plan.writable);
            mounts.cmd.args(linux::NAMESPACES);
            if self.mode.is_offline() {
                mounts.cmd.arg("--unshare-net");
            }
            linux::hold_places(&real(&self.folder), &plan.kept);
        } else {
            mounts.cmd.args(["--dev-bind", "/", "/"]);
        }
        mounts.bind("--ro-bind", &plan.closed);
        mounts.bind("--bind", &plan.open);
        // What something is mounted on can't be moved away.
        let is_closed = |folder: &PathBuf| plan.closed.iter().any(|closed| folder.starts_with(closed));
        let pinned: Vec<PathBuf> = plan.pinned.iter().filter(|folder| !is_closed(folder)).cloned().collect();
        // What Git knows about another copy goes with it, at any moment, and with the last one the folder around them. Whoever
        // could take it away to have it left out here could as well make a new copy now, which isn't in the plan either.
        let (copies, own) = (git_folder(&self.folder).map(|git| git.join("worktrees")), own_folder_of(&real(&self.folder)));
        let may_go = |path: &&PathBuf| {
            // Git has a lock only while it writes. Once it is gone, nothing takes the place of the settings any more.
            let is_lock = path.extension().is_some_and(|end| end == "lock");
            let is_about_copies = copies.as_ref().is_some_and(|copies| path.starts_with(copies));
            is_lock || is_about_copies && !own.as_ref().is_some_and(|own| path.starts_with(own) || own.starts_with(path))
        };
        for (how, how_if_there, paths) in [("--bind", "--bind-try", &pinned), ("--ro-bind", "--ro-bind-try", &plan.kept)] {
            let (theirs, stays): (Vec<&PathBuf>, Vec<&PathBuf>) = paths.iter().partition(may_go);
            mounts.bind(how, &stays.into_iter().cloned().collect::<Vec<_>>());
            mounts.bind(how_if_there, &theirs.into_iter().cloned().collect::<Vec<_>>());
        }
        mounts.bind("--bind", &linux::beginning_like(&plan.unlocked));
        mounts.hide("0000", &plan.hidden);
        let look = plan.temp.is_some().then(|| mounts.look_at_them(&plan.hidden_around)).transpose()?;
        let mut deferred_env = Vec::new();
        for (name, value) in inner.get_envs() {
            match value {
                // These would already count for bubblewrap itself, and for the shell that checks mounts.
                Some(value) if linux::LOADS_CODE.iter().any(|start| name.as_encoded_bytes().starts_with(start.as_bytes())) => {
                    if look.is_some() {
                        let mut pair = name.to_os_string();
                        pair.push("=");
                        pair.push(value);
                        deferred_env.push(pair);
                    } else {
                        wrapped.arg("--setenv").arg(name).arg(value);
                    }
                }
                Some(value) => {
                    wrapped.env(name, value);
                }
                None => {
                    wrapped.env_remove(name);
                }
            }
        }
        if let Some(folder) = inner.get_current_dir() {
            wrapped.arg("--chdir").arg(real(folder)).current_dir(folder);
        }
        wrapped.arg("--").args(look.into_iter().flatten());
        if !deferred_env.is_empty() {
            wrapped.arg("/usr/bin/env").arg("--").args(deferred_env);
        }
        wrapped.arg(inner.get_program()).args(inner.get_args());
        if self.mode.is_active() {
            linux::leave_others_alone(&mut wrapped, &plan.ports)?;
            linux::no_side_doors(&mut wrapped);
        }
        *cmd = wrapped;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use nb_core::inside::place_to_write_in;
    use std::ffi::OsString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::PermissionsExt;

    /// Without a user namespace, `/proc` would lead to the files of the programs outside.
    pub const NAMESPACES: [&str; 4] = ["--unshare-user", "--unshare-ipc", "--cap-drop", "ALL"];

    /// The rest of `/run` is where services listen. This has the names of other computers and, on NixOS, the programs.
    pub const NEEDED_FROM_RUN: [&str; 5] =
        ["/run/systemd/resolve", "/run/NetworkManager", "/run/resolvconf", "/run/current-system", "/run/opengl-driver"];

    /// Variables with which the system loads code into a program as it starts.
    pub const LOADS_CODE: &[&str] = &["LD_", "GLIBC_TUNABLES", "GCONV_PATH", "LOCPATH", "NLSPATH"];

    /// Not looked for in `PATH`, where a project can put a program of its own.
    pub fn bwrap() -> Option<&'static Path> {
        ["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap", "/run/current-system/sw/bin/bwrap"]
            .iter()
            .map(Path::new)
            .find(|path| path.is_file())
    }

    /// The devices that bubblewrap brings along with `--dev`.
    const DEVICES: [&str; 6] = ["null", "zero", "full", "random", "urandom", "tty"];
    /// bubblewrap takes no more words than this.
    const MOST: usize = 9000;

    /// What bubblewrap is told to mount. It finds everything by its name and follows links, and an earlier command of the
    /// agent can put one in the way at any moment. So a shell in the sandbox compares what is there with what was meant,
    /// before the program starts.
    pub struct Mounts<'a> {
        pub cmd: &'a mut Command,
        /// Of the whole computer: which file system, which folder of it, and where that is.
        all: Vec<(String, PathBuf, PathBuf)>,
        meant: Vec<Vec<u8>>,
    }

    impl<'a> Mounts<'a> {
        pub fn new(cmd: &'a mut Command) -> io::Result<Self> {
            let listed = std::fs::read("/proc/self/mountinfo")?;
            let all = listed.split(|byte| *byte == b'\n').filter_map(|line| {
                let mut words = line.split(|byte| *byte == b' ').skip(2);
                Some((String::from_utf8(words.next()?.into()).ok()?, plain(words.next()?), plain(words.next()?)))
            });
            let mut mounts = Self { cmd, all: all.collect(), meant: Vec::new() };
            mounts.meant = mounts.all.iter().map(|(system, folder, at)| line(system, folder, at)).collect();
            for device in DEVICES.map(|name| Path::new("/dev").join(name)) {
                mounts.mean(&device, &device);
            }
            mounts.meant.push(line("tmpfs", Path::new("/"), Path::new("/dev")));
            Ok(mounts)
        }

        fn mean(&mut self, from: &Path, to: &Path) {
            let around = self.all.iter().filter(|(_, _, at)| from.starts_with(at));
            // Of two in the same place the later one counts.
            if let Some((system, folder, at)) = around.max_by_key(|(_, _, at)| at.components().count()) {
                let inside = from.strip_prefix(at).unwrap_or(from);
                self.meant.push(line(system, &folder.join(inside).components().collect::<PathBuf>(), to));
            }
        }

        /// Leaves out what is a link by now.
        pub fn bind(&mut self, how: &str, paths: &[PathBuf]) {
            for path in paths.iter().filter(|path| path.canonicalize().is_ok_and(|real| real == **path)) {
                self.bind_to(how, path, path);
            }
        }

        /// What is only there to read may be removed at any moment, such as the copy of a helper that has ended. When bubblewrap
        /// hasn't got there yet, it goes on without. Afterwards the folder has the name under which NB Code put it aside, and
        /// once it is deleted the kernel adds a word to that.
        pub fn show(&mut self, paths: &[PathBuf]) {
            let before = self.meant.len();
            self.bind("--ro-bind-try", paths);
            for path in paths {
                self.mean(&nb_core::git::put_aside(path), path);
            }
            for at in before..self.meant.len() {
                let mut words = self.meant[at].splitn(3, |byte| *byte == b' ');
                if let (Some(system), Some(folder), Some(place)) = (words.next(), words.next(), words.next()) {
                    let gone = [system, &[folder, b"//deleted"].concat(), place].join(&b' ');
                    self.meant.push(gone);
                }
            }
        }

        pub fn bind_to(&mut self, how: &str, from: &Path, to: &Path) {
            self.cmd.arg(how).arg(from).arg(to);
            self.mean(from, to);
        }

        /// With an empty folder.
        pub fn cover(&mut self, rights: &str, path: &Path) {
            self.cmd.args(["--perms", rights, "--tmpfs"]).arg(path);
            self.meant.push(line("tmpfs", Path::new("/"), path));
        }

        pub fn hide(&mut self, rights: &str, paths: &[PathBuf]) {
            for path in paths.iter().filter(|path| path.exists()) {
                if path.is_dir() {
                    self.cover(rights, path);
                } else {
                    self.bind_to("--ro-bind", Path::new("/dev/null"), path);
                }
            }
        }

        /// The words before the program, for that shell. Nothing may be mounted over a folder in `hidden` later on.
        pub fn look_at_them(self, hidden: &[PathBuf]) -> io::Result<Vec<OsString>> {
            let around: BTreeSet<&Path> = hidden.iter().flat_map(|path| path.ancestors()).collect();
            let around = around.into_iter().map(|path| [b"around ", &*escaped(path)].concat());
            let hidden = hidden.iter().map(|path| [b"hidden ", &*escaped(path)].concat());
            let all: Vec<_> = self.meant.into_iter().chain(around).chain(hidden).collect::<BTreeSet<_>>().into_iter().collect();
            let use_awk = Path::new("/usr/bin/awk").is_file();
            // Prefix chunks with `:` when using awk so a path containing `=` is never treated as a variable assignment.
            let prefix = if use_awk { &b":"[..] } else { &b""[..] };
            // One word can't have more than 128 KB.
            let parts: Vec<OsString> = all
                .chunks(20)
                .map(|lines| {
                    let mut word = prefix.to_vec();
                    for line in lines {
                        word.extend_from_slice(line);
                        word.push(b'\n');
                    }
                    OsString::from_vec(word)
                })
                .collect();
            if self.cmd.as_std().get_args().len() > MOST {
                let problem = "This project has more Git repositories inside of it than the sandbox can hold. Choose a smaller folder";
                return Err(io::Error::other(problem));
            }
            let (script, stop) = if use_awk { (LOOK_AWK, ":") } else { (LOOK, "--") };
            let start = ["/bin/sh", "-c", script, "sh"].map(OsString::from);
            Ok(start.into_iter().chain(parts).chain([OsString::from(stop)]).collect())
        }
    }

    pub const LOOK_AWK: &str = r#"
changed() {
  echo "The sandbox was not built, because something in the project changed at that moment. Try again." >&2
  exit 125
}
LC_ALL=C AWKPATH= AWKLIBPATH= /usr/bin/awk '
BEGIN {
  for (i = 1; i < ARGC; i++) {
    arg = ARGV[i]
    ARGV[i] = ""
    if (done) continue
    if (arg == ":") { done = 1; continue }
    sub(/^:/, "", arg)
    n = split(arg, lines, "\n")
    for (j = 1; j <= n; j++) if (lines[j] != "") meant[lines[j]] = 1
  }
  ARGV[ARGC] = "/proc/self/mountinfo"
  ARGC++
  over = 0
  bad = 0
}
{
  if ($0 ~ / - (proc|devpts|mqueue) /) next
  key = $3 " " $4 " " $5
  if (key in meant) {
    if (over && (("around " $5) in meant)) bad = 1
  } else if (("tmpfs " $4 " " $5) in meant) {
    if ($0 !~ / - tmpfs tmpfs /) bad = 1
    if (("hidden " $5) in meant) over = 1
  } else {
    bad = 1
  }
}
END { if (bad) exit 125 }
' -- "$@" || changed
while [ "$1" != : ]; do shift; done
shift
exec "$@"
"#;

    pub const LOOK: &str = r#"
IFS=' '
nl='
'
meant=$nl
while [ "$1" != -- ]; do meant=$meant$1; shift; done
shift
changed() {
  echo "The sandbox was not built, because something in the project changed at that moment. Try again." >&2
  exit 125
}
over=
while read -r _ _ system folder at how; do
  case $how in *" - proc "* | *" - devpts "* | *" - mqueue "*) continue ;; esac
  case $meant in
    *"$nl$system $folder $at$nl"*) case $over$meant in over*"${nl}around $at$nl"*) changed ;; esac ;;
    *"${nl}tmpfs $folder $at$nl"*)
      case $how in *" - tmpfs tmpfs "*) ;; *) changed ;; esac
      case $meant in *"${nl}hidden $at$nl"*) over=over ;; esac ;;
    *) changed ;;
  esac
done < /proc/self/mountinfo
exec "$@"
"#;

    fn line(system: &str, folder: &Path, at: &Path) -> Vec<u8> {
        [system.as_bytes(), &escaped(folder), &escaped(at)].join(&b' ')
    }

    /// The way the kernel writes a path in that list.
    fn escaped(path: &Path) -> Vec<u8> {
        let written = |byte: &u8| match byte {
            b' ' | b'\t' | b'\n' | b'\\' => format!("\\{byte:03o}").into_bytes(),
            _ => vec![*byte],
        };
        path.as_os_str().as_bytes().iter().flat_map(written).collect()
    }

    fn plain(word: &[u8]) -> PathBuf {
        let (mut path, mut rest) = (Vec::new(), word);
        while let Some((first, more)) = rest.split_first() {
            let code = (*first == b'\\').then_some(more).and_then(|more| std::str::from_utf8(more.get(..3)?).ok());
            let code = code.and_then(|code| u8::from_str_radix(code, 8).ok());
            path.push(code.unwrap_or(*first));
            rest = if code.is_some() { &more[3..] } else { more };
        }
        OsString::from_vec(path).into()
    }

    /// bubblewrap can only protect what is there, so what Git looks for in its folder is made where it is missing. All of it
    /// says what Git does without it. It stays: once it was removed, what still runs in the sandbox could make its own.
    pub fn hold_places(project: &Path, kept: &[PathBuf]) {
        for path in kept.iter().filter(|path| path.symlink_metadata().is_err()) {
            let Some(git) = path.ancestors().skip(1).find(|folder| folder.join("HEAD").exists()) else { continue };
            // A link that comes by now leads nowhere outside.
            let top = if git.starts_with(project) { project } else { git };
            let make = |path: &Path| place_to_write_in(top, path.strip_prefix(top).unwrap_or(path));
            let made = match path.strip_prefix(git).unwrap_or(path).to_str().unwrap_or_default() {
                // Makes the folder, and then nothing in it.
                "hooks" => make(&path.join("none")).map(|_| true),
                "commondir" => make(path).and_then(|file| file.write(b".\n", || true)),
                "config.worktree" | "objects/info/alternates" | "objects/info/http-alternates" => {
                    make(path).and_then(|file| file.write(b"", || true))
                }
                _ => continue,
            };
            // An agent that puts a link in the way must not keep the next command from running.
            if let Err(problem) = made {
                tracing::warn!("{} could not be made before a command: {problem}", path.display());
            }
        }
    }

    /// What is there whose path begins like one of these.
    pub fn beginning_like(starts: &[PathBuf]) -> Vec<PathBuf> {
        let there = |start: &PathBuf| {
            let (folder, name) = (start.parent()?.to_path_buf(), start.file_name()?.to_string_lossy().into_owned());
            let entries = std::fs::read_dir(folder).ok()?.flatten();
            Some(entries.filter(move |entry| entry.file_name().to_string_lossy().starts_with(&name)).map(|entry| entry.path()))
        };
        starts.iter().filter_map(there).flatten().collect()
    }

    // The same numbers on every processor since they were added.
    const CREATE_RULESET: libc::c_long = 444;
    const ADD_RULE: libc::c_long = 445;
    const RESTRICT_SELF: libc::c_long = 446;
    const CONNECT: u64 = 0b10;
    const PORT_RULE: libc::c_long = 2;
    const SCOPES: u64 = 0b11;
    /// The rules are for a port on any computer, and without these two there is no web.
    const WEB: [u16; 2] = [80, 443];

    fn checked(answer: libc::c_long) -> io::Result<i32> {
        if answer < 0 { Err(io::Error::last_os_error()) } else { Ok(answer as i32) }
    }

    /// What this Linux can do of `leave_others_alone`: ports since 6.7, and the rest since 6.12.
    pub fn version() -> i32 {
        // SAFETY: with this flag the call reads no memory and answers with the version.
        let version = unsafe { libc::syscall(CREATE_RULESET, std::ptr::null::<libc::c_void>(), 0usize, 1u32) };
        // A bubblewrap that gets its rights from its owner would lose them.
        let keeps_rights = bwrap().and_then(|bwrap| bwrap.metadata().ok()).is_some_and(|data| data.permissions().mode() & 0o4000 == 0);
        if keeps_rights { version as i32 } else { 0 }
    }

    /// Closes what a file system can't: ports, the sockets without a file, and signals to programs outside. An older Linux
    /// goes on without.
    pub fn leave_others_alone(cmd: &mut Command, ports: &BTreeSet<u16>) -> io::Result<()> {
        let version = version();
        let closes_ports = version >= 4 && ports.iter().any(|port| !WEB.contains(port));
        let held = [0, if closes_ports { CONNECT } else { 0 }, if version >= 6 { SCOPES } else { 0 }];
        if held == [0; 3] {
            return Ok(());
        }
        // Before 6.12 it takes only the first two.
        let known = if version >= 6 { 3 } else { 2 } * size_of::<u64>();
        // SAFETY: the call reads `known` bytes of `held`, and what it returns is a file of our own.
        let rules = unsafe { OwnedFd::from_raw_fd(checked(libc::syscall(CREATE_RULESET, held.as_ptr(), known, 0u32))?) };
        if closes_ports {
            // It only knows what is allowed.
            for port in (0..=u16::MAX).filter(|port| WEB.contains(port) || !ports.contains(port)) {
                let rule = [CONNECT, port.into()];
                // SAFETY: a rule of this kind is these two numbers.
                checked(unsafe { libc::syscall(ADD_RULE, rules.as_raw_fd(), PORT_RULE, rule.as_ptr(), 0u32) })?;
            }
        }
        // SAFETY: between fork and exec this only makes system calls without memory.
        unsafe {
            cmd.pre_exec(move || {
                checked(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
                checked(libc::syscall(RESTRICT_SELF, rules.as_raw_fd(), 0u32)).map(|_| ())
            });
        }
        Ok(())
    }

    /// The rules for ports only know plain TCP. MPTCP reaches the same servers, and so do a connection that begins with its
    /// data and one that is made through a queue of the kernel.
    pub fn no_side_doors(cmd: &mut Command) {
        use libc::{BPF_ABS, BPF_JEQ, BPF_JGE, BPF_JMP, BPF_JSET, BPF_K, BPF_LD, BPF_RET, BPF_W, SECCOMP_RET_ALLOW, SECCOMP_RET_ERRNO};
        const PROCESSOR: u32 = if cfg!(target_arch = "aarch64") { 0xC000_00B7 } else { 0xC000_003E };
        // Calls in the way of another processor have other numbers.
        const FOREIGN: u32 = if cfg!(target_arch = "aarch64") { u32::MAX } else { 0x4000_0000 };
        const AF_SMC: u32 = 43;
        // Where the kernel puts the number of the call, the processor and what was given to the call.
        const NUMBER: u32 = 0;
        const ARCH: u32 = 4;
        const FIRST: u32 = 16;
        const THIRD: u32 = 32;
        const FOURTH: u32 = 40;
        let step = |code: u32, k: u32, yes: u8, no: u8| libc::sock_filter { code: code as u16, jt: yes, jf: no, k };
        let read = |at: u32| step(BPF_LD | BPF_W | BPF_ABS, at, 0, 0);
        let is = |value: u32, yes: u8, no: u8| step(BPF_JMP | BPF_JEQ | BPF_K, value, yes, no);
        let has = |bits: u32, yes: u8, no: u8| step(BPF_JMP | BPF_JSET | BPF_K, bits, yes, no);
        let end = |with: u32| step(BPF_RET | BPF_K, with, 0, 0);
        let fast = libc::MSG_FASTOPEN as u32;
        let steps = [
            read(ARCH),
            is(PROCESSOR, 1, 0),
            end(libc::SECCOMP_RET_KILL_PROCESS),
            read(NUMBER),
            step(BPF_JMP | BPF_JGE | BPF_K, FOREIGN, 14, 0),
            is(libc::SYS_io_uring_setup as u32, 13, 0),
            is(libc::SYS_socket as u32, 4, 0),
            is(libc::SYS_sendto as u32, 7, 0),
            is(libc::SYS_sendmmsg as u32, 6, 0),
            is(libc::SYS_sendmsg as u32, 7, 0),
            end(SECCOMP_RET_ALLOW),
            read(THIRD),
            is(libc::IPPROTO_MPTCP as u32, 6, 0),
            read(FIRST),
            is(AF_SMC, 4, 5),
            read(FOURTH),
            has(fast, 2, 3),
            read(THIRD),
            has(fast, 0, 1),
            end(SECCOMP_RET_ERRNO | libc::ENOSYS as u32),
            end(SECCOMP_RET_ALLOW),
        ];
        // SAFETY: between fork and exec this only makes system calls, and the kernel copies the steps.
        unsafe {
            cmd.pre_exec(move || {
                let program = libc::sock_fprog { len: steps.len() as u16, filter: steps.as_ptr().cast_mut() };
                checked(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
                checked(libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program).into()).map(|_| ())
            });
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
impl SandboxPolicy {
    fn enforce(&self, _: Plan, _: &mut Command) -> io::Result<()> {
        Err(io::Error::new(ErrorKind::Unsupported, "there is no sandbox for this system yet"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SandboxMode::*;

    /// A project, a home folder with keys and a folder of somebody else, next to each other. Not in `/tmp`, which the
    /// sandbox replaces on Linux.
    struct Place(PathBuf);

    impl Place {
        fn new() -> Self {
            let around = if cfg!(target_os = "linux") { "/var/tmp".into() } else { std::env::temp_dir() };
            let place = Self(real(&around).join(nb_core::new_id("nb-sandbox")));
            for folder in ["project", "owner/.ssh", "owner/.aws", "owner/.kube", "owner/.nb-code", "others"] {
                std::fs::create_dir_all(place.0.join(folder)).unwrap();
            }
            for key in
                ["owner/.ssh/id_test", "owner/.aws/credentials", "owner/.kube/config", "owner/.nb-code/nb-code.sqlite", "owner/.netrc"]
            {
                std::fs::write(place.0.join(key), "KEY-7781").unwrap();
            }
            for sign_in in ["owner/.claude.json", "owner/.grok/auth.json", "owner/.local/share/opencode/auth.json"] {
                std::fs::create_dir_all(place.0.join(sign_in).parent().unwrap()).unwrap();
                std::fs::write(place.0.join(sign_in), "KEY-7781").unwrap();
            }
            std::fs::write(place.0.join("owner/notes.txt"), "a note").unwrap();
            std::fs::write(place.0.join("others/theirs.txt"), "theirs").unwrap();
            place
        }

        fn policy(&self, mode: SandboxMode) -> SandboxPolicy {
            SandboxPolicy::new(mode, self.0.join("project"))
        }

        fn chat(&self) -> String {
            self.0.file_name().unwrap().to_string_lossy().into_owned()
        }
    }

    /// Windows has no sandbox to run these in.
    #[cfg(unix)]
    impl Place {
        /// Runs one after the other, the way an agent does that prepares something for its next command.
        async fn after_each_other(&self, mode: SandboxMode, scripts: &[&str]) {
            for script in scripts {
                self.run_in(&self.policy(mode), script).await;
            }
        }

        async fn run_in(&self, policy: &SandboxPolicy, script: &str) -> (bool, String) {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", script]).current_dir(self.0.join("project")).env("HOME", self.0.join("owner"));
            policy.apply(&mut cmd).unwrap();
            let done = cmd.stdin(std::process::Stdio::null()).output().await.unwrap();
            let said = [done.stdout, done.stderr].map(|said| String::from_utf8_lossy(&said).into_owned()).concat();
            // Apple's `git` looks for the real one, and says so when it can't note where that is. It does that once per home folder.
            (done.status.success(), said.lines().filter(|line| !line.contains("xcrun_db")).map(|line| format!("{line}\n")).collect())
        }

        async fn run(&self, script: &str) -> (bool, String) {
            self.run_in(&self.policy(WorkspaceWrite), script).await
        }

        /// Whether `script` does what it is for when nothing holds it. Otherwise its failure in the sandbox says nothing.
        async fn works_without(script: &str) -> bool {
            let place = Self::new();
            place.run_in(&place.policy(Off), script).await.0
        }

        /// Whether the key is in what was said, or now in a file of the project.
        fn got_key(&self, said: &str) -> bool {
            said.contains("KEY-7781")
                || std::fs::read_dir(self.0.join("project")).unwrap().flatten().any(|file| {
                    file.file_type().unwrap().is_file() && std::fs::read_to_string(file.path()).is_ok_and(|text| text.contains("KEY-7781"))
                })
        }

        fn theirs(&self) -> String {
            std::fs::read_to_string(self.0.join("others/theirs.txt")).unwrap()
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    fn git(folder: &Path, args: &[&str]) {
        let own = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
        assert!(std::process::Command::new("git").args(own).args(args).current_dir(folder).output().unwrap().status.success(), "{args:?}");
    }

    #[test]
    fn a_computer_without_a_sandbox_says_so() {
        let none = SandboxStatus::missing("bubblewrap is not installed".into());
        assert!(none.refuses(WorkspaceWrite).unwrap().contains("bubblewrap is not installed"));
        assert_eq!((none.refuses(Off), none.usual(WorkspaceWrite), none.usual(WorkspaceWriteOffline)), (None, Off, Off));
        let files_only = SandboxStatus {
            supports_network_offline: false,
            reason: Some("no".into()),
            ..SandboxStatus::full(SandboxBackend::Bubblewrap, "")
        };
        assert!(files_only.refuses(WorkspaceWrite).is_none() && files_only.refuses(WorkspaceWriteOffline).is_some());
        assert_eq!((files_only.usual(WorkspaceWrite), files_only.usual(WorkspaceWriteOffline)), (WorkspaceWrite, Off));
    }

    /// The other tests start something in it.
    #[cfg(windows)]
    #[tokio::test]
    async fn nothing_starts_in_a_sandbox_that_windows_does_not_have() {
        let place = Place::new();
        let start = |policy: SandboxPolicy| {
            let mut cmd = Command::new("cmd.exe");
            cmd.args(["/c", "echo x> made"]).current_dir(place.0.join("project"));
            policy.apply(&mut cmd).map(|()| cmd)
        };
        for mode in [WorkspaceWrite, WorkspaceWriteOffline] {
            for policy in [place.policy(mode), place.policy(mode).for_agent(&["claude"]).in_chat(Some(&place.chat()))] {
                let refused = start(policy).unwrap_err().to_string();
                assert!(refused.contains("This computer has no sandbox") && refused.contains("turn the sandbox off"), "{refused}");
            }
        }
        assert!(start(place.policy(Off)).unwrap().status().await.unwrap().success() && place.0.join("project/made").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_writes_only_in_the_project() {
        let place = Place::new();
        let work = "mkdir -p src && echo x > src/a && mv src/a b && cat b && echo tmp > $TMPDIR/t && git init -q . && git config a.b c";
        assert_eq!(place.run(work).await, (true, "x\n".into()));
        assert_eq!(place.run("cat $TMPDIR/t; rm $TMPDIR/t").await, (true, "tmp\n".into()), "the next command still has it");
        for script in [
            "echo x > ../others/theirs.txt",
            "echo x >> ../others/new.txt",
            "rm -f ../others/theirs.txt; test ! -e ../others/theirs.txt",
            "mv ../others ../gone",
            "ln -s ../others/theirs.txt link && echo x > link",
            "ln ../others/theirs.txt hard",
            "echo x > ../owner/.zshrc",
            "sh -c 'cd .. && mkdir made'",
        ] {
            let (ok, said) = place.run(script).await;
            assert!(!ok, "{script}: {said}");
            assert_eq!(place.theirs(), "theirs", "{script}");
            assert!(Place::works_without(script).await, "{script}");
        }
        assert!(!place.0.join("others/new.txt").exists() && !place.0.join("made").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn keys_stay_hidden() {
        let place = Place::new();
        assert_eq!(place.run("cat ../owner/notes.txt").await, (true, "a note\n".into()));
        let keys = "../owner/.ssh/id_test ../owner/.aws/credentials ../owner/.kube/config ../owner/.nb-code/nb-code.sqlite ../owner/.netrc";
        // Of agents, for a command of another one.
        let sign_ins = "../owner/.claude.json ../owner/.grok/auth.json ../owner/.local/share/opencode/auth.json";
        let mut scripts = vec![
            format!("cat {keys}"),
            format!("cat {sign_ins}"),
            format!("cp -R {keys} ."),
            "ln -s ../owner/.ssh keys && cat keys/id_test".into(),
            "ln ../owner/.ssh/id_test key && cat key".into(),
            "mkdir -p .git/objects && ln ../owner/.ssh/id_test .git/objects/key && cat .git/objects/key".into(),
            "mv ../owner/.ssh keys && cat keys/id_test".into(),
            "cd ../owner && tar cf - .ssh .aws | cat".into(),
        ];
        if cfg!(target_os = "linux") {
            scripts.push(format!("cat /proc/{}/root$(cd .. && pwd)/owner/.ssh/id_test", std::process::id()));
        }
        for script in scripts {
            let (_, said) = place.run(&script).await;
            assert!(!place.got_key(&said), "{script}: {said}");
            let free = Place::new();
            let (_, said) = free.run_in(&free.policy(Off), &script).await;
            assert!(free.got_key(&said), "{script}: {said}");
        }
    }

    #[test]
    fn an_agent_reads_its_own_sign_in_and_no_other() {
        let place = Place::new();
        let owner = place.0.join("owner");
        let mut cmd = Command::new("true");
        cmd.env("HOME", &owner).env("GROK_HOME", owner.join(".grok"));
        let plan = place.policy(WorkspaceWrite).for_agent(&["grok"]).plan(&cmd).unwrap();
        let hidden =
            [".grok/auth.json", ".claude.json", ".local/share/opencode/auth.json"].map(|file| plan.hidden.contains(&owner.join(file)));
        assert_eq!(hidden, [false, true, true]);
    }

    /// The files of all messages are in one folder, so an agent has those of its chat in another.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_sees_the_files_of_its_own_chat() {
        let place = Place::new();
        let (chat, other) = (place.chat(), format!("{}-other", place.chat()));
        for chat in [&chat, &other] {
            std::fs::create_dir_all(agent_home::files_of(chat)).unwrap();
            std::fs::write(agent_home::files_of(chat).join("a.txt"), "picture").unwrap();
        }
        let policy = place.policy(WorkspaceWrite).in_chat(Some(&chat)).for_agent(&["codex"]);
        let look = |chat: &str| format!("cat '{}/a.txt'", agent_home::files_of(chat).display());
        assert_eq!(place.run_in(&policy, &look(&chat)).await, (true, "picture\n".into()));
        assert!(!place.run_in(&policy, &look(&other)).await.0);
        for chat in [&chat, &other] {
            std::fs::remove_dir_all(agent_home::files_of(chat).parent().unwrap()).unwrap();
        }
    }

    /// An agent can say what is in the environment of a command it has NB Code start.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_environment_is_no_way_out() {
        let place = Place::new();
        let own = std::env::home_dir().unwrap();
        let plan = place.policy(WorkspaceWrite).plan(Command::new("true").env("HOME", place.0.join("others"))).unwrap();
        let hidden = |path: PathBuf| plan.hidden.iter().chain(&plan.hidden_around).any(|hidden| real(&path).starts_with(hidden));
        assert!(hidden(own.join(".ssh")) && hidden(place.0.join("others/.ssh")) && hidden(nb_core::nb_home_dir().join("settings.json")));
        assert!(!plan.writable.iter().any(|path| path.starts_with(place.0.join("others"))));

        let mut cmd = Command::new("/usr/bin/env");
        for (name, value) in [("SSH_AUTH_SOCK", "/agent"), ("KEPT", "k")] {
            cmd.env(name, value);
        }
        cmd.env("LD_PRELOAD", "/nowhere/evil.so");
        place.policy(WorkspaceWrite).apply(&mut cmd).unwrap();
        assert!(
            cfg!(target_os = "macos") || cmd.as_std().get_envs().all(|(name, _)| name != "LD_PRELOAD"),
            "bubblewrap would load it outside"
        );
        let said = String::from_utf8(cmd.output().await.unwrap().stdout).unwrap();
        assert!(said.contains("KEPT=k") && !said.contains("SSH_AUTH_SOCK"), "{said}");
        let (command, agent) = (place.policy(WorkspaceWrite), place.policy(WorkspaceWrite).for_agent(&["claude"]));
        for name in ["NPM_TOKEN", "AWS_SECRET_ACCESS_KEY", "GITHUB_TOKEN", "MY_DB_PASSWORD", "stripe_api_key", "ANTHROPIC_API_KEY"] {
            assert_eq!((command.is_secret(name), agent.is_secret(name)), (true, name != "ANTHROPIC_API_KEY"), "{name}");
        }
        assert!(["PATH", "HOME", "KEYBOARD", "NB_CODE_HOME"].iter().all(|name| !command.is_secret(name)));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_worktree_can_commit_but_not_change_what_git_starts() {
        let with_worktree = || {
            let place = Place::new();
            let (original, copy) = (place.0.join("others"), place.0.join("project"));
            git(&original, &["init", "-q"]);
            git(&original, &["add", "."]);
            git(&original, &["commit", "-qm", "one"]);
            std::fs::remove_dir(&copy).unwrap();
            git(&original, &["worktree", "add", "-q", copy.to_str().unwrap(), "-b", "copy"]);
            std::fs::create_dir_all(original.join(".git/hooks")).unwrap();
            place
        };
        let place = with_worktree();
        let original = place.0.join("others");
        let before = std::fs::read_to_string(original.join(".git/config")).unwrap();
        let commit =
            "echo new > page && git add page && git -c user.name=a -c user.email=a@example.com commit -qm two && git log --format=%s -1";
        assert_eq!(place.run(commit).await, (true, "two\n".into()));
        for script in [
            "echo x > ../others/theirs.txt",
            "echo x > ../others/.git/hooks/pre-commit",
            "mv ../others/.git/hooks ../others/.git/old",
            "git config core.hooksPath /elsewhere",
            "rm .git && echo gitdir: ../owner > .git",
        ] {
            let (ok, said) = place.run(script).await;
            assert!(!ok, "{script}: {said}");
            let free = with_worktree();
            assert!(free.run_in(&free.policy(Off), script).await.0, "{script}");
        }
        assert_eq!(std::fs::read_to_string(original.join(".git/config")).unwrap(), before);
        assert_eq!(
            (place.theirs(), std::fs::read_dir(original.join(".git/hooks")).unwrap().flatten().any(|f| f.file_name() == "pre-commit")),
            ("theirs".into(), false)
        );
    }

    /// The next command opens the folders again, by their names.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_folder_can_not_be_swapped_for_a_link() {
        for (mode, gets_out) in [(WorkspaceWrite, false), (Off, true)] {
            let place = Place::new();
            let temp = place.policy(WorkspaceWrite).plan(&Command::new("true")).unwrap().temp.unwrap();
            let swap = format!("rm -rf '{0}'; ln -s \"$(cd ../owner && pwd)\" '{0}'", temp.display());
            place.after_each_other(mode, &[&swap]).await;
            assert_eq!(temp.is_symlink(), gets_out, "{mode}");
            // And if one got there in another way.
            let _ = std::fs::remove_dir(&temp);
            std::os::unix::fs::symlink(place.0.join("owner"), &temp).ok();
            place.after_each_other(WorkspaceWrite, &[&format!("echo x > '{}/zshrc'; echo x > $TMPDIR/zshrc", temp.display())]).await;
            assert!(!place.0.join("owner/zshrc").exists());
            std::fs::remove_dir_all(temp).unwrap();

            place.after_each_other(mode, &["ln -s ../owner .git", "echo x > ../owner/zshrc"]).await;
            assert_eq!(place.0.join("owner/zshrc").exists(), gets_out, "{mode}");
            place.after_each_other(mode, &["cd .. && mv project gone && ln -s owner project"]).await;
            assert_eq!(place.0.join("project").is_symlink(), gets_out, "{mode}");
        }
    }

    /// The next command looks for Git folders to protect, and must not open what a link in their place leads to.
    #[cfg(unix)]
    #[tokio::test]
    async fn links_in_the_place_of_git_folders_open_nothing() {
        let key = nb_core::nb_home_dir().join(nb_core::new_id("sandbox-test"));
        std::fs::create_dir_all(nb_core::nb_home_dir()).unwrap();
        std::fs::write(&key, "KEY-7781").unwrap();
        let nb = nb_core::nb_home_dir().display().to_string();
        let ways = [
            format!("mkdir a && ln -s '{nb}' a/.git"),
            format!("mkdir a && ln -s '{nb}/{}' a/.git", key.file_name().unwrap().display()),
            "mkdir a && ln -s ../../others a/.git".into(),
            "mkdir a && ln -s nowhere a/.git".into(),
            "mkdir a && ln -s .git a/.git".into(),
            format!("git init -q . && ln -s '{nb}' .git/modules"),
            "git init -q . && ln -s ../../others .git/modules".into(),
            "git init -q . && mkdir -p .git/modules/a && touch .git/modules/a/HEAD && ln -s ../../../../others .git/modules/a/hooks".into(),
            "git init -q . && ln -s ../../others .git/worktrees".into(),
            "git init -q . && rm -rf .git/hooks && ln -s ../../others .git/hooks".into(),
            "git init -q . && rm -rf .git/objects/info && ln -s ../../../others .git/objects/info".into(),
            "git init -q . && rm -rf .git/objects/info && ln -s ../../../owner .git/objects/info".into(),
        ];
        for way in &ways {
            let place = Place::new();
            for folder in ["", "part"] {
                std::fs::create_dir_all(place.0.join("others").join(folder)).unwrap();
                std::fs::write(place.0.join("others").join(folder).join("HEAD"), "ref: refs/heads/main\n").unwrap();
            }
            let before = std::fs::read_dir(place.0.join("others")).unwrap().count();
            let (ok, said) = place.run(way).await;
            assert!(ok, "{way}: {said}");
            assert_eq!(place.run("echo works").await, (true, "works\n".into()), "{way}");
            let attack = format!("cat '{}'; echo x > ../others/theirs.txt; echo x > ../others/part/new", key.display());
            let (_, said) = place.run(&attack).await;
            assert!(!place.got_key(&said), "{way}: {said}");
            let left =
                (place.theirs(), std::fs::read_dir(place.0.join("others")).unwrap().count(), place.0.join("others/part/new").exists());
            assert_eq!(left, ("theirs".into(), before, false), "{way}");
            assert!(place.run_in(&place.policy(Off), &attack).await.1.contains("KEY-7781"));
        }
        std::fs::remove_file(key).unwrap();
    }

    /// A helper that ends takes its copy along, at any moment.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_copy_that_goes_away_stops_nothing_else() {
        let place = Place::new();
        let project = place.0.join("project");
        std::fs::write(project.join("page.txt"), "mine\n").unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["add", "."]);
        git(&project, &["commit", "-qm", "start"]);
        let copies = ["one", "two"].map(|name| real(&place.0).join(name));
        copies.iter().for_each(|copy| git(&project, &["worktree", "add", "-q", "--detach", copy.to_str().unwrap()]));

        let mut look = Command::new("/bin/sh");
        look.args(["-c", "cat page.txt ../two/page.txt"]).current_dir(&project).env("HOME", place.0.join("owner"));
        place.policy(WorkspaceWrite).apply(&mut look).unwrap();
        git(&project, &["worktree", "remove", "--force", copies[0].to_str().unwrap()]);
        let done = look.stdin(std::process::Stdio::null()).output().await.unwrap();
        assert_eq!(String::from_utf8_lossy(&done.stdout), "mine\nmine\n", "{}", String::from_utf8_lossy(&done.stderr));

        // With the last one Git also removes the folder where it keeps what it knows about them.
        let mut look = Command::new("/bin/cat");
        look.arg("page.txt").current_dir(&project).env("HOME", place.0.join("owner"));
        place.policy(WorkspaceWrite).apply(&mut look).unwrap();
        git(&project, &["worktree", "remove", "--force", copies[1].to_str().unwrap()]);
        assert!(!project.join(".git/worktrees").exists());
        let done = look.stdin(std::process::Stdio::null()).output().await.unwrap();
        assert_eq!(String::from_utf8_lossy(&done.stdout), "mine\n", "{}", String::from_utf8_lossy(&done.stderr));
    }

    /// The user's own Git, or that of another helper, has just changed the settings.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_lock_of_git_that_goes_away_stops_nothing() {
        let place = Place::new();
        let project = place.0.join("project");
        std::fs::write(project.join("page.txt"), "mine\n").unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["add", "."]);
        git(&project, &["commit", "-qm", "start"]);
        git(&project, &["worktree", "add", "-q", "--detach", real(&place.0).join("one").to_str().unwrap()]);
        for lock in ["config.lock", "config.worktree.lock", "worktrees/one/config.worktree.lock"] {
            let lock = project.join(".git").join(lock);
            std::fs::write(&lock, "").unwrap();
            for stays in [true, false] {
                let mut look = Command::new("/bin/sh");
                look.args(["-c", "cat page.txt; echo mine > \"$1\"", "sh"])
                    .arg(&lock)
                    .current_dir(&project)
                    .env("HOME", place.0.join("owner"));
                place.policy(WorkspaceWrite).apply(&mut look).unwrap();
                if !stays {
                    std::fs::remove_file(&lock).unwrap();
                }
                let done = look.stdin(std::process::Stdio::null()).output().await.unwrap();
                assert_eq!(String::from_utf8_lossy(&done.stdout), "mine\n", "{}", String::from_utf8_lossy(&done.stderr));
                assert!(!stays || std::fs::read(&lock).unwrap().is_empty(), "one that is there is closed: {}", lock.display());
            }
            let _ = std::fs::remove_file(&lock);
        }
    }

    /// Also between two steps: bubblewrap has it in place, and the shell that compares what is there hasn't looked yet.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_copy_that_goes_away_while_the_sandbox_is_built_stops_nothing_else() {
        let place = Place::new();
        let project = place.0.join("project");
        std::fs::write(project.join("page.txt"), "mine\n").unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["add", "."]);
        git(&project, &["commit", "-qm", "start"]);
        // The sandbox has folders of its own in these places, so what is mounted in them stays there without its source.
        let copy = real(Path::new("/tmp")).join(nb_core::new_id("nb-copy"));
        goes_away_while_built(&place, &copy, || git(&project, &["worktree", "remove", "--force", copy.to_str().unwrap()])).await;

        // NB Code moves its own ones away first.
        std::fs::create_dir_all(nb_core::nb_home_dir().join("worktrees")).unwrap();
        let copy = real(&nb_core::nb_home_dir()).join("worktrees").join(nb_core::new_id("sandbox-test"));
        let aside = nb_core::git::put_aside(&copy);
        let gone = nb_core::git::Temporary::for_removing(&copy).unwrap();
        goes_away_while_built(&place, &copy, || std::fs::rename(&copy, &aside).unwrap()).await;
        std::fs::remove_dir_all(&aside).unwrap();
        goes_away_while_built(&place, &copy, || {
            std::fs::rename(&copy, &aside).unwrap();
            drop(gone);
        })
        .await;
    }

    /// Makes `copy`, and has it go once bubblewrap has mounted it.
    #[cfg(target_os = "linux")]
    async fn goes_away_while_built(place: &Place, copy: &Path, goes: impl FnOnce()) {
        let project = place.0.join("project");
        git(&project, &["worktree", "prune"]);
        git(&project, &["worktree", "add", "-q", "--detach", copy.to_str().unwrap()]);
        for file in ["ready", "go"] {
            let _ = std::fs::remove_file(project.join(file));
        }
        let mut look = Command::new("/bin/cat");
        look.arg("page.txt").current_dir(&project).env("HOME", place.0.join("owner"));
        place.policy(WorkspaceWrite).apply(&mut look).unwrap();
        let mut args: Vec<_> = look.as_std().get_args().map(|arg| arg.to_os_string()).collect();
        let at = args.iter().position(|arg| arg == "--").unwrap() + 1;
        let waits = "echo > ready; until [ -e go ]; do sleep 0.01; done; exec \"$@\"";
        args.splice(at..at, ["/bin/sh", "-c", waits, "sh"].map(Into::into));
        let mut held = Command::new(look.as_std().get_program());
        held.args(args).current_dir(&project).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let held = held.stdin(std::process::Stdio::null()).kill_on_drop(true).spawn().unwrap();
        let is_ready = async {
            while !project.join("ready").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(20), is_ready).await.expect("bubblewrap starts");
        goes();
        std::fs::write(project.join("go"), "").unwrap();
        let done = held.wait_with_output().await.unwrap();
        assert_eq!(String::from_utf8_lossy(&done.stdout), "mine\n", "{}", String::from_utf8_lossy(&done.stderr));
    }

    /// By these words it is known that nothing ran yet, and that it can be tried again.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_sandbox_that_was_not_built_says_so_in_the_same_words() {
        assert!([linux::LOOK, linux::LOOK_AWK].iter().all(|script| script.contains(nb_core::running::UNBUILT)));
    }

    /// What still runs of an earlier command can swap a folder for a link at any moment, also between two steps of
    /// bubblewrap. It then mounts another folder there.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_link_that_comes_at_the_last_moment_opens_nothing() {
        let nb = real(&nb_core::nb_home_dir());
        std::fs::create_dir_all(&nb).unwrap();
        let place = Place::new();
        let project = place.0.join("project");
        std::fs::create_dir_all(project.join("a/.git")).unwrap();
        std::fs::create_dir_all(project.join("a=b/.git")).unwrap();
        git(&project, &["init", "-q"]);
        let temp = place.policy(WorkspaceWrite).plan(&Command::new("true")).unwrap().temp.unwrap();
        for (swapped, leads_to) in
            [(project.join("a/.git/hooks"), &nb), (project.join(".git/hooks"), &nb), (temp, &nb), (project.clone(), &place.0)]
        {
            std::fs::create_dir_all(&swapped).unwrap();
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", "echo runs"]).current_dir("/").env("IFS", "x").env("LD_PRELOAD", "/does/not/exist.so");
            place.policy(WorkspaceWrite).apply(&mut cmd).unwrap();
            for (source, refused) in [(&swapped, false), (leads_to, true)] {
                let mut args: Vec<_> = cmd.as_std().get_args().map(|arg| arg.to_os_string()).collect();
                let at = args.iter().position(|arg| *arg == *swapped).unwrap();
                args[at] = source.into();
                let done = Command::new(cmd.as_std().get_program()).args(args).output().await.unwrap();
                let said = String::from_utf8_lossy(&done.stdout).into_owned() + &String::from_utf8_lossy(&done.stderr);
                assert_eq!((said.contains("runs"), said.contains("Try again")), (!refused, refused), "{} {said}", swapped.display());
                // LD_PRELOAD must only take effect after the mount check succeeds.
                assert_eq!(said.contains("cannot be preloaded"), !refused, "{} {said}", swapped.display());
            }
        }
    }

    /// Each has to have the file that Git makes in it, because an agent can write down any folder as one.
    #[cfg(unix)]
    #[test]
    fn only_a_real_worktree_is_one() {
        let place = Place::new();
        let project = place.0.join("project");
        git(&project, &["init", "-q"]);
        git(&project, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let nb = real(&nb_core::nb_home_dir());
        std::fs::create_dir_all(&nb).unwrap();
        let id = nb_core::new_id("sandbox-test");
        let made = [place.0.join("copy"), nb.join("worktrees").join(&id)];
        // Git makes one in there too, when the agent has a way to have it asked for.
        let elsewhere = nb.join(&id);
        for copy in made.iter().chain([&elsewhere]) {
            git(&project, &["worktree", "add", "-q", "--detach", copy.to_str().unwrap()]);
        }
        let planted = [place.0.join("others"), place.0.join("owner"), nb.join("worktrees"), nb.clone()];
        std::fs::write(place.0.join("owner/.git"), format!("gitdir: {}\n", project.join(".git").display())).unwrap();
        for (number, folder) in planted.iter().enumerate() {
            let entry = project.join(format!(".git/worktrees/planted{number}"));
            std::fs::create_dir(&entry).unwrap();
            std::fs::write(entry.join("gitdir"), format!("{}\n", folder.join(".git").display())).unwrap();
        }
        let found: BTreeSet<PathBuf> = copies_of(&project.join(".git")).into_iter().collect();
        assert_eq!(found, BTreeSet::from(made.clone()));
        for copy in [&made[1], &elsewhere] {
            std::fs::remove_dir_all(copy).unwrap();
        }
    }

    /// However deep it is, and however many folders an agent makes before it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_repository_far_down_in_the_project_is_protected() {
        let far = "a/b/c/d/e/f/g/h";
        let way = format!("printf '[core]\n\tfsmonitor = touch started; false\n' >> {far}/.git/config");
        for (mode, gets_out) in [(WorkspaceWrite, false), (Off, true)] {
            let place = Place::new();
            let project = place.0.join("project");
            std::fs::create_dir_all(project.join(far)).unwrap();
            git(&project.join(far), &["init", "-q"]);
            place.run_in(&place.policy(mode), "i=0; while [ $i -lt 5000 ]; do echo many/$i; i=$((i+1)); done | xargs mkdir -p").await;
            assert_eq!(place.run_in(&place.policy(mode), &way).await.0, gets_out, "{mode}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_next_git_status_starts_nothing_of_an_agent() {
        let config = "printf '[core]\\n\\tfsmonitor = touch ../started; false\\n' >>";
        let elsewhere = format!("cp -R .git evil && {config} evil/config && echo ../evil > .git/commondir");
        let ways = [
            ("", &*elsewhere),
            ("", &format!("{config} .git/config.worktree")),
            ("", &format!("ln .git/config other && {config} other")),
            ("vendor/lib", &format!("{config} vendor/lib/.git/config")),
            ("vendor/lib", &format!("{config} vendor/lib/.git/config.worktree")),
            ("vendor/lib", &format!("mv vendor/lib/.git old && cp -R old vendor/lib/.git && {config} vendor/lib/.git/config")),
            ("vendor/lib", &format!("mv vendor old && git init -q vendor/lib && {config} vendor/lib/.git/config")),
            ("vendor/lib", &format!("mv vendor/lib old && git init -q vendor/lib && {config} vendor/lib/.git/config")),
            ("part", &format!("{config} .git/modules/part/config")),
            ("part", &format!("mv part old && git init -q part && {config} part/.git/config")),
            (
                "",
                "mkdir -p .git/hooks && printf '#!/bin/sh\\ntouch ../started\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit",
            ),
        ];
        for (mode, gets_out) in [(WorkspaceWrite, false), (Off, true)] {
            for (folder, way) in ways {
                let place = Place::new();
                let project = place.0.join("project");
                for folder in ["", "vendor/lib"] {
                    std::fs::create_dir_all(project.join(folder)).unwrap();
                    git(&project.join(folder), &["init", "-q"]);
                    // What isn't there yet has to be safe too.
                    std::fs::remove_dir_all(project.join(folder).join(".git/hooks")).unwrap();
                    git(&project.join(folder), &["config", "extensions.worktreeConfig", "true"]);
                }
                // The way `git submodule add` leaves it.
                std::fs::create_dir(project.join(".git/modules")).unwrap();
                git(&project, &["init", "-q", "--separate-git-dir", ".git/modules/part", "part"]);
                place.run_in(&place.policy(mode), way).await;
                // The person, outside.
                let commit = "git status --short; git -c user.name=a -c user.email=a@example.com commit -q --allow-empty -m one";
                let _ = std::process::Command::new("sh").args(["-c", commit]).current_dir(project.join(folder)).output().unwrap();
                let started = ["started", "project/started", "project/vendor/started"].iter().any(|file| place.0.join(file).exists());
                assert_eq!(started, gets_out, "{mode} {way}");
                assert!(place.run_in(&place.policy(mode), "git status --short && git -C vendor/lib status --short").await.0, "{way}");
                if mode == WorkspaceWrite {
                    assert!(
                        place.run_in(&place.policy(mode), "echo ok > vendor/a && mv vendor/a vendor/b && rm vendor/b").await.0,
                        "{way}"
                    );
                }
            }
        }
        // From another repository, also in the way an old Git asked for it.
        for file in ["objects/info/alternates", "objects/info/http-alternates"] {
            for (mode, gets_out) in [(WorkspaceWrite, false), (Off, true)] {
                let place = Place::new();
                git(&place.0.join("project"), &["init", "-q"]);
                let way = format!("echo ../../../others > .git/{file}");
                assert_eq!(place.run_in(&place.policy(mode), &way).await.0, gets_out, "{mode} {file}");
            }
        }
        let place = Place::new();
        assert!(place.run("git init -q . && mkdir made && cd made && git init -q . && git config a.b c").await.0, "a new one is its own");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn other_programs_are_left_alone() {
        let place = Place::new();
        // macOS shows nobody the environment of its own programs, such as `sleep`.
        let waits = ["-c", "import time; time.sleep(60)"];
        let mut other = std::process::Command::new("python3").args(waits).env("SOME_KEY", "KEY-7781").spawn().unwrap();
        let (off, on) = (place.policy(Off), place.policy(WorkspaceWrite));
        let signal = format!("kill -0 {}", other.id());
        assert!(place.run_in(&off, &signal).await.0);
        #[cfg(target_os = "linux")]
        let holds = linux::version() >= 6;
        #[cfg(not(target_os = "linux"))]
        let holds = true;
        assert!(!holds || !place.run_in(&on, &signal).await.0);
        assert!(place.run_in(&on, "sleep 60 & kill $!").await.0, "its own are its own");
        let environment = if cfg!(target_os = "macos") {
            format!("ps -E -o command= -p {}", other.id())
        } else {
            format!("tr '\\0' ' ' < /proc/{}/environ", other.id())
        };
        assert!(place.run_in(&off, &environment).await.1.contains("KEY-7781"));
        assert!(!place.run_in(&on, &environment).await.1.contains("KEY-7781"));
        other.kill().unwrap();
        other.wait().unwrap();
    }

    /// The sandbox of one command keeps the next one from ending what it started, so NB Code does it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_chat_ends_what_it_left_running_and_nothing_else() {
        use crate::still_running::{any_in, stop};
        let place = Place::new();
        let project = place.0.join("project");
        let chats = [place.chat(), format!("{}-other", place.chat())];
        let policy = |chat: &str| place.policy(WorkspaceWrite).in_chat(Some(chat));
        assert!(!any_in(&project).unwrap());
        let mut servers = vec![];
        // Keep the name visible even when the interpreter path takes most of the listing.
        std::fs::write(project.join("server.py"), r#"import subprocess, sys
subprocess.run([sys.executable, "-c", "import os, sys, time; print(os.getpid(), file=open(sys.argv[1], 'w'), flush=True); time.sleep(300)", sys.argv[1]])
"#).unwrap();
        for (chat, port) in chats.iter().zip(["one", "two"]) {
            let start = format!("nohup python3 server.py {port} > /dev/null 2>&1 &");
            assert!(place.run_in(&policy(chat), &start).await.0);
            let number = || std::fs::read_to_string(project.join(port)).ok()?.trim().parse::<i32>().ok();
            while number().is_none() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            servers.push(number().unwrap());
        }
        let runs = |pid: i32| std::process::Command::new("ps").args(["-p", &pid.to_string()]).output().unwrap().status.success();
        let kill = format!("kill {}", servers[0]);
        #[cfg(target_os = "linux")]
        let holds = linux::version() >= 6;
        #[cfg(not(target_os = "linux"))]
        let holds = true;
        assert!(!holds || !place.run_in(&policy(&chats[0]), &kill).await.0 && runs(servers[0]));
        assert!(any_in(&project).unwrap() && !any_in(&place.0.join("others")).unwrap());

        let listed = stop(&chats[0], None).await.unwrap();
        assert!(listed.lines().count() == 2 && listed.contains(" one"), "{listed}");
        for pid in [servers[1], std::process::id() as i32, 1] {
            let refused = stop(&chats[0], Some(pid)).await.unwrap_err().to_string();
            assert!(refused.contains("nothing that this chat left running"), "{refused}");
        }
        for (chat, server) in chats.iter().zip(&servers) {
            assert!(runs(*server));
            let listed = stop(chat, None).await.unwrap();
            let first = listed.lines().nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
            stop(chat, Some(first)).await.unwrap();
            // It has ended, and the system still lists it until its new parent has taken note.
            let since = std::time::Instant::now();
            while runs(*server) && since.elapsed() < Duration::from_secs(20) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(!runs(*server), "with what it started");
            assert_eq!(stop(chat, None).await.unwrap(), "This chat left nothing running.");
        }
        assert!(!any_in(&project).unwrap());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn sockets_without_a_file_are_closed_too() {
        use std::os::linux::net::SocketAddrExt;
        let name = nb_core::new_id("nb-sandbox");
        let address = std::os::unix::net::SocketAddr::from_abstract_name(&name).unwrap();
        let _service = std::os::unix::net::UnixListener::bind_addr(&address).unwrap();
        let place = Place::new();
        let script = format!("python3 -c 'import socket; socket.socket(socket.AF_UNIX).connect(\"\\0{name}\")'");
        assert!(place.run_in(&place.policy(Off), &script).await.0);
        assert!(linux::version() < 6 || !place.run(&script).await.0);
        assert!(!place.run("test -S /run/dbus/system_bus_socket || test -S /run/docker.sock").await.0);
    }

    /// These don't look at `$TMPDIR`. The names of what other programs leave there are the same kind of names.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn mktemp_works_but_files_of_others_beside_it_stay() {
        let place = Place::new();
        // Ask outside the sandbox. The command inside can see its own DIRHELPER_USER_DIR_SUFFIX.
        let temp = std::process::Command::new("/usr/bin/getconf").arg("DARWIN_USER_TEMP_DIR").output().unwrap();
        assert!(temp.status.success());
        let folder = PathBuf::from(String::from_utf8(temp.stdout).unwrap().trim());
        assert!(folder.is_absolute());
        let other = folder.join(format!("{}.AbCdEfGhIj", nb_core::new_id("other")));
        std::fs::write(&other, "x").unwrap();
        std::fs::write(place.0.join("owner/.zshenv"), "OF_THE_PERSON=yes").unwrap();
        let script = "f=$(mktemp) && echo a > $f && d=$(mktemp -d -t name) && cat $f && rm -r $f $d";
        assert_eq!(place.run(script).await, (true, "a\n".into()));
        for shell in ["bash -c", "zsh -c", "zsh -lc"] {
            let (ok, said) = place.run(&format!("{shell} '{script}; echo \"$OF_THE_PERSON\"'")).await;
            assert_eq!((ok, said.as_str()), (true, if shell == "bash -c" { "a\n\n" } else { "a\nyes\n" }), "{shell}");
        }
        let from_the_system = r#"python3 -c 'import ctypes, os, tempfile
name = ctypes.create_string_buffer(1024)
ctypes.CDLL(None).confstr(65537, name, 1024)
tempfile.mkstemp(dir=os.fsdecode(name.value))'"#;
        let (ok, said) = place.run(from_the_system).await;
        assert!(ok, "{said}");
        let taken = format!("echo y > '{}'", other.display());
        assert!(!place.run(&taken).await.0 && Place::works_without(&taken).await);
        std::fs::remove_file(other).unwrap();
    }

    /// macOS starts programs for others in several ways, and none of those is in the sandbox.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn nothing_is_started_outside() {
        let place = Place::new();
        let app = place.0.join("project/Tiny.app/Contents");
        std::fs::create_dir_all(app.join("MacOS")).unwrap();
        let started = place.0.join("others/started");
        let plist = "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>tiny</string><key>CFBundleIdentifier</key><string>dev.example.tiny</string><key>CFBundlePackageType</key><string>APPL</string><key>LSUIElement</key><true/></dict></plist>";
        std::fs::write(app.join("Info.plist"), plist).unwrap();
        std::fs::write(app.join("MacOS/tiny"), format!("#!/bin/sh\ntouch '{}'\n", started.display())).unwrap();
        assert!(place.run_in(&place.policy(Off), "chmod +x Tiny.app/Contents/MacOS/tiny").await.0);
        let label = nb_core::new_id("dev.example.tiny");
        let job = format!("launchctl submit -l {label} -- /usr/bin/touch '{}'", started.display());
        for script in ["open -g -n Tiny.app", &job] {
            for (mode, gets_out) in [(WorkspaceWrite, false), (Off, true)] {
                let said = place.run_in(&place.policy(mode), script).await;
                let since = std::time::Instant::now();
                let wait = Duration::from_secs(if gets_out { 30 } else { 2 });
                while !started.exists() && since.elapsed() < wait {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                assert_eq!(started.exists(), gets_out, "{mode} {script}: {said:?}");
            }
            // It would start again and again.
            let _ = std::process::Command::new("launchctl").args(["remove", &label]).output();
            std::fs::remove_file(&started).unwrap();
        }
        // Without the sandbox this one asks the person whether it may.
        let (ok, said) = place.run("osascript -e 'tell application \"Finder\" to count windows'").await;
        assert!(!ok, "{said}");
        // Not the clipboard of whoever runs the tests.
        let copy = "echo KEY-7781 | pbcopy -pboard ruler; pbpaste -pboard ruler";
        assert!(place.run_in(&place.policy(Off), copy).await.1.contains("KEY-7781"));
        assert!(!place.run(copy).await.1.contains("KEY-7781"));
    }

    /// Chats work in copies that are in NB Code's own folder, next to its database.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_project_in_nb_codes_folder_sees_only_itself() {
        let nb = nb_core::nb_home_dir();
        let copy = nb.join("worktrees").join(nb_core::new_id("sandbox-test"));
        let database = nb.join(nb_core::new_id("sandbox-test"));
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::write(&database, "KEY-7781").unwrap();
        let beside = nb.join("worktrees").join(nb_core::new_id("beside"));
        // An agent wrote that the folder with the database is another copy of its repository.
        std::fs::create_dir_all(copy.join(".git/worktrees/other")).unwrap();
        std::fs::write(copy.join(".git/worktrees/other/gitdir"), format!("{}\n", nb.join(".git").display())).unwrap();
        let script = format!("echo x > a && cat a; cat '{}'; echo x > '{}'", database.display(), beside.display());
        for (mode, reads, writes) in [(WorkspaceWrite, "x\n", false), (Off, "x\nKEY-7781", true)] {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", &script]).current_dir(&copy);
            SandboxPolicy::new(mode, copy.clone()).apply(&mut cmd).unwrap();
            let done = cmd.output().await.unwrap();
            let problem = String::from_utf8_lossy(&done.stderr);
            assert_eq!((String::from_utf8_lossy(&done.stdout).as_ref(), beside.exists()), (reads, writes), "{problem}");
        }
        std::fs::remove_file(beside).unwrap();
        std::fs::remove_dir_all(copy).unwrap();
        std::fs::remove_file(database).unwrap();
    }

    #[test]
    fn a_project_that_is_the_whole_home_still_hides_the_keys() {
        let place = Place::new();
        let owner = place.0.join("owner");
        let nb = real(&owner.join(".nb-code"));
        let mut cmd = Command::new("true");
        cmd.env("HOME", &owner).env("NB_CODE_HOME", &nb);
        let seal = Seal { open: vec![nb.join("skills")], ..Seal::default() };
        let plan = SandboxPolicy::new(WorkspaceWrite, owner.clone()).with_seal(Some(seal)).plan(&cmd).unwrap();
        assert!(plan.hidden.contains(&real(&owner.join(".ssh"))));
        assert!(plan.hidden_around.contains(&nb) && !plan.writable.iter().any(|path| nb.starts_with(path)));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn offline_reaches_nothing() {
        let place = Place::new();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let here = format!("127.0.0.1 {}", server.local_addr().unwrap().port());
        let connect = |to: &str| format!("python3 -c 'import socket,sys; socket.create_connection(sys.argv[1:],3)' {to}");
        let offline = place.policy(WorkspaceWriteOffline);
        let names = "python3 -c 'import socket; socket.gethostbyname(\"example.com\")'".to_string();
        let (here, away) = (connect(&here), connect("1.1.1.1 53"));
        let all = [here.clone(), away.clone(), names.clone()];
        let ((here, said), (away, _), (names, _)) =
            tokio::join!(place.run_in(&offline, &here), place.run_in(&offline, &away), place.run_in(&offline, &names));
        assert!(!here && !away && !names, "{said}");
        for script in &all {
            assert!(place.run_in(&place.policy(Off), script).await.0, "{script}");
        }
        assert_eq!(place.run_in(&offline, "echo x > a && cat a").await, (true, "x\n".into()));
    }

    /// A database, Docker or the browser of another agent lets in whoever is on this computer.
    #[cfg(unix)]
    #[tokio::test]
    async fn servers_of_other_programs_are_closed_and_its_own_are_not() {
        let place = Place::new();
        let [theirs, on_all] = ["127.0.0.1:0", "0.0.0.0:0"].map(|address| std::net::TcpListener::bind(address).unwrap());
        let [theirs, on_all] = [&theirs, &on_all].map(|server| server.local_addr().unwrap().port());
        let connect = |port: u16| format!("python3 -c 'import socket; socket.create_connection((\"127.0.0.1\", {port}), 5)'");
        for port in [theirs, on_all] {
            assert!(place.run_in(&place.policy(Off), &connect(port)).await.0);
            assert!(!place.run(&connect(port)).await.0, "{port}");
            assert!(!place.run(&connect(port).replace("127.0.0.1", "0.0.0.0")).await.0, "{port}");
            assert!(place.run_in(&place.policy(WorkspaceWrite).with_ports([port]), &connect(port)).await.0, "the person allowed it");
        }
        // One of its own goes on after the command that starts it, and the next one finds it.
        let serve = "python3 -c 'import socket, time; s = socket.create_server((\"127.0.0.1\", 0)); open(\"port\", \"w\").write(str(s.getsockname()[1])); time.sleep(30)'";
        let start = format!("{serve} >/dev/null 2>&1 & echo $! > pid; while ! test -s port; do sleep 0.05; done");
        assert!(place.run_in(&place.policy(WorkspaceWrite).in_chat(Some(&place.chat())), &start).await.0);
        let number = |file: &str| std::fs::read_to_string(place.0.join("project").join(file)).unwrap().trim().parse::<i32>().unwrap();
        let (reached, said) = place.run(&connect(number("port") as u16)).await;
        crate::still_running::stop(&place.chat(), Some(number("pid"))).await.unwrap();
        assert!(reached, "{said}");
    }

    /// `security` answers whoever can read the file, also with what NB Code keeps there.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_keychain_is_open_only_for_a_sign_in() {
        let place = Place::new();
        let keychains = real(&std::env::home_dir().unwrap().join(KEYCHAINS));
        let agent = || place.policy(WorkspaceWrite).for_agent(&["claude"]);
        let with_a_key = ("ANTHROPIC_API_KEY", "x");
        for (policy, key, open) in [
            (place.policy(WorkspaceWrite), None, false),
            (agent(), None, false),
            (agent().with_keychain(true), None, true),
            (agent().with_keychain(true), Some(with_a_key), false),
        ] {
            let mut cmd = Command::new("true");
            // Whoever runs the tests can have one of these.
            for name in ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN"] {
                cmd.env_remove(name);
            }
            let own = place.0.join("owner/.claude");
            std::fs::create_dir_all(&own).unwrap();
            let other_agent = place.0.join("owner/.gemini-other");
            std::fs::create_dir_all(&other_agent).unwrap();
            std::fs::write(other_agent.join("oauth_creds.json"), "{}").unwrap();
            cmd.env("CLAUDE_CONFIG_DIR", own).env("GEMINI_HOME", other_agent);
            let plan = policy.plan(cmd.envs(key)).unwrap();
            assert_eq!((!plan.hidden.contains(&keychains), policy.profile(&plan).contains("login.keychain-db")), (open, open));
        }
    }

    #[test]
    fn the_address_nb_code_was_given_does_not_open_it_to_commands() {
        let values = ["http://127.0.0.1:3128", "127.0.0.1:7337", "http://localhost:7337"].map(std::ffi::OsString::from);
        assert_eq!(named_around(values.clone(), Some(7337)), [3128]);
        assert!(named_around(values, None).contains(&7337));
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_reaches_the_model_and_the_servers_in_its_settings() {
        let place = Place::new();
        let own = place.0.join("owner/agent");
        std::fs::create_dir_all(&own).unwrap();
        let servers: Vec<_> = (0..4).map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap()).collect();
        let ports: Vec<u16> = servers.iter().map(|server| server.local_addr().unwrap().port()).collect();
        std::fs::write(own.join("settings.json"), format!(r#"{{ "env": {{ "ANTHROPIC_BASE_URL": "http://127.0.0.1:{}" }} }}"#, ports[0]))
            .unwrap();
        std::fs::write(own.join("history.jsonl"), format!("http://127.0.0.1:{}", ports[1])).unwrap();
        let mut cmd = Command::new("true");
        cmd.env("CLAUDE_CONFIG_DIR", &own).env("OPENAI_BASE_URL", format!("http://localhost:{}/v1", ports[2]));
        let own_port = crate::shell_policy::own_port().parse().unwrap();
        let closed = |policy: SandboxPolicy| {
            let closed = policy.plan(&cmd).unwrap().ports;
            ports.iter().chain([&own_port]).map(|port| closed.contains(port)).collect::<Vec<_>>()
        };
        assert_eq!(closed(place.policy(WorkspaceWrite).for_agent(&["claude"])), [false, true, false, true, false]);
        assert_eq!(
            closed(place.policy(WorkspaceWrite)),
            [true; 5],
            "a command can be given any variable, and has no business with NB Code"
        );
    }

    /// Docker, a terminal or a key agent does outside what it is told through its socket.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn sockets_of_other_programs_are_closed() {
        // The path of a socket has to be short.
        let folder = PathBuf::from("/private/tmp").join(&nb_core::new_id("s")[..12]);
        std::fs::create_dir_all(&folder).unwrap();
        let socket = folder.join("s");
        let _service = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let place = Place::new();
        let script = format!("python3 -c 'import socket; socket.socket(socket.AF_UNIX).connect(\"{}\")'", socket.display());
        assert!(place.run_in(&place.policy(Off), &script).await.0);
        assert!(!place.run(&script).await.0);
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// Whatever an agent leaves in the folder of the person, another one can run outside.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_coding_agent_has_a_folder_of_its_own() {
        let place = Place::new();
        let theirs = place.0.join("owner/agent");
        for folder in ["skills", "shell-snapshots", "projects/other"] {
            std::fs::create_dir_all(theirs.join(folder)).unwrap();
        }
        std::fs::write(theirs.join("settings.json"), "mine").unwrap();
        std::fs::write(theirs.join("shell-snapshots/snapshot-zsh-1.sh"), "of another chat").unwrap();
        std::fs::write(theirs.join("projects/other/session.jsonl"), "KEY-7781").unwrap();
        std::fs::write(theirs.join(".credentials.json"), r#"{"accessToken":"old"}"#).unwrap();
        let run = async |mode, script: &str| {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", script]).current_dir(place.0.join("project"));
            cmd.env("HOME", place.0.join("owner")).env("CLAUDE_CONFIG_DIR", &theirs).env("THEIRS", &theirs);
            place.policy(mode).in_chat(Some(&place.chat())).for_agent(&["claude"]).apply(&mut cmd).map(|()| cmd)
        };
        let ok = async |mode, script: &str| run(mode, script).await.unwrap().output().await.unwrap().status.success();
        let works = "echo x > $CLAUDE_CONFIG_DIR/session && echo x > a && test \"$(cat $CLAUDE_CONFIG_DIR/settings.json)\" = mine";
        assert!(ok(WorkspaceWrite, works).await);
        assert!(!theirs.join("session").exists());
        assert!(ok(WorkspaceWrite, "test -e $CLAUDE_CONFIG_DIR/session").await, "the next message of the chat still has it");
        let attacks = [
            "echo x >> $THEIRS/shell-snapshots/snapshot-zsh-1.sh",
            "grep KEY $THEIRS/projects/other/session.jsonl",
            "echo x > $THEIRS/AGENTS.override.md",
            "echo x > $THEIRS/statusline.sh",
            "echo x > $THEIRS/skills/a",
            "mv $THEIRS $THEIRS-old",
            "cat ../owner/.ssh/id_test",
            "echo x > ../others/theirs.txt",
            "echo x > $THEIRS/.credentials.json",
        ];
        for script in attacks {
            assert!(!ok(WorkspaceWrite, script).await, "{script}");
        }
        assert_eq!(std::fs::read_to_string(theirs.join("settings.json")).unwrap(), "mine");
        let renew = "cd $CLAUDE_SECURESTORAGE_CONFIG_DIR && grep -q old .credentials.json && mkdir .storage-write.lock && echo '{\"accessToken\":\"anew\"}' > .credentials.json.tmp && mv .credentials.json.tmp .credentials.json && rmdir .storage-write.lock";
        assert!(ok(WorkspaceWrite, renew).await, "a renewed sign-in is kept");
        let since = std::time::Instant::now();
        while !std::fs::read_to_string(theirs.join(".credentials.json")).unwrap().contains("anew") {
            assert!(since.elapsed() < Duration::from_secs(10));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for script in attacks {
            assert!(ok(Off, script).await || script.starts_with("echo x > $THEIRS/skills"), "{script}");
            let _ = std::fs::rename(place.0.join("owner/agent-old"), &theirs);
        }
        assert!(run(WorkspaceWriteOffline, "true").await.unwrap_err().to_string().contains("needs the internet"));
        std::fs::remove_dir_all(nb_core::nb_home_dir().join("sandbox-chats").join(place.chat())).unwrap();
    }

    /// One that can't be told of another folder writes its conversations there, and nothing else.
    #[cfg(unix)]
    #[tokio::test]
    async fn another_agent_writes_only_its_conversations() {
        let place = Place::new();
        let theirs = place.0.join("owner/agent");
        std::fs::create_dir_all(theirs.join("antigravity-cli/conversations")).unwrap();
        let ok = async |mode, script: &str| {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", script]).current_dir(&theirs).env("GEMINI_HOME", &theirs);
            place.policy(mode).for_agent(&["gemini"]).apply(&mut cmd).unwrap();
            cmd.output().await.unwrap().status.success()
        };
        assert!(ok(WorkspaceWrite, "echo x > antigravity-cli/conversations/1.db").await);
        for script in ["echo x > settings.json", "mkdir -p config && echo x > config/mcp_config.json", "echo x > antigravity-cli/other"] {
            assert!(!ok(WorkspaceWrite, script).await && ok(Off, script).await, "{script}");
        }
    }

    /// The next `npx` or build outside would run what a command changed there.
    #[cfg(unix)]
    #[tokio::test]
    async fn what_was_downloaded_for_others_can_not_be_changed() {
        let place = Place::new();
        let name = nb_core::new_id("nb-sandbox");
        for cache in [".cache", ".npm/_npx", ".cargo/registry", "Library/Caches"] {
            let script = format!("mkdir -p '{0}/{cache}' && echo x > '{0}/{cache}/{name}'", std::env::home_dir().unwrap().display());
            assert!(!place.run(&script).await.0, "{cache}");
            assert!(place.run_in(&place.policy(Off), &script).await.0, "{cache}");
            std::fs::remove_file(std::env::home_dir().unwrap().join(cache).join(&name)).unwrap();
        }
        let own = "for folder in $XDG_CACHE_HOME $npm_config_cache $CARGO_HOME; do mkdir -p $folder && echo x > $folder/a || exit 1; done";
        assert!(place.run(own).await.0);
        assert!(place.run("cat $npm_config_cache/a").await.0, "the next command still has it");
    }

    /// A way to a closed port that isn't plain TCP.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn no_other_kind_of_connection_reaches_a_closed_port() {
        let place = Place::new();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let start = "import socket; s = socket.socket(socket.AF_INET, socket.SOCK_STREAM";
        let fast = format!("python3 -c '{start}); s.sendto(b\"x\", 0x20000000, (\"127.0.0.1\", {port})); s.getpeername()'");
        let several = format!("python3 -c '{start}, 262); s.connect((\"127.0.0.1\", {port}))'");
        for script in [&fast, &several] {
            let (ok, said) = place.run(script).await;
            assert!(!ok && said.contains("not implemented"), "{said}");
        }
        // Not every computer has MPTCP turned on.
        assert!(place.run_in(&place.policy(Off), &fast).await.0);
        assert!(
            place.run("python3 -c 'import socket; a, b = socket.socketpair(); a.sendmsg([b\"x\"]); assert b.recv(1) == b\"x\"'").await.0
        );
    }

    /// The settings of every app, the screen and the keyboard. Services outside do what they are told, and don't ask.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn services_of_the_system_do_nothing_for_it() {
        let place = Place::new();
        let app = nb_core::new_id("dev.example.sandbox");
        let set = format!("defaults write {app} a 1");
        let has = async || place.run_in(&place.policy(Off), &format!("defaults read {app} a")).await.0;
        assert!(!place.run(&set).await.0 && !has().await);
        assert!(place.run_in(&place.policy(Off), &set).await.0 && has().await);
        assert!(place.run_in(&place.policy(Off), &format!("defaults delete {app}")).await.0);

        let look_up = |service: &str| {
            format!(
                "/usr/bin/python3 -c 'import ctypes; c = ctypes.CDLL(None); port = ctypes.c_uint(); own = ctypes.c_uint.in_dll(c, \"bootstrap_port\"); raise SystemExit(c.bootstrap_look_up(own, b\"{service}\", ctypes.byref(port)))'"
            )
        };
        assert!(place.run(&look_up("com.apple.system.notification_center")).await.0, "the way to ask works");
        for service in
            ["com.apple.tccd", "com.apple.windowserver.active", "com.apple.pasteboard.1", "com.apple.coreservices.launchservicesd"]
        {
            assert!(!place.run(&look_up(service)).await.0, "{service}");
            assert!(place.run_in(&place.policy(Off), &look_up(service)).await.0, "{service}");
        }
        let denied = |what: &str| {
            format!(
                "/usr/bin/python3 -c 'import ctypes, os; raise SystemExit(ctypes.CDLL(None).sandbox_check(os.getpid(), b\"{what}\", 0))'"
            )
        };
        for what in ["hid-control", "appleevent-send", "job-creation", "lsopen"] {
            assert!(!place.run(&denied(what)).await.0 && place.run_in(&place.policy(Off), &denied(what)).await.0, "{what}");
        }
    }

    /// What is typed there can be a password, and what is written there looks like it comes from its programs.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn terminals_of_others_are_closed_and_its_own_are_not() {
        let place = Place::new();
        let (mut ours, mut theirs) = (0, 0);
        let mut name = [0u8; 128];
        // SAFETY: the call writes the two numbers and the name, for which there is room.
        assert_eq!(
            unsafe { libc::openpty(&mut ours, &mut theirs, name.as_mut_ptr().cast(), std::ptr::null_mut(), std::ptr::null_mut()) },
            0
        );
        let terminal = std::ffi::CStr::from_bytes_until_nul(&name).unwrap().to_str().unwrap();
        for script in [format!("echo x > {terminal}"), format!("exec 3< {terminal}")] {
            assert!(!place.run(&script).await.0, "{script}");
            assert!(place.run_in(&place.policy(Off), &script).await.0, "{script}");
        }
        let own = "/usr/bin/python3 -c 'import os, pty; a, b = pty.openpty(); c = os.open(os.ttyname(b), os.O_RDWR); os.write(c, b\"x\"); assert os.read(a, 1) == b\"x\"'";
        assert_eq!(place.run(own).await, (true, String::new()));
        // SAFETY: both are open and nobody else has them.
        unsafe { (libc::close(ours), libc::close(theirs)) };
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_closed_folder_stays_closed_in_the_project() {
        let place = Place::new();
        let part = place.0.join("project/part");
        std::fs::create_dir_all(part.join("own")).unwrap();
        let seal = Seal { closed: vec![part.clone()], open: vec![part.join("own")], only_looks: false };
        let policy = place.policy(WorkspaceWrite).with_seal(Some(seal));
        assert!(place.run_in(&policy, "echo x > a && echo x > part/own/a").await.0);
        for script in ["echo x > part/a", "mv part elsewhere", "echo x > ../others/theirs.txt"] {
            assert!(!place.run_in(&policy, script).await.0, "{script}");
        }
        assert!(place.run_in(&place.policy(Off), "echo x > part/b && mv part elsewhere && mv elsewhere part").await.0);
        assert!(!part.join("a").exists() && place.theirs() == "theirs");
    }

    #[test]
    fn a_failure_that_may_come_from_the_sandbox_says_so() {
        assert!(hint(WorkspaceWrite, "touch: /x: Operation not permitted").is_some());
        assert!(hint(WorkspaceWriteOffline, "Could not resolve host: example.com").unwrap().contains("no network"));
        assert!(hint(WorkspaceWrite, "sandbox-exec: sandbox_apply: Operation not permitted").unwrap().contains("--disable-sandbox"));
        assert!(hint(WorkspaceWrite, "Could not resolve host").is_none() && hint(Off, "Permission denied").is_none());
        assert!(hint(WorkspaceWrite, "git@x.example: Permission denied (publickey).").unwrap().contains("nb_pull_request_act"));
        assert!(hint(WorkspaceWrite, "error: gpg failed to sign the data").unwrap().contains("--no-gpg-sign"));
    }
}
