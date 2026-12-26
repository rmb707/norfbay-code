//! Getting a folder ready to be a project: its path, a new folder, a git repository or a clone.
//! Errors are sentences for the person who asked.

use nb_core::{ProviderInstanceConfig, WorkspaceProfile};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

const CLONE_LIMIT: Duration = Duration::from_secs(30 * 60);

/// The provider and model a new project starts on: its profile's, a local model that answers, the one the latest
/// thread used, or the first provider that is set up. Without any of those it is the local one if this computer has a
/// router, else the orchestrator, which always exists and says that no agent is ready.
pub fn starting_model(
    providers: &[ProviderInstanceConfig],
    profile: Option<&WorkspaceProfile>,
    local_answers: bool,
    latest: Option<(String, String)>,
) -> (String, String) {
    const LOCAL: &str = "fleet-local";
    let usable = |id: &str| providers.iter().find(|p| p.enabled && p.id == id);
    if let Some(provider) = profile.and_then(|p| usable(p.default_provider.as_deref()?)) {
        let model = profile.and_then(|p| p.default_model.clone()).unwrap_or_else(|| provider.default_model.clone());
        return (provider.id.clone(), model);
    }
    let local_answers = local_answers && usable(LOCAL).is_some();
    // Orchestrators only hand work on, so one is no use before there is something under Native.
    let can_answer = |p: &ProviderInstanceConfig| {
        p.provider_tier != "orchestrator" || providers.iter().any(|other| other.enabled && other.provider_tier == "frontier")
    };
    let latest = latest.filter(|(id, _)| !local_answers && id != LOCAL && usable(id).is_some_and(can_answer));
    let set_up = || {
        let provider = providers.iter().find(|p| p.enabled && p.id != LOCAL && (p.binary_path.is_some() || p.base_url.is_some()));
        provider.filter(|_| !local_answers).map(|p| (p.id.clone(), p.default_model.clone()))
    };
    latest.or_else(set_up).unwrap_or_else(|| match usable(LOCAL) {
        Some(_) => (LOCAL.into(), "local-coder".into()),
        None => ("frontier-orchestrator".into(), "auto".into()),
    })
}

/// The folder as it is stored: a full path without a trailing slash, so one folder can't become two projects.
pub fn project_root(path: &str) -> Result<PathBuf, String> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err("Enter the full path of the folder, for example ~/code/my-app.".into());
    }
    let mut clean: PathBuf = path.components().collect();
    if clean.components().any(|part| part.as_os_str() == "..") {
        clean = nb_core::files::real_path(&clean).map_err(|e| explain(&clean, &e))?;
    }
    if clean.parent().is_none() {
        return Err("Choose a folder, not the whole disk.".into());
    }
    Ok(clean)
}

/// Makes the folder for a new project. One that already holds files is left alone: opening it is a different choice.
pub fn create_folder(path: &Path, title: &str) -> Result<(), String> {
    if holds_files(path) {
        return Err(format!(
            "{} already exists and has files in it. Choose another name, or open it as an existing folder.",
            path.display()
        ));
    }
    std::fs::create_dir_all(path).map_err(|e| explain(path, &e))?;
    std::fs::write(path.join("README.md"), format!("# {title}\n")).map_err(|e| explain(path, &e))
}

pub async fn init_git(path: &Path) -> Result<(), String> {
    let out = git().await?.args(["init", "--quiet", "-b", "main"]).current_dir(path).output().await;
    finished(out)
}

/// Clones `source` into `dest`. Dropping the future stops git and removes what it had fetched so far.
pub async fn clone_repository(source: &str, dest: &Path) -> Result<(), String> {
    let url = repository_url(source)?;
    if holds_files(dest) {
        return Err(format!("{} already exists and has files in it. Choose another folder name.", dest.display()));
    }
    let mut git = git().await?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| explain(parent, &e))?;
    }
    let mut unfinished = Unfinished(Some(dest.to_path_buf()));
    let clone = git.args(["clone", "--quiet", "--"]).arg(&url).arg(dest).output();
    let out =
        tokio::time::timeout(CLONE_LIMIT, clone).await.map_err(|_| "Cloning took longer than 30 minutes and was stopped.".to_string())?;
    // The address can hold a password, so it never goes back into a message.
    finished(out).map_err(|e| e.replace(&url, "the repository"))?;
    unfinished.0 = None;
    Ok(())
}

