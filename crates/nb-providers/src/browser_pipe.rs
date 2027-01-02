//! NB Code's line to each Chrome that it starts: two pipes that only the two of them hold. A port would let in every
//! program that reaches this computer, and a container does. Whoever steers Chrome can read the owner's files with it
//! and is signed in wherever they are.

use crate::browser_engine::{Engine, refusal, why_chrome};
#[cfg(windows)]
use crate::cli_process::JobHandle;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, PipeReader, PipeWriter, Read, Write};
#[cfg(unix)]
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::{io::AsRawHandle, process::CommandExt};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

/// How long Chrome may take for what it answers itself.
const CONNECTS_WITHIN: Duration = Duration::from_secs(20);
const LISTS_WITHIN: Duration = Duration::from_secs(2);
const GONE: &str = "This page or its browser was closed. Open the page again";

/// The numbers of what is asked here start above those of any page's calls. Chrome's answer to a frame or worker that is gone
/// says its number but not for whom it is, and another one's question with the same number would fail.
const ASKED: u64 = 1 << 29;

/// A command for Chrome.
pub(crate) struct Message(pub(crate) Value);

/// A Chrome that NB Code started. It ends when nobody holds this any more, and so also when NB Code does. It has to be
/// told: when it only sees its pipes close, it sends every request that waits for a yes.
pub(crate) struct Chrome {
    pub(crate) number: u64,
    to_chrome: Mutex<Option<mpsc::UnboundedSender<String>>>,
    lines: Arc<Mutex<Lines>>,
    pid: Option<u32>,
    pub(crate) engine: Engine,
    /// Which program this is and why, where NB Browser is the one to use.
    pub(crate) shown_by: OnceLock<String>,
    /// What one of its pages needs and NB Browser can't do yet.
    pub(crate) lacks: OnceLock<String>,
    /// Why its pages stay here all the same.
    pub(crate) stays: OnceLock<String>,
    /// Whether it stops a script at its first effect when it is told to, once that was tried.
    pub(crate) stops_effects: tokio::sync::OnceCell<bool>,
    /// Whether NB Browser reports native HTML5 video playback (`Browser.getVersion()["video"] == "played"`).
    pub(crate) plays_video: OnceLock<bool>,
    /// Whether NB Browser reports partitioned third-party iframe storage (`Browser.getVersion()["partitionedStorage"] == "kept"`).
    pub(crate) keeps_partitioned_storage: OnceLock<bool>,
    life: Arc<Mutex<Option<Life>>>,
    /// The one persistent browser-level request watcher for this Chrome, shared by all gates.
    pub(crate) watch: crate::browser_guard::ChromeWatch,
}

/// Chrome is ended as soon as this closes, which the system also does for a NB Code that was killed.
type Life = std::process::ChildStdin;

/// Waits until NB Code lets go of its input, and then asks Chrome to quit, over its pipe. So it sends nothing that waits, and
/// first writes down who is signed in. A page could stop a signal. Somebody has to read what it still says, or it stops when the
/// pipe is full: that one is the error output here. What still runs after five seconds is killed. No signal meant for all of
/// NB Code's programs ends this one before that.
#[cfg(unix)]
const KEEPER: &str = r#"trap '' HUP INT TERM; read -r _; cat <&2 >/dev/null & printf '\0{"id":0,"method":"Browser.close"}\0' &
n=0; while kill -s 0 -- "-$0"; do [ $n -lt 50 ] || { kill -s KILL -- "-$0"; break; }; sleep 0.1; n=$((n+1)); done"#;

/// The same for Windows. Chrome is killed when this one ends, six seconds later. That can't be up to PowerShell, which does
/// not come to anything while NB Code still reads the same pipe.
#[cfg(windows)]
const KEEPER: &str = concat!(
    r#"/d /c "set /p _= & start /b %SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -NonInteractive -InputFormat None "#,
    "-Command $says = [Console]::OpenStandardInput().CopyToAsync([IO.Stream]::Null); ",
    "[Console]::Out.Write([char]0+'{_id_:0,_method_:_Browser.close_}'.Replace('_',[string][char]34)+[char]0); $says.Wait() ",
    r#"<&2 & ping -n 7 127.0.0.1 >nul""#
);

#[derive(Default)]
struct Lines {
    /// Who hears what Chrome says, by its name for the session.
    open: HashMap<String, Line>,
    asked: HashMap<u64, Asked>,
    last: u64,
    is_closed: bool,
    /// Why NB Code closed this Chrome itself (for example, when its request watcher stopped).
    reason: Option<String>,
}

#[derive(Clone)]
struct Line {
    /// The session in which this one was opened. It is the same for the first one.
    first: String,
    hears: mpsc::UnboundedSender<String>,
}

struct Asked {
    answers: oneshot::Sender<Result<Value>>,
    /// Who hears the session that this opens.
    hears: Option<mpsc::UnboundedSender<String>>,
}

/// What of a message says for whom it is.
#[derive(Deserialize)]
struct Said {
    id: Option<u64>,
    method: Option<String>,
    #[serde(rename = "sessionId")]
    session: Option<String>,
}

