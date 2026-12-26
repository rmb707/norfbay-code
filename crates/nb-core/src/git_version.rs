//! Which Git NB Code works with, and how to get it.

use serde::Serialize;
use std::io::{Error, ErrorKind, Result};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

/// The first that puts changes together without touching the files (`merge-tree --write-tree`) and heeds
/// `safe.bareRepository`. Older ones ignore that setting without a word.
const NEEDED: (u32, u32) = (2, 38);

/// Why the Git here can't be used.
#[derive(Serialize)]
pub struct Problem {
    /// Ends where the command belongs.
    pub what: String,
    /// Puts it right, in a terminal.
    pub command: &'static str,
}

impl Problem {
    pub fn missing() -> Self {
        let command = if cfg!(target_os = "macos") {
            "xcode-select --install"
        } else if cfg!(windows) {
            "winget install --id Git.Git -e"
        } else {
            "sudo apt install git"
        };
        Self { what: "Git is not installed. This command installs it:".into(), command }
    }

    /// `said` is what `git --version` prints.
    pub fn too_old(said: &str) -> Option<Self> {
        let version = said.trim().strip_prefix("git version ")?.split(' ').next()?;
        let mut numbers = version.split('.').map_while(|part| part.parse::<u32>().ok());
        if (numbers.next()?, numbers.next()?) >= NEEDED {
            return None;
        }
        let (how, command) = if cfg!(target_os = "macos") {
            (
                "Update Apple's Command Line Tools in System Settings, under General, Software Update. With Homebrew, this command does it:",
                "brew install git",
            )
        } else if cfg!(windows) {
            ("This command updates it:", "winget install --id Git.Git -e")
        } else {
            (
                "https://git-scm.com/downloads/linux says how to get it. On Ubuntu, this command does it:",
                "sudo add-apt-repository -y ppa:git-core/ppa && sudo apt update && sudo apt install -y git",
            )
        };
        let (major, minor) = NEEDED;
        Some(Self { what: format!("This computer has Git {version}, and NB Code needs {major}.{minor} or newer. {how}"), command })
    }
}

/// Asked until one fits, because the user may be installing it right now.
static FITS: AtomicBool = AtomicBool::new(false);

fn ask() -> Command {
    let mut git = Command::new("git");
    git.arg("--version").stdin(Stdio::null());
    git
}

fn judge(answer: Result<Output>) -> Result<()> {
    if let Some(Problem { what, command }) = Problem::too_old(&String::from_utf8_lossy(&answer?.stdout)) {
        return Err(Error::new(ErrorKind::Unsupported, format!("{what} {command}")));
    }
    FITS.store(true, Ordering::Relaxed);
    Ok(())
}

/// Fails with what to do when the Git here is missing (`NotFound`) or too old (`Unsupported`).
pub async fn check() -> Result<()> {
    if FITS.load(Ordering::Relaxed) { Ok(()) } else { judge(tokio::process::Command::from(ask()).kill_on_drop(true).output().await) }
}

/// `check` for code that isn't async.
pub(crate) fn check_blocking() -> Result<()> {
    if FITS.load(Ordering::Relaxed) { Ok(()) } else { judge(ask().output()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_git_is_told_from_one_that_fits() {
        for fits in ["2.38.0", "2.39.5 (Apple Git-154)", "2.54.0.windows.1", "2.100.0", "3.0.0", "2.38.0-rc1"] {
            assert!(Problem::too_old(&format!("git version {fits}\n")).is_none(), "{fits}");
        }
        for (old, version) in [("2.37.7", "2.37.7"), ("2.9.0", "2.9.0"), ("2.24.3 (Apple Git-128)", "2.24.3"), ("1.8.3.1", "1.8.3.1")] {
            let Problem { what, command } = Problem::too_old(&format!("git version {old}\n")).unwrap();
            assert!(what.starts_with(&format!("This computer has Git {version}, and NB Code needs 2.38 or newer. ")), "{what}");
            assert!(what.ends_with(':') && command.contains("install"), "{what} {command}");
        }
        assert!(Problem::too_old("something else").is_none());
    }
}
