//! Installs an agent from the registry into a folder of NB Code's own, so it neither needs nor changes
//! what else is on the computer.

use crate::cli_process::{ProcessTree, clip, command_for, delete_later};
use anyhow::{Context, Result, anyhow, bail};
use nb_core::AntigravityCopy;
use nb_core::agent_registry::{Install, ListedAgent, Source, agents_dir, package_name};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::timeout;

const MAX_DOWNLOAD: u64 = 2 * 1024 * 1024 * 1024;
/// How long unpacking or a package manager may take. Some agents bring a gigabyte of parts.
const PATIENCE: Duration = Duration::from_secs(20 * 60);

/// A program that has to be there before an agent can be installed, and where to get it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Needs {
    pub name: &'static str,
    pub page: &'static str,
}

/// How far a download is, in bytes. The whole is not always known.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Progress {
    pub done: u64,
    pub total: Option<u64>,
}

/// What is missing on this computer to install it.
pub fn missing(install: &Install) -> Option<Needs> {
    let (command, needs) = match install.from {
        Source::Download { .. } => return None,
        Source::Npm { .. } => ("npm", Needs { name: "Node.js", page: "https://nodejs.org" }),
        Source::Uv { .. } => ("uv", Needs { name: "uv", page: "https://docs.astral.sh/uv" }),
    };
    nb_core::find_cli(command).is_none().then_some(needs)
}

/// The command that would do the same in a terminal, or the address of the download.
pub fn command(install: &Install) -> String {
    match &install.from {
        Source::Download { url, .. } => url.clone(),
        Source::Npm { package } => format!("npm install --global {package}"),
        Source::Uv { package } => format!("uv tool install {package}"),
    }
}

/// A folder that is deleted again unless what goes in it gets finished.
struct Draft(Option<PathBuf>);

impl Drop for Draft {
    fn drop(&mut self) {
        if let Some(folder) = self.0.take() {
            delete_later(folder);
        }
    }
}

/// Installs an agent and returns its program. Dropping the future stops it and cleans up. Earlier
/// versions go, except the one at `in_use`, which a conversation may be running right now.
pub async fn install(agent: &ListedAgent, in_use: &str, on_progress: impl Fn(Progress)) -> Result<PathBuf> {
    let wanted = agent.install.as_ref().with_context(|| format!("There is no version of {} for this computer.", agent.name))?;
    if let Some(needs) = missing(wanted) {
        bail!("{} needs {}. Install it from {}, then try again.", agent.name, needs.name, needs.page);
    }
    let home = agents_dir().join(&agent.id);
    std::fs::create_dir_all(&home)?;
    let kept = std::fs::read_dir(&home)?.flatten().map(|entry| entry.path()).find(|folder| Path::new(in_use).starts_with(folder));
    // A folder of its own each time: some tools write down where they are, so nothing can move later.
    let folder = home.join(nb_core::new_id(&agent.version));
    std::fs::create_dir_all(&folder)?;
    let mut draft = Draft(Some(folder.clone()));
    let program = match &wanted.from {
        Source::Download { url, sha256, program } => {
            let file = download(url, sha256.as_deref(), &folder, on_progress)
                .await
                .with_context(|| format!("{} could not be downloaded", agent.name))?;
            unpack(&file, url, &folder, program).await?;
            folder.join(program)
        }
        Source::Npm { package } => {
            let flags = ["install", "--no-audit", "--no-fund", "--loglevel=error", "--prefix"];
            run(tool("npm")?.args(flags).arg(&folder).arg(package).current_dir(&folder), "npm").await?;
            npm_program(&folder, package)?
        }
        Source::Uv { package } => {
            let bin = folder.join("bin");
            let mut uv = tool("uv")?;
            uv.args(["tool", "install", "--quiet", package]).env("UV_TOOL_DIR", folder.join("tools")).env("UV_TOOL_BIN_DIR", &bin);
            run(uv.current_dir(&folder), "uv").await?;
            let programs = std::fs::read_dir(&bin)?.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned());
            bin.join(called(programs.collect(), package).context("the package has no program in it")?)
        }
    };
    let inside =
        program.canonicalize().is_ok_and(|real| folder.canonicalize().is_ok_and(|folder| real.starts_with(folder)) && real.is_file());
    if !inside && !matches!(wanted.from, Source::Uv { .. }) {
        bail!("{} was downloaded, but its program is not in it. Its maker has to fix that.", agent.name);
    }
    #[cfg(unix)]
    if let Source::Download { .. } = wanted.from {
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))?;
    }
    draft.0 = None;
    for old in std::fs::read_dir(&home)?.flatten().map(|entry| entry.path()).filter(|old| *old != folder && Some(old) != kept.as_ref()) {
        delete_later(old);
    }
    Ok(program)
}

