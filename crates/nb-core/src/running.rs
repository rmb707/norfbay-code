//! Programs that may be stopped halfway. They are asked to end first, because a killed one can't tidy up: Git would
//! leave its `index.lock` behind, and while that is there nobody can commit.

use std::io::{Error, ErrorKind, Result};
use std::ops::{Deref, DerefMut};
use std::process::{Output, Stdio};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

/// How long a program gets to tidy up before it is killed. On a busy computer even that takes a moment.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 60 } else { 10 });

/// How much is kept of what a program prints. One in a container can go on for ever, and would fill the memory.
const MOST: u64 = if cfg!(test) { 4 << 20 } else { 256 << 20 };

/// How long to wait before a sandbox is built again, in milliseconds.
const PAUSES: [u64; 7] = [20, 50, 100, 200, 400, 800, 1200];

/// A sandbox that could not be built is built again: what it shows can go away at that moment, such as the copy of a helper
/// that has just ended. Nothing ran in it yet.
#[derive(Default)]
pub struct Tries(usize);

impl Tries {
    /// Whether to start `command` again, after this came of it. Waits a moment first.
    pub async fn again(&mut self, command: &Command, done: &Output) -> bool {
        let pause = PAUSES.get(self.0).filter(|_| is_unbuilt_sandbox(command, done));
        if let Some(pause) = pause {
            self.0 += 1;
            tokio::time::sleep(Duration::from_millis(*pause)).await;
        }
        pause.is_some()
    }
}

/// Runs `command` and returns what it printed. One that takes longer than `limit` has ended when this returns.
pub async fn output(command: &mut Command, limit: Duration) -> Result<Output> {
    output_of(command, None, limit).await
}

/// The same for a program that reads `input`.
pub async fn output_of(command: &mut Command, input: Option<&[u8]>, limit: Duration) -> Result<Output> {
    let reads = if input.is_some() { Stdio::piped() } else { Stdio::null() };
    finish(command.stdin(reads).stdout(Stdio::piped()).stderr(Stdio::piped()), input, limit).await
}

/// The same for one that reads or writes a file. Whoever calls this has said so already.
pub async fn finish(command: &mut Command, input: Option<&[u8]>, limit: Duration) -> Result<Output> {
    let mut tries = Tries::default();
    loop {
        // In a place of its own: this is part of nearly everything here, and the stack of a thread is small.
        let done = Box::pin(start(command)?.output(input, limit)).await?;
        if !tries.again(command, &done).await {
            return Ok(done);
        }
    }
}

/// Whether bubblewrap gave up, or the shell that compares what it mounted, before either started the program.
fn is_unbuilt_sandbox(command: &Command, done: &Output) -> bool {
    let is_bubblewrap = std::path::Path::new(command.as_std().get_program()).file_name().is_some_and(|name| name == "bwrap");
    let said = String::from_utf8_lossy(&done.stderr);
    let is_its_own = match done.status.code() {
        Some(1) => said.starts_with("bwrap: Can't ") || said.starts_with("bwrap: Unable to "),
        Some(125) => said.starts_with(UNBUILT),
        _ => false,
    };
    is_bubblewrap && is_its_own && done.stdout.is_empty() && said.trim_end().lines().count() == 1
}

/// What that shell says.
pub const UNBUILT: &str = "The sandbox was not built, because something in the project changed at that moment.";

pub fn start(command: &mut Command) -> Result<Running> {
    Ok(Running(Some(crate::started::start(command.kill_on_drop(false))?)))
}

/// A program at work. It is stopped when nobody waits for it any more.
pub struct Running(Option<Child>);