/// Accepts what people paste: a web address, an SSH address, `owner/name` on GitHub or a folder.
fn repository_url(source: &str) -> Result<String, String> {
    let source = source.trim();
    let bad = || Err("Enter a repository address, for example https://github.com/owner/name.".to_string());
    if source.is_empty() || source.starts_with('-') || source.contains(char::is_whitespace) {
        return bad();
    }
    if let Some((scheme, _)) = source.split_once("://") {
        return if matches!(scheme, "https" | "http" | "ssh" | "git" | "file") { Ok(source.into()) } else { bad() };
    }
    if source.contains("::") {
        return bad(); // `ext::command` and the like run programs.
    }
    if Path::new(source).is_absolute() || source.split_once(':').is_some_and(|(host, _)| host.contains('@')) {
        return Ok(source.into());
    }
    let parts: Vec<&str> = source.trim_end_matches('/').split('/').collect();
    match parts[..] {
        [owner, name] if !owner.is_empty() && !owner.contains('.') && !name.is_empty() => Ok(format!("https://github.com/{owner}/{name}")),
        [host, _, _, ..] if host.contains('.') && !host.starts_with('.') => Ok(format!("https://{source}")),
        _ => bad(),
    }
}

/// Removes a half-made clone unless it was finished.
struct Unfinished(Option<PathBuf>);

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

async fn git() -> Result<Command, String> {
    nb_core::git_version::check().await.map_err(|e| not_started(&e))?;
    let mut git = Command::new("git");
    git.env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null()).kill_on_drop(true);
    Ok(git)
}

fn not_started(error: &std::io::Error) -> String {
    match error.kind() {
        ErrorKind::NotFound => "Git isn't installed on this computer.".into(),
        ErrorKind::Unsupported => error.to_string(),
        _ => format!("Git could not start: {error}"),
    }
}

fn finished(out: std::io::Result<std::process::Output>) -> Result<(), String> {
    let out = out.map_err(|e| not_started(&e))?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    if said.contains("could not read Username") || said.contains("Authentication failed") || said.contains("Permission denied (publickey)")
    {
        return Err("The repository is private or doesn't exist. Sign in to git on this computer first (for GitHub: gh auth login).".into());
    }
    let reason = said.lines().rev().find_map(|line| line.trim().strip_prefix("fatal: "));
    Err(reason.map_or_else(|| "Git stopped without saying why.".into(), |reason| format!("Git said: {reason}")))
}

fn holds_files(path: &Path) -> bool {
    std::fs::read_dir(path).is_ok_and(|entries| entries.flatten().any(|entry| entry.file_name() != ".DS_Store"))
}

