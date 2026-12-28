//! Runs shell commands for agents. A time limit, a stopped turn or the end of NB Code ends everything a
//! command started and not only the shell.

use crate::cli_process::ProcessTree;
use crate::sandbox::SandboxPolicy;
use nb_core::redact_text;
use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::task::JoinHandle;

/// Bytes remembered from the start and from the end of each stream.
const KEPT: usize = 64 * 1024;
/// How long to wait for the rest of the output once the shell itself has ended.
const DRAIN: Duration = Duration::from_secs(1);

/// Keys NB Code itself may hold. Commands an agent writes don't get to see them.
pub const PRIVATE_VARIABLES: &[&str] = &[
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "OPENROUTER_API_KEY",
    "TRUSTEDROUTER_API_KEY",
    "XAI_API_KEY",
    "CURSOR_API_KEY",
    "GITHUB_TOKEN",
    "GH_TOKEN",
    "RCLONE_PASSWORD_COMMAND",
];

pub struct Finished {
    /// `None` when a signal ended it.
    pub code: Option<i32>,
    pub timed_out: bool,
    /// The process group of whatever it left running in the background.
    pub background: Option<u32>,
    stdout: Kept,
    stderr: Kept,
}

impl Finished {
    pub fn ok(&self) -> bool {
        self.code == Some(0) && !self.timed_out
    }

    /// Ends whatever it left running in the background.
    pub fn end_background(&self) {
        if let Some(group) = self.background {
            crate::end_group(group);
        }
    }

    /// Both streams with credentials removed, shortened in the middle: the start says what ran and the end
    /// says how it went.
    pub fn output(&self) -> String {
        format!("STDOUT:\n{}\nSTDERR:\n{}", self.stdout.text(4_000, 10_000), self.stderr.text(2_000, 5_000))
    }
}

/// The shell commands run in, as a login shell so `PATH` is the owner's.
pub fn login_shell() -> String {
    #[cfg(unix)]
    {
        let own = std::env::var("SHELL").ok().filter(|s| cfg!(not(target_os = "macos")) && (s.ends_with("/bash") || s.ends_with("/zsh")));
        own.into_iter()
            .chain(["/bin/zsh", "/bin/bash"].map(String::from))
            .find(|shell| Path::new(shell).exists())
            .unwrap_or_else(|| "/bin/sh".into())
    }
    #[cfg(windows)]
    {
        nb_core::git_bash().to_string_lossy().into_owned()
    }
}

/// The shell that tests write their stand-in programs for.
#[cfg(test)]
pub(crate) fn bash() -> &'static str {
    #[cfg(unix)]
    return "/bin/bash";
    #[cfg(windows)]
    return nb_core::git_bash().to_str().unwrap();
}

/// Runs `command` in `cwd` for at most `limit`, held to `policy`. Dropping the future ends the command too. When nobody
/// `agreed` to it, Git doesn't start what the project's own settings name.
pub async fn run(
    command: &str,
    cwd: &Path,
    limit: Duration,
    agreed: bool,
    policy: &SandboxPolicy,
    thread: Option<&str>,
) -> std::io::Result<Finished> {
    let mut shell = Command::new(login_shell());
    shell.args(["-lc", command]).current_dir(cwd);
    for name in PRIVATE_VARIABLES {
        shell.env_remove(name);
    }
    if let Some(thread) = thread {
        shell.env(nb_core::started::CHAT, thread);
    }
    if !agreed {
        nb_core::git::for_an_agent(nb_core::git::guard(&mut shell, cwd)).await?;
    }
    policy.apply(&mut shell)?;
    follow(&mut shell, limit).await
}

