//! The public list of coding agents that speak the Agent Client Protocol, and how to install each one.
//!
//! NB Code carries a copy, so the list is there without a connection, and keeps a newer one when it can
//! get it. An entry it can't make sense of is left out; it never costs the rest of the list.

use crate::ProviderDriverKind;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

const ADDRESS: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
const CARRIED: &str = include_str!("../assets/acp-registry.json");
const CARRIED_ICONS: &str = include_str!("../assets/acp-registry-icons.json");
const MAX_LIST: usize = 1024 * 1024;
const MAX_ICON: usize = 64 * 1024;
/// How long a fetched list counts as current.
const FRESH: Duration = Duration::from_secs(12 * 3600);

/// Agents NB Code runs without the registry: their id there, their provider, its kind, and what they are.
/// The registry has adapters for some of them, and describes those.
pub const BUILT_IN: [(&str, &str, ProviderDriverKind, &str); 6] = [
    ("claude-acp", "claude-code", ProviderDriverKind::ClaudeCli, "Anthropic's coding agent"),
    ("codex-acp", "codex", ProviderDriverKind::CodexCli, "OpenAI's coding agent"),
    ("cursor", "cursor", ProviderDriverKind::CursorCli, "Cursor's coding agent"),
    ("antigravity-acp", "antigravity", ProviderDriverKind::AntigravityAcp, "Google's coding agent"),
    ("grok-build", "grok-cli", ProviderDriverKind::GrokAcp, "xAI's coding agent"),
    ("muse-code", "muse", ProviderDriverKind::MuseCli, "Meta's coding agent"),
];