impl Running {
    /// Gives it `input` and returns what it printed.
    pub async fn output(mut self, input: Option<&[u8]>, limit: Duration) -> Result<Output> {
        let (stdin, stdout, stderr) = (self.stdin.take(), self.stdout.take(), self.stderr.take());
        let feed = async {
            if let (Some(mut stdin), Some(input)) = (stdin, input) {
                // It may stop reading early. How it ends says whether that was a problem.
                let _ = stdin.write_all(input).await;
            }
            Ok(())
        };
        let work = async { tokio::try_join!(self.wait(), read(stdout), read(stderr), feed) };
        match tokio::time::timeout(limit, work).await {
            Ok(done) => done.map(|(status, stdout, stderr, ())| Output { status, stdout, stderr }),
            Err(_) => {
                if let Some(child) = self.0.take() {
                    // On its own, so that it goes on when nobody waits for this either.
                    let _ = tokio::spawn(stop(child, PATIENCE)).await;
                }
                Err(Error::new(ErrorKind::TimedOut, format!("it took longer than {} seconds", limit.as_secs())))
            }
        }
    }
}

/// The first `most` bytes of what a program says. The rest is read as well: a program that can't get rid of it waits for ever.
pub async fn beginning(mut pipe: impl AsyncRead + Unpin, most: u64) -> Result<Vec<u8>> {
    let mut said = Vec::new();
    (&mut pipe).take(most).read_to_end(&mut said).await?;
    tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await?;
    Ok(said)
}

async fn read(pipe: Option<impl AsyncRead + Unpin>) -> Result<Vec<u8>> {
    let mut text = Vec::new();
    if let Some(pipe) = pipe {
        pipe.take(MOST).read_to_end(&mut text).await?;
    }
    if text.len() as u64 == MOST { Err(Error::other("it printed too much")) } else { Ok(text) }
}

fn ask_to_end(child: &Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
        // SAFETY: only sends a signal. The number can't belong to another program before this one has been waited for.
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
        // SAFETY: Win32 handle opened for this child PID and closed immediately.
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !handle.is_null() {
                TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }
    }
}

async fn stop(mut child: Child, patience: Duration) {
    ask_to_end(&child);
    if tokio::time::timeout(patience, child.wait()).await.is_err() {
        let _ = child.start_kill();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let Some(child) = self.0.take().filter(|child| child.id().is_some()) else { return };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn(stop(child, PATIENCE))),
            Err(_) => ask_to_end(&child),
        }
    }
}

const THERE: &str = "only the end takes it away";

impl Deref for Running {
    type Target = Child;
    fn deref(&self) -> &Child {
        self.0.as_ref().expect(THERE)
    }
}

impl DerefMut for Running {
    fn deref_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect(THERE)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    /// Fails `times` times with `said`, and then runs.
    async fn built_after(times: usize, code: i32, said: &str) -> (bool, usize) {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(crate::new_id("nb-unbuilt"));
        std::fs::create_dir_all(&folder).unwrap();
        let (program, tries) = (folder.join("bwrap"), folder.join("tries"));
        let script = "#!/bin/sh\necho >> \"$1\"\n[ $(wc -l < \"$1\") -gt $2 ] && exec cat\necho \"$4\" >&2\nexit $3\n";
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut command = Command::new(&program);
        command.arg(&tries).args([times.to_string(), code.to_string(), said.into()]);
        let done = output_of(&mut command, Some(b"for it"), Duration::from_secs(60)).await.unwrap();
        assert_eq!(done.stdout, if done.status.success() { &b"for it"[..] } else { b"" }, "it reads the same again");
        let tried = std::fs::read_to_string(&tries).unwrap().lines().count();
        std::fs::remove_file(&tries).unwrap();
        let again = crate::repository::output_within(command, Duration::from_secs(60)).await.unwrap();
        let count = std::fs::read_to_string(&tries).unwrap().lines().count();
        assert_eq!((again.status.success(), count), (done.status.success(), tried), "also what NB Code asks before a command");
        std::fs::remove_dir_all(folder).unwrap();
        (done.status.success(), tried)
    }

    #[tokio::test]
    async fn a_sandbox_that_could_not_be_built_is_built_again() {
        let gone = "bwrap: Can't bind mount /oldroot/a on /newroot/a: Unable to mount source on destination: No such file or directory";
        assert_eq!(built_after(2, 1, gone).await, (true, 3));
        assert_eq!(built_after(1, 125, &format!("{UNBUILT} Try again.")).await, (true, 2));
        assert_eq!(built_after(99, 1, gone).await, (false, PAUSES.len() + 1), "it gives up in the end");
        // What the program itself says is its answer. It may have done half of its work.
        assert_eq!(built_after(1, 1, "fatal: not a repository").await, (false, 1));
        assert_eq!(built_after(1, 128, gone).await, (false, 1));
        assert_eq!(built_after(1, 1, &format!("{gone}\nfatal: gave up")).await, (false, 1));
    }