/// Runs a program for at most `limit` and keeps what it prints.
pub(crate) async fn follow(program: &mut Command, limit: Duration) -> std::io::Result<Finished> {
    program.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let (mut child, tree) = ProcessTree::spawn(program)?;
    let group = child.id();
    let (stdout, out_read) = listen(child.stdout.take());
    let (stderr, err_read) = listen(child.stderr.take());

    let status = tokio::time::timeout(limit, child.wait()).await;
    let timed_out = status.is_err();
    if timed_out {
        drop(tree);
    } else {
        tree.release();
    }
    let drained = tokio::time::timeout(DRAIN, async { tokio::join!(out_read, err_read) }).await.is_ok();
    // A server started with `&` keeps running, and its output keeps being read so it doesn't block.
    let background = group.filter(|_| !timed_out && !drained);
    let code = match status {
        Ok(status) => status?.code(),
        Err(_) => None,
    };
    let kept = |stream: Arc<Mutex<Kept>>| stream.lock().expect("output lock").clone();
    Ok(Finished { code, timed_out, background, stdout: kept(stdout), stderr: kept(stderr) })
}

fn listen(stream: Option<impl AsyncRead + Unpin + Send + 'static>) -> (Arc<Mutex<Kept>>, JoinHandle<()>) {
    let kept = Arc::new(Mutex::new(Kept::default()));
    let writer = kept.clone();
    let task = tokio::spawn(async move {
        let Some(mut stream) = stream else { return };
        let mut buffer = [0u8; 8192];
        while let Ok(n @ 1..) = stream.read(&mut buffer).await {
            writer.lock().expect("output lock").push(&buffer[..n]);
        }
    });
    (kept, task)
}

/// The start and the end of a stream, however long it gets.
#[derive(Default, Clone)]
struct Kept {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: usize,
}

impl Kept {
    fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len();
        let (head, rest) = bytes.split_at(bytes.len().min(KEPT - self.head.len()));
        self.head.extend(head);
        self.tail.extend(rest);
        self.tail.drain(..self.tail.len().saturating_sub(KEPT));
    }

    fn text(&self, first: usize, last: usize) -> String {
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        // Credentials are removed before anything is cut, so half of one can't slip through.
        if self.head.len() + tail.len() == self.total {
            let text = redact_text(&String::from_utf8_lossy(&[self.head.as_slice(), &tail].concat()));
            let length = text.chars().count();
            return if length <= first + last { text } else { shorten(&text, &text, first, last, length) };
        }
        let head = redact_text(&String::from_utf8_lossy(&self.head));
        shorten(&head, &redact_text(&String::from_utf8_lossy(&tail)), first, last, self.total)
    }
}

