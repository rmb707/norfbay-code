//! One program on a display of its own, with nothing else of the computer around it.
//!
//! The display and the program each run in bubblewrap. Inside, `:0` is the only display there is: its
//! socket is in the session's folder, which only this user can open, and never where a real desktop has its own. The
//! program sees the system's programs, the project's folder to read, and an empty home. It has no network, no
//! message bus and none of NB Code's variables.
//!
//! All of it belongs to one thread. bubblewrap asks the system to end it together with the thread that started it,
//! so nothing is left running, however NB Code ends.

use super::hands::Hands;
use super::input::{Act, Step};
use super::picture::Screen;
use super::{End, Frame, SIZE, Session};
use anyhow::{Context, Result, bail, ensure};
use axum::body::Bytes;
use nb_core::files::Temporary;
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

const LOOK_EVERY: Duration = Duration::from_millis(100);
/// How often to ask whether the thread is still there.
const ASK_EVERY: Duration = Duration::from_secs(3);
const STARTS_WITHIN: Duration = Duration::from_secs(15);
/// Kept of what the program printed, to say why it ended.
const KEPT_OUTPUT: usize = 4_000;
/// What the program can write into its home and into `/tmp`, which are in memory.
const ROOM: &str = "268435456";

pub enum Order {
    Act {
        by: Option<u64>,
        act: Act,
        /// Told once it is done.
        done: Option<oneshot::Sender<()>>,
    },
    /// Someone else has the mouse now. What the one before still had to type is dropped, and no button stays down.
    LetGo,
    Look(oneshot::Sender<Frame>),
    End,
}

/// What runs, and where.
pub struct Task {
    pub root: PathBuf,
    pub folder: PathBuf,
    pub command: String,
}

/// The programs this needs. They are not looked for in `PATH`, where a project can put a program of its own.
struct Tools {
    bwrap: PathBuf,
    xvfb: PathBuf,
}

impl Tools {
    fn find() -> Result<Self> {
        ensure!(cfg!(target_os = "linux"), "Programs can only run in the background here when NB Code runs on Linux.");
        let find =
            |name: &str| ["/usr/bin", "/usr/local/bin"].iter().map(|folder| Path::new(folder).join(name)).find(|path| path.is_file());
        match (find("bwrap"), find("Xvfb")) {
            (Some(bwrap), Some(xvfb)) => Ok(Self { bwrap, xvfb }),
            (bwrap, xvfb) => {
                let missing = [(bwrap, "bubblewrap"), (xvfb, "xvfb")];
                let names: Vec<_> = missing.into_iter().filter(|(found, _)| found.is_none()).map(|(_, name)| name).collect();
                bail!("This computer needs {} for this. Install it with the system's package manager.", names.join(" and "))
            }
        }
    }

    /// An empty computer with the system's programs. Nothing is shared unless it is named here.
    fn sandbox(&self) -> Command {
        let mut sandbox = Command::new(&self.bwrap);
        sandbox.args(["--unshare-all", "--die-with-parent", "--new-session", "--cap-drop", "ALL", "--clearenv"]);
        sandbox.args(["--ro-bind", "/usr", "/usr", "--proc", "/proc", "--dev", "/dev", "--size", ROOM, "--tmpfs", "/tmp"]);
        for name in ["/bin", "/sbin", "/lib", "/lib64"] {
            match std::fs::read_link(name) {
                Ok(leads_to) => sandbox.arg("--symlink").arg(leads_to).arg(name),
                Err(_) => sandbox.args(["--ro-bind-try", name, name]),
            };
        }
        for name in ["/etc/alternatives", "/etc/fonts", "/etc/ld.so.cache", "/etc/localtime"] {
            sandbox.args(["--ro-bind-try", name, name]);
        }
        sandbox.args(["--dir", "/tmp/home", "--setenv", "HOME", "/tmp/home"]);
        sandbox.args(["--setenv", "PATH", "/usr/local/bin:/usr/bin:/bin", "--setenv", "LANG", "C.UTF-8"]);
        sandbox
    }
}

