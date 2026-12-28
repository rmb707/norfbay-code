//! Runs a chat's commands in a Docker container of its own. The container has the chat's copy of the project under the same
//! path as this computer, so that paths and Git work alike on both sides.

use super::Environment;
use super::devcontainer::{Devcontainer, may_change};
use super::history::{self, Exchange, Repository};
use anyhow::{Context, Result, bail};
use nb_core::{Project, Thread};
use nb_providers::away::{Away, last_line};
use portable_pty::CommandBuilder;
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

pub const DEFAULT_IMAGE: &str = "ubuntu:24.04";
/// Labels that say which NB Code a container belongs to, and which of its chats.
const OWNER: &str = "nb-code.owner";
const THREAD: &str = "nb-code.thread";
/// What the owner chose for it, and what the project's file said when it was made.
const CHOSEN: &str = "nb-code.chosen";
const FILE: &str = "nb-code.file";
/// The folders of this computer that it changes.
const CHANGES: &str = "nb-code.changes";
/// What images are called that are made here, each for one chat.
const MADE: [&str; 2] = ["nb-code-project", "nb-code-features"];
const MEMORY: &str = "8g";
const PROCESSES: &str = "4096";
/// An image can be some gigabytes, and a setup can compile things.
const PATIENCE: Duration = Duration::from_secs(60 * 60);
const SHORT: Duration = Duration::from_secs(60);

/// What the owner chose for a container.
#[derive(Debug, Clone, Default)]
pub struct Choice {
    pub image: Option<String>,
    pub offline: bool,
}

