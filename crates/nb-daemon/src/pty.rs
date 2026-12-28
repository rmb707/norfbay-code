//! The shells behind the terminal panel.
//!
//! A shell belongs to the daemon, not to the page showing it: closing the panel, reloading or
//! losing the network only stops watching. It ends when its tab is closed, when it exits, or when
//! it sat at its prompt with nobody watching for a while.
//!
//! A project's action runs in a tab too. It is started and ended by `project_actions`, and what it printed
//! stays after it has ended.

use anyhow::{Result, bail};
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket};
use futures::{FutureExt, SinkExt, StreamExt};
use nb_core::started::Started;
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtyPair, PtySize, native_pty_system};
use serde::Deserialize;
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// Output kept for a page that comes back. Several thousand lines, more than the page itself keeps.
const KEPT_OUTPUT: usize = 512 * 1024;
/// Output a page may have waiting before it says it drew some. Without this, `yes` would fill the
/// browser's memory and Ctrl+C would take minutes to show.
const UNDRAWN_LIMIT: usize = 128 * 1024;
const MAX_SHELLS: usize = 24;
/// Actions that have ended and still show what they printed.
const MAX_ENDED: usize = 12;
/// Starts the name of every tab an action runs in, so the page can't get a shell with such a name.
pub const ACTION_TAB: &str = "action-";
const IDLE_LIMIT: Duration = Duration::from_secs(30 * 60);

static SHELLS: LazyLock<Mutex<HashMap<ShellKey, Arc<Shell>>>> = LazyLock::new(Default::default);

/// Project id and the id the page chose for the tab.
pub type ShellKey = (String, String);

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientMsg {
    Input { data: String },
    Resize { cols: u16, rows: u16 },
    Drawn { bytes: usize },
}

#[derive(Clone)]
enum Output {
    Data(Bytes),
    Exit(u32),
}

struct Shell {
    cwd: PathBuf,
    started: Instant,
    pid: Option<u32>,
    input: std::sync::mpsc::Sender<Vec<u8>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    kept: Mutex<VecDeque<u8>>,
    live: broadcast::Sender<Output>,
    watchers: Mutex<Watchers>,
    /// The code an action ended with. A shell is forgotten when it ends.
    ended: Mutex<Option<u32>>,
}

struct Watchers {
    count: usize,
    last_left: Instant,
}

pub struct ShellInfo {
    pub id: String,
    pub cwd: String,
    /// The program in front of the prompt, or none when the shell is waiting for a command.
    pub running: Option<String>,
}