impl Chrome {
    /// Starts a Chrome that takes commands from here and from nobody else.
    pub(crate) fn start(mut command: Command) -> Result<(Arc<Self>, Child)> {
        let (chrome_reads, to_chrome) = std::io::pipe()?;
        let (from_chrome, chrome_writes) = std::io::pipe()?;
        // Ctrl+C in a terminal is for NB Code, which first looks at what is open.
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(unix)]
        hand_over(&mut command, [&chrome_reads.as_fd(), &chrome_writes.as_fd(), &to_chrome.as_fd(), &from_chrome.as_fd()])?;
        #[cfg(windows)]
        hand_over(&mut command, &chrome_reads, &chrome_writes)?;
        let engine = Engine::of(Path::new(command.as_std().get_program()));
        let mut child = command.spawn()?;
        drop((chrome_reads, chrome_writes)); // Otherwise nobody would learn that Chrome closed its own.
        let kept = keep(&child, &to_chrome, &from_chrome);
        let (life, keeper) = kept.inspect_err(|_| _ = child.start_kill()).context("Chrome could not be tied to NB Code")?;
        let chrome = Self::over_with(to_chrome, from_chrome, child.id(), engine, Some(life));
        chrome.ends_with(&child, keeper);
        Ok((chrome, child))
    }

    #[cfg(test)]
    fn over(to: impl Write + Send + 'static, from: impl Read + Send + 'static) -> Arc<Self> {
        Self::over_with(to, from, None, Engine::Chrome, None)
    }

    /// Pipes block, so each has a thread. Both end with Chrome.
    fn over_with(
        mut to: impl Write + Send + 'static,
        from: impl Read + Send + 'static,
        pid: Option<u32>,
        engine: Engine,
        life: Option<Life>,
    ) -> Arc<Self> {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let (to_chrome, mut commands) = mpsc::unbounded_channel::<String>();
        std::thread::spawn(move || {
            while let Some(mut command) = commands.blocking_recv() {
                command.push('\0');
                if to.write_all(command.as_bytes()).is_err() {
                    break;
                }
            }
        });
        let lines = Arc::new(Mutex::new(Lines::default()));
        let (hears, says) = (lines.clone(), to_chrome.downgrade());
        std::thread::spawn(move || {
            let (mut from, mut text) = (BufReader::new(from), Vec::new());
            while from.read_until(0, &mut text).is_ok_and(|read| read > 0) {
                text.pop();
                if let Some(answer) = hear(&hears, &String::from_utf8_lossy(&text))
                    && let Some(to_chrome) = says.upgrade()
                {
                    let _ = to_chrome.send(answer);
                }
                text.clear();
            }
            close(&hears);
        });
        Arc::new(Self {
            number: NUMBER.fetch_add(1, Ordering::SeqCst),
            to_chrome: Mutex::new(Some(to_chrome)),
            lines,
            pid,
            engine,
            shown_by: OnceLock::new(),
            lacks: OnceLock::new(),
            stays: OnceLock::new(),
            stops_effects: tokio::sync::OnceCell::new(),
            plays_video: OnceLock::new(),
            keeps_partitioned_storage: OnceLock::new(),
            life: Arc::new(Mutex::new(life)),
            watch: crate::browser_guard::ChromeWatch::default(),
        })
    }

    /// Has its pages go on in Chrome when their agent comes back.
    pub(crate) fn lacks(&self, problem: &anyhow::Error) {
        if self.engine == Engine::NbBrowser {
            let _ = self.lacks.set(why_chrome(problem));
        }
    }

    pub(crate) fn can_not_show(&self, what: &str) {
        if self.engine == Engine::NbBrowser {
            let _ = self.lacks.set(format!("NB Browser can't show {what} yet"));
        }
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.lines().is_closed
    }

    pub(crate) fn close_reason(&self) -> Option<String> {
        self.lines().reason.clone()
    }

    pub(crate) fn gone(&self) -> String {
        self.close_reason().unwrap_or_else(|| GONE.into())
    }

    fn send_raw(&self, command: String) -> Result<()> {
        let sender = self.to_chrome.lock().expect("to_chrome lock").clone();
        match sender {
            Some(tx) if tx.send(command).is_ok() => Ok(()),
            _ => bail!("{}", self.gone()),
        }
    }

    /// Ends this Chrome immediately so nothing can leave unguarded, and tells every waiting caller why.
    pub(crate) fn end_for_safety(&self, reason: &str) {
        {
            let mut lines = self.lines();
            if lines.is_closed {
                return;
            }
            lines.is_closed = true;
            lines.reason = Some(reason.into());
            lines.open.clear();
            for (_, asked) in lines.asked.drain() {
                let _ = asked.answers.send(Err(anyhow::anyhow!("{reason}")));
            }
        }
        if let Some(tx) = self.to_chrome.lock().expect("to_chrome lock").take() {
            let _ = tx.send(json!({ "id": 0, "method": "Browser.close", "params": {} }).to_string());
        }
        if let Some(pid) = self.pid {
            kill_pid_now(pid);
        }
        self.life.lock().expect("life lock").take();
    }

    /// Lets the keeper go on once Chrome has ended. Of the programs that belong to Chrome, those that still write have a moment
    /// for it, and those that hang are killed. It leaves when none is there, because the number can go to another program then.
    #[cfg(unix)]
    fn ends_with(&self, child: &Child, mut keeper: std::process::Child) {
        let Some(pid) = child.id() else { return };
        let life = Arc::downgrade(&self.life); // It also closes when nobody needs this Chrome any more.
        std::thread::spawn(move || {
            // SAFETY: `info` has the size that is expected. The exit stays there for whoever started Chrome.
            unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                while libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT) != 0
                    && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                {}
            }
            if let Some(life) = life.upgrade() {
                life.lock().expect("life lock").take();
            }
            let _ = keeper.wait();
        });
    }

    /// The same. Another program that started at the same moment can also hold Chrome's end, and then it never closes.
    #[cfg(windows)]
    fn ends_with(&self, child: &Child, mut keeper: std::process::Child) {
        use std::os::windows::io::BorrowedHandle;
        use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
        let Some(handle) = child.raw_handle() else { return };
        // SAFETY: the process is open for as long as `child` is.
        let Ok(process) = unsafe { BorrowedHandle::borrow_raw(handle) }.try_clone_to_owned() else { return };
        let lines = self.lines.clone();
        std::thread::spawn(move || {
            // SAFETY: this thread holds the process open.
            unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) };
            close(&lines);
            // What belongs to it is killed with the keeper, and may still write.
            std::thread::sleep(Duration::from_secs(5));
            let _ = keeper.kill();
        });
    }

    fn lines(&self) -> MutexGuard<'_, Lines> {
        self.lines.lock().expect("lines lock")
    }

    async fn ask(&self, method: &str, params: Value, hears: Option<mpsc::UnboundedSender<String>>, within: Duration) -> Result<Value> {
        let (answers, answer) = oneshot::channel();
        let id = {
            let mut lines = self.lines();
            if lines.is_closed {
                let why = lines.reason.clone().unwrap_or_else(|| GONE.into());
                bail!("{why}");
            }
            lines.last += 1;
            let id = ASKED + lines.last;
            lines.asked.insert(id, Asked { answers, hears });
            id
        };
        let command = json!({ "id": id, "method": method, "params": params });
        self.send_raw(command.to_string())?;
        timeout(within, answer).await.context("Chrome does not answer")?.map_err(|_| anyhow::anyhow!("{}", self.gone()))?
    }

    /// Everything that Chrome has open, with a `type` for each.
    pub(crate) async fn targets(&self) -> Result<Vec<Value>> {
        let mut found = self.ask("Target.getTargets", json!({}), None, LISTS_WITHIN).await?;
        Ok(found["targetInfos"].as_array_mut().map(std::mem::take).unwrap_or_default())
    }

    pub(crate) async fn close_page(&self, page: &str) {
        if !page.is_empty() {
            let _ = self.ask("Target.closeTarget", json!({ "targetId": page }), None, LISTS_WITHIN).await;
        }
    }

    /// Opens another tab behind the one that is shown.
    pub(crate) async fn open_tab(&self, url: &str) {
        let _ = self.ask("Target.createTarget", json!({ "url": url, "background": true }), None, LISTS_WITHIN).await;
    }

    pub(crate) fn page(self: &Arc<Self>, page: &str) -> Place {
        Place { chrome: self.clone(), page: page.into() }
    }

    /// All of its pages.
    pub(crate) fn whole(self: &Arc<Self>) -> Place {
        self.page("")
    }
}