/// Deletes everything NB Code installed for an agent.
pub fn uninstall(id: &str) {
    let folder = agents_dir().join(id);
    // Out of the way at once: the same agent can be installed again before this is deleted.
    let old = agents_dir().join(nb_core::new_id(id));
    if folder.parent() == Some(&agents_dir()) && std::fs::rename(&folder, &old).is_ok() {
        delete_later(old);
    }
}

/// Room to leave on the disk while copying.
const SPARE: u64 = 5 * 1024 * 1024 * 1024;
/// What a profile can do without: notes of programs that ended, and files SQLite makes again when it needs them.
const LEFT_BEHIND: [&str; 4] = ["usage-home", "antigravity-acp/log", "antigravity-acp/crashes", "antigravity-acp/daemon"];

static COPYING: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::Sender::new(false));

/// Copies the Antigravity T3 Code set up, with its login and conversations, to a place of NB Code's own. It happens
/// once, for somebody new when they import, and T3 Code's stays as it is. Until it is done, or if it fails, NB Code goes on with T3 Code's.
pub fn adopt_antigravity() {
    let home = AntigravityCopy::home();
    if nb_core::is_trial() || home.exists() {
        return;
    }
    let Some(from) = AntigravityCopy::to_adopt() else { return };
    COPYING.send_replace(true);
    // Not a task: NB Code can quit without waiting for it, and starts over the next time.
    std::thread::spawn(move || {
        match copy_antigravity(&from, &home) {
            Ok(()) => tracing::info!("Antigravity was copied to {}", home.display()),
            Err(error) => tracing::warn!("Antigravity could not be copied from T3 Code: {error:#}"),
        }
        COPYING.send_replace(false);
    });
}

/// A conversation that went on in the old place during the copy would be missing its last messages in the new one.
pub(crate) async fn antigravity_settled() {
    let _ = COPYING.subscribe().wait_for(|copying| !copying).await;
}

fn copy_antigravity(from: &AntigravityCopy, home: &Path) -> Result<()> {
    let name = from.profile.file_name().context("the profile has no name")?;
    let draft = home.with_extension("draft");
    if draft.exists() {
        std::fs::remove_dir_all(&draft)?;
    }
    let mut copy = ProfileCopy { from: &from.profile, to: draft.join(name), home: home.join(name), files: 0 };
    let copied = std::fs::create_dir_all(draft.join("bin"))
        .map_err(anyhow::Error::from)
        .and_then(|()| Ok(std::fs::copy(&from.program, draft.join("bin/antigravity"))?))
        .and_then(|_| copy.folder(Path::new("")))
        .and_then(|()| Ok(std::fs::rename(&draft, home)?));
    if copied.is_err() {
        let _ = std::fs::remove_dir_all(&draft);
    }
    copied
}

/// Copies a whole folder at once, which only a Mac can do. It takes a moment and no room.
#[cfg(target_os = "macos")]
fn clone_folder(from: &Path, to: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let path = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes());
    let (Ok(from), Ok(to)) = (path(from), path(to)) else { return false };
    // SAFETY: both are valid C strings that live until the call returns.
    unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), 0) == 0 }
}

#[cfg(not(target_os = "macos"))]
fn clone_folder(_: &Path, _: &Path) -> bool {
    false
}

fn is_database(file: &Path) -> bool {
    let mut start = [0; 16];
    std::fs::File::open(file).and_then(|mut file| std::io::Read::read_exact(&mut file, &mut start)).is_ok()
        && &start == b"SQLite format 3\0"
}

/// The same path with something at its end, as SQLite names the files next to a database.
fn beside(database: &Path, end: &str) -> PathBuf {
    let mut name = database.as_os_str().to_owned();
    name.push(end);
    name.into()
}

