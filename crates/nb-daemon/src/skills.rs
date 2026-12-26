//! Skills: folders with a `SKILL.md` that tell agents how to do something. Every agent looks for them in a folder of its
//! own. Here they are one list, which switches them on and off for all agents, installs them from a repository and keeps
//! them up to date.

use crate::api::fail;
use crate::orchestrator::AppState;
use anyhow::{Context, Result, bail};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures::StreamExt as _;
use nb_core::{ProviderDriverKind, inside};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CLONE_LIMIT: Duration = Duration::from_secs(90);
const MOST_SKILLS: usize = 300;
const MOST_FILES: usize = 2_000;
const MOST_BYTES: u64 = 50_000_000;
const MOST_TEXT: usize = 300_000;
/// Repositories someone is looking at. Their copies go when newer ones push them out.
const LOOKS_KEPT: usize = 4;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/skills/mine", get(mine_api))
        .route("/api/skills/switch", post(switch_api))
        .route("/api/skills/look", post(look_api))
        .route("/api/skills/look/{id}/files", get(files_api))
        .route("/api/skills/look/{id}/file", get(file_api))
        .route("/api/skills/install", post(install_api))
        .route("/api/skills/check", post(check_api))
        .route("/api/skills/mine/{name}", delete(remove_api))
}

/// Where agents look for skills.
struct Place {
    agents: &'static [&'static str],
    folder: PathBuf,
    /// Its agents don't read the shared folder, so a new skill gets a link here.
    own: bool,
}

struct Folders {
    /// The shared one comes first. New skills are kept there.
    places: Vec<Place>,
    /// NB Code's own folder, for what is switched off and what an update replaced.
    nb: PathBuf,
    /// Where `npx skills` notes what it installed.
    others: Option<PathBuf>,
}

/// Where a skill came from, and which version it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Origin {
    url: String,
    #[serde(default)]
    branch: Option<String>,
    /// Its folder in the repository. Empty for the repository itself.
    path: String,
    /// What Git calls the content of that folder.
    tree: String,
    commit: String,
}

#[derive(Debug, Serialize)]
struct Skill {
    name: String,
    description: String,
    on: bool,
    /// Whose folders it is in.
    agents: Vec<&'static str>,
    folder: String,
    from: Option<Origin>,
}

/// The name and description at the top of a `SKILL.md`.
pub fn about(text: &str) -> (Option<String>, String) {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let top = text.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---")).map_or("", |(top, _)| top);
    let field = |key: &str| {
        let mut lines = top.lines().skip_while(|line| !line.strip_prefix(key).is_some_and(|rest| rest.starts_with(':')));
        let first = lines.next()?[key.len() + 1..].trim();
        // A long text goes on in the lines below, further in.
        let more = lines.take_while(|line| line.starts_with([' ', '\t']) || line.trim().is_empty()).map(str::trim);
        let first = if matches!(first, "|" | ">" | "|-" | ">-" | "|+" | ">+") { "" } else { first };
        let whole = std::iter::once(first).chain(more).filter(|line| !line.is_empty()).collect::<Vec<_>>().join(" ");
        let bare = ['"', '\''].iter().find_map(|quote| whole.strip_prefix(*quote)?.strip_suffix(*quote));
        Some(bare.unwrap_or(&whole).to_string()).filter(|value| !value.is_empty())
    };
    (field("name"), field("description").unwrap_or_default())
}

