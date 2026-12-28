//! How the agents that NB Code starts get its own tools: a program of NB Code that serves them. An agent without them doesn't
//! say so by itself, so NB Code does.

use nb_core::nb_home_dir;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The name under which an agent knows them.
pub(crate) const NAME: &str = "nb-code";
/// Codex takes no name with a hyphen.
pub(crate) const NAME_IN_CODEX: &str = "nb_code";

/// NB Code's own program.
fn program() -> Option<PathBuf> {
    let own = std::env::current_exe().ok().and_then(|path| Some(as_it_is_now(path.to_str()?)));
    let installed = || nb_home_dir().join("releases/current/nbd");
    own.into_iter().chain(std::iter::once_with(installed)).find(|path| path.file_stem().is_some_and(|name| name == "nbd") && path.is_file())
}

/// Where a program is, by what the system says about a running one. Once an update replaced its file, Linux adds a word to the name.
fn as_it_is_now(running: &str) -> PathBuf {
    running.strip_suffix(" (deleted)").unwrap_or(running).into()
}

/// Whether the agents started here get NB Code's tools: they are a program of their own, which has to be there.
pub fn are_there() -> bool {
    program().is_some()
}

/// The program that serves them, and the address of NB Code.
pub(crate) fn served_by() -> Option<(String, String)> {
    let Some(program) = program() else {
        tracing::warn!("NB Code's own program is gone, so an agent starts without its tools. Restart NB Code");
        return None;
    };
    let address = std::env::var("NB_CODE_INTERNAL_URL").ok().map(|url| url.trim().to_string()).filter(|url| !url.is_empty());
    Some((program.display().to_string(), address.unwrap_or_else(|| "http://127.0.0.1:7337".into())))
}

pub(crate) fn settings(program: &str, address: &str) -> Value {
    json!({ "mcpServers": { NAME: { "command": program, "args": ["mcp-stdio"], "env": { "NB_CODE_URL": address } } } })
}

/// The file that names them for an agent which reads one.
pub(crate) fn settings_file() -> Option<PathBuf> {
    let (program, address) = served_by()?;
    let path = nb_home_dir().join("runtime/nb-mcp-config.json");
    let kept = keep(&path, &settings(&program, &address));
    kept.inspect_err(|error| tracing::warn!("an agent starts without NB Code's tools: {error:#}")).ok()?;
    Some(path)
}

/// A file with these settings, for an agent that reads one. Its name says what is in it, as agents that run may still read another.
pub(crate) fn keep_settings(settings: &Value) -> Option<PathBuf> {
    let name = nb_core::access_key::derived("agent settings", &settings.to_string());
    let path = nb_home_dir().join(format!("runtime/nb-mcp-config-{name}.json"));
    let kept = keep(&path, settings);
    kept.inspect_err(|error| tracing::warn!("an agent starts without NB Code's tools: {error:#}")).ok()?;
    Some(path)
}

/// Agents that start at the same moment write the same.
pub(crate) fn keep(path: &Path, settings: &Value) -> anyhow::Result<()> {
    let there = std::fs::read(path).ok().and_then(|text| serde_json::from_slice::<Value>(&text).ok());
    if there.as_ref() == Some(settings) { Ok(()) } else { nb_core::files::write_without_copy(path, settings) }
}

/// What to say in the chat when an agent has none of these tools.
pub(crate) fn missing(agent: &str, why: &str) -> String {
    tracing::warn!("{agent} works without NB Code's tools: {why}");
    // Codex tells everything it knows about it.
    let why: String = why.lines().next().unwrap_or_default().chars().take(200).collect();
    format!("{agent} works without NB Code's tools in this reply, so it can't start helpers, open pages or ask you with them ({why}).")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_found_again_after_its_file_was_replaced() {
        assert_eq!(as_it_is_now("/opt/nb/nbd (deleted)"), Path::new("/opt/nb/nbd"));
        assert_eq!(as_it_is_now("/opt/nb/nbd"), Path::new("/opt/nb/nbd"));
    }

    #[cfg(unix)]
    #[test]
    fn the_program_that_runs_finds_the_file_that_replaced_its_own() {
        const FILE: &str = "TEST_REPLACES_ITS_FILE";
        if let Some(file) = std::env::var_os(FILE).map(PathBuf::from) {
            let new = file.with_extension("new");
            std::fs::copy(&file, &new).unwrap();
            std::fs::rename(new, &file).unwrap();
            return assert_eq!(program(), Some(file));
        }
        let folder = std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb-replaced"));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("nbd");
        // By another process: what other tests start now would hold on to a file that this one writes, and then Linux
        // refuses to start it.
        let copied = std::process::Command::new("cp").arg(std::env::current_exe().unwrap()).arg(&file).status().unwrap();
        assert!(copied.success());
        let name = "own_tools::tests::the_program_that_runs_finds_the_file_that_replaced_its_own";
        let done = std::process::Command::new(&file).args(["--exact", name]).env(FILE, &file).output().unwrap();
        std::fs::remove_dir_all(folder).unwrap();
        let said = String::from_utf8_lossy(&done.stdout);
        assert!(done.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&done.stderr));
    }

    #[test]
    fn agents_that_start_at_once_all_get_the_settings() {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-own-tools"));
        let path = folder.join("runtime/nb-mcp-config.json");
        for round in 0..20 {
            // As after an update, when what is there names another program.
            let settings = settings("/opt/nb/nbd", &format!("http://127.0.0.1:{round}"));
            std::thread::scope(|scope| {
                let agents: Vec<_> = (0..16).map(|_| scope.spawn(|| keep(&path, &settings))).collect();
                agents.into_iter().for_each(|agent| agent.join().unwrap().unwrap());
            });
            let there: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(there["mcpServers"]["nb-code"]["env"]["NB_CODE_URL"], format!("http://127.0.0.1:{round}"));
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