pub fn size(cols: u16, rows: u16) -> PtySize {
    PtySize { cols: cols.max(20), rows: rows.max(4), ..Default::default() }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn shell_command() -> CommandBuilder {
    // A Mac app starts with a bare PATH, so shells there are login shells, as in Terminal.
    match std::env::var_os("SHELL") {
        Some(shell) if cfg!(target_os = "linux") => CommandBuilder::new(shell),
        _ if cfg!(windows) => CommandBuilder::new("powershell.exe"),
        _ => CommandBuilder::new_default_prog(),
    }
}

fn is_action(key: &ShellKey) -> bool {
    key.1.starts_with(ACTION_TAB)
}

/// What programs in a terminal are told about it.
fn about_terminal() -> impl Iterator<Item = (&'static str, &'static str)> {
    let has_language = ["LANG", "LC_ALL", "LC_CTYPE"].iter().any(|name| std::env::var_os(name).is_some());
    let language = (cfg!(target_os = "macos") && !has_language).then_some(("LC_CTYPE", "UTF-8"));
    [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")].into_iter().chain(language)
}

/// How `start` starts a program of the person.
fn plainly(mut cmd: CommandBuilder, cwd: &Path) -> impl FnOnce(&PtyPair) -> Result<Box<dyn Child + Send + Sync>> + use<> {
    cmd.cwd(cwd);
    about_terminal().for_each(|(name, value)| cmd.env(name, value));
    move |pair| pair.slave.spawn_command(cmd)
}

/// How `start` starts an action. The sandbox of an action can have steps between the new process and its program, which
/// `CommandBuilder` doesn't know.
#[cfg(unix)]
fn with_its_steps(mut cmd: std::process::Command) -> impl FnOnce(&PtyPair) -> Result<Box<dyn Child + Send + Sync>> {
    use anyhow::Context;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::CommandExt;
    cmd.envs(about_terminal());
    move |pair| {
        let master = pair.master.as_raw_fd().context("this terminal has no number")?;
        // SAFETY: the name is in a buffer of the system until the next call, and `SHELLS` is locked here.
        let name = unsafe {
            let name = libc::ptsname(master);
            anyhow::ensure!(!name.is_null(), std::io::Error::last_os_error());
            std::ffi::CStr::from_ptr(name).to_str()?.to_string()
        };
        let tty = std::fs::File::options().read(true).write(true).custom_flags(libc::O_NOCTTY).open(name)?;
        cmd.stdin(tty.try_clone()?).stdout(tty.try_clone()?).stderr(tty);
        // SAFETY: these are system calls only, which are allowed between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                // NB Code may have been started with some of them ignored.
                for signal in [libc::SIGCHLD, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGALRM] {
                    libc::signal(signal, libc::SIG_DFL);
                }
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(Box::new(cmd.spawn()?))
    }
}

/// There is no sandbox here, so no steps either.
#[cfg(windows)]
fn with_its_steps(cmd: std::process::Command) -> impl FnOnce(&PtyPair) -> Result<Box<dyn Child + Send + Sync>> {
    let mut same = CommandBuilder::from_argv(std::iter::once(cmd.get_program()).chain(cmd.get_args()).map(Into::into).collect());
    for (name, value) in cmd.get_envs() {
        match value {
            Some(value) => same.env(name, value),
            None => same.env_remove(name),
        }
    }
    let cwd = cmd.get_current_dir().unwrap_or(Path::new(".")).to_path_buf();
    plainly(same, &cwd)
}

/// Starts a program in a terminal of its own.
fn start(
    shells: &mut HashMap<ShellKey, Arc<Shell>>,
    key: &ShellKey,
    program: impl FnOnce(&PtyPair) -> Result<Box<dyn Child + Send + Sync>>,
    cwd: &Path,
    size: PtySize,
) -> Result<Arc<Shell>> {
    if shells.values().filter(|shell| lock(&shell.ended).is_none()).count() >= MAX_SHELLS {
        bail!("{MAX_SHELLS} terminals are already open. Close one to open another.");
    }
    let pair = native_pty_system().openpty(size)?;
    let mut child = program(&pair)?;
    #[cfg(windows)]
    child.process_id().into_iter().for_each(nb_providers::start_group);
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;

    let (input, typed) = std::sync::mpsc::channel::<Vec<u8>>();
    let shell = Arc::new(Shell {
        cwd: cwd.to_path_buf(),
        started: Instant::now(),
        pid: child.process_id(),
        input,
        master: Mutex::new(pair.master),
        killer: Mutex::new(child.clone_killer()),
        kept: Mutex::default(),
        live: broadcast::channel(256).0,
        watchers: Mutex::new(Watchers { count: 0, last_left: Instant::now() }),
        ended: Mutex::default(),
    });
    shells.insert(key.clone(), shell.clone());

    // Its own thread: a program that isn't reading blocks a large paste.
    std::thread::spawn(move || {
        for data in typed {
            if writer.write_all(&data).and_then(|()| writer.flush()).is_err() {
                break;
            }
        }
    });

    let (drained, all_read) = std::sync::mpsc::channel::<()>();
    let source = shell.clone();
    std::thread::spawn(move || {
        let _drained = drained;
        let mut buf = [0u8; 16 * 1024];
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            source.record(&buf[..n]);
        }
    });

    let (key, ended) = (key.clone(), shell.clone());
    std::thread::spawn(move || {
        let code = child.wait().map(|status| status.exit_code()).unwrap_or(1);
        // The last output can arrive after the exit. A background job may hold the terminal open forever.
        let _ = all_read.recv_timeout(Duration::from_millis(300));
        if is_action(&key) {
            *lock(&ended.ended) = Some(code);
        } else {
            let mut shells = lock(&SHELLS);
            if shells.get(&key).is_some_and(|open| Arc::ptr_eq(open, &ended)) {
                shells.remove(&key);
            }
        }
        let _ = ended.live.send(Output::Exit(code));
    });
    Ok(shell)
}

/// The shell with this key and whether it was already running. Nobody can look at the shells between `may_start` and the
/// start of a new one.
fn open_shell(
    key: &ShellKey,
    cmd: Option<CommandBuilder>,
    cwd: &Path,
    size: PtySize,
    may_start: impl FnOnce() -> Result<()>,
) -> Result<(Arc<Shell>, bool)> {
    let mut shells = lock(&SHELLS);
    if let Some(shell) = shells.get(key) {
        return Ok((shell.clone(), true));
    }
    if is_action(key) {
        bail!("Its output isn't kept any more. Run it again to see it.");
    }
    may_start()?;
    Ok((start(&mut shells, key, plainly(cmd.unwrap_or_else(shell_command), cwd), cwd, size)?, false))
}

/// Runs one program in a terminal of its own and returns how to wait for its exit code and what it printed. A page
/// watches it with `watch_program`.
pub fn run_program(key: &ShellKey, cmd: CommandBuilder, cwd: &Path) -> Result<impl Future<Output = (u32, Vec<u8>)> + use<>> {
    close_shell(&key.0, &key.1);
    let mut shells = lock(&SHELLS);
    shells.remove(key);
    let shell = start(&mut shells, key, plainly(cmd, cwd), cwd, size(80, 24))?;
    let mut live = shell.live.subscribe();
    Ok(async move {
        let code = loop {
            match live.recv().await {
                Ok(Output::Exit(code)) => break code,
                Err(broadcast::error::RecvError::Closed) => break 1,
                _ => {}
            }
        };
        (code, shell.watch().0.into())
    })
}

/// What the person types in a terminal.
#[cfg(test)]
pub fn type_in(key: &ShellKey, text: &str) {
    lock(&SHELLS)[key].input.send(text.into()).unwrap();
}

/// Shows a program that was started before, if it still runs.
pub async fn watch_program(socket: WebSocket, key: ShellKey, size: PtySize, ended: impl Future<Output = ()>) {
    let shell = lock(&SHELLS).get(&key).cloned();
    if let Some(shell) = shell {
        shell.resize(size);
        show(socket, shell, false, true, ended).await;
    }
}

/// A project's action in its tab.
pub struct ActionTab(Arc<Shell>);

/// Starts an action, in place of an earlier run in the same tab.
pub fn open_action(key: &ShellKey, mut command: std::process::Command, cwd: &Path) -> Result<ActionTab> {
    let mut shells = lock(&SHELLS);
    let ended = |shell: &Shell| lock(&shell.ended).is_some();
    if shells.get(key).is_some_and(|shell| !ended(shell)) {
        bail!("It is still running.");
    }
    // The person started it, but what it runs is whatever is in this folder.
    command.env(nb_core::started::FOLDER, cwd);
    let shell = start(&mut shells, key, with_its_steps(command), cwd, size(120, 32))?;
    let started = Started { folder: Some(cwd.into()), ..Started::default() };
    shell.pid.into_iter().for_each(|pid| nb_core::started::remember(pid, started.clone()));
    let mut old: Vec<(ShellKey, Instant)> =
        shells.iter().filter(|(_, shell)| ended(shell)).map(|(key, shell)| (key.clone(), shell.started)).collect();
    old.sort_by_key(|(_, started)| *started);
    for (key, _) in old.iter().rev().skip(MAX_ENDED) {
        shells.remove(key);
    }
    Ok(ActionTab(shell))
}

/// The shells the person types in, not those of actions.
pub fn typed_in() -> Vec<i32> {
    let shells = lock(&SHELLS);
    shells.iter().filter(|(key, _)| !is_action(key)).filter_map(|(_, shell)| shell.pid.map(|pid| pid as i32)).collect()
}

/// Writes a line of NB Code's own into the terminal that one of these programs runs in.
pub fn note(programs: &[i32], line: &str) {
    for shell in lock(&SHELLS).values().filter(|shell| shell.pid.is_some_and(|pid| programs.contains(&(pid as i32)))) {
        shell.record(format!("\r\n{line}\r\n").as_bytes());
    }
}

/// What an action printed so far, as a terminal gets it.
pub fn action_output(key: &ShellKey) -> Option<Vec<u8>> {
    lock(&SHELLS).get(key).map(|shell| shell.watch().0.into())
}

impl ActionTab {
    pub fn pid(&self) -> Option<u32> {
        self.0.pid
    }

    pub fn output(&self) -> Vec<u8> {
        self.0.watch().0.into()
    }

    /// The code it ends with.
    pub async fn exited(&self) -> u32 {
        let mut live = self.0.live.subscribe();
        loop {
            // Looked at after subscribing, so an exit in between isn't missed.
            if let Some(code) = *lock(&self.0.ended) {
                return code;
            }
            if let Ok(Output::Exit(code)) = live.recv().await {
                return code;
            }
        }
    }
}

impl Shell {
    fn record(&self, data: &[u8]) {
        let mut kept = lock(&self.kept);
        kept.extend(data);
        if kept.len() > KEPT_OUTPUT {
            // Cut at a line end, so what is left doesn't start inside a character or a colour code.
            let excess = kept.len() - KEPT_OUTPUT;
            let line_end = kept.iter().skip(excess).position(|byte| *byte == b'\n').map_or(0, |at| at + 1);
            kept.drain(..excess + line_end);
        }
        let _ = self.live.send(Output::Data(Bytes::copy_from_slice(data)));
    }

    /// What was printed so far, and everything after it.
    fn watch(&self) -> (Bytes, broadcast::Receiver<Output>) {
        let kept = lock(&self.kept);
        (kept.iter().copied().collect::<Vec<u8>>().into(), self.live.subscribe())
    }

    fn resize(&self, size: PtySize) {
        let _ = lock(&self.master).resize(size);
    }

    /// The process group in front of the prompt.
    #[cfg(unix)]
    fn foreground(&self) -> Option<u32> {
        let group = lock(&self.master).process_group_leader()?;
        u32::try_from(group).ok().filter(|group| Some(*group) != self.pid)
    }

    /// Windows doesn't say what runs in a terminal, so assume something does.
    #[cfg(not(unix))]
    fn foreground(&self) -> Option<u32> {
        self.pid
    }

    /// Asks the shell to hang up, which it passes on to its jobs, and ends it if it won't.
    fn end(self: &Arc<Self>) {
        let _ = lock(&self.killer).kill();
        let (shell, mut exit) = (Arc::downgrade(self), self.live.subscribe());
        tokio::spawn(async move {
            let exited = async { while !matches!(exit.recv().await, Ok(Output::Exit(_)) | Err(broadcast::error::RecvError::Closed)) {} };
            if tokio::time::timeout(Duration::from_secs(2), exited).await.is_err()
                && let Some(pid) = shell.upgrade().and_then(|shell| shell.pid)
            {
                let _ = tokio::process::Command::new("kill").args(["-9", &pid.to_string()]).status().await;
            }
        });
    }
}

/// Ends the shell when it stayed idle and unwatched. Something still running keeps it alive.
async fn end_when_idle(shell: std::sync::Weak<Shell>) {
    loop {
        tokio::time::sleep(IDLE_LIMIT).await;
        let Some(shell) = shell.upgrade() else { return };
        {
            let watchers = lock(&shell.watchers);
            if watchers.count > 0 || watchers.last_left.elapsed() < IDLE_LIMIT {
                return;
            }
        }
        if shell.foreground().is_none() {
            return shell.end();
        }
    }
}

/// Ends a shell because its tab was closed. An action has to have ended before, and is forgotten.
pub fn close_shell(project_id: &str, id: &str) {
    let key = (project_id.to_string(), id.to_string());
    let shell = lock(&SHELLS).get(&key).cloned();
    match shell {
        Some(_) if is_action(&key) => drop(lock(&SHELLS).remove(&key)),
        Some(shell) => shell.end(),
        None => {}
    }
}

/// Whether something runs in a tab in this folder or below it. An action that has ended only shows what it printed.
pub fn has_shell_in(folder: &Path) -> bool {
    lock(&SHELLS).values().any(|shell| shell.cwd.starts_with(folder) && lock(&shell.ended).is_none())
}

/// The number of what runs in each tab in this folder or below it, which is also that of its session.
pub fn sessions_in(folder: &Path) -> Vec<u32> {
    let shells = lock(&SHELLS);
    let open = shells.values().filter(|shell| shell.cwd.starts_with(folder) && lock(&shell.ended).is_none());
    open.filter_map(|shell| shell.pid).collect()
}

/// Whether the person has a terminal open in this folder or below it.
pub fn has_open_in(folder: &Path) -> bool {
    lock(&SHELLS).iter().any(|(key, shell)| !is_action(key) && shell.cwd.starts_with(folder))
}

/// Ends the shells the person has open in this folder or below it, and waits a moment until they have.
pub async fn close_shells_in(folder: &Path) {
    let open: Vec<_> = lock(&SHELLS)
        .iter()
        .filter(|(key, shell)| !is_action(key) && shell.cwd.starts_with(folder))
        .map(|(_, shell)| shell.clone())
        .collect();
    open.iter().for_each(|shell| shell.end());
    // A shell is forgotten when it ends.
    let is_there = || lock(&SHELLS).values().any(|shell| open.iter().any(|one| Arc::ptr_eq(one, shell)));
    for _ in 0..40 {
        if !is_there() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The project's open shells, oldest first.
pub async fn list_shells(project_id: &str) -> Vec<ShellInfo> {
    let mut open: Vec<(String, Arc<Shell>)> = lock(&SHELLS)
        .iter()
        .filter(|((project, _), _)| project == project_id)
        .map(|((_, id), shell)| (id.clone(), shell.clone()))
        .collect();
    open.sort_by_key(|(_, shell)| shell.started);
    futures::future::join_all(open.into_iter().map(|(id, shell)| async move {
        let running = match shell.foreground() {
            Some(group) => Some(program_name(group).await),
            None => None,
        };
        ShellInfo { id, cwd: shell.cwd.display().to_string(), running }
    }))
    .await
}

async fn program_name(pid: u32) -> String {
    let out = tokio::process::Command::new("ps").args(["-o", "comm=", "-p", &pid.to_string()]).output().await;
    let line = out.map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string()).unwrap_or_default();
    match line.rsplit('/').next() {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => "A command".into(),
    }
}

/// Shows a shell on a page. Output goes out as binary frames; text frames are messages about it.
/// `ended` resolves when the page may no longer use this computer, which also ends a shell nobody else watches.
/// `elsewhere` starts a new one somewhere else than in a shell of this computer.
pub async fn handle_pty_socket(
    mut socket: WebSocket,
    key: ShellKey,
    elsewhere: Option<CommandBuilder>,
    cwd: PathBuf,
    first_size: PtySize,
    may_start: impl FnOnce() -> Result<()> + Send + 'static,
    ended: impl Future<Output = ()>,
) {
    let action = is_action(&key);
    let opened = tokio::task::spawn_blocking(move || open_shell(&key, elsewhere, &cwd, first_size, may_start)).await;
    match opened {
        Ok(Ok((shell, resumed))) => show(socket, shell, action, resumed, ended).await,
        Ok(Err(error)) => {
            let _ = socket.send(message(json!({ "type": "error", "message": format!("{error:#}") }))).await;
        }
        Err(_) => {}
    }
}

async fn show(socket: WebSocket, shell: Arc<Shell>, action: bool, mut resumed: bool, ended: impl Future<Output = ()>) {
    let (mut to_page, mut from_page) = socket.split();

    lock(&shell.watchers).count += 1;
    let mut redraw = resumed;
    let mut undrawn = 0;
    let mut live = shell.live.subscribe();
    let mut restart = true;
    // Notices a page that vanished without closing, such as a phone that went to sleep.
    let mut ping = tokio::time::interval(Duration::from_secs(30));
    let mut ended = std::pin::pin!(ended);
    let mut shut_out = false;

    loop {
        if std::mem::take(&mut restart) {
            let (kept, from_here) = shell.watch();
            (live, undrawn) = (from_here, kept.len());
            let screen = json!({ "type": "screen", "resumed": std::mem::replace(&mut resumed, true) });
            if to_page.send(message(screen)).await.is_err() || to_page.send(Message::Binary(kept)).await.is_err() {
                break;
            }
            let ended = *lock(&shell.ended);
            if let Some(code) = ended {
                let _ = to_page.send(message(json!({ "type": "exit", "code": code }))).await;
                break;
            }
        }
        let sent = tokio::select! {
            output = live.recv(), if undrawn < UNDRAWN_LIMIT => match output {
                Ok(Output::Data(data)) => {
                    undrawn += data.len();
                    to_page.send(Message::Binary(data)).await
                }
                Ok(Output::Exit(code)) => {
                    let _ = to_page.send(message(json!({ "type": "exit", "code": code }))).await;
                    break;
                }
                // The page can't keep up: skip to the newest output.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    restart = true;
                    Ok(())
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            incoming = from_page.next() => {
                let Some(Ok(incoming)) = incoming else { break };
                match incoming {
                    Message::Text(text) => match serde_json::from_str(&text) {
                        Ok(ClientMsg::Input { data }) => {
                            let _ = shell.input.send(data.into_bytes());
                        }
                        Ok(ClientMsg::Resize { cols, rows }) => {
                            // A full-screen program draws itself again only when the size changes.
                            if std::mem::take(&mut redraw) && (action || shell.foreground().is_some()) {
                                shell.resize(size(cols, rows + 1));
                                tokio::time::sleep(Duration::from_millis(60)).await;
                            }
                            shell.resize(size(cols, rows));
                        }
                        Ok(ClientMsg::Drawn { bytes }) => undrawn = undrawn.saturating_sub(bytes),
                        Err(_) => {}
                    },
                    Message::Close(_) => break,
                    _ => {}
                }
                Ok(())
            }
            () = &mut ended => {
                shut_out = true;
                break;
            }
            _ = ping.tick() => to_page.send(Message::Ping(Bytes::new())).await,
        };
        if sent.is_err() {
            break;
        }
    }

    // Also when the link that carried the socket closed it before this heard why.
    shut_out = shut_out || ended.as_mut().now_or_never().is_some();

    let unwatched = {
        let mut watchers = lock(&shell.watchers);
        watchers.count -= 1;
        watchers.last_left = Instant::now();
        watchers.count == 0
    };
    if action {
        return;
    }
    if unwatched && shut_out {
        shell.end();
    } else if unwatched {
        tokio::spawn(end_when_idle(Arc::downgrade(&shell)));
    }
}

fn message(value: serde_json::Value) -> Message {
    Message::Text(value.to_string().into())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn key(id: &str) -> ShellKey {
        ("terminal-test".into(), id.into())
    }

    async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..2400 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("never happened: {what}");
    }

    fn printed(shell: &Shell) -> String {
        String::from_utf8_lossy(&lock(&shell.kept).iter().copied().collect::<Vec<u8>>()).into_owned()
    }

    fn type_line(shell: &Shell, line: &str) {
        // Keeps the line out of the history of whoever runs the tests.
        shell.input.send(format!("unset HISTFILE; {line}\r").into_bytes()).unwrap();
    }

    #[test]
    fn a_terminal_that_may_not_start_any_more_leaves_nothing_behind() {
        let refused = open_shell(&key("refused"), None, &std::env::temp_dir(), size(80, 24), || bail!("It moved."));
        assert_eq!(refused.err().unwrap().to_string(), "It moved.");
        assert!(!lock(&SHELLS).contains_key(&key("refused")));
    }

    #[tokio::test]
    async fn a_page_that_comes_back_finds_its_shell_and_what_it_printed() {
        let dir = std::env::temp_dir();
        let (shell, resumed) = open_shell(&key("back"), None, &dir, size(80, 24), || Ok(())).unwrap();
        assert!(!resumed);
        type_line(&shell, "echo answer-$((40+2))");
        wait_until("the command printed", || printed(&shell).contains("answer-42")).await;
        drop(shell);

        let (shell, resumed) = open_shell(&key("back"), None, &dir, size(80, 24), || Ok(())).unwrap();
        assert!(resumed);
        let (kept, _) = shell.watch();
        assert!(String::from_utf8_lossy(&kept).contains("answer-42"));
        close_shell("terminal-test", "back");
        wait_until("the shell ended", || !lock(&SHELLS).contains_key(&key("back"))).await;
    }

    #[tokio::test]
    async fn exit_ends_the_shell_and_says_so() {
        let (shell, _) = open_shell(&key("exit"), None, &std::env::temp_dir(), size(80, 24), || Ok(())).unwrap();
        let mut live = shell.live.subscribe();
        type_line(&shell, "exit 3");
        // A busy computer takes long to start a shell.
        let code = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if let Ok(Output::Exit(code)) = live.recv().await {
                    return code;
                }
            }
        });
        assert_eq!(code.await.unwrap(), 3);
        assert!(!lock(&SHELLS).contains_key(&key("exit")));
    }

    #[tokio::test]
    async fn closing_a_tab_ends_the_program_in_front() {
        let (shell, _) = open_shell(&key("close"), None, &std::env::temp_dir(), size(80, 24), || Ok(())).unwrap();
        assert_eq!(list_shells("terminal-test").await.iter().find(|info| info.id == "close").unwrap().running, None);
        type_line(&shell, "sleep 7654");
        // What the shell runs while it starts is in front for a moment too.
        let in_front = async || {
            let listed = list_shells("terminal-test").await;
            listed.iter().find(|info| info.id == "close").unwrap().running.as_deref() == Some("sleep")
        };
        tokio::time::timeout(Duration::from_secs(60), async { while !in_front().await {} }).await.expect("the program is in front");
        let program = shell.foreground().unwrap();

        close_shell("terminal-test", "close");
        let alive = |pid: u32| {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        wait_until("the program ended", || !alive(program)).await;
        wait_until("the shell ended", || !lock(&SHELLS).contains_key(&key("close"))).await;
    }

    #[test]
    fn kept_output_is_cut_at_a_line_end() {
        let (shell, _) = open_shell(&key("cut"), None, &std::env::temp_dir(), size(80, 24), || Ok(())).unwrap();
        for _ in 0..40 {
            shell.record("é wide line of output\r\n".repeat(1000).as_bytes());
        }
        let kept: Vec<u8> = lock(&shell.kept).iter().copied().collect();
        assert!(kept.len() <= KEPT_OUTPUT);
        assert!(String::from_utf8(kept).unwrap().starts_with("é wide line"));
        let _ = lock(&shell.killer).kill();
    }
}