/// A name that is one folder and can be typed after a slash.
fn is_good_name(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

fn is_there(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

fn is_link(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|entry| entry.is_symlink())
}

impl Folders {
    fn of_this_computer(state: &AppState) -> Self {
        let home = std::env::home_dir().unwrap_or_default();
        let from_env = |name: &str, usual: &str| std::env::var_os(name).map_or_else(|| home.join(usual), PathBuf::from);
        let accounts = |driver: ProviderDriverKind| {
            let providers = state.providers.read().expect("providers lock");
            let homes = providers.iter().filter(|provider| provider.driver == driver).filter_map(|provider| provider.home_path.clone());
            homes.map(PathBuf::from).collect::<Vec<_>>()
        };
        let mut places = vec![Place { agents: &["Codex", "Cursor", "others"], folder: home.join(".agents/skills"), own: false }];
        let claude =
            [from_env("CLAUDE_CONFIG_DIR", ".claude"), home.join(".claude")].into_iter().chain(accounts(ProviderDriverKind::ClaudeCli));
        places.extend(claude.map(|at| Place { agents: &["Claude Code"], folder: at.join("skills"), own: true }));
        let codex = [from_env("CODEX_HOME", ".codex")].into_iter().chain(accounts(ProviderDriverKind::CodexCli));
        places.extend(codex.map(|at| Place { agents: &["Codex"], folder: at.join("skills"), own: false }));
        places.push(Place { agents: &["Cursor"], folder: home.join(".cursor/skills"), own: false });
        places.push(Place { agents: &["Gemini"], folder: home.join(".gemini/skills"), own: false });
        places.push(Place { agents: &["Antigravity"], folder: home.join(".gemini/config/skills"), own: true });
        // Some people make one of these folders a link to another.
        let mut seen = BTreeSet::new();
        places.retain(|place| seen.insert(place.folder.canonicalize().unwrap_or_else(|_| place.folder.clone())));
        Self { places, nb: nb_core::nb_home_dir(), others: Some(home.join(".agents/.skill-lock.json")) }
    }

    /// Where a place keeps what is switched off.
    fn off(&self, place: &Place) -> PathBuf {
        let name = place.folder.components().filter_map(|part| match part {
            Component::Normal(part) => Some(part.to_string_lossy()),
            _ => None,
        });
        self.nb.join("skills-off").join(name.collect::<Vec<_>>().join("_"))
    }

    fn installed_file(&self) -> PathBuf {
        self.nb.join("skills.json")
    }

    /// What NB Code installed, by name.
    fn installed(&self) -> BTreeMap<String, Origin> {
        nb_core::files::read(&self.installed_file())
    }

    /// The same with what `npx skills` installed.
    fn origins(&self) -> BTreeMap<String, Origin> {
        let notes = self.others.as_ref().and_then(|file| std::fs::read_to_string(file).ok()).unwrap_or_default();
        let notes = serde_json::from_str::<serde_json::Value>(&notes).unwrap_or_default();
        let text = |value: &serde_json::Value| value.as_str().map(str::to_string);
        let theirs = notes["skills"].as_object().filter(|_| notes["version"] == 3).into_iter().flatten().filter_map(|(name, note)| {
            let tree = text(&note["skillFolderHash"]).filter(|hash| !hash.is_empty())?;
            let path = text(&note["skillPath"]).unwrap_or_default();
            let path = path.strip_suffix("SKILL.md").unwrap_or(&path).trim_matches('/').to_string();
            let url = text(&note["sourceUrl"]).filter(|url| url.starts_with("https://"))?;
            let commit = text(&note["commit"]).unwrap_or_else(|| tree.clone());
            Some((name.clone(), Origin { url, branch: text(&note["ref"]), path, tree, commit }))
        });
        let mut all: BTreeMap<String, Origin> = theirs.collect();
        all.extend(self.installed());
        all
    }

    fn list(&self) -> Vec<Skill> {
        let origins = self.origins();
        let mut skills = BTreeMap::<String, Skill>::new();
        for on in [true, false] {
            for place in &self.places {
                let folder = if on { place.folder.clone() } else { self.off(place) };
                for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') {
                        continue;
                    }
                    let mut at = entry.path();
                    // A link that was moved aside still says where it leads from its old place.
                    if !on && let Ok(to) = std::fs::read_link(&at) {
                        at = place.folder.join(to);
                    }
                    let text = std::fs::read_to_string(at.join("SKILL.md")).ok();
                    if on && text.is_none() {
                        continue;
                    }
                    let skill = skills.entry(name.clone()).or_insert_with(|| Skill {
                        from: origins.get(&name).cloned(),
                        name,
                        description: String::new(),
                        on,
                        agents: Vec::new(),
                        folder: at.display().to_string(),
                    });
                    if skill.description.is_empty() {
                        skill.description = text.map(|text| about(&text).1).unwrap_or_default();
                    }
                    if skill.on == on {
                        let new = place.agents.iter().filter(|agent| !skill.agents.contains(agent));
                        skill.agents.extend(new.collect::<Vec<_>>());
                    }
                }
            }
        }
        let mut skills: Vec<Skill> = skills.into_values().collect();
        skills.sort_by_key(|skill| skill.name.to_lowercase());
        skills
    }

    /// Moves a skill out of the folders of all agents, or back to where it was.
    fn switch(&self, name: &str, on: bool) -> Result<()> {
        if !matches!(Path::new(name).components().collect::<Vec<_>>()[..], [Component::Normal(_)]) {
            bail!("There is no skill called {name}.");
        }
        let ways = self.places.iter().map(|place| (place.folder.join(name), self.off(place).join(name)));
        let ways = ways.map(|(used, aside)| if on { (aside, used) } else { (used, aside) });
        let ways: Vec<_> = ways.filter(|(from, _)| is_there(from)).collect();
        if ways.is_empty() {
            bail!("There is no skill called {name} that is switched {}.", if on { "off" } else { "on" });
        }
        let mut moved: Vec<&(PathBuf, PathBuf)> = Vec::new();
        for way in &ways {
            let (from, to) = way;
            let done = (|| {
                if is_link(to) {
                    // Another program put the link back meanwhile.
                    unlink(to)?;
                } else if is_there(to) {
                    bail!("{} is in the way", to.display());
                }
                std::fs::create_dir_all(to.parent().context("no folder")?)?;
                Ok(std::fs::rename(from, to)?)
            })();
            if let Err(e) = done {
                for (from, to) in moved.into_iter().rev() {
                    let _ = std::fs::rename(to, from);
                }
                return Err(e.context(format!("{} could not be moved", from.display())));
            }
            moved.push(way);
        }
        Ok(())
    }

    /// Everywhere a skill of this name is, switched on or off.
    fn all_of(&self, name: &str) -> Vec<PathBuf> {
        let all = self.places.iter().flat_map(|place| [place.folder.join(name), self.off(place).join(name)]);
        all.filter(|at| is_there(at)).collect()
    }

    /// Puts a folder aside for good. Someone may have written in it themselves.
    fn put_aside(&self, name: &str, folder: &Path) -> Result<()> {
        let aside = self.nb.join("skills-old");
        std::fs::create_dir_all(&aside)?;
        let named = format!("{name} {}", chrono::Local::now().format("%Y-%m-%d %H.%M.%S"));
        let mut names = std::iter::once(named.clone()).chain((2..).map(|n| format!("{named} {n}")));
        let old = names.find(|name| !is_there(&aside.join(name))).map(|name| aside.join(name)).context("no name is free")?;
        std::fs::rename(folder, &old).with_context(|| format!("{} could not be moved", folder.display()))
    }

    /// Installs a skill from `new`, or brings the one that came from the same place up to date.
    fn install(&self, name: &str, new: &Path, origin: Origin) -> Result<()> {
        let there = self.all_of(name);
        let known = self.origins().get(name).is_some_and(|known| (&known.url, &known.path) == (&origin.url, &origin.path));
        if !there.is_empty() && !known {
            bail!("You already have a skill called {name}.");
        }
        let shared = &self.places[0].folder;
        // An update goes where the skill is, so one that is switched off stays off.
        let real: Vec<PathBuf> = there.iter().filter(|at| !is_link(at)).cloned().collect();
        let at = match &real[..] {
            [] if there.is_empty() => shared.join(name),
            [one] => one.clone(),
            _ => bail!(
                "{name} is there more than once. Remove one of {}.",
                there.iter().map(|at| at.display().to_string()).collect::<Vec<_>>().join(", ")
            ),
        };
        let parent = at.parent().context("no folder")?;
        std::fs::create_dir_all(parent)?;
        // It is copied next to its place first, so an agent never finds half of it.
        let ready = parent.join(format!(".{}", nb_core::new_id("nb-new")));
        let copied = copy(new, &ready);
        if let Err(e) = copied {
            let _ = std::fs::remove_dir_all(&ready);
            return Err(e);
        }
        if is_there(&at) {
            self.put_aside(name, &at)?;
        }
        std::fs::rename(&ready, &at)?;
        if there.is_empty() {
            for place in self.places.iter().filter(|place| place.own && place.folder.parent().is_some_and(Path::is_dir)) {
                std::fs::create_dir_all(&place.folder)?;
                link(&at, &place.folder.join(name))?;
            }
        }
        let mut installed = self.installed();
        installed.insert(name.into(), origin);
        nb_core::files::write(&self.installed_file(), &installed)
    }

    /// Takes a skill away that was installed. Others belong to whoever put them there.
    fn remove(&self, name: &str) -> Result<()> {
        if !is_good_name(name) || !self.origins().contains_key(name) {
            bail!("{name} was not installed from a repository. You can switch it off.");
        }
        for at in self.all_of(name) {
            if is_link(&at) {
                unlink(&at)?;
            } else {
                self.put_aside(name, &at)?;
            }
        }
        let mut installed = self.installed();
        installed.remove(name);
        nb_core::files::write(&self.installed_file(), &installed)
    }
}