/// Copies a database with everything that is only in its log so far, as it was at one moment.
fn copy_database(from: &Path, to: &Path) -> Result<()> {
    // A program that has it open keeps this file. Without one nobody is writing, and to open it would leave files there.
    if !beside(from, "-shm").exists() {
        std::fs::copy(from, to)?;
        let log = beside(from, "-wal");
        if log.exists() {
            std::fs::copy(log, beside(to, "-wal"))?;
        }
        return Ok(());
    }
    let source = Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    source.busy_timeout(Duration::from_secs(10))?;
    // Closing the last connection would otherwise move the log into the database.
    source.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    // It has the permissions of the other before anything is in it.
    std::fs::File::create(to)?.set_permissions(from.metadata()?.permissions())?;
    let mut copy = Connection::open(to)?;
    if Backup::new(&source, &mut copy)?.step(-1)? != StepResult::Done {
        bail!("another program is using it");
    }
    Ok(())
}

struct ProfileCopy<'a> {
    from: &'a Path,
    to: PathBuf,
    /// Where the copy will be in the end.
    home: PathBuf,
    files: usize,
}

impl ProfileCopy<'_> {
    fn folder(&mut self, inside: &Path) -> Result<()> {
        let (from, to) = (self.from.join(inside), self.to.join(inside));
        std::fs::create_dir_all(&to)?;
        for entry in std::fs::read_dir(&from)? {
            let entry = entry?;
            let inside = inside.join(entry.file_name());
            if LEFT_BEHIND.iter().any(|path| inside == Path::new(path)) || inside.extension().is_some_and(|kind| kind == "db-shm") {
                continue;
            }
            let copied = match entry.file_type()? {
                kind if kind.is_dir() => {
                    // Each conversation has a folder with up to thousands of files.
                    let whole = inside.parent() == Some(Path::new("antigravity-acp/brain"));
                    if whole && clone_folder(&entry.path(), &self.to.join(&inside)) { Ok(()) } else { self.folder(&inside) }
                }
                kind if kind.is_symlink() => self.link(&inside),
                kind if kind.is_file() => self.file(&inside),
                // Sockets and pipes belong to a running program.
                _ => Ok(()),
            };
            // T3 Code may be running, and its Antigravity deletes files of its own.
            if copied.is_ok() || entry.path().symlink_metadata().is_ok() {
                copied.with_context(|| entry.path().display().to_string())?;
            }
        }
        // Last, because some folders can't be written to.
        std::fs::set_permissions(&to, from.metadata()?.permissions())?;
        Ok(())
    }

    fn file(&mut self, inside: &Path) -> Result<()> {
        if self.files.is_multiple_of(2000) && nb_core::backup::free_bytes(&self.to).is_some_and(|free| free < SPARE) {
            bail!("the disk is almost full");
        }
        self.files += 1;
        let (from, to) = (self.from.join(inside), self.to.join(inside));
        match inside.extension().and_then(OsStr::to_str) {
            Some("db") if is_database(&from) => return copy_database(&from, &to),
            // It comes with its database.
            Some("db-wal") if is_database(&from.with_extension("db")) => return Ok(()),
            _ => std::fs::copy(from, to)?,
        };
        Ok(())
    }

    fn link(&self, inside: &Path) -> Result<()> {
        let target = std::fs::read_link(self.from.join(inside))?;
        // A link to another file of the profile has to lead to the copy of it.
        let target = target.strip_prefix(self.from).map(|within| self.home.join(within)).unwrap_or(target);
        let dest = self.to.join(inside);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, dest)?;
        }
        #[cfg(windows)]
        {
            let source = self.from.join(inside);
            let linked = if source.is_dir() {
                std::os::windows::fs::symlink_dir(&target, &dest)
            } else {
                std::os::windows::fs::symlink_file(&target, &dest)
            };
            if linked.is_err() && source.is_file() {
                let _ = std::fs::copy(source, dest);
            }
        }
        Ok(())
    }
}

