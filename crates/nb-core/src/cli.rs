//! Finds the agent CLIs people install themselves, and says what to do when one is missing.

use crate::{ProviderDriverKind, ProviderInstanceConfig, nb_home_dir};
use std::path::{Path, PathBuf};

/// An agent command NB Code can drive.
pub struct AgentCli {
    pub command: &'static str,
    pub name: &'static str,
    /// The maker's install command, when there is one to quote.
    pub install: Option<&'static str>,
    /// What to type in a terminal to sign in.
    pub sign_in: &'static str,
}

impl AgentCli {
    pub fn missing(&self) -> String {
        let how = self.install.map(|command| format!(" with `{command}`")).unwrap_or_default();
        format!(
            "{} isn't installed on the computer running NB Code. Install it{how}, then run `{}` in a terminal to sign in.",
            self.name, self.sign_in
        )
    }

    pub fn signed_out(&self) -> String {
        // The app has a button for these, which also signs in to the right one of several accounts.
        if matches!(self.command, "claude" | "codex" | "cursor-agent" | "grok") {
            return format!("{} is signed out. Press Test in Settings, Providers to sign in again.", self.name);
        }
        format!("{} is signed out. Run `{}` in a terminal on the computer running NB Code, then try again.", self.name, self.sign_in)
    }
}

impl ProviderDriverKind {
    /// Whether NB Code runs the agent itself, with its own tools. Others bring their own and get ours over MCP.
    pub fn runs_in_nb_code(&self) -> bool {
        matches!(self, Self::OpenAiCompat | Self::AnthropicApi)
    }

    /// The command behind this kind of provider, or `None` for one that is reached over HTTP.
    pub fn cli(&self) -> Option<AgentCli> {
        // For PowerShell on Windows: the scripts for a Unix shell refuse to run there.
        let maker = |unix, windows| Some(if cfg!(windows) { windows } else { unix });
        let (command, name, install, sign_in) = match self {
            // An added agent has no command of its own here: `AddedAgent` says how to start it.
            Self::OpenAiCompat | Self::AnthropicApi | Self::AcpAgent => return None,
            Self::ClaudeCli => (
                "claude",
                "Claude Code",
                maker("curl -fsSL https://claude.ai/install.sh | bash", "irm https://claude.ai/install.ps1 | iex"),
                "claude",
            ),
            Self::CodexCli => (
                "codex",
                "Codex",
                maker("curl -fsSL https://chatgpt.com/codex/install.sh | sh", "irm https://chatgpt.com/codex/install.ps1 | iex"),
                "codex login",
            ),
            Self::CursorCli => (
                "cursor-agent",
                "Cursor",
                maker("curl https://cursor.com/install -fsS | bash", "irm 'https://cursor.com/install?win32=true' | iex"),
                "cursor-agent login",
            ),
            Self::GrokAcp => (
                "grok",
                "Grok",
                maker("curl -fsSL https://x.ai/cli/install.sh | bash", "irm https://x.ai/cli/install.ps1 | iex"),
                "grok login",
            ),
            Self::AntigravityAcp => (
                "agy",
                "Antigravity",
                maker(
                    "curl -fsSL https://antigravity.google/cli/install.sh | bash",
                    "irm https://antigravity.google/cli/install.ps1 | iex",
                ),
                "agy login",
            ),
            Self::MuseCli => ("muse", "Muse Code", None, "muse"),
        };
        Some(AgentCli { command, name, install, sign_in })
    }
}

impl ProviderInstanceConfig {
    /// The program that runs this provider, or what to tell someone who doesn't have it.
    pub fn find_program(&self) -> Result<PathBuf, String> {
        let cli = self.driver.cli().ok_or_else(|| format!("{} isn't a command-line tool.", self.display_name))?;
        let saved = self.binary_path.as_deref().map(str::trim).filter(|path| !path.is_empty());
        // A saved path goes stale when the tool is reinstalled somewhere else.
        saved
            .and_then(|path| if path.contains(std::path::is_separator) { runnable(Path::new(path)) } else { find_cli(path) })
            .or_else(|| AntigravityCopy::find().filter(|_| self.driver == ProviderDriverKind::AntigravityAcp).map(|copy| copy.program))
            .or_else(|| find_cli(cli.command))
            .ok_or_else(|| cli.missing())
    }
}