/// What a connection goes to.
#[derive(Clone)]
pub(crate) struct Place {
    pub(crate) chrome: Arc<Chrome>,
    /// Empty for the whole browser.
    page: String,
}

impl PartialEq for Place {
    fn eq(&self, other: &Self) -> bool {
        self.chrome.number == other.chrome.number && self.page == other.page
    }
}

impl Place {
    pub(crate) fn target(&self) -> &str {
        &self.page
    }

    /// A connection of its own: what one turns on, others don't hear. It works like those over a port did.
    pub(crate) async fn connect(&self) -> Result<(ToPage, mpsc::UnboundedReceiver<String>)> {
        let (hears, from_page) = mpsc::unbounded_channel();
        let (method, params) = match self.page.as_str() {
            "" => ("Target.attachToBrowserTarget", json!({})),
            page => ("Target.attachToTarget", json!({ "targetId": page, "flatten": true })),
        };
        let attached = self.chrome.ask(method, params, Some(hears), CONNECTS_WITHIN).await?;
        let session = attached["sessionId"].as_str().context("Chrome opened no connection")?.into();
        Ok((ToPage { chrome: self.chrome.clone(), session }, from_page))
    }
}

/// The way to a page. Dropping it closes the connection, and Chrome undoes what was turned on over it.
pub(crate) struct ToPage {
    chrome: Arc<Chrome>,
    session: String,
}

impl ToPage {
    pub(crate) fn send(&self, Message(mut command): Message) -> Result<()> {
        if command["sessionId"].is_null() {
            command["sessionId"] = json!(self.session);
        }
        self.chrome.send_raw(command.to_string())
    }
}

impl Drop for ToPage {
    fn drop(&mut self) {
        self.chrome.lines().leave(&self.session);
        let _ = self.chrome.send_raw(leaves(&self.session));
    }
}