    fn folder() -> PathBuf {
        let folder = std::env::temp_dir().join(crate::new_id("nb-running"));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn script(folder: &Path, text: &str) -> Command {
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", text]).current_dir(folder);
        shell
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(90), "{what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Takes a lock and gives it back when it is asked to end, as Git does.
    const LOCKS: &str = "trap 'rm lock; exit 1' TERM; touch lock; while :; do sleep 0.05; done";

    #[tokio::test]
    async fn returns_what_was_printed_and_how_it_ended() {
        let folder = folder();
        let done = output(&mut script(&folder, "echo out; echo err >&2; exit 3"), Duration::from_secs(90)).await.unwrap();
        assert_eq!((&*done.stdout, &*done.stderr, done.status.code()), (&b"out\n"[..], &b"err\n"[..], Some(3)));

        // More than a pipe holds, in both directions at once.
        let much = vec![b'x'; 1 << 20];
        let mut cat = script(&folder, "cat");
        let cat = start(cat.stdin(Stdio::piped()).stdout(Stdio::piped())).unwrap();
        assert!(cat.output(Some(&much), Duration::from_secs(90)).await.unwrap().stdout == much);

        // It ends without reading any of it.
        let mut deaf = script(&folder, "exit 0");
        let deaf = start(deaf.stdin(Stdio::piped())).unwrap();
        assert!(deaf.output(Some(&much), Duration::from_secs(90)).await.unwrap().status.success());
    }

    #[tokio::test]
    async fn one_that_takes_too_long_tidies_up_before_the_caller_goes_on() {
        let folder = folder();
        let mut slow = script(&folder, LOCKS);
        let running = start(&mut slow).unwrap();
        until("it takes its lock", || folder.join("lock").exists()).await;
        let late = running.output(None, Duration::from_millis(1)).await.unwrap_err();
        assert_eq!(late.kind(), ErrorKind::TimedOut);
        assert!(!folder.join("lock").exists());
    }

    #[tokio::test]
    async fn one_that_nobody_waits_for_tidies_up_too() {
        let folder = folder();
        let running = start(&mut script(&folder, LOCKS)).unwrap();
        until("it takes its lock", || folder.join("lock").exists()).await;
        drop(running);
        until("its lock goes away", || !folder.join("lock").exists()).await;
    }

    #[tokio::test]
    async fn one_that_does_not_listen_is_killed() {
        let folder = folder();
        let mut running = start(&mut script(&folder, "trap '' TERM; touch ready; while :; do sleep 0.05; done")).unwrap();
        until("it is ready", || folder.join("ready").exists()).await;
        let pid = running.id().unwrap() as i32;
        stop(running.0.take().unwrap(), Duration::from_millis(100)).await;
        // SAFETY: signal 0 only asks whether the program is there.
        until("it ends", || unsafe { libc::kill(pid, 0) } != 0).await;
    }

    #[tokio::test]
    async fn a_program_that_never_stops_talking_is_stopped() {
        let error = output(&mut Command::new("yes"), Duration::from_secs(60)).await.unwrap_err();
        assert_eq!(error.to_string(), "it printed too much");
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[tokio::test]
    async fn returns_output_and_stops_timed_out_windows_command() {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/C", "echo out & echo err 1>&2 & exit /B 3"]);
        let done = output(&mut cmd, Duration::from_secs(30)).await.unwrap();
        assert_eq!(done.status.code(), Some(3));
        assert!(String::from_utf8_lossy(&done.stdout).contains("out"));
        assert!(String::from_utf8_lossy(&done.stderr).contains("err"));

        let mut slow = Command::new("cmd.exe");
        slow.args(["/C", "ping -n 30 127.0.0.1 >nul"]);
        let err = output(&mut slow, Duration::from_millis(200)).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::TimedOut);
    }
}