/// Why no program can run in the background on this computer. The sandbox is tried out, because many systems have
/// bubblewrap and don't let it work.
pub fn problem() -> Option<String> {
    let tried = Tools::find().and_then(|tools| {
        let done = tools.sandbox().args(["--", "true"]).stdin(Stdio::null()).output().context("bubblewrap doesn't start")?;
        ensure!(done.status.success(), "bubblewrap doesn't work here: {}", String::from_utf8_lossy(&done.stderr).trim());
        Ok(())
    });
    tried.err().map(|e| format!("{e:#}"))
}

/// Where sessions have their folders. Those that a crash left behind are removed before the first new one.
fn folders() -> &'static Path {
    static FOLDERS: LazyLock<PathBuf> = LazyLock::new(|| {
        let folder = nb_core::nb_home_dir().join("virtual-desktops");
        let _ = std::fs::remove_dir_all(&folder);
        folder
    });
    &FOLDERS
}

fn make_private(folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    #[cfg(unix)]
    std::fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// A program that ends with this value.
struct Running(Child);

impl Running {
    fn start(command: &mut Command) -> Result<Self> {
        let name = command.get_program().to_string_lossy().into_owned();
        command.spawn().map(Self).with_context(|| format!("{name} doesn't start"))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn lines_of(output: impl Read + Send + 'static) -> Receiver<String> {
    let (line, lines) = channel();
    std::thread::spawn(move || {
        for next in BufReader::new(output).lines().map_while(Result::ok) {
            if line.send(next).is_err() {
                break;
            }
        }
    });
    lines
}

/// The last picture, so that one that didn't change isn't packed again.
struct Eyes {
    file: PathBuf,
    seen: Option<(Screen, Bytes)>,
}

impl Eyes {
    /// The picture, and whether it is new.
    fn look(&mut self) -> Result<(Bytes, bool)> {
        let screen = Screen::read(&self.file)?;
        match &self.seen {
            Some((seen, png)) if *seen == screen => Ok((png.clone(), false)),
            _ => {
                let png = Bytes::from(screen.png()?);
                self.seen = Some((screen, png.clone()));
                Ok((png, true))
            }
        }
    }
}

/// Runs a session from its start to its end, and says why it ended.
pub fn run(session: &Session, task: &Task, orders: &Receiver<Order>, is_wanted: impl Fn() -> bool) -> End {
    let output = Arc::new(Mutex::new(VecDeque::new()));
    let reason = go_through(session, task, orders, is_wanted, &output).unwrap_or_else(|e| format!("{e:#}."));
    let printed: Vec<u8> = output.lock().unwrap_or_else(|e| e.into_inner()).iter().copied().collect();
    End { reason, output: crate::project_actions::plain(&printed).trim().to_string() }
}

fn go_through(
    session: &Session,
    task: &Task,
    orders: &Receiver<Order>,
    is_wanted: impl Fn() -> bool,
    output: &Arc<Mutex<VecDeque<u8>>>,
) -> Result<String> {
    let tools = Tools::find()?;
    make_private(folders())?;
    // Goes last, after everything that uses it.
    let folder = Temporary::at(folders().join(&session.id));
    let (sockets, screen) = (folder.join("display"), folder.join("screen"));
    for place in [&*folder, &sockets, &screen] {
        make_private(place)?;
    }

    let mut display = tools.sandbox();
    display.arg("--bind").arg(&sockets).arg("/tmp/.X11-unix").arg("--bind").arg(&screen).arg("/tmp/screen");
    display.arg("--").arg(&tools.xvfb).args([":0", "-screen", "0", &format!("{}x{}x24", SIZE.0, SIZE.1), "-fbdir", "/tmp/screen"]);
    // The memory that programs share with a display isn't shared between sandboxes.
    display.args(["-nolisten", "tcp", "-nolisten", "local", "-extension", "MIT-SHM", "-noreset", "-displayfd", "1"]);
    let mut display = Running::start(display.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()))?;
    let says_ready = lines_of(display.0.stdout.take().context("The display has no output")?);
    says_ready.recv_timeout(STARTS_WITHIN).context("The virtual display didn't start")?;
    let mut hands = Hands::of(&sockets)?;
    // Without a window manager, windows open in this corner, and keys go to the one under the mouse.
    hands.does(&Step::Go(0, 0))?;

    let mut program = tools.sandbox();
    program.arg("--ro-bind").arg(&sockets).arg("/tmp/.X11-unix").args(["--setenv", "DISPLAY", ":0"]);
    program.arg("--ro-bind").arg(&task.root).arg(&task.root).arg("--chdir").arg(&task.folder);
    // There is no graphics card in here.
    program.args(["--setenv", "LIBGL_ALWAYS_SOFTWARE", "1", "--setenv", "GDK_BACKEND", "x11", "--setenv", "QT_QPA_PLATFORM", "xcb"]);
    program.args([OsStr::new("--"), OsStr::new("/bin/sh"), OsStr::new("-c"), OsStr::new(&task.command)]);
    let mut program = Running::start(program.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()))?;
    let pipes: [Option<Box<dyn Read + Send>>; 2] =
        [program.0.stdout.take().map(|pipe| Box::new(pipe) as _), program.0.stderr.take().map(|pipe| Box::new(pipe) as _)];
    let readers: Vec<_> = pipes.into_iter().flatten().map(|pipe| keep_end_of(pipe, output.clone())).collect();
    session.is_running();

    let mut eyes = Eyes { file: screen.join("Xvfb_screen0"), seen: None };
    let mut to_do: VecDeque<(Step, Option<oneshot::Sender<()>>)> = VecDeque::new();
    let (mut next_look, mut next_ask) = (Instant::now(), Instant::now());
    loop {
        let wait = if to_do.is_empty() { next_look.saturating_duration_since(Instant::now()) } else { Duration::ZERO };
        match orders.recv_timeout(wait) {
            Ok(Order::Act { by, act, done }) if session.may_do(by) => {
                // Whoever sent it has made sure that it can be done.
                let mut steps: Vec<_> = act.steps().unwrap_or_default().into_iter().map(|step| (step, None)).collect();
                match (steps.last_mut(), done) {
                    (Some(last), done) => last.1 = done,
                    (None, Some(done)) => drop(done.send(())),
                    (None, None) => {}
                }
                to_do.extend(steps);
            }
            Ok(Order::LetGo) => {
                to_do.clear();
                hands.let_go()?;
            }
            Ok(Order::Look(answer)) => {
                let _ = answer.send(session.looked(eyes.look()?.0));
            }
            Ok(Order::End) | Err(RecvTimeoutError::Disconnected) => return Ok("It was ended.".into()),
            Ok(Order::Act { .. }) | Err(RecvTimeoutError::Timeout) => {}
        }
        if let Some((step, done)) = to_do.pop_front() {
            hands.does(&step)?;
            if let Some(done) = done {
                let _ = done.send(());
            }
        }
        if Instant::now() < next_look {
            continue;
        }
        next_look = Instant::now() + LOOK_EVERY;
        if let Some(status) = program.0.try_wait()? {
            // The last words can come after the end.
            for reader in readers {
                let _ = reader.join();
            }
            return Ok(match status.code() {
                Some(0) => "The program closed.".into(),
                Some(code) => format!("The program ended with code {code}."),
                None => "The program was stopped.".into(),
            });
        }
        ensure!(display.0.try_wait()?.is_none(), "The virtual display stopped");
        if session.agent_left() {
            hands.let_go()?;
        }
        if session.is_forgotten() {
            return Ok("Nobody used it any more.".into());
        }
        if Instant::now() >= next_ask {
            next_ask = Instant::now() + ASK_EVERY;
            if !is_wanted() {
                return Ok("Its thread was closed.".into());
            }
        }
        if session.is_watched()
            && let (png, true) = eyes.look()?
        {
            session.show(png);
        }
    }
}

fn keep_end_of(mut pipe: Box<dyn Read + Send>, output: Arc<Mutex<VecDeque<u8>>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut part = [0; 4096];
        while let Ok(read @ 1..) = pipe.read(&mut part) {
            let mut output = output.lock().unwrap_or_else(|e| e.into_inner());
            output.extend(&part[..read]);
            let too_many = output.len().saturating_sub(KEPT_OUTPUT);
            output.drain(..too_many);
        }
    })
}
