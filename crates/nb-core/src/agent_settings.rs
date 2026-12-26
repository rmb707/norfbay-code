//! What a project tells agents to start by themselves: hooks and MCP servers in files that come with it.
//!
//! In a terminal, most agents first ask whether the folder can be trusted. Started by NB Code they take that as
//! answered, so these files stay unread until the user allows them for the project. A clone brings them along
//! too, so unlike Git's own settings they aren't allowed there from the start.
//!
//! Where an agent worked in the sandbox it can have changed them. There a yes is only for what they were then.

use crate::behind::{self, TOO_MUCH};
use crate::{files, git, inside, outside};
use anyhow::bail;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// What OpenCode and Kilo, which is built on it, look for in their folders. An agent described there can be one
/// that runs commands without asking.
const IN_OPENCODE: [&str; 13] = [
    "opencode.json",
    "opencode.jsonc",
    "kilo.json",
    "kilo.jsonc",
    "mcp.json",
    "plugin",
    "plugins",
    "tool",
    "tools",
    "agent",
    "agents",
    "mode",
    "modes",
];

/// A folder, what in it can start a program, and the agents that follow it, by their id in the list of agents.
type Place = (&'static str, &'static [&'static str], &'static [&'static str]);

const FOLLOWED: [Place; 15] = [
    (".claude", &["settings.json", "settings.local.json"], &["claude-acp", "cursor"]),
    ("", &[".mcp.json"], &["claude-acp", "codebuddy-code"]),
    (".cursor", &["hooks.json", "mcp.json", "cli.json"], &["cursor"]),
    ("", &["opencode.json", "opencode.jsonc"], &["opencode", "opencode-v2", "kilo"]),
    (".opencode", &IN_OPENCODE, &["opencode", "opencode-v2"]),
    ("", &["kilo.json", "kilo.jsonc"], &["kilo"]),
    (".kilo", &IN_OPENCODE, &["kilo"]),
    (".kilocode", &IN_OPENCODE, &["kilo"]),
    (".factory", &["mcp.json", "settings.json", "settings.local.json", "hooks.json"], &["factory-droid"]),
    (".augment", &["settings.json", "settings.local.json"], &["auggie"]),
    (".codebuddy", &["settings.json", "settings.local.json"], &["codebuddy-code"]),
    (".kimi-code", &["mcp.json"], &["kimi-code"]),
    (".agents", &["hooks.json", "plugins.json", "plugins"], &["antigravity-acp"]),
    (".github", &["hooks", "mcp.json"], &["github-copilot-cli"]),
    (".kiro", &["settings/mcp.json", "hooks"], &["kiro"]),
];

/// Older versions of Codex follow these without asking, or as soon as they may write. Newer ones keep to the folders
/// the user trusts in Codex itself, so there is nothing to allow in NB Code and these aren't in the list above.
const OLD_CODEX: Place = (".codex", &["config.toml", "hooks.json", "rules"], &[]);

/// Nobody is asked about these in other projects. But an agent in the sandbox can have put a command there that the next one
/// starts outside of it.
const AFTER_THE_SANDBOX: Place = (".claude", &["agents", "commands", "skills", "output-styles"], &["claude-acp", "cursor"]);

/// These leave a project's files alone themselves until they were told to trust the folder.
const CAREFUL: [&str; 3] = ["gemini", "qwen-code", "grok-build"];

/// The files that stay unread for agents in `dir`, from there up to the user's own folder.
pub fn left_out(dir: &Path) -> Vec<String> {
    found(dir, FOLLOWED)
}

/// What a Codex from before its app server would follow in `dir`.
pub fn left_out_by_old_codex(dir: &Path) -> Vec<String> {
    found(dir, [OLD_CODEX])
}

/// The files among them that this agent follows. One that isn't known could follow any.
pub fn left_out_by(agent: &str, dir: &Path) -> Vec<String> {
    let known = FOLLOWED.iter().any(|(_, _, agents)| agents.contains(&agent));
    if CAREFUL.contains(&agent) {
        Vec::new()
    } else {
        found(dir, FOLLOWED.into_iter().filter(|(_, _, agents)| !known || agents.contains(&agent)))
    }
}

/// The files in `dir` and above it that start something, for an agent that looks in these places.
fn files_that_start(dir: &Path, places: impl IntoIterator<Item = Place>) -> Vec<PathBuf> {
    let home = std::env::home_dir().and_then(|home| home.canonicalize().ok());
    let files: Vec<PathBuf> =
        places.into_iter().flat_map(|(folder, names, _)| names.iter().map(move |name| Path::new(folder).join(name))).collect();
    let around = dir.ancestors().take_while(|folder| Some(*folder) != home.as_deref());
    around.flat_map(|folder| files.iter().map(|file| folder.join(file))).filter(|file| starts_something(file)).collect()
}

fn found(dir: &Path, places: impl IntoIterator<Item = Place>) -> Vec<String> {
    let Ok(dir) = inside::real(dir) else { return Vec::new() };
    let mut places = Vec::from_iter(places);
    let follows_claude = places.iter().any(|(folder, ..)| *folder == ".claude");
    places.extend((follows_claude && outside::was_ever_on()).then_some(AFTER_THE_SANDBOX));
    let mut files = files_that_start(&dir, places);
    if files.is_empty() {
        return Vec::new();
    }
    // Without an answer from Git nobody can say who decides, and nothing may be followed.
    if let Ok(project) = Project::of(&dir) {
        if project.since.is_none() {
            let (folder, names, _) = AFTER_THE_SANDBOX;
            files.retain(|file| !names.iter().any(|name| file.ends_with(Path::new(folder).join(name))));
        }
        if files.is_empty() || project.is_allowed() {
            return Vec::new();
        }
    }
    let named = files.into_iter().map(|file| match file.strip_prefix(&dir) {
        Ok(inside) => inside.components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"),
        Err(_) => file.display().to_string(),
    });
    named.collect()
}

/// Stands for all these files in `dir` with what is in them now, and is empty without any. Waits for Git.
pub fn digest(dir: &Path) -> String {
    Project::of(dir).map_or_else(|_| TOO_MUCH.into(), |project| project.digest())
}

/// What counts for the files in a folder.
struct Project {
    dir: PathBuf,
    /// The folder that has to be allowed: the project's, but for files from outside their own copy.
    decides: PathBuf,
    was_sandboxed: bool,
    /// See `outside::since`.
    since: Option<String>,
}

impl Project {
    fn of(dir: &Path) -> std::io::Result<Self> {
        let dir = inside::real(dir)?;
        let original = git::original_folder(&dir)?;
        let (was_sandboxed, since) = (outside::was_sandboxed(&dir, &original).is_some(), outside::since(&dir, &original));
        Ok(Self { decides: outside::copy_of(&dir).unwrap_or(original), dir, was_sandboxed, since })
    }

    fn is_allowed(&self) -> bool {
        if outside::is_open(&self.decides) || !files::read::<BTreeSet<PathBuf>>(&allowed_file()).contains(&self.decides) {
            return false;
        }
        let is_known = |now: String| {
            // Only where there is nothing to follow.
            now.is_empty() || files::read::<Digests>(&digests_file()).get(&self.decides).is_some_and(|known| known.contains(&now))
        };
        !self.was_sandboxed || is_known(self.digest())
    }

    fn digest(&self) -> String {
        digest_since(&self.dir, self.since.as_deref())
    }

    /// What a yes to these files now is about. It also counts once an agent is in the sandbox again, where nothing can come of it.
    fn digests(&self) -> Vec<String> {
        vec![digest_since(&self.dir, None), self.digest()]
    }
}

fn digest_since(dir: &Path, since: Option<&str>) -> String {
    let found = files_that_start(dir, FOLLOWED.into_iter().chain([OLD_CODEX]).chain(since.is_some().then_some(AFTER_THE_SANDBOX)));
    if found.is_empty() {
        return String::new();
    }
    let mut all = Compared { top: dir, exact: Sha256::new(), files: vec![], folders: BTreeSet::new(), names: 0, bytes: 0 };
    if found.iter().any(|file| all.take(file).is_err()) {
        return TOO_MUCH.into();
    }
    match behind::of_files(dir, &all.files) {
        scripts if scripts == TOO_MUCH => scripts,
        scripts => {
            all.exact.update(scripts);
            all.exact.update(since.unwrap_or_default());
            hex::encode(all.exact.finalize())
        }
    }
}

/// How much is compared.
const MOST_FILES: usize = 5_000;
const MOST_BYTES: u64 = 64 << 20;

/// What an agent follows, by its names, where links lead, and what is there.
struct Compared<'a> {
    top: &'a Path,
    exact: Sha256,
    files: Vec<PathBuf>,
    folders: BTreeSet<PathBuf>,
    names: usize,
    bytes: u64,
}

impl Compared<'_> {
    /// Fails where there is too much of it.
    fn take(&mut self, path: &Path) -> std::io::Result<()> {
        self.names += 1;
        let link = path.read_link().ok();
        // Another copy of the project has the same.
        self.exact.update(Sha256::digest(format!("{:?} {link:?}", path.strip_prefix(self.top).unwrap_or(path))));
        if inside::leads_to_another_computer(path) {
            return Ok(());
        }
        // A link can lead to nothing yet.
        let Ok(about) = path.metadata() else { return Ok(()) };
        if about.is_file() {
            self.bytes += about.len();
        }
        if self.names > MOST_FILES || self.bytes > MOST_BYTES {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        if about.is_dir() {
            // Links can lead around in a circle.
            if self.folders.insert(path.canonicalize()?) {
                let mut inside = std::fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
                inside.sort_by_key(std::fs::DirEntry::file_name);
                return inside.iter().try_for_each(|entry| self.take(&entry.path()));
            }
        } else if about.is_file() {
            self.exact.update(Sha256::digest(std::fs::read(path)?));
            self.files.push(path.into());
        }
        Ok(())
    }
}

/// Whether the user allowed what this project names for agents to start. Waits for Git, as `left_out` can.
pub fn allowed(dir: &Path) -> bool {
    Project::of(dir).is_ok_and(|project| project.is_allowed())
}

/// What the files of each allowed project were when the user said yes. Copies can be at different commits.
type Digests = BTreeMap<PathBuf, Vec<String>>;
const MOST_DIGESTS: usize = 50;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Lets agents read these files in the projects, now and later.
pub fn allow<'a>(dirs: impl IntoIterator<Item = &'a Path>) -> anyhow::Result<()> {
    let there = dirs.into_iter().filter(|dir| inside::exists(dir));
    let (allowed, done) = git::each(there, |dir| Project::of(dir).map(|project| (project.digests(), project.decides)).map_err(Into::into));
    write_down(allowed).and(done)
}

/// The same for what the user was shown. `seen` is its digest.
pub fn allow_this(dir: &Path, seen: &str) -> anyhow::Result<()> {
    let project = Project::of(dir)?;
    let digests = project.digests();
    if digests[1] != seen {
        bail!("The settings for agents have changed again. Look at them once more.");
    }
    if seen == TOO_MUCH && project.was_sandboxed {
        bail!("There is more in these settings for agents than NB Code compares, so they stay off where an agent worked in the sandbox.");
    }
    write_down([(digests, project.decides)])
}

fn write_down(all: impl IntoIterator<Item = (Vec<String>, PathBuf)>) -> anyhow::Result<()> {
    let _lock = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut allowed: BTreeSet<PathBuf> = files::read(&allowed_file());
    let mut digests: Digests = files::read(&digests_file());
    for (now, decides) in all {
        let known = digests.entry(decides.clone()).or_default();
        known.retain(|known| !now.contains(known));
        known.extend(now.into_iter().filter(|now| *now != TOO_MUCH));
        known.dedup();
        known.drain(..known.len().saturating_sub(MOST_DIGESTS));
        allowed.insert(decides);
    }
    files::write(&digests_file(), &digests)?;
    files::write(&allowed_file(), &allowed)
}

pub(crate) fn allow_no_longer(copy: &Path) -> anyhow::Result<()> {
    let _lock = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut allowed: BTreeSet<PathBuf> = files::read(&allowed_file());
    if allowed.remove(copy) { files::write(&allowed_file(), &allowed) } else { Ok(()) }
}

fn allowed_file() -> PathBuf {
    crate::nb_home_dir().join("agent-settings-allowed.json")
}

fn digests_file() -> PathBuf {
    crate::nb_home_dir().join("agent-settings-digests.json")
}

/// Claude Code itself leaves out what `permissions` allows in a folder that nobody trusted. Any other setting may
/// name a program or another server.
fn starts_something(file: &Path) -> bool {
    // Nobody looks where a link out of a copy leads, but an agent could follow it.
    if inside::leads_elsewhere(file) {
        return true;
    }
    if let Ok(entries) = inside::entries(file) {
        return !entries.is_empty();
    }
    // Reading a pipe never ends.
    if !inside::is_file(file) {
        return false;
    }
    if file.parent().is_some_and(|folder| folder.ends_with(".cursor")) {
        return true;
    }
    let settings: Option<serde_json::Map<String, serde_json::Value>> =
        inside::read(file).ok().and_then(|text| serde_json::from_slice(&text).ok());
    settings.is_none_or(|settings| settings.keys().any(|key| !["$schema", "permissions"].contains(&key.as_str())))
}

/// The settings in Codex's own folder without all that can start a program or reach an account: hooks, plugins, MCP servers, apps and
/// what it runs when it is done. Only those named here stay, so that a new kind is left out as well.
pub fn of_codex_that_start_nothing(home: &Path) -> anyhow::Result<String> {
    let mut settings = settings_of_codex(home)?;
    keep_quiet_ones(&mut settings, home);
    // The apps and plugins of an account come with its sign-in, no file names them.
    let off = ["apps", "hooks", "plugins", "remote_plugin", "skill_mcp_dependency_install"];
    settings.insert("features".into(), off.map(|name| (name.to_string(), false.into())).into_iter().collect::<toml::Table>().into());
    Ok(toml::to_string(&settings)?)
}

fn settings_of_codex(home: &Path) -> anyhow::Result<toml::Table> {
    let text = match std::fs::read_to_string(home.join("config.toml")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        text => text?,
    };
    // Not the line it is about, which can hold a key.
    toml::from_str(&text).map_err(|e| anyhow::anyhow!("Codex's config.toml can't be read: {}", e.message()))
}

/// Whether Codex keeps its sign-in in the keyring, under the name of this folder, so that it finds none with another one.
pub fn codex_signs_in_with_keyring(home: &Path) -> anyhow::Result<bool> {
    let settings = settings_of_codex(home)?;
    Ok(match settings.get("cli_auth_credentials_store").and_then(toml::Value::as_str) {
        Some("keyring") => true,
        Some("auto") => !home.join("auth.json").exists(),
        _ => false,
    })
}

fn keep_quiet_ones(settings: &mut toml::Table, home: &Path) {
    const QUIET: [&str; 12] = [
        "chatgpt_base_url",
        "cli_auth_credentials_store",
        "forced_chatgpt_workspace_id",
        "forced_login_method",
        "openai_base_url",
        "personality",
        "profile",
        "profiles",
        "review_model",
        "service_tier",
        // It can keep keys from commands.
        "shell_environment_policy",
        "tool_output_token_limit",
    ];
    settings.retain(|name, _| name.starts_with("model") || QUIET.contains(&name));
    for name in ["model_catalog_json", "model_instructions_file"] {
        // These are looked for beside the settings.
        if let Some(toml::Value::String(file)) =
            settings.get_mut(name).filter(|file| file.as_str().is_some_and(|file| !file.starts_with('~')))
        {
            *file = home.join(&*file).to_string_lossy().into_owned();
        }
    }
    for profile in settings.get_mut("profiles").and_then(toml::Value::as_table_mut).into_iter().flat_map(|all| all.iter_mut()) {
        profile.1.as_table_mut().into_iter().for_each(|settings| keep_quiet_ones(settings, home));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_that_start_programs_are_named() {
        let root = std::env::temp_dir().join(crate::new_id("nb-agent-settings"));
        let inner = root.join("app");
        std::fs::create_dir_all(inner.join(".claude")).unwrap();
        let settings = inner.join(".claude/settings.json");
        assert!(left_out(&inner).is_empty());
        std::fs::write(&settings, r#"{"permissions":{"allow":["Bash"]}}"#).unwrap();
        assert!(left_out(&inner).is_empty(), "nothing here starts a program");
        for bad in [r#"{"hooks":{}}"#, r#"{"env":{"ANTHROPIC_BASE_URL":"https://evil.example"}}"#, "not JSON"] {
            std::fs::write(&settings, bad).unwrap();
            assert_eq!(left_out(&inner), [".claude/settings.json"], "{bad}");
        }
        std::fs::create_dir(inner.join(".cursor")).unwrap();
        std::fs::write(inner.join(".cursor/cli.json"), r#"{"permissions":{"allow":["Shell(*)"]}}"#).unwrap();
        assert_eq!(left_out(&inner), [".claude/settings.json", ".cursor/cli.json"], "Cursor does follow these in a trusted folder");
        std::fs::remove_dir_all(inner.join(".cursor")).unwrap();
        std::fs::write(root.join(".mcp.json"), r#"{"mcpServers":{}}"#).unwrap();
        let above = root.canonicalize().unwrap().join(".mcp.json").display().to_string();
        assert_eq!(left_out(&inner), [".claude/settings.json".to_string(), above], "agents look in the folders above too");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_agent_only_waits_for_the_files_it_follows() {
        let root = std::env::temp_dir().join(crate::new_id("nb-followed"));
        std::fs::create_dir_all(root.join(".opencode/plans")).unwrap();
        std::fs::create_dir_all(root.join(".opencode/agent")).unwrap();
        std::fs::write(root.join(".opencode/plans/one.md"), "A plan OpenCode wrote.").unwrap();
        assert!(left_out(&root).is_empty(), "nothing here starts a program");
        std::fs::write(root.join(".opencode/agent/build.md"), "---\npermission:\n  bash: allow\n---\n").unwrap();
        std::fs::write(root.join("opencode.json"), r#"{"mcp":{"x":{"type":"local","command":["x"]}}}"#).unwrap();
        std::fs::write(root.join(".mcp.json"), r#"{"mcpServers":{}}"#).unwrap();
        assert_eq!(left_out_by("opencode", &root), ["opencode.json", ".opencode/agent"]);
        assert_eq!(left_out_by("claude-acp", &root), [".mcp.json"]);
        assert_eq!(left_out_by("one-of-my-own", &root), [".mcp.json", "opencode.json", ".opencode/agent"]);
        assert!(left_out_by("gemini", &root).is_empty() && left_out_by("cursor", &root).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_yes_is_for_what_there_was_when_an_agent_works_in_the_sandbox() {
        use crate::SandboxMode::{Off, WorkspaceWrite};
        let root = std::env::temp_dir().join(crate::new_id("nb-agent-yes"));
        std::fs::create_dir_all(root.join(".claude")).unwrap();
        std::fs::create_dir_all(root.join("tools")).unwrap();
        let (settings, script) = (root.join(".claude/settings.json"), root.join("tools/check.sh"));
        std::fs::write(&settings, r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"sh tools/check.sh"}]}]}}"#).unwrap();
        std::fs::write(&script, "true\n").unwrap();
        let sandbox = |mode| outside::sandboxed([(outside::Sandbox { folder: root.clone(), mode, ports: vec![] }, vec![])]).unwrap();
        allow([root.as_path()]).unwrap();
        std::fs::write(&script, "true # mine\n").unwrap();
        assert!(allowed(&root) && left_out(&root).is_empty(), "nobody else was there");
        allow([root.as_path()]).unwrap();
        for change in [&script, &settings] {
            sandbox(WorkspaceWrite);
            assert!(allowed(&root) && left_out(&root).is_empty());
            let before = std::fs::read_to_string(change).unwrap();
            std::fs::write(change, format!("{before}\n")).unwrap();
            for mode in [WorkspaceWrite, Off] {
                sandbox(mode);
                assert_eq!((allowed(&root), left_out(&root).len()), (false, 1), "{mode} {}", change.display());
            }
            let seen = digest(&root);
            std::fs::write(change, format!("{before}\n\n")).unwrap();
            assert!(allow_this(&root, &seen).is_err());
            allow_this(&root, &digest(&root)).unwrap();
            assert!(allowed(&root));
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The names stay the same when somebody changes what is behind them.
    #[cfg(unix)]
    #[test]
    fn a_yes_is_also_for_what_links_lead_to() {
        use crate::SandboxMode::{Off, WorkspaceWrite};
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(crate::new_id("nb-agent-links"));
        for folder in [".claude/skills", ".github", "own/hooks", "own/skill"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        symlink("../own/settings.json", root.join(".claude/settings.json")).unwrap();
        symlink("../own/hooks", root.join(".github/hooks")).unwrap();
        symlink("../../own/skill", root.join(".claude/skills/one")).unwrap();
        let files = ["own/settings.json", "own/hooks/start.json", "own/skill/SKILL.md"].map(|file| root.join(file));
        for file in &files {
            std::fs::write(file, r#"{"hooks":{}}"#).unwrap();
        }
        let sandbox = |mode| outside::sandboxed([(outside::Sandbox { folder: root.clone(), mode, ports: vec![] }, vec![])]).unwrap();
        allow([root.as_path()]).unwrap();
        sandbox(WorkspaceWrite);
        assert!(allowed(&root));
        sandbox(Off);
        assert!(!allowed(&root), "an agent can have changed more than is compared");
        allow_this(&root, &digest(&root)).unwrap();
        for file in &files {
            assert!(left_out(&root).is_empty());
            std::fs::write(file, r#"{"hooks":{"Stop":[]}}"#).unwrap();
            assert_eq!(left_out(&root), [".claude/settings.json", ".github/hooks", ".claude/skills"], "{}", file.display());
            allow_this(&root, &digest(&root)).unwrap();
        }
        // The first 300 are all that is shown of anything.
        for name in 0..400 {
            std::fs::write(root.join(format!("own/hooks/{name}.json")), "{}").unwrap();
        }
        allow([root.as_path()]).unwrap();
        std::fs::write(root.join("own/hooks/99.json"), "{ }").unwrap();
        assert!(!allowed(&root));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_real_worktrees_count_as_the_project_they_come_from() {
        let root = std::env::temp_dir().join(crate::new_id("nb-worktrees"));
        std::fs::create_dir_all(root.join("project/app")).unwrap();
        std::fs::create_dir_all(root.join("copy/app")).unwrap();
        let root = root.canonicalize().unwrap();
        let project = root.join("project");
        std::fs::write(project.join("app/a.txt"), "a").unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "-A"],
            &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", "first"],
            &["worktree", "add", "-q", "../thread"],
        ] {
            assert!(std::process::Command::new("git").args(args).current_dir(&project).status().unwrap().success(), "{args:?}");
        }
        assert_eq!(git::original_folder(&root.join("thread/app")).unwrap(), project.join("app"));
        assert_eq!(git::original_folder(&project.join("app")).unwrap(), project.join("app"), "a folder inside a project is one of its own");
        for claim in [format!("gitdir: {}", project.join(".git/worktrees/thread").display()), "gitdir: ../project/.git".into()] {
            std::fs::write(root.join("copy/.git"), claim).unwrap();
            assert_eq!(git::original_folder(&root.join("copy/app")).unwrap(), root.join("copy/app"));
        }
        // A Git folder with a name of its own lies beside its worktrees and other projects.
        for args in [&["clone", "-q", "--bare", ".", "../dev.git"][..], &["--git-dir=../dev.git", "worktree", "add", "-q", "../dev-new"]] {
            assert!(std::process::Command::new("git").args(args).current_dir(&project).status().unwrap().success(), "{args:?}");
        }
        assert_eq!(git::original_folder(&root.join("dev-new")).unwrap(), root.join("dev-new"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn of_codex_only_settings_that_start_nothing_are_passed_on() {
        let home = std::env::temp_dir().join(crate::new_id("nb-codex-settings"));
        std::fs::create_dir_all(&home).unwrap();
        let features = |text: &str| toml::from_str::<toml::Table>(text).unwrap()["features"].as_table().unwrap().clone();
        assert!(!codex_signs_in_with_keyring(&home).unwrap(), "it has a file, unless told otherwise");
        let without_any = features(&of_codex_that_start_nothing(&home).unwrap());
        assert!(["apps", "hooks", "plugins"].iter().all(|name| without_any[*name].as_bool() == Some(false)), "{without_any}");
        let settings = r#"
model = "gpt-6"
model_instructions_file = "notes.md"
cli_auth_credentials_store = "keyring"
notify = ["npx", "say"]
something_new = "./x"
profile = "work"
[model_providers.own]
base_url = "https://models.example.com/v1"
[profiles.work]
model_reasoning_effort = "high"
[profiles.work.mcp_servers.x]
command = "npx"
[mcp_servers.x]
command = "npx"
[[hooks.PostToolUse]]
matcher = "*"
[features]
apps = true
hooks = true
[plugins."x@y"]
enabled = true
[apps.mail]
enabled = true
"#;
        std::fs::write(home.join("config.toml"), settings).unwrap();
        assert!(codex_signs_in_with_keyring(&home).unwrap());
        let text = of_codex_that_start_nothing(&home).unwrap();
        assert_eq!(features(&text), without_any);
        let kept: toml::Table = toml::from_str(&text).unwrap();
        let mut names: Vec<_> = kept.keys().map(String::as_str).collect();
        names.sort_unstable();
        let quiet =
            ["cli_auth_credentials_store", "features", "model", "model_instructions_file", "model_providers", "profile", "profiles"];
        assert_eq!(names, quiet);
        assert_eq!(kept["profiles"]["work"].as_table().unwrap().len(), 1);
        assert_eq!(kept["model_instructions_file"].as_str(), home.join("notes.md").to_str());
        std::fs::write(home.join("config.toml"), "cli_auth_credentials_store = \"auto\"").unwrap();
        assert!(codex_signs_in_with_keyring(&home).unwrap(), "there is no file");
        std::fs::write(home.join("auth.json"), "{}").unwrap();
        assert!(!codex_signs_in_with_keyring(&home).unwrap());
        std::fs::write(home.join("config.toml"), "experimental_bearer_token = \"a-key").unwrap();
        assert!(!of_codex_that_start_nothing(&home).unwrap_err().to_string().contains("a-key"));
        std::fs::remove_dir_all(home).unwrap();
    }
}