async fn download(url: &str, sha256: Option<&str>, folder: &Path, on_progress: impl Fn(Progress)) -> Result<PathBuf> {
    let http = reqwest::Client::builder()
        .https_only(url.starts_with("https://"))
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .build()?;
    let mut answer = match http.get(url).send().await {
        Ok(answer) if answer.status().is_success() => answer,
        Ok(answer) => bail!("its server answered “{}”", answer.status()),
        Err(error) if error.is_connect() || error.is_timeout() => {
            bail!("its server can't be reached. Check the connection of this computer, then try again")
        }
        Err(error) => return Err(error.without_url().into()),
    };
    let mut progress = Progress { done: 0, total: answer.content_length().filter(|size| *size > 0) };
    let path = folder.join(".download");
    let mut file = tokio::fs::File::create(&path).await?;
    let mut sum = Sha256::new();
    while let Some(part) = answer.chunk().await? {
        progress.done += part.len() as u64;
        if progress.done > MAX_DOWNLOAD {
            bail!("it is larger than 2 GB");
        }
        sum.update(&part);
        file.write_all(&part).await?;
        on_progress(progress);
    }
    file.flush().await?;
    if sha256.is_some_and(|expected| hex::encode(sum.finalize()) != expected) {
        bail!("the file is not the one its maker published, so it was thrown away");
    }
    Ok(path)
}

/// Unpacks an archive with the tools of the system. What is no archive is the program itself.
async fn unpack(file: &Path, url: &str, folder: &Path, program: &str) -> Result<()> {
    let name = reqwest::Url::parse(url)?.path().to_lowercase();
    if name.ends_with(".zip") && cfg!(target_os = "linux") {
        let unzip = nb_core::find_cli("unzip")
            .context("Unpacking it needs “unzip”. Install that with the package manager of this computer, then try again.")?;
        run(command_for(&unzip).args([OsStr::new("-q"), file.as_os_str(), OsStr::new("-d"), folder.as_os_str()]), "unzip").await?;
    } else if name.ends_with(".zip") || name.contains(".tar.") || [".tgz", ".tbz2", ".txz", ".tar"].iter().any(|end| name.ends_with(end)) {
        run(tool("tar")?.arg("-xf").arg(file).arg("-C").arg(folder), "tar").await?;
    } else {
        let target = folder.join(program);
        std::fs::create_dir_all(target.parent().unwrap_or(folder))?;
        std::fs::rename(file, target)?;
        return Ok(());
    }
    std::fs::remove_file(file)?;
    Ok(())
}

/// A program of the system, with its own folder on the PATH: npm starts the `node` next to it.
fn tool(name: &str) -> Result<Command> {
    let program = nb_core::find_cli(name).with_context(|| format!("“{name}” is not on this computer."))?;
    let mut cmd = command_for(&program);
    let path = std::env::var_os("PATH").unwrap_or_default();
    cmd.env("PATH", std::env::join_paths(program.parent().map(Into::into).into_iter().chain(std::env::split_paths(&path)))?);
    Ok(cmd)
}

/// Runs a program to its end. The error has the last thing it said.
async fn run(cmd: &mut Command, name: &str) -> Result<()> {
    let (mut child, tree) = ProcessTree::spawn(cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()))?;
    let mut pipe = child.stderr.take().context("no output")?;
    let ending = async {
        let (mut said, mut part) = (Vec::new(), [0; 4096]);
        while let read @ 1.. = pipe.read(&mut part).await? {
            said.extend_from_slice(&part[..read]);
            let excess = said.len().saturating_sub(16 * 1024);
            said.drain(..excess);
        }
        anyhow::Ok((child.wait().await?, String::from_utf8_lossy(&said).trim().to_string()))
    };
    let (status, said) =
        timeout(PATIENCE, ending).await.map_err(|_| anyhow!("{name} did not finish in {} minutes.", PATIENCE.as_secs() / 60))??;
    tree.release();
    if status.success() { Ok(()) } else { Err(anyhow!("{name} could not install it. It said: {}", clip(&said, 600))) }
}

/// The program an npm package brings, by what its `package.json` says.
fn npm_program(folder: &Path, package: &str) -> Result<PathBuf> {
    let modules = folder.join("node_modules");
    let name = &package[..package.rfind('@').filter(|at| *at > 0).unwrap_or(package.len())];
    let about: serde_json::Value = serde_json::from_slice(&std::fs::read(modules.join(name).join("package.json"))?)?;
    let program = match &about["bin"] {
        serde_json::Value::String(_) => Some(package_name(package).to_string()),
        serde_json::Value::Object(bins) => {
            let first = bins.values().next();
            // Several names for the same program are as good as one.
            if bins.values().all(|target| Some(target) == first) {
                bins.keys().next().cloned()
            } else {
                called(bins.keys().cloned().collect(), package)
            }
        }
        _ => None,
    };
    Ok(modules.join(".bin").join(program.context("the package has no program in it")?))
}

