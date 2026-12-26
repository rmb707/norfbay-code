//! NB Code's line to each Chrome that it starts: two pipes that only the two of them hold. A port would let in every
//! program that reaches this computer, and a container does. Whoever steers Chrome can read the owner's files with it
//! and is signed in wherever they are.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, PipeReader, PipeWriter, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

/// How long Chrome may take for what it answers itself.
const CONNECTS_WITHIN: Duration = Duration::from_secs(20);
const LISTS_WITHIN: Duration = Duration::from_secs(2);
const GONE: &str = "This page or its browser was closed. Open the page again";

/// A command for Chrome.
pub(crate) struct Message(pub(crate) Value);

/// A Chrome that NB Code started. It ends when nobody holds this any more, and so also when NB Code does.
pub(crate) struct Chrome {
    pub(crate) number: u64,
    to_chrome: Mutex<Option<mpsc::UnboundedSender<String>>>,
    lines: Arc<Mutex<Lines>>,
    pid: Option<u32>,
    /// The one persistent browser-level request watcher for this Chrome, shared by all gates.
    pub(crate) watch: crate::browser_guard::ChromeWatch,
}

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
        hand_over(&mut command, &chrome_reads, &chrome_writes)?;
        let child = command.spawn()?;
        drop((chrome_reads, chrome_writes)); // Otherwise nobody would learn that Chrome closed its own.
        let chrome = Self::over_with(to_chrome, from_chrome, child.id());
        #[cfg(windows)]
        chrome.ends_with(&child);
        Ok((chrome, child))
    }

    /// Pipes block, so each has a thread. Both end with Chrome.
    #[cfg(test)]
    fn over(to: impl Write + Send + 'static, from: impl Read + Send + 'static) -> Arc<Self> {
        Self::over_with(to, from, None)
    }

    fn over_with(mut to: impl Write + Send + 'static, from: impl Read + Send + 'static, pid: Option<u32>) -> Arc<Self> {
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
            watch: crate::browser_guard::ChromeWatch::default(),
        })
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
    }

    /// Another program that started at the same moment can hold Chrome's end as well, and then it never closes.
    #[cfg(windows)]
    fn ends_with(&self, child: &Child) {
        use std::os::windows::io::{AsRawHandle, BorrowedHandle};
        use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
        let Some(handle) = child.raw_handle() else { return };
        // SAFETY: the process is open for as long as `child` is.
        let Ok(process) = unsafe { BorrowedHandle::borrow_raw(handle) }.try_clone_to_owned() else { return };
        let lines = self.lines.clone();
        std::thread::spawn(move || {
            // SAFETY: this thread holds the process open.
            unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) };
            close(&lines);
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
            let id = lines.last;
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

/// Passes on what Chrome says. Gives back what to tell it in return.
fn hear(lines: &Mutex<Lines>, text: &str) -> Option<String> {
    let said: Said = serde_json::from_str(text).ok()?;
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
            let _ = answers.send(Err(anyhow::anyhow!("CDP error: {}", answer["error"])));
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

/// Chrome reads commands from file 3 and writes to file 4.
#[cfg(unix)]
fn hand_over(command: &mut Command, reads: &PipeReader, writes: &PipeWriter) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let ends = [reads.as_raw_fd(), writes.as_raw_fd()];
    command.arg("--remote-debugging-pipe");
    // SAFETY: only calls that are allowed between `fork` and `exec`. The caller keeps both ends open until then.
    unsafe {
        command.pre_exec(move || {
            // Each can have the number that the other one needs, so both make room first.
            let ends = ends.map(|end| libc::fcntl(end, libc::F_DUPFD_CLOEXEC, 5));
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

/// Chrome is told which of its handles they are.
#[cfg(windows)]
fn hand_over(command: &mut Command, reads: &PipeReader, writes: &PipeWriter) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    let ends = [reads.as_raw_handle(), writes.as_raw_handle()];
    for end in ends {
        // SAFETY: the caller keeps both open.
        if unsafe { SetHandleInformation(end, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    let [reads, writes] = ends.map(|end| end as usize);
    command.arg("--remote-debugging-pipe").arg(format!("--remote-debugging-io-pipes={reads},{writes}"));
    Ok(())
}

#[cfg(unix)]
fn kill_pid_now(pid: u32) {
    // SAFETY: `pid` is the Chrome child spawned by `Chrome::start`.
    unsafe {
        let _ = libc::kill(pid as libc::pid_t, libc::SIGKILL);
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

    #[tokio::test]
    async fn the_two_talk_over_pipes_and_end_together() {
        let (chrome, mut child) = echo();
        let mut heard = open(&chrome, "one");
        let to_page = ToPage { chrome: chrome.clone(), session: "one".into() };
        to_page.send(Message(json!({ "method": "Page.enable" }))).unwrap();
        assert_eq!(heard.recv().await.unwrap(), r#"{"method":"Page.enable"}"#);
        drop((to_page, chrome));
        assert!(timeout(Duration::from_secs(5), child.wait()).await.expect("it ends with NB Code").unwrap().success());

        let (chrome, mut child) = echo();
        let mut heard = open(&chrome, "one");
        child.kill().await.unwrap();
        assert!(timeout(Duration::from_secs(5), heard.recv()).await.expect("NB Code learns that it ended").is_none());
        assert_eq!(chrome.targets().await.unwrap_err().to_string(), GONE);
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
                ended.push(timeout(Duration::from_secs(10), child.wait()).await.is_ok());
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