/// What someone types to start an agent, where neither its package nor its file is called that.
const COMMANDS: [(&str, &str); 7] = [
    ("dirac", "dirac"),
    ("gemini", "gemini"),
    ("gitlab-duo", "duo"),
    ("kimi-code", "kimi"),
    ("poolside", "pool"),
    ("qwen-code", "qwen"),
    ("sigit", "sigit"),
];

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ListedAgent {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub homepage: Option<String>,
    pub license: String,
    /// How to get it on this computer, or `None` when its maker has no version for it.
    pub install: Option<Install>,
    /// The address of its logo.
    #[serde(skip)]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Install {
    #[serde(flatten)]
    pub from: Source,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum Source {
    Download { url: String, sha256: Option<String>, program: String },
    Npm { package: String },
    Uv { package: String },
}

impl ListedAgent {
    /// What the agent is called on a computer that has it.
    pub fn command(&self) -> String {
        if let Some((_, command)) = COMMANDS.iter().find(|(id, _)| *id == self.id) {
            return command.to_string();
        }
        match self.install.as_ref().map(|install| &install.from) {
            Some(Source::Download { program, .. }) => program.rsplit('/').next().unwrap_or(program).to_string(),
            Some(Source::Npm { package } | Source::Uv { package }) => package_name(package).to_string(),
            None => self.id.clone(),
        }
    }
}

/// `@scope/tool@1.2.3` and `tool==1.2.3` are both called `tool`.
pub fn package_name(package: &str) -> &str {
    let name = package.rsplit('/').next().unwrap_or(package);
    name.split(['@', '=']).next().unwrap_or(name)
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    name: String,
    version: String,
    #[serde(default)]
    description: String,
    website: Option<String>,
    repository: Option<String>,
    #[serde(default)]
    license: String,
    icon: Option<String>,
    #[serde(default)]
    distribution: Distribution,
}

#[derive(Default, Deserialize)]
struct Distribution {
    #[serde(default)]
    binary: HashMap<String, Binary>,
    npx: Option<Package>,
    uvx: Option<Package>,
}

#[derive(Deserialize)]
struct Binary {
    archive: String,
    cmd: String,
    sha256: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Package {
    package: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

/// Reads the registry's JSON for a computer that runs programs for these platforms, best one first.
fn parse(json: &str, platforms: &[String]) -> Result<Vec<ListedAgent>> {
    let list: serde_json::Value = serde_json::from_str(json).context("the list of agents is not JSON")?;
    let entries = list["agents"].as_array().context("the list of agents has no agents in it")?;
    let mut agents: Vec<ListedAgent> = Vec::new();
    for entry in entries {
        let read = Entry::deserialize(entry).map_err(anyhow::Error::from).and_then(|entry| listed(entry, platforms));
        match read {
            // Entries that only keep old installations going would be a second choice with the same name.
            Ok(agent) if agent.name.to_lowercase().contains("(legacy") => {}
            Ok(agent) if agents.iter().any(|known| known.id == agent.id) => {}
            Ok(agent) => agents.push(agent),
            Err(_) => {}
        }
    }
    if agents.is_empty() {
        bail!("the list of agents has nothing in it that NB Code understands");
    }
    agents.sort_by_key(|agent| agent.name.to_lowercase());
    Ok(agents)
}

fn listed(entry: Entry, platforms: &[String]) -> Result<ListedAgent> {
    // Both become names of folders.
    let plain = |text: &str, more: &str| {
        text.starts_with(|c: char| c.is_ascii_alphanumeric()) && text.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c))
    };
    if !plain(&entry.id, "._-") || !plain(&entry.version, "._+-") || entry.name.trim().is_empty() {
        bail!("not a usable name or version");
    }
    let mut binaries = entry.distribution.binary;
    let binary = platforms.iter().find_map(|platform| binaries.remove(platform));
    let install = if let Some(binary) = binary {
        let program = binary.cmd.trim_start_matches("./").to_string();
        let inside = !program.is_empty() && !program.starts_with('/') && program.split('/').all(|part| !matches!(part, "" | "." | ".."));
        if !inside || !is_safe_address(&binary.archive) {
            bail!("the download can't be trusted");
        }
        let from = Source::Download { url: binary.archive, sha256: binary.sha256.map(|sum| sum.to_lowercase()), program };
        Some(Install { from, args: binary.args, env: binary.env })
    } else if let Some(npm) = entry.distribution.npx {
        let version = npm.package.rfind('@').filter(|at| *at > 0).map(|at| &npm.package[at + 1..]);
        check_package(&npm.package, version.is_some_and(is_whole_npm_version))?;
        Some(Install { from: Source::Npm { package: npm.package }, args: npm.args, env: npm.env })
    } else if let Some(uv) = entry.distribution.uvx {
        let version = uv.package.split_once("==").or_else(|| uv.package.split_once('@')).map(|(_, version)| version);
        // `1.2` is one version in Python, the same as `1.2.0`.
        let exact =
            version.is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()) && !v.split('.').any(|part| matches!(part, "x" | "X")));
        check_package(&uv.package, exact)?;
        Some(Install { from: Source::Uv { package: uv.package }, args: uv.args, env: uv.env })
    } else {
        None
    };
    let web = |url: &Option<String>| url.clone().filter(|url| url.starts_with("https://"));
    Ok(ListedAgent {
        homepage: web(&entry.website).or_else(|| web(&entry.repository)),
        icon: web(&entry.icon),
        id: entry.id,
        name: entry.name.trim().to_string(),
        version: entry.version,
        description: entry.description.trim().to_string(),
        license: entry.license,
        install,
    })
}

/// A package without an exact version could be another program tomorrow.
fn check_package(package: &str, exact: bool) -> Result<()> {
    let plain = !package.starts_with('-') && package.chars().all(|c| c.is_ascii_alphanumeric() || "@/._+=-".contains(c));
    if !exact || !plain {
        bail!("{package} is not one exact version of a package");
    }
    Ok(())
}

/// npm reads `1` and `1.2` as the newest version that starts that way.
fn is_whole_npm_version(version: &str) -> bool {
    let numbers: Vec<&str> = version.split(['-', '+']).next().unwrap_or_default().split('.').collect();
    numbers.len() == 3 && numbers.iter().all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// Programs only come over an encrypted connection, or from this computer itself.
fn is_safe_address(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        let here = url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost"));
        (url.scheme() == "https" || here) && url.username().is_empty() && url.password().is_none()
    })
}

fn platforms() -> Vec<String> {
    let os = if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS };
    let plain = format!("{os}-{}", std::env::consts::ARCH);
    if os != "linux" {
        return vec![plain];
    }
    let musl = format!("{plain}-musl");
    let uses_musl =
        std::fs::read_dir("/lib").into_iter().flatten().flatten().any(|file| file.file_name().to_string_lossy().starts_with("ld-musl-"));
    // Programs built for musl carry what they need, so they also run elsewhere. The other way round they don't.
    if uses_musl { vec![musl] } else { vec![plain, musl] }
}