/// An Antigravity of NB Code's own, with the profile that holds its login and conversations.
#[derive(Debug, Clone, PartialEq)]
pub struct AntigravityCopy {
    pub program: PathBuf,
    pub profile: PathBuf,
}

impl AntigravityCopy {
    /// Where NB Code keeps it.
    pub fn home() -> PathBuf {
        nb_home_dir().join("providers/antigravity")
    }

    /// The copy in use. Until T3 Code's has been copied, that is the one to go on with.
    pub fn find() -> Option<Self> {
        Self::kept_in(&Self::home()).or_else(Self::to_adopt)
    }

    /// T3 Code's, unless the person is new and hasn't asked for what is there.
    pub fn to_adopt() -> Option<Self> {
        let theirs = Self::of_t3(&std::env::home_dir()?.join(".t3"))?;
        (!crate::load_user_settings().t3_not_asked).then_some(theirs)
    }

    pub fn kept_in(home: &Path) -> Option<Self> {
        Some(Self { program: runnable(&home.join("bin/antigravity"))?, profile: profile_in(home)? })
    }

    /// The one T3 Code set up: its newest program, and its profile.
    pub fn of_t3(t3: &Path) -> Option<Self> {
        let folders = |path: PathBuf| std::fs::read_dir(path).into_iter().flatten().flatten().map(|entry| entry.path());
        let programs = folders(t3.join("tools/antigravity-acp"))
            .flat_map(|platform| folders(platform.join("versions")))
            .filter_map(|version| runnable(&version.join("antigravity")));
        let newest = programs.max_by_key(|program| program.metadata().and_then(|about| about.modified()).ok())?;
        Some(Self { program: newest, profile: profile_in(&t3.join("userdata/providers/antigravity"))? })
    }
}

/// Each account has a folder with a long number for a name. The first one with a profile counts.
fn profile_in(home: &Path) -> Option<PathBuf> {
    let mut folders: Vec<PathBuf> = std::fs::read_dir(home).ok()?.flatten().map(|entry| entry.path()).collect();
    folders.sort();
    folders.into_iter().find(|folder| folder.join("antigravity-acp").is_dir())
}

pub(crate) fn runnable(path: &Path) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let found = path.metadata().ok()?;
        (found.is_file() && found.permissions().mode() & 0o111 != 0).then(|| path.to_path_buf())
    }
    #[cfg(windows)]
    {
        let is_file = |path: &Path| path.metadata().is_ok_and(|found| found.is_file());
        if path.extension().is_some() {
            return is_file(path).then(|| path.to_path_buf());
        }
        // npm puts a shell script without an ending next to the one that Windows can start.
        let endings = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into());
        endings.split(';').filter(|ending| !ending.is_empty()).find_map(|ending| {
            let mut candidate = path.as_os_str().to_os_string();
            candidate.push(ending.to_ascii_lowercase());
            let candidate = PathBuf::from(candidate);
            is_file(&candidate).then_some(candidate)
        })
    }
}

/// The shell that comes with Git for Windows. Commands are written for a shell like it, and what they may do is read
/// the same way. The `bash` that Windows itself has belongs to Linux on Windows.
#[cfg(windows)]
pub fn git_bash() -> &'static Path {
    static BASH: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        let usual = PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into())).join("Git");
        let git = find_cli("git");
        let around = git.iter().flat_map(|git| git.ancestors().skip(1).take(4).map(Path::to_path_buf));
        around
            .chain([usual.clone()])
            .map(|git| git.join(r"bin\bash.exe"))
            .find(|bash| bash.is_file())
            .unwrap_or(usual.join(r"bin\bash.exe"))
    });
    &BASH
}

/// Looks for a command where installers put them, then on `PATH`.
pub fn find_cli(name: &str) -> Option<PathBuf> {
    let home = std::env::home_dir().unwrap_or_default();
    find_cli_in(name, &home, &std::env::var_os("PATH").unwrap_or_default())
}