#[cfg(unix)]
pub(crate) fn link(to: &Path, at: &Path) -> Result<()> {
    Ok(std::os::unix::fs::symlink(to, at)?)
}

/// A junction: links of the usual kind need special rights on Windows.
#[cfg(windows)]
pub(crate) fn link(to: &Path, at: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    let to = at.parent().context("no folder")?.join(to);
    let quoted = |path: &Path| format!("\"{}\"", path.display()).replace('/', "\\");
    let made = std::process::Command::new("cmd.exe")
        .raw_arg(format!("/d /c mklink /J {} {}", quoted(at), quoted(&to)))
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .output()?;
    if !made.status.success() {
        bail!("{} could not be linked: {}", at.display(), String::from_utf8_lossy(&made.stderr).trim());
    }
    Ok(())
}

/// Removes a link and leaves what it leads to.
fn unlink(at: &Path) -> std::io::Result<()> {
    // On Windows a link to a folder is a folder too.
    if cfg!(windows) && at.is_dir() { std::fs::remove_dir(at) } else { std::fs::remove_file(at) }
}

/// Copies a folder out of the repository it is in. Links are followed, but only to files of that repository.
fn copy(from: &Path, to: &Path) -> Result<()> {
    let within = from.ancestors().find(|folder| inside::real(&folder.join(".git")).is_ok()).unwrap_or(from).canonicalize()?;
    let (mut files, mut bytes) = (0, 0);
    let mut open = vec![(from.to_path_buf(), to.to_path_buf(), 0)];
    while let Some((from, to, depth)) = open.pop() {
        if !inside::exists(&from) {
            bail!("{} leads nowhere", from.display());
        }
        let real = inside::real(&from).ok().filter(|real| real.starts_with(&within) && !real.starts_with(within.join(".git")));
        let real = real.with_context(|| format!("{} leads out of the repository, so this skill was not installed.", from.display()))?;
        let entry = real.metadata()?;
        if entry.is_dir() {
            if depth > 20 {
                bail!("Its folders never end.");
            }
            std::fs::create_dir_all(&to)?;
            for entry in std::fs::read_dir(&real)?.flatten().filter(|entry| entry.file_name() != ".git") {
                open.push((entry.path(), to.join(entry.file_name()), depth + 1));
            }
        } else if entry.is_file() {
            (files, bytes) = (files + 1, bytes + entry.len());
            if files > MOST_FILES || bytes > MOST_BYTES {
                bail!("It is larger than {} files or {} MB.", MOST_FILES, MOST_BYTES / 1_000_000);
            }
            std::fs::copy(&real, &to)?;
        }
    }
    Ok(())
}