/// Where agents, the fetched list and its icons are kept.
pub fn agents_dir() -> PathBuf {
    crate::nb_home_dir().join("agents")
}

fn fetched_list() -> PathBuf {
    agents_dir().join("registry.json")
}

fn fetched_icons() -> PathBuf {
    agents_dir().join("icons.json")
}

fn address() -> String {
    std::env::var("NB_CODE_AGENT_REGISTRY").ok().filter(|url| is_safe_address(url)).unwrap_or_else(|| ADDRESS.into())
}

/// The agents that can be added, by name.
pub fn listed_agents() -> Vec<ListedAgent> {
    let platforms = platforms();
    let fetched = std::fs::read_to_string(fetched_list()).ok().and_then(|json| parse(&json, &platforms).ok());
    fetched.unwrap_or_else(|| parse(CARRIED, &platforms).expect("the carried list is checked by a test"))
}

/// Whether it is time to look for a newer list.
pub fn is_out_of_date() -> bool {
    let fetched = fetched_list().metadata().and_then(|file| file.modified());
    fetched.map_or(true, |at| SystemTime::now().duration_since(at).is_ok_and(|age| age > FRESH))
}

/// Gets the newest list and the icons that came with it. What was there before stays when this fails.
pub async fn refresh() -> Result<()> {
    let http = reqwest::Client::builder().timeout(Duration::from_secs(20)).build()?;
    let json = fetch(&http, &address(), MAX_LIST).await.context("The list of agents could not be updated")?;
    let agents = parse(&json, &platforms())?;
    std::fs::create_dir_all(agents_dir())?;
    let draft = fetched_list().with_extension("new");
    std::fs::write(&draft, &json)?;
    std::fs::rename(&draft, fetched_list())?;

    let mut icons = kept_icons();
    let known = icons.len();
    for agent in &agents {
        if let Some(url) = &agent.icon
            && !CARRIED_ICON.contains_key(&agent.id)
            && !icons.contains_key(&agent.id)
            && let Ok(icon) = fetch(&http, url, MAX_ICON).await
            && icon.trim_start().starts_with("<svg")
        {
            icons.insert(agent.id.clone(), icon);
        }
    }
    if icons.len() > known {
        crate::files::write(&fetched_icons(), &icons)?;
    }
    Ok(())
}

async fn fetch(http: &reqwest::Client, url: &str, limit: usize) -> Result<String> {
    let mut answer = http.get(url).send().await?.error_for_status()?;
    let mut body = Vec::new();
    while let Some(part) = answer.chunk().await? {
        body.extend_from_slice(&part);
        if body.len() > limit {
            bail!("the answer is too large");
        }
    }
    Ok(String::from_utf8(body)?)
}

static CARRIED_ICON: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| serde_json::from_str(CARRIED_ICONS).expect("the carried icons are checked by a test"));

fn kept_icons() -> HashMap<String, String> {
    crate::files::read(&fetched_icons())
}