fn find_cli_in(name: &str, home: &Path, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let mut dirs = vec![home.join(".local/bin"), home.join(".grok/bin")];
    // An empty entry means the folder NB Code happens to run in.
    dirs.extend(std::env::split_paths(path).filter(|dir| dir.is_absolute()));
    // An app opened from the desktop doesn't get the PATH a terminal builds, so look there too.
    dirs.extend([".claude/local", ".npm-global/bin", ".local/share/pnpm", "Library/pnpm"].map(|dir| home.join(dir)));
    #[cfg(unix)]
    dirs.push("/home/linuxbrew/.linuxbrew/bin".into());
    #[cfg(windows)]
    {
        dirs.push(home.join("AppData/Roaming/npm"));
        dirs.push(home.join("AppData/Local/Programs"));
        dirs.push(home.join(".cargo").join("bin"));
        dirs.push(home.join(".bun").join("bin"));
    }
    let mut node_versions: Vec<PathBuf> = std::fs::read_dir(home.join(".nvm/versions/node"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|version| version.path().join("bin"))
        .collect();
    node_versions.sort_by_key(|dir| std::cmp::Reverse(dir.metadata().and_then(|m| m.modified()).ok()));
    dirs.extend(node_versions);
    dirs.iter().find_map(|dir| runnable(&dir.join(name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows starts a program by its ending.
    fn exe(name: &str) -> String {
        if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
    }

    fn program(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn finds_a_command_where_installers_put_it() {
        let home = std::env::temp_dir().join(crate::new_id("nb-find-cli"));
        let find = |path: &str| find_cli_in("claude", &home, path.as_ref());
        assert_eq!(find(""), None);

        std::fs::create_dir_all(home.join("on-path")).unwrap();
        let on_path = home.join("on-path").display().to_string();
        #[cfg(unix)]
        {
            // A leftover that can't run is not an installation.
            std::fs::write(home.join(exe("on-path/claude")), "notes").unwrap();
            assert_eq!(find(&on_path), None);
        }

        let nvm = home.join(exe(".nvm/versions/node/v24.1.0/bin/claude"));
        program(&nvm);
        assert_eq!(find(&on_path), Some(nvm));
        program(&home.join(exe("on-path/claude")));
        assert_eq!(find(&on_path), Some(home.join(exe("on-path/claude"))));
        program(&home.join(exe(".local/bin/claude")));
        assert_eq!(find(&on_path), Some(home.join(exe(".local/bin/claude"))));
        #[cfg(windows)]
        {
            let cmd = home.join(".local/bin/my-win-tool.cmd");
            std::fs::write(&cmd, "@echo off\r\n").unwrap();
            assert_eq!(find_cli_in("my-win-tool", &home, "".as_ref()), Some(cmd));
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_missing_tool_says_how_to_get_it() {
        let provider = ProviderInstanceConfig {
            id: "muse".into(),
            display_name: "Muse Code".into(),
            driver: ProviderDriverKind::MuseCli,
            enabled: true,
            is_open_weight: false,
            provider_tier: "frontier".into(),
            base_url: None,
            binary_path: Some("/nowhere/muse".into()),
            home_path: None,
            default_model: String::new(),
            allowed_models: vec![],
            extra_body: None,
            api_key_ref: None,
        };
        // The saved path is stale, so only a copy that is really on this computer counts.
        match provider.find_program() {
            Ok(program) => assert_eq!(Some(program), find_cli("muse")),
            Err(error) => assert!(error.starts_with("Muse Code isn't installed"), "{error}"),
        }
        let claude = ProviderDriverKind::ClaudeCli.cli().unwrap().missing();
        assert!(claude.contains("claude.ai/install.") && claude.contains("sign in"), "{claude}");
        // A new computer has curl, but not npm.
        let codex = ProviderDriverKind::CodexCli.cli().unwrap().missing();
        assert!(codex.contains(if cfg!(windows) { "`irm " } else { "`curl " }) && !codex.contains("npm"), "{codex}");
    }
}