/// A repository and what of it is meant.
#[derive(Debug, Clone, PartialEq)]
struct Address {
    url: String,
    branch: Option<String>,
    path: String,
    /// The only skill that is wanted.
    only: Option<String>,
}

/// Takes what people have at hand: a link, `owner/name`, or the command from a page about the skill.
fn read_address(text: &str) -> Result<Address> {
    let help = "Paste a link to a repository, such as github.com/anthropics/skills.";
    let mut words = text.split_whitespace().peekable();
    if words.peek().is_some_and(|word| ["npx", "bunx", "pnpm", "yarn", "npm"].contains(word)) {
        words.find(|word| ["add", "install", "i"].contains(word)).context(help)?;
    }
    let (mut address, mut only) = (None, None);
    while let Some(word) = words.next() {
        match word {
            "--skill" | "-s" => only = words.next().map(|name| name.trim_matches(['"', '\'']).to_string()),
            _ if word.starts_with('-') => {}
            _ if address.is_none() => address = Some(word),
            _ => {}
        }
    }
    let address = address.context(help)?.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    let good = |part: &str| {
        !part.is_empty() && !part.starts_with(['-', '.']) && part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    let on_github = |owner: &str, name: &str| format!("https://github.com/{owner}/{}", name.trim_end_matches(".git"));
    let whole = |url: String, only| Address { url, branch: None, path: String::new(), only };

    let (host, rest) = match address.strip_prefix("https://") {
        Some(rest) => rest.split_once('/').context(help)?,
        None if address.contains("://") => bail!("Only addresses that start with https:// work here."),
        None => match address.split_once('/').context(help)? {
            (host, rest) if host.contains('.') => (host, rest),
            _ => ("github.com", address),
        },
    };
    let host = host.trim_start_matches("www.");
    let parts: Vec<&str> = rest.split('/').collect();
    match (host, &parts[..]) {
        ("github.com", [owner, name]) => {
            let (name, only) = name.split_once('@').map_or((*name, only), |(name, skill)| (name, Some(skill.to_string())));
            if !good(owner) || !good(name) {
                bail!(help);
            }
            Ok(whole(on_github(owner, name), only))
        }
        ("github.com", [owner, name, "tree" | "blob", branch, path @ ..]) if good(owner) && good(name) && good(branch) => {
            let path = path.strip_suffix(&["SKILL.md"]).unwrap_or(path);
            if path.iter().any(|part| part.is_empty() || part.starts_with("..")) {
                bail!(help);
            }
            Ok(Address { url: on_github(owner, name), branch: Some((*branch).into()), path: path.join("/"), only })
        }
        ("skills.sh", [owner, name, rest @ ..]) if good(owner) && good(name) => {
            Ok(whole(on_github(owner, name), rest.first().map(|skill| (*skill).to_string()).or(only)))
        }
        ("github.com" | "skills.sh", _) => bail!(help),
        // A name or password in the address would end up in NB Code's notes.
        (host, _) if !host.contains('.') || host.contains(['@', ':']) || rest.contains('@') => bail!(help),
        _ => Ok(whole(format!("https://{host}/{rest}"), only)),
    }
}

/// All files below a folder, `SKILL.md` first.
fn files_in(folder: &Path) -> Result<Vec<String>> {
    let (mut files, mut open) = (Vec::new(), vec![folder.to_path_buf()]);
    while let Some(within) = open.pop() {
        for entry in std::fs::read_dir(&within)? {
            let at = entry?.path();
            if at.is_dir() {
                open.push(at);
            } else {
                files.push(at.strip_prefix(folder)?.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    files.sort_by_key(|file| (!file.eq_ignore_ascii_case("SKILL.md"), file.to_lowercase()));
    Ok(files)
}

/// The text, and how many characters of it are left out because it is too long to show.
fn cut(text: &str) -> (String, usize) {
    (text.chars().take(MOST_TEXT).collect(), text.chars().skip(MOST_TEXT).count())
}

/// A copy of a repository that someone is choosing from.
struct Look {
    /// It has the copy in `repo`, and in `ready` what can be installed.
    folder: PathBuf,
    /// Git can't change the files for two at once.
    getting_ready: tokio::sync::Mutex<()>,
    address: Address,
    commit: String,
    files: Vec<String>,
    /// Those of them that lead to another one.
    links: Vec<String>,
    found: Vec<Found>,
}

#[derive(Debug, Clone, Serialize)]
struct Found {
    name: String,
    description: String,
    /// Its folder in the repository.
    path: String,
}

impl Drop for Look {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

async fn git(folder: &Path, args: &[&str]) -> Result<Vec<u8>> {
    // Every computer gets the files as they were written: a script with the line ends of Windows doesn't run.
    let no_hooks = format!("core.hooksPath={}", nb_core::git::NO_HOOKS);
    let args = [&["-c", &no_hooks, "-c", "core.autocrlf=false", "--literal-pathspecs"], args].concat();
    let mut git = nb_core::git::command(folder, &args).await?;
    // It must never wait for someone to type a password.
    git.envs([("GIT_TERMINAL_PROMPT", "0"), ("GIT_ASKPASS", "true"), ("GCM_INTERACTIVE", "never"), ("LC_ALL", "C")]);
    let out = nb_core::running::output(&mut git, CLONE_LIMIT).await.map_err(|e| match e.kind() {
        std::io::ErrorKind::TimedOut => anyhow::anyhow!("It took too long. Try again later."),
        _ => e.into(),
    })?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let missing = ["not found", "could not read Username", "Authentication failed", "does not exist", "not appear to be a git repository"];
    if missing.iter().any(|words| said.contains(words)) {
        bail!("There is no repository at this address, or you can't open it.");
    }
    if said.contains("Remote branch") {
        bail!("This repository doesn't have that branch.");
    }
    if said.contains("Could not resolve host") || said.contains("Failed to connect") {
        bail!("The repository could not be reached. Check your connection.");
    }
    bail!("Git said: {}", said.lines().last().unwrap_or("nothing"))
}

fn is_inside(file: &str, folder: &str) -> bool {
    folder.is_empty() || file.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))
}

fn lines(out: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(out)
        .split('\0')
        .map(|line| line.trim_end_matches('\n'))
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

impl Look {
    /// Fetches the names of all files, and the contents only when they are needed.
    async fn at(address: Address, folder: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(folder.join("repo"))?;
        let mut look = Self {
            folder,
            getting_ready: Default::default(),
            address,
            commit: String::new(),
            files: Vec::new(),
            links: Vec::new(),
            found: Vec::new(),
        };
        nb_core::outside::remember_without_agents(&look.repo());
        let mut args = vec!["clone", "--quiet", "--depth=1", "--filter=blob:none", "--no-checkout", "--no-tags", "--single-branch"];
        // Git for Windows would look where a link leads while it makes it, also on another computer. This way it is a file.
        args.extend(cfg!(windows).then_some("--config=core.symlinks=false"));
        let branch = look.address.branch.as_ref().map(|branch| format!("--branch={branch}"));
        args.extend(branch.as_deref());
        args.extend(["--", &look.address.url, "."]);
        git(&look.repo(), &args).await?;
        look.commit = lines(&git(&look.repo(), &["rev-parse", "HEAD"]).await?).concat();
        for entry in lines(&git(&look.repo(), &["ls-tree", "-r", "-z", "HEAD"]).await?) {
            let Some((kind, file)) = entry.split_once('\t') else { continue };
            if kind.starts_with("120000") {
                look.links.push(file.into());
            }
            look.files.push(file.into());
        }
        Ok(look)
    }

    fn repo(&self) -> PathBuf {
        self.folder.join("repo")
    }

    /// What Git calls the content of a folder, or nothing when it is gone.
    async fn tree(&self, path: &str) -> Option<String> {
        let out = git(&self.repo(), &["rev-parse", "--verify", "--quiet", &format!("HEAD:{path}")]).await.ok()?;
        lines(&out).pop()
    }

    async fn find(&mut self) -> Result<()> {
        let mut paths: Vec<&str> = self.files.iter().filter_map(|file| file.strip_suffix("SKILL.md")).collect();
        paths.retain(|path| (path.is_empty() || path.ends_with('/')) && is_inside(&format!("{path}SKILL.md"), &self.address.path));
        // The same skill is often there once for every agent. The shortest path is the one it is written in.
        paths.sort_by_key(|path| (path.len(), *path));
        if paths.is_empty() {
            bail!("There are no skills in this repository.");
        }
        paths.truncate(MOST_SKILLS);
        let texts: Vec<String> = paths.iter().map(|path| format!("{path}SKILL.md")).collect();
        let args: Vec<&str> = ["checkout", "--quiet", "HEAD", "--"].into_iter().chain(texts.iter().map(String::as_str)).collect();
        git(&self.repo(), &args).await?;

        let of_repository = self.address.url.rsplit('/').next().unwrap_or_default().trim_end_matches(".git").to_string();
        let mut found: Vec<Found> = Vec::new();
        for (path, text) in paths.iter().zip(&texts) {
            let path = path.trim_end_matches('/');
            let Some(text) = read_within(&self.repo(), text) else { continue };
            let (called, description) = about(&text);
            let own =
                if path.is_empty() { called.unwrap_or(of_repository.clone()) } else { path.rsplit('/').next().unwrap_or_default().into() };
            if !is_good_name(&own)
                || found.iter().any(|other| other.name == own)
                || self.address.only.as_ref().is_some_and(|only| *only != own)
            {
                continue;
            }
            found.push(Found { name: own, description, path: path.into() });
        }
        if found.is_empty() {
            bail!("This repository has no skill called {}.", self.address.only.as_deref().unwrap_or("that"));
        }
        found.sort_by_key(|skill| skill.name.to_lowercase());
        self.found = found;
        Ok(())
    }

    fn skill(&self, name: &str) -> Result<&Found> {
        self.found.iter().find(|skill| skill.name == name).context("There is no such skill.")
    }

    /// A folder with exactly the files that are installed, which are also those that are shown before. The names in the
    /// repository can say something else: two that differ in capital letters are one file here, and a link can bring a
    /// whole folder along.
    async fn ready(&self, skill: &Found) -> Result<PathBuf> {
        let at = self.found.iter().position(|one| one.name == skill.name).context("There is no such skill.")?;
        let (ready, half) = (self.folder.join(format!("ready/{at}")), self.folder.join(format!("half/{at}")));
        let _one = self.getting_ready.lock().await;
        if !ready.exists() {
            // A link can lead to any other file of the repository.
            let all = skill.path.is_empty() || self.links.iter().any(|link| is_inside(link, &skill.path));
            git(&self.repo(), &["checkout", "--quiet", "HEAD", "--", if all { "." } else { &skill.path }]).await?;
            let _ = std::fs::remove_dir_all(&half);
            copy(&self.repo().join(&skill.path), &half)?;
            std::fs::create_dir_all(self.folder.join("ready"))?;
            std::fs::rename(&half, &ready)?;
        }
        Ok(ready)
    }
}

/// A text file of a repository, unless it is a link that leads out of it.
fn read_within(folder: &Path, file: &str) -> Option<String> {
    let real = inside::real(&folder.join(file)).ok()?;
    let inside = real.starts_with(folder.canonicalize().ok()?)
        && real.metadata().is_ok_and(|entry| entry.is_file() && entry.len() < MOST_TEXT as u64);
    inside.then(|| std::fs::read_to_string(real).ok()).flatten()
}

fn looks() -> &'static Mutex<Vec<(String, Arc<Look>)>> {
    static LOOKS: Mutex<Vec<(String, Arc<Look>)>> = Mutex::new(Vec::new());
    &LOOKS
}

fn look_with(id: &str) -> Result<Arc<Look>> {
    let looks = looks().lock().unwrap_or_else(|e| e.into_inner());
    looks.iter().find(|(known, _)| known == id).map(|(_, look)| look.clone()).context("That was a while ago. Open the repository again.")
}

fn new_folder(folders: &Folders) -> PathBuf {
    folders.nb.join("skills-look").join(nb_core::new_id("look"))
}

/// Copies of repositories that were left behind when NB Code ended.
pub fn tidy() {
    let _ = std::fs::remove_dir_all(nb_core::nb_home_dir().join("skills-look"));
}

/// A line of `git diff` without the names of the two folders that were compared.
fn without_folders(line: &str) -> String {
    let inner = |path: &str| path.strip_prefix("old/").or(path.strip_prefix("new/")).map(str::to_string);
    if let Some(both) = line.strip_prefix("diff --git a/") {
        // `old/name b/new/name`, with the same name twice, which can have anything in it.
        let both = both.trim_end_matches('\n');
        let at = both.len().saturating_sub(3) / 2;
        let halves = both.get(..at).and_then(inner).zip(both.get(at + 3..).and_then(inner));
        return halves.map_or_else(|| line.into(), |(one, two)| format!("diff --git a/{one} b/{two}\n"));
    }
    let side = |start: &str| line.strip_prefix(start).and_then(inner).map(|name| format!("{start}{name}"));
    side("--- a/").or_else(|| side("+++ b/")).unwrap_or_else(|| line.into())
}

/// How `folder` changes when the version in `new` takes its place.
async fn changes(look: &Look, folder: &Path, new: &Path) -> Result<String> {
    let both = look.folder.join("both");
    let _ = std::fs::remove_dir_all(&both);
    copy(folder, &both.join("old"))?;
    copy(new, &both.join("new"))?;
    // A repository can ask Git not to show some of its files. These go before what it asks for.
    let git_folder = look.repo().join(".git");
    std::fs::create_dir_all(git_folder.join("info"))?;
    std::fs::write(git_folder.join("info/attributes"), "* !diff !text !eol !ident !filter !working-tree-encoding\n")?;
    let how = ["-c", "core.autocrlf=false", "-c", "core.quotePath=false", "diff", "--no-index", "--no-color", "--no-ext-diff"];
    let what = ["--no-textconv", "--no-renames", "--src-prefix=a/", "--dst-prefix=b/", "old", "new"];
    let mut git = nb_core::git::command(&both, &[&how[..], &what].concat()).await?;
    // The folder of NB Code can itself be in a repository, which was named then.
    git.env("GIT_DIR", &git_folder).env_remove("GIT_COMMON_DIR").env_remove("GIT_WORK_TREE");
    let out = nb_core::running::output(&mut git, CLONE_LIMIT).await?;
    // 1 means that there are differences.
    if !matches!(out.status.code(), Some(0 | 1)) {
        bail!("What changes could not be read: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.split_inclusive('\n').map(without_folders).collect())
}

/// Two changes at once could each undo half of the other.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn refused(e: anyhow::Error) -> Response {
    fail(StatusCode::BAD_REQUEST, format!("{e:#}"))
}

async fn list(folders: Arc<Folders>) -> Response {
    let skills = tokio::task::spawn_blocking(move || folders.list()).await.unwrap_or_default();
    Json(json!({ "skills": skills })).into_response()
}

async fn mine_api(State(state): State<Arc<AppState>>) -> Response {
    list(Arc::new(Folders::of_this_computer(&state))).await
}

/// Makes a change and answers with the list after it.
async fn change(state: &AppState, work: impl AsyncFnOnce(&Folders) -> Result<()>) -> Response {
    let _one = ONE_AT_A_TIME.lock().await;
    let folders = Arc::new(Folders::of_this_computer(state));
    let done = work(&folders).await;
    crate::api::forget_skills();
    match done {
        Ok(()) => list(folders).await,
        Err(e) => refused(e),
    }
}

#[derive(Deserialize)]
struct SwitchReq {
    name: String,
    on: bool,
}

async fn switch_api(State(state): State<Arc<AppState>>, Json(req): Json<SwitchReq>) -> Response {
    change(&state, async |folders| folders.switch(&req.name, req.on)).await
}

async fn remove_api(State(state): State<Arc<AppState>>, UrlPath(name): UrlPath<String>) -> Response {
    change(&state, async |folders| folders.remove(&name)).await
}

#[derive(Deserialize)]
struct LookReq {
    /// What was pasted.
    address: Option<String>,
    /// Or the name of a skill to see the newer version of.
    update: Option<String>,
}

async fn look(folders: &Folders, req: LookReq) -> Result<serde_json::Value> {
    let id = nb_core::new_id("look");
    let mut changed = None;
    let address = match &req.update {
        Some(name) => {
            let known = folders.origins().remove(name).context("It was not installed from a repository.")?;
            Address { url: known.url, branch: known.branch, path: known.path, only: None }
        }
        None => read_address(req.address.as_deref().unwrap_or_default())?,
    };
    let mut look = Look::at(address, new_folder(folders)).await?;
    if let Some(name) = &req.update {
        let path = look.address.path.clone();
        if !look.files.contains(&format!("{path}/SKILL.md").trim_start_matches('/').to_string()) {
            bail!("{name} is no longer in its repository. You can keep the version you have.");
        }
        look.found = vec![Found { name: name.clone(), description: String::new(), path }];
        let new = look.ready(&look.found[0]).await?;
        let here = folders.all_of(name).into_iter().find(|at| !is_link(at)).context("The skill is gone.")?;
        let (text, left) = cut(&changes(&look, &here, &new).await?);
        changed = Some(json!({ "text": text, "left": left }));
    } else {
        look.find().await?;
    }
    let mine: BTreeSet<String> = folders.list().into_iter().map(|skill| skill.name).collect();
    let found: Vec<_> = look.found.iter().map(|skill| json!({ "skill": skill, "have": mine.contains(&skill.name) })).collect();
    let answer = json!({ "id": id, "from": look.address.url, "found": found, "changes": changed });
    let mut looks = looks().lock().unwrap_or_else(|e| e.into_inner());
    if looks.len() >= LOOKS_KEPT {
        looks.remove(0);
    }
    looks.push((id, Arc::new(look)));
    Ok(answer)
}

async fn look_api(State(state): State<Arc<AppState>>, Json(req): Json<LookReq>) -> Response {
    match look(&Folders::of_this_computer(&state), req).await {
        Ok(answer) => Json(answer).into_response(),
        Err(e) => refused(e),
    }
}

#[derive(Deserialize)]
struct FileQuery {
    skill: String,
    #[serde(default)]
    file: String,
}

/// What a skill consists of, to read before it is installed.
async fn files_api(UrlPath(id): UrlPath<String>, Query(q): Query<FileQuery>) -> Response {
    let read = async {
        let look = look_with(&id)?;
        files_in(&look.ready(look.skill(&q.skill)?).await?)
    };
    match read.await {
        Ok(files) => Json(json!({ "files": files })).into_response(),
        Err(e) => refused(e),
    }
}

async fn file_api(UrlPath(id): UrlPath<String>, Query(q): Query<FileQuery>) -> Response {
    let read = async {
        let look = look_with(&id)?;
        let ready = look.ready(look.skill(&q.skill)?).await?;
        if !files_in(&ready)?.contains(&q.file) {
            bail!("There is no such file.");
        }
        let bytes = std::fs::read(ready.join(&q.file))?;
        if bytes.contains(&0) {
            bail!("This file isn't text.");
        }
        anyhow::Ok(cut(&String::from_utf8_lossy(&bytes)))
    };
    match read.await {
        Ok((text, left)) => Json(json!({ "text": text, "left": left })).into_response(),
        Err(e) => refused(e),
    }
}

#[derive(Deserialize)]
struct InstallReq {
    id: String,
    names: Vec<String>,
}

async fn install(folders: &Folders, look: &Look, names: &[String]) -> Result<()> {
    for skill in look.found.iter().filter(|skill| names.contains(&skill.name)) {
        let new = look.ready(skill).await?;
        let tree = look.tree(&skill.path).await.context("The repository could not be read.")?;
        let Address { url, branch, .. } = look.address.clone();
        let origin = Origin { url, branch, path: skill.path.clone(), tree, commit: look.commit.clone() };
        folders.install(&skill.name, &new, origin).with_context(|| format!("{} was not installed", skill.name))?;
    }
    Ok(())
}

async fn install_api(State(state): State<Arc<AppState>>, Json(req): Json<InstallReq>) -> Response {
    let look = match look_with(&req.id) {
        Ok(look) => look,
        Err(e) => return refused(e),
    };
    change(&state, async |folders| install(folders, &look, &req.names).await).await
}

/// The skills that have a newer version in their repository, and the repositories that could not be asked.
async fn check(folders: &Folders) -> (Vec<String>, Vec<String>) {
    let mine: BTreeSet<String> = folders.list().into_iter().map(|skill| skill.name).collect();
    let mut repositories = BTreeMap::<(String, Option<String>), Vec<(String, Origin)>>::new();
    for (name, origin) in folders.origins().into_iter().filter(|(name, _)| mine.contains(name)) {
        repositories.entry((origin.url.clone(), origin.branch.clone())).or_default().push((name, origin));
    }
    let asked = futures::stream::iter(repositories).map(|((url, branch), skills)| async move {
        let address = Address { url: url.clone(), branch, path: String::new(), only: None };
        let Ok(look) = Look::at(address, new_folder(folders)).await else { return (Vec::new(), Some(url)) };
        let mut newer = Vec::new();
        for (name, origin) in skills {
            // `npx skills` notes the commit for a skill that is a whole repository.
            let known = |hash: &str| hash == origin.tree || hash == origin.commit;
            if !known(&look.commit) && look.tree(&origin.path).await.is_some_and(|tree| !known(&tree)) {
                newer.push(name);
            }
        }
        (newer, None)
    });
    let answers: Vec<_> = asked.buffer_unordered(4).collect().await;
    let (newer, silent): (Vec<_>, Vec<_>) = answers.into_iter().unzip();
    (newer.concat(), silent.into_iter().flatten().collect())
}

async fn check_api(State(state): State<Arc<AppState>>) -> Response {
    let (newer, silent) = check(&Folders::of_this_computer(&state)).await;
    Json(json!({ "newer": newer, "silent": silent })).into_response()
}

#[cfg(all(test, unix))]
pub(crate) async fn look_http_test(url: &str, folder: PathBuf) -> Result<()> {
    let address = Address { url: url.into(), branch: None, path: String::new(), only: None };
    let mut look = Look::at(address, folder).await?;
    look.find().await
}

#[cfg(test)]
#[path = "skills_tests.rs"]
mod tests;