/// The program that is called like its package, or else the only one.
fn called(programs: Vec<String>, package: &str) -> Option<String> {
    let name = package_name(package);
    let at = programs.iter().position(|program| program == name).or((!programs.is_empty()).then_some(0))?;
    programs.into_iter().nth(at)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use nb_core::files::Temporary;
    use std::sync::Mutex;
    use tokio::net::TcpListener;

    /// Serves these files on this computer for as long as the test runs.
    async fn serving(files: Vec<(&'static str, Vec<u8>)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = [0; 2048];
                let read = socket.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).into_owned();
                let file = files.iter().find(|(name, _)| request.starts_with(&format!("GET /{name} ")));
                let (status, body) = file.map_or(("404 Not Found", &[][..]), |(_, body)| ("200 OK", body));
                let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(body).await;
            }
        });
        address
    }

    fn archive() -> Vec<u8> {
        let folder = Temporary::at(std::env::temp_dir().join(nb_core::new_id("archive")));
        std::fs::create_dir_all(folder.join("bin")).unwrap();
        std::fs::write(folder.join("bin/tool"), "#!/bin/sh\necho ready\n").unwrap();
        let packed = std::process::Command::new("tar").args(["-czf", "-", "-C"]).arg(&*folder).arg("bin").output().unwrap();
        packed.stdout
    }

    fn listed(id: &str, from: Source) -> ListedAgent {
        let install = Some(Install { from, args: vec![], env: Default::default() });
        ListedAgent { id: id.into(), name: id.into(), version: "1.0.0".into(), install, ..Default::default() }
    }

    fn versions(id: &str) -> usize {
        std::fs::read_dir(agents_dir().join(id)).map_or(0, |entries| entries.count())
    }

    /// Deleting waits until nothing that was asked to end is still there, and the other tests end a lot.
    async fn soon(what: &str, done: impl Fn() -> bool) {
        for _ in 0..1500 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("never happened: {what}");
    }

    #[tokio::test]
    async fn a_download_is_checked_unpacked_and_ready_to_run() {
        let packed = archive();
        let sum = hex::encode(Sha256::digest(&packed));
        let size = packed.len() as u64;
        let address = serving(vec![("tool.tar.gz", packed)]).await;
        let from = |sha256: &str| Source::Download {
            url: format!("{address}/tool.tar.gz"),
            sha256: Some(sha256.into()),
            program: "bin/tool".into(),
        };

        let seen = Mutex::new(Vec::new());
        let program = install(&listed("packed", from(&sum)), "", |progress| seen.lock().unwrap().push(progress)).await.unwrap();
        assert_eq!(std::process::Command::new(&program).output().unwrap().stdout, b"ready\n");
        assert_eq!(seen.into_inner().unwrap().last(), Some(&Progress { done: size, total: Some(size) }));

        // The next version keeps the one that may be running and clears away the one before it.
        let second = install(&listed("packed", from(&sum)), program.to_str().unwrap(), |_| {}).await.unwrap();
        assert!(program.is_file() && second.is_file());
        let third = install(&listed("packed", from(&sum)), second.to_str().unwrap(), |_| {}).await.unwrap();
        soon("the oldest version went", || !program.exists() && versions("packed") == 2).await;
        assert!(third.is_file());

        let error = install(&listed("forged", from("00ff")), "", |_| {}).await.unwrap_err();
        assert!(format!("{error:#}").contains("not the one its maker published"), "{error:#}");
        soon("nothing is left of it", || versions("forged") == 0).await;
        uninstall("packed");
        soon("it is gone", || !agents_dir().join("packed").exists()).await;
    }

    #[tokio::test]
    async fn a_download_that_is_the_program_itself_works_too() {
        let address = serving(vec![("tool-linux", b"#!/bin/sh\necho plain\n".to_vec()), ("empty.tar.gz", archive())]).await;
        let from = |name: &str, program: &str| Source::Download { url: format!("{address}/{name}"), sha256: None, program: program.into() };
        let program = install(&listed("plain", from("tool-linux", "tool-linux")), "", |_| {}).await.unwrap();
        let said = loop {
            match std::process::Command::new(&program).output() {
                // A program that another test starts just now still has the file open for writing.
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => continue,
                said => break said.unwrap(),
            }
        };
        assert_eq!(said.stdout, b"plain\n");
        let error = install(&listed("hollow", from("empty.tar.gz", "other")), "", |_| {}).await.unwrap_err().to_string();
        assert!(error.contains("its program is not in it"), "{error}");
        let error = install(&listed("missing", from("nothing", "x")), "", |_| {}).await.unwrap_err();
        assert!(format!("{error:#}").contains("missing could not be downloaded") && format!("{error:#}").contains("404"), "{error:#}");
    }

    #[test]
    fn a_package_says_which_program_it_brings() {
        let folder = Temporary::at(std::env::temp_dir().join(nb_core::new_id("package")));
        let program = |bin: serde_json::Value| {
            let home = folder.join("node_modules/@maker/tool");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::write(home.join("package.json"), serde_json::json!({ "bin": bin }).to_string()).unwrap();
            npm_program(&folder, "@maker/tool@1.2.3").map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        };
        assert_eq!(program(serde_json::json!("cli.js")).unwrap(), "tool");
        assert_eq!(program(serde_json::json!({ "short": "cli.js" })).unwrap(), "short");
        assert_eq!(program(serde_json::json!({ "helper": "h.js", "tool": "cli.js" })).unwrap(), "tool");
        assert!(program(serde_json::json!(null)).is_err());
    }

    #[tokio::test]
    async fn nothing_stays_of_an_installation_that_is_stopped_while_it_writes() {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-stopped"));
        std::fs::create_dir_all(&folder).unwrap();
        let installing = async {
            let _draft = Draft(Some(folder.clone()));
            // It hears the polite signal and goes on, as package managers do while they tidy up.
            let script = "trap '' TERM; while :; do mkdir -p \"$0/a\"; : > \"$0/a/$((n+=1))\"; done";
            run(Command::new("/bin/sh").args(["-c", script]).arg(&folder), "npm").await
        };
        assert!(timeout(Duration::from_millis(400), installing).await.is_err());
        crate::all_ended().await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!folder.exists(), "{} files are left", std::fs::read_dir(folder.join("a")).map_or(0, Iterator::count));
    }

    #[tokio::test]
    async fn an_agent_can_be_installed_again_right_after_it_was_removed() {
        let old = agents_dir().join("again/1.0/tool");
        std::fs::create_dir_all(&old).unwrap();
        let busy = async { run(Command::new("/bin/sh").args(["-c", "trap '' TERM; while :; do sleep 0.1; done"]), "another agent").await };
        assert!(timeout(Duration::from_millis(300), busy).await.is_err());
        uninstall("again");
        let new = agents_dir().join("again/2.0/tool");
        std::fs::create_dir_all(&new).unwrap();
        crate::all_ended().await;
        assert!(new.exists() && !old.exists());
        uninstall("again");
    }

    #[test]
    fn a_conversation_is_copied_whole_while_it_goes_on() {
        let folder = Temporary::at(std::env::temp_dir().join(nb_core::new_id("antigravity-open")));
        let (profile, home) = (folder.join("t3/123"), folder.join("nb/antigravity"));
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(folder.join("program"), "").unwrap();
        let start = |name: &str| {
            let conn = Connection::open(profile.join(name)).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
            conn.execute_batch("CREATE TABLE said (text TEXT)").unwrap();
            for n in 0..500 {
                conn.execute("INSERT INTO said VALUES (?1)", [format!("{n} {}", "word ".repeat(100))]).unwrap();
            }
            conn
        };
        let open = start("open.db");
        std::fs::set_permissions(profile.join("open.db"), std::fs::Permissions::from_mode(0o600)).unwrap();
        // What a crash leaves: everything is in the log, and nobody has it open.
        let crashed = start("crashed.db");
        for end in ["", "-wal"] {
            std::fs::copy(profile.join(format!("crashed.db{end}")), profile.join(format!("left.db{end}"))).unwrap();
        }
        drop(crashed);
        let files = || {
            let mut files: Vec<_> = std::fs::read_dir(&profile).unwrap().map(|file| file.unwrap().path()).collect();
            files.sort();
            // The third file of an open database only says who is reading.
            files
                .into_iter()
                .map(|file| (std::fs::read(&file).unwrap_or_default(), file))
                .filter(|(_, file)| !file.ends_with("open.db-shm"))
                .collect::<Vec<_>>()
        };
        let before = files();
        assert!(before.iter().any(|(log, file)| file.ends_with("open.db-wal") && log.len() > 250_000));

        copy_antigravity(&AntigravityCopy { program: folder.join("program"), profile: profile.clone() }, &home).unwrap();
        assert!(files() == before, "T3 Code's stay as they are");
        assert!(!home.join("123/open.db-wal").exists(), "the log is in the copy already");
        assert_eq!(std::fs::metadata(home.join("123/open.db")).unwrap().permissions().mode() & 0o777, 0o600);
        open.execute("INSERT INTO said VALUES ('later')", []).unwrap();
        for name in ["open.db", "crashed.db", "left.db"] {
            let copy = Connection::open(home.join("123").join(name)).unwrap();
            assert_eq!(copy.query_row("SELECT COUNT(*) FROM said", [], |row| row.get::<_, i64>(0)).unwrap(), 500, "{name}");
            assert_eq!(copy.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0)).unwrap(), "ok", "{name}");
        }
    }

    #[test]
    fn antigravity_goes_on_without_t3_code_after_it_was_copied() {
        let folder = Temporary::at(std::env::temp_dir().join(nb_core::new_id("antigravity")));
        let (t3, home) = (folder.join(".t3"), folder.join("nb/providers/antigravity"));
        assert_eq!(AntigravityCopy::of_t3(&t3), None, "T3 Code was never here");

        let version = t3.join("tools/antigravity-acp/darwin-arm64/versions/abc");
        let profile = t3.join("userdata/providers/antigravity/123");
        let write = |path: PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(version.join("antigravity"), "#!/bin/sh\ncat \"$1/antigravity-acp/conversations/one.db\"\n");
        std::fs::set_permissions(version.join("antigravity"), std::fs::Permissions::from_mode(0o555)).unwrap();
        write(profile.join("antigravity-acp/conversations/one.db"), "hello");
        write(profile.join("antigravity-acp/conversations/one.db-shm"), "left behind");
        write(profile.join("antigravity-acp/log/today.log"), "left behind");
        write(profile.join("antigravity-acp/skill/SKILL.md"), "a skill");
        write(profile.join("antigravity-acp/brain/one/deep/plan.md"), "a plan");
        std::os::unix::fs::symlink(profile.join("antigravity-acp/skill"), profile.join("inside")).unwrap();
        std::os::unix::fs::symlink("/usr/share", profile.join("outside")).unwrap();
        let closed = profile.join("antigravity-acp/skill");
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o500)).unwrap();
        // A copy that was cut off starts over.
        write(home.with_extension("draft").join("bin/antigravity"), "half");

        let before = AntigravityCopy::of_t3(&t3).unwrap();
        copy_antigravity(&before, &home).unwrap();
        assert_eq!(AntigravityCopy::of_t3(&t3), Some(before.clone()), "T3 Code keeps its own");
        assert!(profile.join("antigravity-acp/log/today.log").exists() && !home.with_extension("draft").exists());
        assert_eq!(std::fs::metadata(home.join("123/antigravity-acp/skill")).unwrap().permissions().mode() & 0o777, 0o500);

        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir_all(&t3).unwrap();
        let copy = AntigravityCopy::kept_in(&home).unwrap();
        assert_eq!((&copy.program, &copy.profile), (&home.join("bin/antigravity"), &home.join("123")));
        let said = std::process::Command::new(&copy.program).arg(&copy.profile).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&said.stdout), "hello");
        assert_eq!(std::fs::read_to_string(copy.profile.join("inside/SKILL.md")).unwrap(), "a skill");
        assert_eq!(std::fs::read_to_string(copy.profile.join("antigravity-acp/brain/one/deep/plan.md")).unwrap(), "a plan");
        assert_eq!(std::fs::read_link(copy.profile.join("outside")).unwrap(), Path::new("/usr/share"));
        assert!(!copy.profile.join("antigravity-acp/log").exists());
        assert!(!copy.profile.join("antigravity-acp/conversations/one.db-shm").exists());

        // What is there is never written over.
        assert!(copy_antigravity(&copy, &home).is_err());
        assert_eq!(AntigravityCopy::kept_in(&home), Some(copy));
        std::fs::set_permissions(home.join("123/antigravity-acp/skill"), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}