impl Lines {
    /// Also closes the sessions that were opened in it, such as those of frames.
    fn leave(&mut self, session: &str) {
        self.open.retain(|_, line| line.first != session);
    }
}

/// No command that waits for an answer has the number 0.
fn leaves(session: &str) -> String {
    json!({ "id": 0, "method": "Target.detachFromTarget", "params": { "sessionId": session } }).to_string()
}

/// Dropping what waits for an answer or an event tells it right away.
fn close(lines: &Mutex<Lines>) {
    let mut lines = lines.lock().expect("lines lock");
    lines.is_closed = true;
    lines.open.clear();
    lines.asked.clear();
}

/// A page can send and show halves of a letter (a lone `\ud800`), and nearly every video has some. Chrome passes them
/// on, but no Rust text can hold them, so each becomes a `\u{fffd}`. Otherwise the message can't be read: a request that
/// waits for the guard would wait forever. The site still gets what the page sent, as Chrome keeps that itself.
fn whole_letters(text: &str) -> Cow<'_, str> {
    if !text.contains("\\ud") && !text.contains("\\uD") {
        return text.into();
    }
    let bytes = text.as_bytes();
    let half = |at: usize| {
        let digits = bytes.get(at..at + 6)?.strip_prefix(b"\\u")?;
        let unit = u16::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?;
        (0xD800..0xE000).contains(&unit).then_some(unit)
    };
    let (mut mended, mut copied, mut at) = (String::with_capacity(text.len()), 0, 0);
    while let Some(next) = bytes.get(at..).and_then(|rest| rest.iter().position(|byte| *byte == b'\\')) {
        let escape = at + next;
        at = match half(escape) {
            None => escape + 2, // Also passes the second of two backslashes: `\\ud800` is no letter.
            Some(..0xDC00) if half(escape + 6).is_some_and(|second| second >= 0xDC00) => escape + 12,
            Some(_) => {
                mended.push_str(&text[copied..escape]);
                mended.push(char::REPLACEMENT_CHARACTER);
                copied = escape + 6;
                copied
            }
        };
    }
    mended.push_str(&text[copied..]);
    mended.into()
}

/// Reads JSON that Chrome or a script in a page wrote, also with halves of letters in it.
pub fn read_said<T: DeserializeOwned>(text: &str) -> serde_json::Result<T> {
    serde_json::from_str(&whole_letters(text))
}

/// Passes on what Chrome says. Gives back what to tell it in return.
fn hear(lines: &Mutex<Lines>, text: &str) -> Option<String> {
    let text = &*whole_letters(text);
    let said: Said = serde_json::from_str(text)
        .inspect_err(|err| tracing::warn!("Chrome said something that can't be read ({} bytes): {err}", text.len()))
        .ok()?;
    let mut lines = lines.lock().expect("lines lock");
    let about = |what: &[&str]| -> Option<Value> {
        said.method.as_deref().filter(|method| what.contains(method)).and_then(|_| serde_json::from_str(text).ok())
    };
    let Some(session) = &said.session else {
        if let Some(closed) = about(&["Target.detachedFromTarget"]) {
            lines.leave(closed["params"]["sessionId"].as_str()?);
            return None;
        }
        let Asked { answers, hears } = lines.asked.remove(&said.id?)?;
        let mut answer: Value = serde_json::from_str(text).ok()?;
        if !answer["error"].is_null() {
            let _ = answers.send(Err(refusal(&answer["error"])));
            return None;
        }
        let opened = answer["result"]["sessionId"].as_str().map(String::from);
        if let (Some(session), Some(hears)) = (&opened, hears) {
            lines.open.insert(session.clone(), Line { first: session.clone(), hears });
        }
        let is_heard = answers.send(Ok(answer["result"].take())).is_ok();
        let unwanted = opened.filter(|_| !is_heard)?; // Whoever asked gave up meanwhile.
        lines.leave(&unwanted);
        return Some(leaves(&unwanted));
    };
    let line = lines.open.get(session)?.clone();
    if let Some(event) = about(&["Target.attachedToTarget", "Target.detachedFromTarget"]) {
        let inner = event["params"]["sessionId"].as_str()?.to_string();
        if said.method.as_deref() == Some("Target.attachedToTarget") {
            lines.open.insert(inner, line.clone());
        } else {
            lines.open.remove(&inner);
        }
    }
    // Whoever has the connection knows only the sessions inside it by name.
    let own = if line.first == *session { without_session(text, session) } else { text.into() };
    let _ = line.hears.send(own);
    None
}

fn without_session(text: &str, session: &str) -> String {
    // Chrome writes it last. A picture is long, so it isn't taken apart for this.
    if let Some(start) = text.strip_suffix(&format!(",\"sessionId\":\"{session}\"}}")) {
        return format!("{start}}}");
    }
    let mut message: Value = serde_json::from_str(text).unwrap_or_default();
    if let Some(message) = message.as_object_mut() {
        message.remove("sessionId");
    }
    message.to_string()
}

