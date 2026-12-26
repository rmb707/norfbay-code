//! Runs shell commands the user wrote or approved, with a time limit and an output limit.

use anyhow::{Context, Result};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

/// How long a command's output may still arrive after the command itself has ended.
const LAST_OUTPUT: Duration = Duration::from_secs(2);

#[derive(Debug, Default)]
pub struct Captured {
    pub text: String,
    /// The command wrote more than the limit.
    pub cut: bool,
}

#[derive(Debug)]
pub struct Finished {
    /// None when the command was stopped at its time limit.
    pub exit_code: Option<i32>,
    pub stdout: Captured,
    pub stderr: Captured,
}

/// The shell commands are written for.
pub fn shell() -> &'static str {
    #[cfg(unix)]
    {
        let shell = ["/bin/zsh", "/bin/bash"].into_iter().find(|s| std::path::Path::new(s).is_file());
        shell.unwrap_or("/bin/sh")
    }
    #[cfg(windows)]
    {
        nb_core::git_bash().to_str().unwrap_or("bash.exe")
    }
}

/// `command` in a login shell, so it finds the same programs as in the user's terminal.
pub fn command(command: &str) -> Command {
    let mut login = Command::new(shell());
    login.args(["-lc", command]);
    login
}

/// Where the user's own terminal looks for programs. Tools such as nvm say so in a file that only a shell
/// with a prompt reads, and those can print or start anything, so a command itself doesn't run in one.
pub async fn terminal_path() -> Option<&'static str> {
    static PATH: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
    #[cfg(unix)]
    let ask = || async {
        let mut prompt = Command::new(std::env::var_os("SHELL").unwrap_or_else(|| shell().into()));
        prompt.args(["-ilc", r#"printf '<path>%s</path>' "$PATH""#]).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        // SAFETY: only makes a system call. Without a session of its own the shell stops, waiting for the
        // terminal NB Code was started in.
        unsafe {
            prompt.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let said = tokio::time::timeout(Duration::from_secs(5), prompt.output()).await.map_err(drop)?.map_err(drop)?;
        let said = String::from_utf8_lossy(&said.stdout).into_owned();
        let path = said.rsplit_once("<path>").and_then(|(_, rest)| Some(rest.split_once("</path>")?.0));
        path.filter(|path| path.contains('/')).map(String::from).ok_or(())
    };
    #[cfg(not(unix))]
    let ask = || async { std::env::var("PATH").ok().filter(|p| !p.trim().is_empty()).ok_or(()) };
    PATH.get_or_try_init(ask).await.ok().map(String::as_str)
}

/// Stops a command and everything it started, also when the caller stops waiting.
struct StopGroup(Option<u32>);

impl Drop for StopGroup {
    fn drop(&mut self) {
        if let Some(group) = self.0 {
            nb_providers::end_group(group);
        }
    }
}

pub async fn run(mut command: Command, input: Vec<u8>, limit: Duration, max_output: usize) -> Result<Finished> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    command.process_group(0);
    let mut child = nb_core::started::start(&mut command).context("could not start the command")?;
    let mut running = StopGroup(child.id());
    #[cfg(windows)]
    child.id().into_iter().for_each(nb_providers::start_group);
    let mut stdin = child.stdin.take().context("no input pipe")?;
    // On its own, because a command may never read its input. One that closes it early did not fail.
    let writer = tokio::spawn(async move {
        let _ = stdin.write_all(&input).await;
    });
    let (stdout, mut stdout_done) = capture(child.stdout.take().context("no output pipe")?, max_output);
    let (stderr, mut stderr_done) = capture(child.stderr.take().context("no error pipe")?, max_output);

    let status = tokio::time::timeout(limit, child.wait()).await;
    if status.is_ok() {
        running.0 = None;
    }
    drop(running);
    let _ = tokio::time::timeout(LAST_OUTPUT, async {
        let _ = (&mut stdout_done).await;
        let _ = (&mut stderr_done).await;
    })
    .await;
    for task in [writer, stdout_done, stderr_done] {
        task.abort();
    }
    Ok(Finished { exit_code: status.ok().transpose()?.map(|s| s.code().unwrap_or(-1)), stdout: finish(&stdout), stderr: finish(&stderr) })
}

type Buffer = Arc<Mutex<(Vec<u8>, bool)>>;

/// Keeps the first `limit` bytes and reads the rest away, so the command never blocks on a full pipe.
fn capture(mut from: impl AsyncRead + Unpin + Send + 'static, limit: usize) -> (Buffer, tokio::task::JoinHandle<()>) {
    let buffer = Buffer::default();
    let kept = buffer.clone();
    let task = tokio::spawn(async move {
        let mut chunk = vec![0; 16 * 1024];
        while let Ok(read @ 1..) = from.read(&mut chunk).await {
            let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
            let room = (limit - kept.0.len()).min(read);
            kept.0.extend_from_slice(&chunk[..room]);
            kept.1 |= room < read;
        }
    });
    (buffer, task)
}

fn finish(buffer: &Buffer) -> Captured {
    let kept = buffer.lock().unwrap_or_else(|e| e.into_inner());
    Captured { text: String::from_utf8_lossy(&kept.0).into_owned(), cut: kept.1 }
}

/// Whether a program runs whose command line fits the pattern.
#[cfg(test)]
pub(crate) fn is_running(pattern: &str) -> bool {
    #[cfg(unix)]
    return !std::process::Command::new("pgrep").args(["-f", pattern]).output().unwrap().stdout.is_empty();
    // Git Bash knows what its own programs were started with. Windows shows only their files.
    #[cfg(windows)]
    {
        let list = r"for p in /proc/[0-9]*; do tr '\0' ' ' < $p/cmdline; echo; done 2>/dev/null";
        let said = std::process::Command::new(shell()).args(["-lc", list]).output().unwrap();
        let pattern = regex::Regex::new(pattern).unwrap();
        String::from_utf8_lossy(&said.stdout).lines().any(|line| pattern.is_match(line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn the_path_of_the_users_terminal_is_found() {
        assert!(terminal_path().await.unwrap().split(':').any(|folder| folder == "/usr/bin"));
    }

    async fn sh(text: &str, input: Vec<u8>, limit_ms: u64) -> Finished {
        run(command(text), input, Duration::from_millis(limit_ms), 1_000).await.unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn output_is_limited_and_input_nobody_reads_does_not_hang() {
        let done = sh("head -c 300000 /dev/zero | tr '\\0' x; echo oops >&2; exit 3", vec![b'i'; 1_000_000], 20_000).await;
        assert_eq!(done.exit_code, Some(3));
        assert_eq!((done.stdout.text.len(), done.stdout.cut), (1_000, true));
        assert!(done.stderr.text.contains("oops") && !done.stderr.cut);
    }

    #[tokio::test]
    async fn a_time_limit_stops_everything_and_keeps_the_output() {
        // Others run the same test on this computer.
        let nap = format!("sleep 41.3{}", std::process::id());
        let done = sh(&format!("echo started; {nap} & {nap}; true"), Vec::new(), 5_000).await;
        assert_eq!(done.exit_code, None);
        assert!(done.stdout.text.contains("started"));
        assert!(!is_running(&format!("^{nap}")), "its processes are still running");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_left_in_the_background_does_not_hide_the_output() {
        let done = sh("echo ready; sleep 5.7 &", Vec::new(), 20_000).await;
        assert_eq!((done.exit_code, done.stdout.text.contains("ready")), (Some(0), true));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_user_shell_runs_limits_output_and_times_out() {
        assert!(terminal_path().await.is_some());
        let done = sh("head -c 5000 /dev/zero | tr '\\0' x; echo oops >&2; exit 3", Vec::new(), 20_000).await;
        assert_eq!(done.exit_code, Some(3));
        assert_eq!((done.stdout.text.len(), done.stdout.cut), (1_000, true));
        assert!(done.stderr.text.contains("oops"));

        let timed = sh("sleep 30", Vec::new(), 500).await;
        assert_eq!(timed.exit_code, None);
    }
}