fn explain(path: &Path, error: &std::io::Error) -> String {
    match error.kind() {
        ErrorKind::PermissionDenied => format!("NB Code isn't allowed to use {}. Choose another place.", path.display()),
        ErrorKind::NotFound => format!("{} doesn't exist.", path.display()),
        ErrorKind::NotADirectory | ErrorKind::AlreadyExists => format!("{} is a file, not a folder.", path.display()),
        _ => format!("{}: {error}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(nb_core::new_id("setup"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn one_folder_has_one_path() {
        let disk = if cfg!(windows) { "C:" } else { "" };
        let full = |path: &str| project_root(&format!("{disk}{path}"));
        assert_eq!(full("/work/app/").unwrap(), Path::new(&format!("{disk}/work/app")));
        assert_eq!(full("/work/./app").unwrap(), Path::new(&format!("{disk}/work/app")));
        assert!(project_root("work/app").unwrap_err().contains("full path"));
        assert!(full("/").is_err());
        assert!(full("/no-such-folder/../app").unwrap_err().contains("doesn't exist"));
        let here = scratch();
        let around = format!("{}/x/..", here.display());
        std::fs::create_dir(here.join("x")).unwrap();
        assert!(!project_root(&around).unwrap().to_string_lossy().contains('?'), "a path as people write it");
        std::fs::remove_dir_all(here).unwrap();
    }

    #[test]
    fn a_new_project_never_takes_over_a_folder_with_files() {
        let dir = scratch();
        create_folder(&dir.join("new"), "New").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("new/README.md")).unwrap(), "# New\n");
        assert!(create_folder(&dir.join("new"), "Other").unwrap_err().contains("already exists"));
        assert_eq!(std::fs::read_to_string(dir.join("new/README.md")).unwrap(), "# New\n");
        assert!(create_folder(&dir.join("new/README.md/x"), "X").unwrap_err().contains("is a file"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn repository_addresses() {
        for (typed, url) in [
            ("https://github.com/owner/name.git", "https://github.com/owner/name.git"),
            (" owner/name ", "https://github.com/owner/name"),
            ("gitlab.com/group/sub/name", "https://gitlab.com/group/sub/name"),
            ("git@github.com:owner/name.git", "git@github.com:owner/name.git"),
            #[cfg(unix)]
            ("/work/repo", "/work/repo"),
            #[cfg(windows)]
            (r"C:\work\repo", r"C:\work\repo"),
        ] {
            assert_eq!(repository_url(typed).unwrap(), url);
        }
        for typed in ["", "name", "--upload-pack=touch /tmp/x", "-u/x", "ext::sh -c id", "ext::id", "javascript://x", "../../x"] {
            assert!(repository_url(typed).is_err(), "{typed}");
        }
    }

    #[tokio::test]
    async fn clones_and_leaves_nothing_behind_when_it_fails() {
        let dir = scratch();
        let source = dir.join("source");
        create_folder(&source, "Source").unwrap();
        init_git(&source).await.unwrap();
        clone_repository(&source.display().to_string(), &dir.join("deep/copy")).await.unwrap();
        assert!(dir.join("deep/copy/.git").exists());

        let missing = dir.join("missing").display().to_string();
        let error = clone_repository(&missing, &dir.join("failed")).await.unwrap_err();
        assert!(!error.contains(&missing), "{error}");
        assert!(!dir.join("failed").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_new_project_starts_on_a_model_that_can_answer() {
        let provider = |id: &str, base_url: Option<&str>| -> ProviderInstanceConfig {
            serde_json::from_value(serde_json::json!({
                "id": id, "display_name": id, "driver": "open_ai_compat", "enabled": true, "is_open_weight": false,
                "provider_tier": "frontier", "base_url": base_url, "default_model": format!("{id}-model"), "allowed_models": [],
            }))
            .unwrap()
        };
        let providers =
            [provider("fleet-local", Some("http://127.0.0.1:1")), provider("router", None), provider("mine", Some("http://127.0.0.1:2"))];
        let profile = |provider: &str| -> WorkspaceProfile {
            serde_json::from_value(serde_json::json!({ "id": "p", "name": "P", "default_provider": provider, "default_model": "chosen" }))
                .unwrap()
        };
        let start = |profile: Option<&WorkspaceProfile>, local, latest: Option<&str>| {
            let (id, model) = starting_model(&providers, profile, local, latest.map(|id| (id.to_string(), "used".to_string())));
            format!("{id}/{model}")
        };
        assert_eq!(start(Some(&profile("router")), true, None), "router/chosen");
        assert_eq!(start(Some(&profile("removed")), true, Some("mine")), "fleet-local/local-coder");
        assert_eq!(start(None, false, Some("router")), "router/used");
        assert_eq!(start(None, false, Some("removed")), "mine/mine-model");
        assert_eq!(starting_model(&providers[1..], None, true, None).0, "mine", "another router that answers is not set up here");
        let mut own = [provider("frontier-orchestrator", None), provider("ollama", Some("http://127.0.0.1:3"))];
        (own[0].provider_tier, own[1].provider_tier) = ("orchestrator".into(), "local".into());
        let latest = || Some(("frontier-orchestrator".to_string(), "auto".to_string()));
        assert_eq!(starting_model(&own, None, false, latest()).0, "ollama", "the orchestrator has nothing to choose from");
        own[1].provider_tier = "frontier".into();
        assert_eq!(starting_model(&own, None, false, latest()).0, "frontier-orchestrator");
        assert_eq!(starting_model(&providers[..2], None, false, None).0, "fleet-local");
        assert_eq!(starting_model(&providers[1..2], None, false, None).0, "frontier-orchestrator");
    }
}