/// Unix uses fixed descriptors. Windows passes the inherited handles by number.
pub(crate) fn debugging_pipe(command: &mut Command, handles: Option<[usize; 2]>) {
    command.arg("--remote-debugging-pipe");
    if let Some([reads, writes]) = handles {
        command.arg(format!("--remote-debugging-io-pipes={reads},{writes}"));
    }
}

/// Chrome reads commands from file 3 and writes to file 4. It also gets the other ends of both, so they stay open for as long
/// as it lives and it never sees that NB Code is gone.
#[cfg(unix)]
fn hand_over(command: &mut Command, ends: [&BorrowedFd; 4]) -> std::io::Result<()> {
    let ends = ends.map(AsRawFd::as_raw_fd);
    debugging_pipe(command, None);
    // SAFETY: only calls that are allowed between `fork` and `exec`. The caller keeps all ends open until then.
    unsafe {
        command.pre_exec(move || {
            // Each can have the number that another one needs, so all make room first.
            let ends = ends.map(|end| libc::fcntl(end, libc::F_DUPFD_CLOEXEC, 7));
            for (end, number) in ends.into_iter().zip(3..) {
                if end < 0 || libc::dup2(end, number) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    Ok(())
}

/// Starts what ends Chrome once `Life` closes.
#[cfg(unix)]
fn keep(chrome: &Child, to_chrome: &PipeWriter, from_chrome: &PipeReader) -> Result<(Life, std::process::Child)> {
    let pid = chrome.id().context("it has ended")?;
    let mut keeper = std::process::Command::new("/bin/sh");
    keeper.args(["-c", KEEPER, &pid.to_string()]);
    keeper.stdin(Stdio::piped()).stdout(to_chrome.try_clone()?).stderr(from_chrome.try_clone()?);
    let mut keeper = keeper.process_group(0).spawn()?;
    Ok((keeper.stdin.take().context("it has no input")?, keeper))
}

/// Starts what ends Chrome once `Life` closes, and gives Chrome the other ends of its own pipes, so it never sees them close.
#[cfg(windows)]
fn keep(chrome: &Child, to_chrome: &PipeWriter, from_chrome: &PipeReader) -> Result<(Life, std::process::Child)> {
    use std::os::windows::io::RawHandle;
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle};
    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, GetCurrentProcess};
    let give = |what: RawHandle, process: RawHandle| -> std::io::Result<()> {
        let mut there = std::ptr::null_mut();
        // SAFETY: the callers below keep both open.
        match unsafe { DuplicateHandle(GetCurrentProcess(), what, process, &mut there, 0, 0, DUPLICATE_SAME_ACCESS) } {
            0 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        }
    };
    let (process, pid) = chrome.raw_handle().zip(chrome.id()).context("it has ended")?;
    give(to_chrome.as_raw_handle(), process)?;
    give(from_chrome.as_raw_handle(), process)?;
    let job = JobHandle::create_kill_on_close().filter(|job| job.assign_pid(pid)).context("Windows made no job for it")?;
    let mut keeper = std::process::Command::new("cmd.exe");
    keeper.raw_arg(KEEPER).stdin(Stdio::piped()).stdout(to_chrome.try_clone()?).stderr(from_chrome.try_clone()?);
    let mut keeper = keeper.creation_flags(CREATE_NO_WINDOW).spawn()?;
    // From here on the job is only the keeper's, and ends with it.
    if let Err(problem) = give(job.0, keeper.as_raw_handle()) {
        let _ = keeper.kill();
        return Err(problem.into());
    }
    job.assign_pid(keeper.id());
    Ok((keeper.stdin.take().context("it has no input")?, keeper))
}

/// Chrome is told which of its handles they are.
#[cfg(windows)]
fn hand_over(command: &mut Command, reads: &PipeReader, writes: &PipeWriter) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    let ends = [reads.as_raw_handle(), writes.as_raw_handle()];
    for end in ends {
        // SAFETY: the caller keeps both open.
        if unsafe { SetHandleInformation(end, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    debugging_pipe(command, Some(ends.map(|end| end as usize)));
    Ok(())
}

#[cfg(unix)]
fn kill_pid_now(pid: u32) {
    // SAFETY: `pid` is the Chrome child spawned by `Chrome::start`, which leads a group of its own.
    unsafe {
        let _ = libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
    }
}

#[cfg(windows)]
fn kill_pid_now(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    // SAFETY: `pid` is the Chrome child spawned by `Chrome::start`.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !handle.is_null() {
            let _ = TerminateProcess(handle, 1);
            let _ = CloseHandle(handle);
        }
    }
}

/// A Chrome without pages: it opens every connection, and answers every other call with what `answer` says about it.
/// The events in its `says` come before that.
#[cfg(test)]
pub(crate) fn test_chrome(answer: impl Fn(&Value) -> Value + Send + 'static) -> Arc<Chrome> {
    test_chrome_bus(answer).0
}

/// Like `test_chrome`, and also returns a sender to push unsolicited CDP events into the pipe.
#[cfg(test)]
pub(crate) fn test_chrome_bus(answer: impl Fn(&Value) -> Value + Send + 'static) -> (Arc<Chrome>, mpsc::UnboundedSender<Value>) {
    let (chrome_reads, to_chrome) = std::io::pipe().unwrap();
    let (from_chrome, chrome_writes) = std::io::pipe().unwrap();
    let writer = Arc::new(Mutex::new(chrome_writes));
    let (push_tx, mut push_rx) = mpsc::unbounded_channel::<Value>();
    let writer_push = writer.clone();
    std::thread::spawn(move || {
        while let Some(event) = push_rx.blocking_recv() {
            let msg = format!("{event}\0");
            if writer_push.lock().unwrap().write_all(msg.as_bytes()).is_err() {
                return;
            }
        }
    });
    std::thread::spawn(move || {
        let mut opened = 0;
        for text in BufReader::new(chrome_reads).split(0) {
            let Ok(bytes) = text else { return };
            let Ok(asked) = serde_json::from_slice::<Value>(&bytes) else { continue };
            if asked["id"] == 0 && asked["method"] == "Target.detachFromTarget" {
                let _ = answer(&asked);
                continue;
            }
            let mut reply = if asked["method"].as_str().is_some_and(|method| method.starts_with("Target.attachTo")) {
                opened += 1;
                let session = format!("s{opened}");
                let says = json!({ "method": "Target.attachedToTarget", "sessionId": asked["sessionId"], "params": { "sessionId": session, "targetInfo": { "type": "page" } } });
                let is_inside = !asked["sessionId"].is_null();
                json!({ "result": { "sessionId": session }, "says": if is_inside { vec![says] } else { Vec::new() } })
            } else {
                answer(&asked)
            };
            let says = reply["says"].take();
            reply["id"] = asked["id"].clone();
            // Chrome's answer to a session that is gone doesn't say for whom it is.
            if !asked["sessionId"].is_null() && reply["gone"] != true {
                reply["sessionId"] = asked["sessionId"].clone();
            }
            let says = says.as_array().into_iter().flatten().chain([&reply]).map(|one| format!("{one}\0")).collect::<String>();
            if writer.lock().unwrap().write_all(says.as_bytes()).is_err() {
                return;
            }
        }
    });
    (Chrome::over(to_chrome, from_chrome), push_tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program in Chrome's place, which says what it was told on its other pipe.
    #[cfg(unix)]
    fn echo() -> (Arc<Chrome>, Child) {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exec cat <&3 >&4", "chrome"]).kill_on_drop(true);
        Chrome::start(command).unwrap()
    }

    /// The same for Windows, where Chrome is told the numbers of its pipes.
    #[cfg(windows)]
    fn echo() -> (Arc<Chrome>, Child) {
        let folder = std::env::temp_dir().join(format!("nb-echo-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&folder).unwrap();
        let script = folder.join("echo.ps1");
        let says = "$given = $args[1] -split '[=,]'
            $reads = [IO.Pipes.AnonymousPipeClientStream]::new('In', $given[1])
            $writes = [IO.Pipes.AnonymousPipeClientStream]::new('Out', $given[2])
            Remove-Item -Recurse $PSScriptRoot
            $reads.CopyTo($writes)";
        std::fs::write(&script, says).unwrap();
        let mut command = Command::new("powershell");
        command.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(script).kill_on_drop(true);
        Chrome::start(command).unwrap()
    }

    /// Hears a session as if Chrome had opened it.
    fn open(chrome: &Chrome, session: &str) -> mpsc::UnboundedReceiver<String> {
        let (hears, heard) = mpsc::unbounded_channel();
        chrome.lines().open.insert(session.into(), Line { first: session.into(), hears });
        heard
    }

    #[test]
    fn halves_of_letters_are_mended_and_nothing_else_changes() {
        for same in [r#"{"a":"b"}"#, r#""\ud83d\ude00""#, r#""\\ud800""#, r#""\\\ud83d\ude00 \u00e9 é\n""#, r#""\ud8"#, "\"\\é \\ud8é"] {
            assert_eq!(whole_letters(same), same);
        }
        for (halves, whole) in [
            (r#""A\ud800B""#, "A\u{fffd}B"),
            (r#""\uDC00\uD800""#, "\u{fffd}\u{fffd}"),
            (r#""\ud800\ud83d\ude00\ude00""#, "\u{fffd}\u{1f600}\u{fffd}"),
            (r#""\\\udfff\ud800\n""#, "\\\u{fffd}\u{fffd}\n"),
        ] {
            assert_eq!(serde_json::from_str::<String>(&whole_letters(halves)).unwrap(), whole, "{halves}");
        }
    }

    #[tokio::test]
    async fn a_request_with_half_a_letter_is_heard() {
        let (chrome, _child) = echo();
        let mut page = open(&chrome, "s1");
        let asks = r#"{"method":"Fetch.requestPaused","params":{"requestId":"r1","request":{"postData":"A\ud800B"}},"sessionId":"s1"}"#;
        hear(&chrome.lines, asks);
        let heard: Value = serde_json::from_str(&page.try_recv().expect("it is passed on")).unwrap();
        assert_eq!(heard["params"]["requestId"], "r1");
        assert_eq!(heard["params"]["request"]["postData"], "A\u{fffd}B");
    }

    #[tokio::test]
    async fn the_two_talk_over_pipes_and_end_together() {
        let (chrome, mut child) = echo();
        let mut heard = open(&chrome, "one");
        let to_page = ToPage { chrome: chrome.clone(), session: "one".into() };
        to_page.send(Message(json!({ "method": "Page.enable" }))).unwrap();
        assert_eq!(heard.recv().await.unwrap(), r#"{"method":"Page.enable"}"#);
        drop((to_page, chrome));
        // This one does not quit when it is asked to.
        timeout(Duration::from_secs(20), child.wait()).await.expect("it ends with NB Code").unwrap();

        let (chrome, mut child) = echo();
        let mut heard = open(&chrome, "one");
        child.kill().await.unwrap();
        assert!(timeout(Duration::from_secs(5), heard.recv()).await.expect("NB Code learns that it ended").is_none());
        assert_eq!(chrome.targets().await.unwrap_err().to_string(), GONE);
    }

    /// Chrome sends what waits for a yes when its pipes close, as this one writes a file. When it is asked to quit, it still
    /// says a lot and then writes another, as Chrome does with the newest cookies.
    #[cfg(unix)]
    #[tokio::test]
    async fn it_is_ended_before_it_sees_that_nb_code_is_gone() {
        let folder = std::env::temp_dir().join(format!("nb-kept-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&folder).unwrap();
        for at in 0..20 {
            let mut command = Command::new("/bin/bash");
            let says = r#"while IFS= read -r -d '' said <&3; do
                case $said in *Browser.close*) head -c 300000 /dev/zero >&4; echo kept > "$0-kept"; exit;; esac
                printf '%s\0' "$said" >&4
            done; echo sent > "$0-sent""#;
            command.args(["-c", says]).arg(folder.join(at.to_string())).kill_on_drop(true);
            let (chrome, mut child) = Chrome::start(command).unwrap();
            let mut heard = open(&chrome, "one");
            let to_page = ToPage { chrome: chrome.clone(), session: "one".into() };
            to_page.send(Message(json!({ "method": "Page.enable" }))).unwrap();
            heard.recv().await.unwrap();
            if at % 2 == 0 {
                drop((to_page, chrome))
            } else {
                chrome.end_for_safety("the watcher stopped")
            }
            timeout(Duration::from_secs(5), child.wait()).await.expect("it ends with NB Code").unwrap();
        }
        let wrote = |what: &str| (0..20).filter(|at| folder.join(format!("{at}-{what}")).exists()).collect::<Vec<_>>();
        assert_eq!(wrote("sent"), [0; 0]);
        assert_eq!(wrote("kept"), (0..20).step_by(2).collect::<Vec<_>>(), "all but those that were ended for safety");
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// One that does not answer is killed, and that ends only its main program.
    #[cfg(unix)]
    #[tokio::test]
    async fn what_belongs_to_a_chrome_that_was_killed_does_not_stay() {
        let wrote = std::env::temp_dir().join(format!("nb-wrote-{}", uuid::Uuid::new_v4()));
        let mut command = Command::new("/bin/bash");
        command.args(["-c", r#"trap '' TERM; (sleep 1; echo kept > "$0") & sleep 60 & echo $! >&4; printf '\0' >&4; wait"#]).arg(&wrote);
        let (chrome_reads, to_chrome) = std::io::pipe().unwrap();
        let (mut from_chrome, chrome_writes) = std::io::pipe().unwrap();
        command.process_group(0);
        hand_over(&mut command, [&chrome_reads.as_fd(), &chrome_writes.as_fd(), &to_chrome.as_fd(), &from_chrome.as_fd()]).unwrap();
        let mut child = command.spawn().unwrap();
        drop((chrome_reads, chrome_writes));
        let (life, keeper) = keep(&child, &to_chrome, &from_chrome).unwrap();
        let (mut hangs, mut one) = (String::new(), [0]);
        while from_chrome.read_exact(&mut one).is_ok() && one[0] != 0 {
            hangs.push(one[0] as char);
        }
        let hangs: libc::pid_t = hangs.trim().parse().unwrap();
        let chrome = Chrome::over_with(to_chrome, from_chrome, child.id(), Engine::Chrome, Some(life));
        chrome.ends_with(&child, keeper);
        child.kill().await.unwrap();
        // SAFETY: signal 0 only asks whether the program is there.
        let is_there = || unsafe { libc::kill(hangs, 0) } == 0;
        // On a busy computer the shell that ends them comes late.
        for _ in 0..800 {
            if !is_there() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!is_there(), "it stays for as long as it likes");
        assert_eq!(std::fs::read_to_string(&wrote).unwrap(), "kept\n", "what still writes has the time for it");
        std::fs::remove_file(wrote).unwrap();
    }

    /// Its number can belong to another program by the time NB Code ends.
    #[cfg(unix)]
    #[tokio::test]
    async fn nothing_waits_to_kill_a_chrome_that_has_ended() {
        let (_chrome, mut child) = echo();
        let ends = format!("n=$((n+1)); done {}", child.id().unwrap());
        let waits = || {
            let all = std::process::Command::new("ps").args(["-axww", "-o", "command="]).output().unwrap().stdout;
            String::from_utf8_lossy(&all).lines().any(|line| line.trim_end().ends_with(&ends))
        };
        assert!(waits());
        child.kill().await.unwrap();
        for _ in 0..100 {
            if !waits() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("it still waits");
    }

    /// Windows gives every program that starts at the same moment what is meant for Chrome.
    #[cfg(windows)]
    #[tokio::test]
    async fn they_end_together_although_other_programs_hold_the_pipes() {
        use std::sync::atomic::AtomicBool;
        let starts = Arc::new(AtomicBool::new(true));
        let others: Vec<_> = (0..4)
            .map(|_| {
                let starts = starts.clone();
                std::thread::spawn(move || {
                    let mut started = Vec::new();
                    while starts.load(Ordering::SeqCst) {
                        let mut ping = std::process::Command::new("ping");
                        started.push(ping.args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap());
                    }
                    started
                })
            })
            .collect();
        let echoes: Vec<_> = (0..6).map(|_| echo()).collect();
        starts.store(false, Ordering::SeqCst);
        let others: Vec<_> = others.into_iter().flat_map(|thread| thread.join().unwrap()).collect();

        let mut ended = Vec::new();
        for (at, (chrome, mut child)) in echoes.into_iter().enumerate() {
            let mut heard = open(&chrome, "one");
            let to_page = ToPage { chrome: chrome.clone(), session: "one".into() };
            to_page.send(Message(json!({ "method": "Page.enable" }))).unwrap();
            assert_eq!(heard.recv().await.unwrap(), r#"{"method":"Page.enable"}"#);
            if at % 2 == 0 {
                drop((to_page, chrome));
                ended.push(timeout(Duration::from_secs(20), child.wait()).await.is_ok());
            } else {
                child.kill().await.unwrap();
                ended.push(timeout(Duration::from_secs(10), heard.recv()).await.is_ok_and(|said| said.is_none()));
            }
        }
        eprintln!("{} other programs", others.len());
        for mut other in others {
            other.kill().unwrap();
        }
        assert_eq!(ended, [true; 6]);
    }

    #[tokio::test]
    async fn each_connection_hears_only_its_own_page_and_what_is_in_it() {
        let chrome = test_chrome(|_| json!({ "result": {} }));
        let (first, mut one) = chrome.page("p").connect().await.unwrap();
        let (_second, mut two) = chrome.page("p").connect().await.unwrap();
        let says = |text: &str| hear(&chrome.lines, text);
        says(r#"{"method":"Page.loaded","params":{"sessionId":7},"sessionId":"s1"}"#);
        says(r#"{"method":"Target.attachedToTarget","params":{"sessionId":"frame"},"sessionId":"s1"}"#);
        says(r#"{"method":"Network.asked","params":{},"sessionId":"frame"}"#);
        says(r#"{"sessionId":"s2","method":"Page.loaded","params":{}}"#);
        assert_eq!(one.recv().await.unwrap(), r#"{"method":"Page.loaded","params":{"sessionId":7}}"#);
        assert_eq!(one.recv().await.unwrap(), r#"{"method":"Target.attachedToTarget","params":{"sessionId":"frame"}}"#);
        assert_eq!(one.recv().await.unwrap(), r#"{"method":"Network.asked","params":{},"sessionId":"frame"}"#);
        assert_eq!(two.recv().await.unwrap(), r#"{"method":"Page.loaded","params":{}}"#);

        drop(first);
        says(r#"{"method":"Network.asked","params":{},"sessionId":"frame"}"#);
        assert!(one.recv().await.is_none(), "it is closed, with the frame in it");
        says(r#"{"method":"Target.detachedFromTarget","params":{"sessionId":"s2"}}"#);
        assert!(two.recv().await.is_none(), "its page is gone");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_to_a_worker_that_is_gone_fails_nothing_else() {
        let (chrome_reads, to_chrome) = std::io::pipe().unwrap();
        let (from_chrome, mut chrome_writes) = std::io::pipe().unwrap();
        let chrome = Chrome::over(to_chrome, from_chrome);
        let asking = tokio::spawn({
            let chrome = chrome.clone();
            async move { chrome.targets().await }
        });
        let asked = BufReader::new(chrome_reads).split(0).next().unwrap().unwrap();
        let asked: Value = serde_json::from_slice(&asked).unwrap();
        for id in 1..50 {
            hear(
                &chrome.lines,
                &json!({ "id": id, "error": { "code": -32001, "message": "Session with given id not found." } }).to_string(),
            );
        }
        let answer = json!({ "id": asked["id"], "result": { "targetInfos": [{ "type": "page" }] } });
        chrome_writes.write_all(format!("{answer}\0").as_bytes()).unwrap();
        assert_eq!(asking.await.unwrap().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_connection_that_nobody_waits_for_any_more_is_closed_again() {
        let chrome = test_chrome(|_| json!({ "result": {} }));
        let (answers, answer) = oneshot::channel();
        let (hears, _heard) = mpsc::unbounded_channel();
        chrome.lines().asked.insert(9, Asked { answers, hears: Some(hears) });
        drop(answer);
        let told = hear(&chrome.lines, r#"{"id":9,"result":{"sessionId":"late"}}"#).expect("Chrome is told");
        assert!(told.contains("Target.detachFromTarget") && told.contains("late"), "{told}");
        assert!(chrome.lines().open.is_empty());
    }
}