/// A container that is there, which can be one that was made with other settings.
struct Found {
    runs: bool,
    chosen: String,
    file: String,
    /// `None` when it was made before NB Code wrote that down.
    changes: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Docker {
    pub installed: bool,
    pub running: bool,
    pub version: Option<String>,
    /// Why it can't be used, and what to do about that.
    pub error: Option<String>,
}

pub fn program() -> String {
    #[cfg(all(test, unix))]
    return super::testing::folder().join("docker").to_string_lossy().into_owned();
    #[cfg(not(all(test, unix)))]
    std::env::var("NB_DOCKER_BIN").ok().filter(|it| !it.trim().is_empty()).unwrap_or_else(|| "docker".into())
}

pub fn name_of(thread: &str) -> String {
    format!("nb-code-{}", thread.chars().filter(char::is_ascii_alphanumeric).collect::<String>())
}

/// The way into a chat's container, if it works in one.
pub fn of(thread: &Thread) -> Option<Away> {
    let is_there = Environment::of(thread).is_container();
    is_there.then(|| Away::container("the container".into(), name_of(&thread.id), thread.id.clone(), program()))
}

/// The same for something that can't wait until it has started.
pub async fn of_running(thread: &Thread) -> Result<Option<Away>> {
    let away = of(thread);
    super::has_moved(thread)?;
    if let Some(away) = &away
        && is_running(&program(), &away.name).await? != Some(true)
    {
        bail!("The container of this chat is not running. Send the chat a message first, which starts it.");
    }
    Ok(away)
}

pub async fn look_for_docker(program: &str) -> Docker {
    let mut ask = Command::new(program);
    ask.args(["version", "--format", "{{.Server.Version}}"]);
    let (installed, version, error) = match nb_core::running::output(&mut ask, Duration::from_secs(8)).await {
        Ok(done) if done.status.success() => (true, Some(String::from_utf8_lossy(&done.stdout).trim().to_string()), None),
        Ok(_) => (true, None, Some("Docker is installed but not running. Start it, then try again.")),
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => (true, None, Some("Docker doesn't answer. Restart it, then try again.")),
        Err(_) => (false, None, Some("Docker is not installed. Install Docker Desktop, OrbStack or Docker Engine, then try again.")),
    };
    Docker { installed, running: version.is_some(), version, error: error.map(String::from) }
}

/// Runs Docker, and returns what it printed or its own words for what went wrong.
pub(super) async fn docker(program: &str, args: &[String], limit: Duration) -> Result<String> {
    let done = nb_core::running::output(Command::new(program).args(args), limit).await?;
    if !done.status.success() {
        let said = [done.stderr, done.stdout].concat();
        let said = nb_core::redact_text(&String::from_utf8_lossy(&said));
        let end: Vec<&str> = said.trim().lines().rev().take(12).collect();
        bail!("{}", end.into_iter().rev().collect::<Vec<_>>().join("\n"));
    }
    Ok(String::from_utf8_lossy(&done.stdout).trim().to_string())
}

pub(super) fn words<const N: usize>(words: [&str; N]) -> Vec<String> {
    words.map(String::from).to_vec()
}

/// Whether something isn't there, as Docker and what works like it say it.
fn is_missing(error: &anyhow::Error) -> bool {
    error.to_string().to_lowercase().contains("no such ")
}

async fn find(program: &str, name: &str) -> Result<Option<Found>> {
    let labels = [CHOSEN, FILE, CHANGES].map(|label| format!(r#" {{{{index .Config.Labels "{label}"}}}}"#));
    let format = format!("{{{{.State.Running}}}}{}", labels.concat());
    match docker(program, &words(["container", "inspect", "-f", &format, name]), SHORT).await {
        Ok(said) => {
            let mut parts = said.splitn(4, ' ').map(String::from);
            let mut next = || parts.next().unwrap_or_default();
            Ok(Some(Found { runs: next() == "true", chosen: next(), file: next(), changes: serde_json::from_str(&next()).ok() }))
        }
        Err(e) if is_missing(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `None` when there is no such container.
pub async fn is_running(program: &str, name: &str) -> Result<Option<bool>> {
    Ok(find(program, name).await?.map(|found| found.runs))
}

/// Everything in it stays for the next start.
pub async fn stop(program: &str, name: &str) -> Result<()> {
    docker(program, &words(["stop", "-t", "3", name]), SHORT).await.map(drop)
}

pub async fn start(program: &str, name: &str) -> Result<()> {
    docker(program, &words(["start", name]), SHORT).await.map(drop)
}

async fn remove_one(program: &str, name: &str) -> Result<()> {
    match docker(program, &words(["rm", "-f", "-v", name]), SHORT).await {
        Err(e) if !is_missing(&e) => Err(e.context(format!("the container {name} could not be removed"))),
        _ => Ok(()),
    }
}

/// What a container is called until it is set up, so that one which was cut off is never taken for finished.
fn half_made(name: &str) -> String {
    format!("{name}-new")
}

/// Takes away what is left of making a chat's container. Nothing of the chat is in it yet.
pub async fn remove_half_made(program: &str, thread: &str) -> Result<()> {
    remove_one(program, &half_made(&name_of(thread))).await
}

/// Takes a chat's container away, and the images that were made for it.
pub async fn remove(program: &str, whose: &str, thread: &str) -> Result<()> {
    remove_half_made(program, thread).await?;
    remove_one(program, &name_of(thread)).await?;
    history::forget(thread);
    remove_images(program, whose, thread).await;
    Ok(())
}

async fn remove_images(program: &str, whose: &str, thread: &str) {
    for image in MADE.map(|kind| image_for(kind, whose, thread)) {
        if let Err(e) = docker(program, &words(["image", "rm", &image]), SHORT).await
            && !is_missing(&e)
        {
            tracing::warn!("the image {image} could not be removed: {e:#}");
        }
    }
}

fn image_for(kind: &str, whose: &str, thread: &str) -> String {
    format!("{kind}:{whose}-{thread}")
}

/// Takes the images of chats away that need none any more, for which there may be no container.
pub async fn remove_old_images(program: &str, whose: &str, is_needed: impl Fn(&str) -> bool) {
    let mut ask = words(["images", "--format", "{{.Tag}}"]);
    ask.extend(MADE.iter().flat_map(|kind| ["--filter".into(), format!("reference={kind}")]));
    let listed = docker(program, &ask, SHORT).await.unwrap_or_default();
    let threads: BTreeSet<_> = listed.lines().filter_map(|tag| tag.strip_prefix(whose)?.strip_prefix('-')).collect();
    for thread in threads.into_iter().filter(|thread| !is_needed(thread)) {
        remove_images(program, whose, thread).await;
    }
}

/// The containers of an NB Code, each with the chat it is for.
pub async fn all(program: &str, whose: &str, only_running: bool) -> Vec<(String, String)> {
    let format = format!(r#"{{{{.Names}}}} {{{{.Label "{THREAD}"}}}}"#);
    let mut ask = words(["ps", "--filter", &format!("label={OWNER}={whose}"), "--format", &format]);
    ask.extend((!only_running).then(|| "-a".into()));
    let listed = docker(program, &ask, SHORT).await.unwrap_or_default();
    listed.lines().filter_map(|line| line.split_once(' ')).map(|(name, thread)| (name.into(), thread.into())).collect()
}

/// The ports of a container that this computer reaches, each with the one it has here.
pub async fn ports(program: &str, name: &str) -> Vec<(u16, u16)> {
    let listed = docker(program, &words(["port", name]), SHORT).await.unwrap_or_default();
    let place = |line: &str| {
        let (inner, outer) = line.split_once("/tcp -> 127.0.0.1:")?;
        inner.parse().ok().zip(outer.parse().ok())
    };
    listed.lines().filter_map(place).collect()
}

/// One field of the list that `--mount` takes.
fn field(name: &str, value: &str) -> String {
    let field = format!("{name}={value}");
    if field.contains([',', '"']) { format!("\"{}\"", field.replace('"', "\"\"")) } else { field }
}

fn bind(from: &str, to: &str, read_only: bool) -> [String; 2] {
    let end = if read_only { ",readonly" } else { "" };
    ["--mount".into(), format!("type=bind,{},{}{end}", field("source", from), field("target", to))]
}

/// What a container gets of the repository: the files, and the objects to read. Git's folder in there is its own.
fn mounts(git: &Repository) -> Vec<String> {
    let closed = [git.copy.join(".git"), git.objects.clone()].into_iter().chain(git.borrowed()).map(|path| (path, true));
    let all = [(git.copy.clone(), false)].into_iter().chain(closed);
    all.flat_map(|(path, read_only)| bind(&path.to_string_lossy(), &path.to_string_lossy(), read_only)).collect()
}

/// Settings for Git in there that aren't the repository's.
async fn variables(copy: &Path) -> Vec<String> {
    // Files there can belong to somebody else.
    let mut settings = vec![("safe.directory", "*".to_string())];
    for name in ["user.name", "user.email"] {
        let value = crate::checkpoints::git_line(copy, &["config", name]).await;
        settings.extend((!value.is_empty()).then_some((name, value)));
    }
    let mut all = vec![format!("GIT_CONFIG_COUNT={}", settings.len())];
    for (at, (name, value)) in settings.iter().enumerate() {
        all.extend([format!("GIT_CONFIG_KEY_{at}={name}"), format!("GIT_CONFIG_VALUE_{at}={value}")]);
    }
    all
}

/// Everything `docker run` is told. The limits are the same for every project, and a project can't lift them.
fn order(
    name: &str,
    about: Vec<String>,
    thread: &Thread,
    image: &str,
    wanted: &Devcontainer,
    git: &Repository,
    offline: bool,
) -> Vec<String> {
    let cores = std::thread::available_parallelism().map_or(1, usize::from).min(4).to_string();
    let mut order = words(["run", "-d", "--init", "--name", name, "--memory", MEMORY, "--cpus", &cores, "--pids-limit", PROCESSES]);
    order.extend(words(["--cap-drop", "NET_RAW", "--cap-drop", "MKNOD"]));
    order.extend(about);
    order.extend(words(["--network", if offline { "none" } else { "bridge" }]));
    match &wanted.user {
        // The usual images let this user become root with `sudo`, which it would be without them.
        Some(user) => order.extend(words(["-u", user])),
        None => order.extend(words(["--security-opt", "no-new-privileges"])),
    }
    let here = git.copy.to_string_lossy();
    order.extend(mounts(git));
    if !wanted.folder.is_empty() && wanted.folder != here {
        let project = Path::new(thread.worktree_path.as_deref().unwrap_or(&here));
        order.extend(bind(&project.to_string_lossy(), &wanted.folder, false));
        if project == git.copy {
            order.extend(bind(&project.join(".git").to_string_lossy(), &format!("{}/.git", wanted.folder.trim_end_matches('/')), true));
        }
    }
    for mount in &wanted.mounts {
        if mount.is_here {
            order.extend(bind(&mount.source, &mount.target, mount.read_only));
        } else {
            let end = if mount.read_only { ",readonly" } else { "" };
            order.extend([
                "--mount".into(),
                format!("type=volume,{},{}{end}", field("source", &mount.source), field("target", &mount.target)),
            ]);
        }
    }
    order.extend(wanted.env.iter().flat_map(|(name, value)| ["-e".into(), format!("{name}={value}")]));
    if !offline {
        // Only this computer can reach them, and on a free port, because several chats can want the same one.
        order.extend(wanted.ports.iter().flat_map(|port| ["-p".into(), format!("127.0.0.1::{port}")]));
    }
    order.extend(words(["-w", &here, "--entrypoint", "sh", image, "-c", "while :; do sleep 3600; done"]));
    order
}

/// Takes a container away again unless it was finished.
struct HalfMade {
    program: String,
    name: Option<String>,
}

impl Drop for HalfMade {
    fn drop(&mut self) {
        let Some(name) = self.name.take() else { return };
        let program = self.program.clone();
        tokio::spawn(async move { remove_one(&program, &name).await });
    }
}

/// Makes sure that the chat's container runs, and says meanwhile what takes so long. Tells `open` before anything runs in
/// it, and once nothing does any more. `only_there` stops the container that is there, and says what only it has.
#[allow(clippy::too_many_arguments)]
pub async fn ready(
    program: &str,
    whose: &str,
    store: &nb_core::Store,
    thread: &Thread,
    project: &Project,
    choice: &Choice,
    only_there: impl AsyncFnOnce() -> Result<Option<String>>,
    open: impl Fn(bool) -> Result<()>,
    say: impl Fn(&str),
) -> Result<Away> {
    let root = PathBuf::from(thread.worktree_path.as_deref().context("a chat in a container needs a copy of its own")?);
    let copy = crate::away::top_of(thread.worktree_path.as_deref().unwrap_or_default())?;
    let name = name_of(&thread.id);
    let away = Away::container("the container".into(), name.clone(), thread.id.clone(), program.into());
    if let Some(why) = look_for_docker(program).await.error {
        bail!(why);
    }
    // One with other settings could have a network that the owner doesn't want it to have.
    let chosen = short_digest(&json!([choice.image, choice.offline]).to_string());
    let there = find(program, &name).await?;
    if let Some(there) = there.as_ref().filter(|there| there.runs) {
        if let Some(folders) = there.changes.as_ref().filter(|_| there.chosen == chosen) {
            if let Err(refusal) = may_still_change(folders, &root, store).await {
                stop(program, &name).await?;
                open(false)?;
                return Err(refusal);
            }
            // Nobody knows that yet when it still runs from before NB Code was started.
            open(true)?;
            return Ok(away);
        }
        stop(program, &name).await?;
    }
    let read = async || match &choice.image {
        // Someone who picks an image wants that one and nothing of what the project says.
        Some(_) => anyhow::Ok(Devcontainer::default()),
        None => Ok(Devcontainer::find(&root, store).await?.unwrap_or_default()),
    };
    if let Some(there) = there {
        let is_the_same = there.chosen == chosen && there.file == short_digest(&read().await?.text);
        if let Some(folders) = there.changes.filter(|_| is_the_same)
            && may_still_change(&folders, &root, store).await.is_ok()
        {
            open(true)?;
            if start(program, &name).await.is_ok() {
                return Ok(away);
            }
        }
        if let Some(left) = only_there().await? {
            bail!(
                "This chat needs a new container, because its settings changed or it doesn't start. {left} Move the chat here to go on without that."
            );
        }
    }
    // Nothing that ran can change the files after they were looked at, and a yes is still about the same ones later.
    remove_half_made(program, &thread.id).await?;
    open(false)?;
    let wanted = read().await?;
    let file = short_digest(&wanted.text);
    if let Some(asks) = wanted.check(store, &project.id, &root)? {
        return Err(asks.into());
    }
    let git = Repository::of(copy).await?;
    wanted.stays_out_of(&git.objects)?;
    let making = half_made(&name);
    remove(program, whose, &thread.id).await?;
    let image = image(program, whose, thread, &wanted, choice, &say).await?;
    say("Starting the container…");
    let mut half = HalfMade { program: program.into(), name: Some(making.clone()) };
    let labels = [(OWNER, whose), (THREAD, &thread.id), (CHOSEN, &chosen), (FILE, &file), (CHANGES, &json!(wanted.changes()).to_string())];
    let mut about: Vec<_> = labels.iter().flat_map(|(name, value)| ["--label".into(), format!("{name}={value}")]).collect();
    about.extend(variables(copy).await.into_iter().flat_map(|it| ["-e".into(), it]));
    let run = order(&making, about, thread, &image, &wanted, &git, choice.offline);
    open(true)?;
    docker(program, &run, SHORT).await.context("Its container did not start")?;
    // What sets it up can use Git already.
    Exchange { program, container: &making, chat: &thread.id, repository: &git }.give().await?;
    for line in &wanted.setup {
        say(&format!("Running {}…", line.lines().next().unwrap_or_default().chars().take(60).collect::<String>()));
        let run = words(["exec", "-w", &wanted.folder, &making, "sh", "-lc", line]);
        docker(program, &run, PATIENCE).await.with_context(|| format!("`{line}` failed in its container"))?;
    }
    docker(program, &words(["rename", &making, &name]), SHORT).await?;
    half.name = None;
    Ok(away)
}

/// A yes from earlier doesn't count for what came into a folder since then, or for what a link in the project led to.
async fn may_still_change(folders: &[String], root: &Path, store: &nb_core::Store) -> Result<()> {
    if folders.is_empty() {
        return Ok(());
    }
    let (folders, root, projects) = (folders.to_vec(), root.to_path_buf(), crate::project_folder::all_projects(store)?);
    tokio::task::spawn_blocking(move || folders.iter().try_for_each(|folder| may_change(folder, &root, &projects))).await?
}

/// The image to start from, once it is on this computer.
async fn image(program: &str, whose: &str, thread: &Thread, wanted: &Devcontainer, choice: &Choice, say: &impl Fn(&str)) -> Result<String> {
    let mut image = choice.image.clone().or(wanted.image.clone()).unwrap_or_else(|| DEFAULT_IMAGE.into());
    if let Some(build) = &wanted.build {
        say("Building the image of the project…");
        let mut order = words(["build", "-q", "-f", &build.dockerfile.to_string_lossy()]);
        order.extend(build.args.iter().flat_map(|(name, value)| ["--build-arg".into(), format!("{name}={value}")]));
        order.extend(build.target.iter().flat_map(|target| ["--target".into(), target.clone()]));
        // By what it is called and not only its number, for the features that go on top.
        image = image_for(MADE[0], whose, &thread.id);
        order.extend(words(["-t", &image, &build.context.to_string_lossy()]));
        docker(program, &order, PATIENCE).await.context("The image of the project could not be built")?;
    } else if docker(program, &words(["image", "inspect", "-f", "ok", &image]), SHORT).await.is_err() {
        say(&format!("Downloading {image}…"));
        docker(program, &words(["pull", "-q", &image]), PATIENCE).await.with_context(|| format!("{image} could not be downloaded"))?;
    }
    if wanted.features.is_empty() {
        return Ok(image);
    }
    say("Installing the features of the project…");
    let aside = std::env::temp_dir().join(nb_core::new_id("nb-features"));
    std::fs::create_dir_all(aside.join(".devcontainer"))?;
    let made = with_features(program, &aside, &image, wanted, image_for(MADE[1], whose, &thread.id)).await;
    let _ = std::fs::remove_dir_all(&aside);
    made
}

/// The maker's own tool installs features. It only sees them and the image: the project's file can name commands that run
/// on this computer.
async fn with_features(program: &str, aside: &Path, image: &str, wanted: &Devcontainer, made: String) -> Result<String> {
    let only = serde_json::json!({ "image": image, "features": wanted.features });
    std::fs::write(aside.join(".devcontainer/devcontainer.json"), only.to_string())?;
    let mut tool = Command::new("devcontainer");
    tool.args(["build", "--docker-path", program, "--image-name", &made, "--workspace-folder"]).arg(aside);
    match nb_core::running::output(&mut tool, PATIENCE).await {
        Ok(done) if done.status.success() => Ok(made),
        Ok(done) => {
            bail!("The features of the project could not be installed: {}", last_line(&[done.stdout, done.stderr].concat()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!(
            "This project adds features to its container. Install the tool for them with `npm install -g @devcontainers/cli`, or pick an image for this chat."
        ),
        Err(e) => Err(e.into()),
    }
}

pub fn short_digest(text: &str) -> String {
    hex::encode(&Sha256::digest(text.as_bytes())[..8])
}

/// Puts files of this computer into a container, under the same path.
pub async fn bring(program: &str, name: &str, files: impl IntoIterator<Item = PathBuf>) -> Result<()> {
    for file in files {
        let script = r#"mkdir -p "$(dirname "$0")" && cat > "$0" && chmod 644 "$0""#;
        let mut command = Command::new(program);
        command.args(["exec", "-i", "-u", "0", name, "sh", "-c", script]).arg(&file);
        command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        let done = nb_core::running::start(&mut command)?.output(Some(&tokio::fs::read(&file).await?), SHORT * 5).await?;
        if !done.status.success() {
            bail!(
                "{} could not be copied into the container: {}",
                file.display(),
                nb_core::redact_text(String::from_utf8_lossy(&done.stderr).trim())
            );
        }
    }
    Ok(())
}

/// Gives the files that a container made to the person. They belong to the user in there, which is mostly root, and neither
/// they nor Git could change them here. On a Mac they are theirs anyway.
#[cfg(target_os = "linux")]
pub async fn hand_over(program: &str, name: &str, copy: &Path) {
    // SAFETY: only asks who runs this.
    let (user, group) = unsafe { (libc::getuid(), libc::getgid()) };
    // Unless both sides count users alike, a number means somebody else in there.
    let script = r#"[ -n "$(find "$2/.git" -maxdepth 0 -user "$0")" ] && find "$2" ! -user "$0" -exec chown -h "$0:$1" {} +"#;
    let run = words(["exec", "-u", "0", name, "sh", "-c", script, &user.to_string(), &group.to_string(), &copy.to_string_lossy()]);
    // What it may only read stays as it is, and that isn't a problem.
    if let Err(e) = docker(program, &run, SHORT * 5).await {
        tracing::debug!("some files of {name} keep their owner: {e:#}");
    }
}

/// A terminal in the chat's container, or one that says why there is none.
pub async fn terminal(program: &str, thread: &Thread) -> CommandBuilder {
    if let Err(why) = super::has_moved(thread) {
        return super::only_says(&why.to_string());
    }
    let name = name_of(&thread.id);
    if !matches!(is_running(program, &name).await, Ok(Some(true))) {
        return super::only_says("The container is not running. It starts with your next message.");
    }
    let mut shell = CommandBuilder::new(program);
    let folder = thread.worktree_path.as_deref().unwrap_or("/");
    shell.args(["exec", "-it", "-w", folder, &name, "sh", "-c", "if command -v bash >/dev/null; then exec bash -l; fi; exec sh -l"]);
    shell
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn says_what_is_wrong_with_docker() {
        let missing = look_for_docker("/nonexistent/docker").await;
        assert!(!missing.installed && missing.error.unwrap().starts_with("Docker is not installed. Install"));

        // Installed, but all it does is fail.
        let stopped = look_for_docker("git").await;
        assert!(stopped.installed && !stopped.running && stopped.error.unwrap().contains("not running. Start it"));
    }

    // On Windows no chat gets a container: `NOT_HERE` in the module above.
    #[cfg(unix)]
    #[test]
    fn a_container_has_limits_and_cannot_change_what_git_runs_here() {
        let (_, _, mut thread) = crate::orchestrator::tests::make_test_state();
        thread.worktree_path = Some("/copy".into());
        let git = Repository { copy: "/copy".into(), objects: "/p/.git/objects".into(), own: "/p/.git/worktrees/one".into() };
        let wanted = Devcontainer {
            folder: "/workspaces/p".into(),
            ports: vec![3000],
            mounts: vec![crate::environments::devcontainer::Mount {
                source: "/a,b".into(),
                target: "/c".into(),
                is_here: true,
                read_only: true,
            }],
            ..Default::default()
        };
        let all = order("nb-code-x", Vec::new(), &thread, "alpine", &wanted, &git, false);
        let has = |words: [&str; 2]| all.windows(2).any(|pair| pair == words);
        assert!(has(["--memory", MEMORY]) && has(["--pids-limit", PROCESSES]) && has(["--cap-drop", "NET_RAW"]));
        assert!(has(["--security-opt", "no-new-privileges"]) && has(["--network", "bridge"]) && has(["-p", "127.0.0.1::3000"]));
        assert!(has(["--mount", "type=bind,source=/copy,target=/copy"]));
        assert!(has(["--mount", r#"type=bind,"source=/a,b",target=/c,readonly"#]));
        // Git on this computer reads everything there but the files, so nothing else of it can be written.
        let of_git: Vec<_> = all.iter().filter(|it| it.contains("source=/p/") || it.contains("source=/copy/.git")).collect();
        assert!(of_git.len() == 3 && of_git.iter().all(|it| it.ends_with(",readonly")), "{of_git:?}");
        assert!(has(["--mount", "type=bind,source=/p/.git/objects,target=/p/.git/objects,readonly"]));
        assert!(has(["--mount", "type=bind,source=/copy/.git,target=/workspaces/p/.git,readonly"]));
        let alone = order("nb-code-x", Vec::new(), &thread, "alpine", &wanted, &git, true);
        assert!(alone.windows(2).any(|pair| pair == ["--network", "none"]) && !alone.contains(&"-p".to_string()));
    }
}