fn shorten(start: &str, end: &str, first: usize, last: usize, length: usize) -> String {
    let head: String = start.chars().take(first).collect();
    let tail: String = end.chars().skip(end.chars().count().saturating_sub(last)).collect();
    format!("{head}\n… [{} characters left out. Write the output to a file to read all of it.] …\n{tail}", length - first - last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    async fn sh(command: &str, secs: u64) -> Finished {
        run(
            command,
            &std::env::temp_dir(),
            Duration::from_secs(secs),
            true,
            &SandboxPolicy::new(nb_core::SandboxMode::Off, std::env::temp_dir()),
            None,
        )
        .await
        .unwrap()
    }

    fn alive(pid: &str) -> bool {
        // The shell knows its numbers on Windows too, where they are its own.
        std::process::Command::new(bash()).args(["-c", "kill -0 \"$0\"", pid]).stderr(Stdio::null()).status().unwrap().success()
    }

    async fn dies(pid: &str) -> bool {
        for _ in 0..750 {
            if !alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    fn printed_pid(text: &str) -> String {
        text.lines().find_map(|l| l.strip_prefix("pid ")).expect("a pid").to_string()
    }

    #[tokio::test]
    async fn a_time_limit_ends_the_children_and_keeps_the_output() {
        // Git Bash takes a second and more to start on a busy computer.
        let done = sh("echo started; sleep 60 & echo pid $!; wait", if cfg!(windows) { 10 } else { 1 }).await;
        assert!(done.timed_out && !done.ok());
        assert!(done.output().contains("started"));
        assert!(dies(&printed_pid(&done.output())).await, "the child outlived the time limit");
    }

    #[tokio::test]
    async fn stopping_the_turn_ends_the_children() {
        let file = std::env::temp_dir().join(nb_core::new_id("nb-shell"));
        // With `set -m` it gets a process group of its own, as test runners and dev servers do for what they start.
        // zsh can't do that without a terminal.
        let command = format!("bash -c 'set -m; sleep 60 & echo pid $! > \"{}\"; wait'", file.display());
        let turn = tokio::spawn(async move { sh(&command, 60).await });
        let pid = loop {
            if let Ok(text) = std::fs::read_to_string(&file)
                && text.ends_with('\n')
            {
                break printed_pid(&text);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        turn.abort();
        assert!(dies(&pid).await, "the child outlived the turn");
        std::fs::remove_file(file).unwrap();
    }

    // Windows can only end a program, not ask it to stop.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_that_is_stopped_can_still_tidy_up() {
        let lock = std::env::temp_dir().join(nb_core::new_id("nb-shell"));
        let command = format!("trap 'rm {0}; exit 1' TERM; touch {0}; while :; do sleep 0.05; done", lock.display());
        let turn = tokio::spawn(async move { sh(&command, 600).await });
        while !lock.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        turn.abort();
        let asked = Instant::now();
        while lock.exists() {
            assert!(asked.elapsed() < Duration::from_secs(60), "it was killed before it could");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn a_background_process_keeps_running_without_holding_up_the_reply() {
        let started = Instant::now();
        let done = sh("sleep 60 & echo pid $!", 30).await;
        assert!(done.ok() && started.elapsed() < Duration::from_secs(10));
        let pid = printed_pid(&done.output());
        assert!(alive(&pid));
        done.end_background();
        assert!(dies(&pid).await);
    }

    #[tokio::test]
    async fn long_output_keeps_its_start_and_its_end() {
        let done = sh("echo first; seq 1 200000; echo last; echo problem >&2; exit 3", 30).await;
        assert_eq!(done.code, Some(3));
        let out = done.output();
        assert!(out.starts_with("STDOUT:\nfirst\n1\n") && out.contains("200000\nlast\n") && out.contains("problem"));
        assert!(out.contains("characters left out") && out.len() < 25_000);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn commands_on_windows_are_read_like_everywhere_else() {
        let folder = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-shell")));
        std::fs::create_dir(&*folder).unwrap();
        let line = r#"echo "a  b" > "it's here" && cat it*; pwd -W; echo oops >&2; exit 3"#;
        let done =
            run(line, &folder, Duration::from_secs(30), true, &SandboxPolicy::new(nb_core::SandboxMode::Off, folder.to_path_buf()), None)
                .await
                .unwrap();
        assert_eq!(done.code, Some(3));
        let out = done.output();
        assert!(out.contains("a  b") && out.contains("oops"), "{out}");
        // Bash gets every character: Windows has rules of its own for quotation marks, and Git Bash looks for files.
        for (line, said) in [
            (
                r#"printf '[%s]' 'c:\a\b' "say \"hi\"" '{x,y}' '*' "\$HOME" 'q\"q' 'end\'"#,
                r#"[c:\a\b][say "hi"][{x,y}][*][$HOME][q\"q][end\]"#,
            ),
            (r#"a='{p,q}"*"';cat<<<$a"#, r#"{p,q}"*""#),
            ("echo ü; echo 1\necho 2", "ü\n1\n2"),
        ] {
            assert_eq!(sh(line, 30).await.stdout.text(1000, 1000).trim(), said, "{line}");
        }
        assert!(out.contains(folder.file_name().unwrap().to_str().unwrap()), "it starts in the folder: {out}");

        // What it started is on the list of Windows by the number that Windows gave it.
        let slow = sh("sleep 60 & cat /proc/$!/winpid; wait", 3).await;
        assert!(slow.timed_out && !slow.ok());
        let pid = slow.stdout.text(100, 100).trim().to_string();
        assert!(pid.parse::<u32>().is_ok(), "{pid}");
        let listed = || std::process::Command::new("tasklist").args(["/NH", "/FI", &format!("PID eq {pid}")]).output().unwrap().stdout;
        for _ in 0..100 {
            if !String::from_utf8_lossy(&listed()).contains("sleep.exe") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the child outlived the time limit");
    }

    #[test]
    fn a_key_across_the_cut_is_still_removed() {
        let mut kept = Kept::default();
        kept.push(format!("{}sk-ant-api03-{}", "x ".repeat(5), "a1b2c3d4".repeat(8)).as_bytes());
        assert!(!kept.text(15, 15).contains("a1b2"));
    }
}