/// The logo of an agent as SVG, by its id in the registry or by the id of the built-in provider.
pub fn icon(id: &str) -> Option<String> {
    let id = BUILT_IN.iter().find(|(_, provider, ..)| *provider == id).map_or(id, |(listed, ..)| listed);
    CARRIED_ICON.get(id).cloned().or_else(|| kept_icons().remove(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn on(platforms: &[&str], agents: Value) -> Vec<ListedAgent> {
        let platforms: Vec<String> = platforms.iter().map(|p| p.to_string()).collect();
        parse(&json!({ "agents": agents }).to_string(), &platforms).unwrap_or_default()
    }

    fn entry(id: &str, distribution: Value) -> Value {
        json!({ "id": id, "name": id, "version": "1.2.3", "distribution": distribution })
    }

    #[test]
    fn the_carried_list_is_complete() {
        for platform in ["darwin-aarch64", "darwin-x86_64", "linux-x86_64", "linux-aarch64"] {
            let agents = parse(CARRIED, &[platform.into()]).unwrap();
            assert!(agents.len() >= 44, "{platform}: {}", agents.len());
            for id in ["opencode", "gemini", "goose", "qwen-code", "kiro", "pi-acp", "github-copilot-cli"] {
                let agent = agents.iter().find(|agent| agent.id == id).unwrap_or_else(|| panic!("{id} is missing"));
                assert!(agent.install.is_some(), "{id} can't be installed on {platform}");
                assert!(icon(id).unwrap().starts_with("<svg"));
            }
            assert!(!agents.iter().any(|agent| agent.id == "opencode-v2"));
        }
        for (listed, provider, ..) in BUILT_IN {
            assert_eq!(icon(provider), icon(listed), "{provider} has no logo");
            assert!(icon(provider).is_some());
        }
    }

    #[test]
    fn an_agent_is_known_by_the_command_people_type() {
        let agents = parse(CARRIED, &["linux-x86_64".into()]).unwrap();
        let command = |id: &str| agents.iter().find(|agent| agent.id == id).unwrap().command();
        let names = [
            ("opencode", "opencode"),
            ("gemini", "gemini"),
            ("qwen-code", "qwen"),
            ("github-copilot-cli", "copilot"),
            ("kiro", "kiro-cli"),
            ("goose", "goose"),
            ("factory-droid", "droid"),
            ("fast-agent", "fast-agent-acp"),
            ("gitlab-duo", "duo"),
            ("mistral-vibe", "vibe-acp"),
        ];
        for (id, name) in names {
            assert_eq!(command(id), name);
        }
    }

    #[test]
    fn a_bad_entry_costs_only_itself() {
        let npm = |package: &str| json!({ "npx": { "package": package } });
        let download = |archive: &str, cmd: &str| json!({ "binary": { "linux-x86_64": { "archive": archive, "cmd": cmd } } });
        let bad = [
            entry("../up", npm("a@1.0.0")),
            entry("latest", npm("tool@latest")),
            entry("range", npm("tool@1.x")),
            entry("major", npm("tool@1")),
            entry("minor", npm("@scope/tool@1.2")),
            entry("minor-of-a-draft", npm("tool@1.2-beta.1")),
            entry("no-version", npm("@scope/tool")),
            entry("option", npm("--registry=http://bad@1.0.0")),
            entry("plain-http", download("http://example.com/a.tgz", "./a")),
            entry("with-login", download("https://me:secret@example.com/a.tgz", "./a")),
            entry("outside", download("https://example.com/a.tgz", "../../bin/sh")),
            entry("absolute", download("https://example.com/a.tgz", "/bin/sh")),
            json!({ "id": 7 }),
            json!("words"),
        ];
        let good = entry("good", npm("@scope/tool@1.2.3"));
        let agents = on(&["linux-x86_64"], bad.into_iter().chain([good.clone(), good]).collect());
        assert_eq!(agents.iter().map(|agent| agent.id.as_str()).collect::<Vec<_>>(), ["good"]);
        assert_eq!(agents[0].command(), "tool");
        let whole = [("draft", npm("tool@1.2.3-beta.1")), ("python", json!({ "uvx": { "package": "tool==1.2" } }))];
        assert_eq!(on(&[], whole.into_iter().map(|(id, package)| entry(id, package)).collect()).len(), 2);
        assert!(parse("<html>", &[]).is_err());
        assert!(parse(r#"{"agents":[]}"#, &[]).is_err());
    }

    #[test]
    fn the_best_version_for_the_computer_is_offered() {
        let build = |name: &str| json!({ "archive": format!("https://example.com/{name}.tgz"), "cmd": "./bin/tool", "sha256": "ABC" });
        let both =
            json!({ "binary": { "linux-x86_64": build("gnu"), "linux-x86_64-musl": build("musl") }, "npx": { "package": "tool@1.2.3" } });
        let source = |platforms: &[&str]| match on(platforms, json!([entry("tool", both.clone())])).remove(0).install.unwrap().from {
            Source::Download { url, sha256, program } => {
                assert_eq!((sha256.as_deref(), program.as_str()), (Some("abc"), "bin/tool"));
                url
            }
            Source::Npm { package } | Source::Uv { package } => package,
        };
        assert_eq!(source(&["linux-x86_64", "linux-x86_64-musl"]), "https://example.com/gnu.tgz");
        assert_eq!(source(&["linux-x86_64-musl"]), "https://example.com/musl.tgz");
        assert_eq!(source(&["darwin-aarch64"]), "tool@1.2.3");
        let only_elsewhere = entry("tool", json!({ "binary": { "windows-x86_64": build("win") } }));
        assert_eq!(on(&["darwin-aarch64"], json!([only_elsewhere]))[0].install, None);
    }
}
