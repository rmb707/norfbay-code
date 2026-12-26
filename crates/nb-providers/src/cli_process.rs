//! Runs an agent's command-line tool and reads the JSON lines it prints.

use crate::sandbox::SandboxPolicy;
use anyhow::{Context, Result, bail};
use nb_core::{AgentCli, ProviderDriverKind, ProviderInstanceConfig};
use serde_json::Value;
#[cfg(windows)]
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(windows)]
use std::sync::{LazyLock, PoisonError};
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

/// How much of what a tool prints on stderr is kept. The reason for a failure comes last.
const KEPT_NOTES: usize = 8 * 1024;

/// The longest line that is read. Pictures and whole files fit in it, but a tool that never ends its line
/// must not fill the memory.
const MAX_LINE: usize = 64 * 1024 * 1024;

/// How long to keep reading after the tool has exited, in case its last words are still on the way.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// How long a tool gets to end once its output has. On a busy computer that takes a while, and why it stopped is
/// often said last.
const ENDING_ITSELF: Duration = Duration::from_secs(5);

/// How long a program gets to act on its farewell before it is asked to end. On a busy computer it takes a while to
/// hear it, and one that is cut off doesn't save what was said.
const LAST_MOMENT: Duration = Duration::from_millis(1500);

/// How long someone listens to a program that is ending. By then it was also ended by force.
const FAREWELL: Duration = Duration::from_secs(5);

#[cfg(windows)]
struct JobHandle(*mut core::ffi::c_void);

#[cfg(windows)]
// SAFETY: Win32 Job Object handles are process-wide kernel handles safe to send across threads.
unsafe impl Send for JobHandle {}
#[cfg(windows)]
// SAFETY: the same: every call on a handle may come from any thread.
unsafe impl Sync for JobHandle {}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        // SAFETY: the handle was open until now, and nobody else has it.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(windows)]
impl JobHandle {
    fn create_kill_on_close() -> Option<Self> {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        // SAFETY: null pointers create an unnamed job object; struct is zero-initialized.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let job = Self(job);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            (ok != 0).then_some(job)
        }
    }

    fn assign_pid(&self, pid: u32) -> bool {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};
        // SAFETY: `self.0` is a valid job handle and `proc_handle` is closed immediately.
        unsafe {
            let proc_handle = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if proc_handle.is_null() {
                return false;
            }
            let ok = AssignProcessToJobObject(self.0, proc_handle) != 0;
            CloseHandle(proc_handle);
            ok
        }
    }

    fn is_empty(&self) -> bool {
        use windows_sys::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation, QueryInformationJobObject,
        };
        // SAFETY: the job is open and `info` has the size that is given.
        unsafe {
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
            let size = size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32;
            let ok =
                QueryInformationJobObject(self.0, JobObjectBasicAccountingInformation, (&raw mut info).cast(), size, std::ptr::null_mut());
            ok != 0 && info.ActiveProcesses == 0
        }
    }

    fn has(&self, pids: &mut [usize; 1024]) -> usize {
        use windows_sys::Win32::System::JobObjects::{JobObjectBasicProcessIdList, QueryInformationJobObject};
        // SAFETY: the job is open and `pids` has the size that is given. It starts with two numbers of 32 bits: how many
        // there are, and how many of them are in the list that follows.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0,
                JobObjectBasicProcessIdList,
                pids.as_mut_ptr().cast(),
                size_of_val(pids) as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 { 0 } else { pids[0] >> 32 }
    }

    /// What is in the job goes on when it is closed, also when NB Code ends.
    fn let_live(&self) {
        use windows_sys::Win32::System::JobObjects::{
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
        };
        // SAFETY: the job is open and `info` has the size that is given.
        unsafe {
            let info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            let _ = SetInformationJobObject(
                self.0,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
        }
    }

    fn terminate(&self) {
        // SAFETY: the job is open.
        unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1) };
    }
}

/// The jobs of commands that may leave something running, by the number of the command. Windows has no process groups,
/// and what Git Bash starts can't be found through its parent: that one has often ended.
#[cfg(windows)]
static GROUPS: LazyLock<Mutex<HashMap<u32, JobHandle>>> = LazyLock::new(Mutex::default);

#[cfg(windows)]
fn keep_group(leader: u32, job: JobHandle) {
    job.let_live();
    let mut groups = GROUPS.lock().unwrap_or_else(PoisonError::into_inner);
    groups.retain(|_, job| !job.is_empty());
    groups.insert(leader, job);
}

/// Everything this program starts from now on is in its group.
#[cfg(windows)]
pub fn start_group(leader: u32) {
    if let Some(job) = JobHandle::create_kill_on_close().filter(|job| job.assign_pid(leader)) {
        keep_group(leader, job);
    }
}

/// Which program leads the group that a process is in.
#[cfg(windows)]
pub fn groups() -> HashMap<u32, u32> {
    let mut pids = [0; 1024];
    let groups = GROUPS.lock().unwrap_or_else(PoisonError::into_inner);
    let members = groups.iter().flat_map(|(leader, job)| {
        let count = job.has(&mut pids);
        pids[1..].iter().take(count).map(|pid| (*pid as u32, *leader)).collect::<Vec<_>>()
    });
    members.collect()
}

/// Stops a program and everything it started when dropped.
///
/// A cancelled turn is a dropped future. Killing only the agent would leave its commands running,
/// because agents start each one in a process group of its own.
pub(crate) struct ProcessTree {
    root: Option<u32>,
    /// What to tell the program first, and where.
    farewell: Option<(mpsc::UnboundedSender<String>, String)>,
    /// Does the same when NB Code itself is killed: that closes the pipe it reads from.
    #[cfg(unix)]
    guard: Option<Child>,
    /// Kernel Job Object with `KILL_ON_JOB_CLOSE` so Windows terminates the whole tree if NB Code exits.
    #[cfg(windows)]
    job: Option<JobHandle>,
}

// Agents quit when NB Code is gone, and what they started can't be found through them any more. So the agent is
// held, and goes on once it was told to end. The list from before that is needed too: a system that sees NB Code
// end while the agent is held ends the agent at once.
#[cfg(unix)]
const GUARD: &str = r#"read -r _
list() { ps -A -o pid=,ppid=; }
seen=$(list)
kill -STOP "$0"
all=$({ echo "$seen"; list; } | awk -v root="$0" '
  !($1 in parent) { parent[$1] = $2 }
  END { for (pid in parent) { up = pid; for (n = 0; n < 99 && up != root && up in parent; n++) up = parent[up]; if (up == root) print pid } }')
/bin/kill -TERM -- "-$0" $all; kill -CONT "$0"; sleep 2; /bin/kill -KILL -- "-$0" $all"#;

impl ProcessTree {
    pub(crate) fn spawn(cmd: &mut Command) -> std::io::Result<(Child, Self)> {
        #[cfg(unix)]
        {
            let child = nb_core::started::start(cmd.process_group(0))?;
            let root = child.id();
            let guard = root.and_then(|root| {
                let mut guard = Command::new("/bin/sh");
                guard.args(["-c", GUARD, &root.to_string()]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
                guard.process_group(0).kill_on_drop(true).spawn().ok()
            });
            Ok((child, Self { root, farewell: None, guard }))
        }
        #[cfg(windows)]
        {
            let child = nb_core::started::start(cmd)?;
            let root = child.id();
            let job = root.and_then(|pid| JobHandle::create_kill_on_close().filter(|job| job.assign_pid(pid)));
            Ok((child, Self { root, farewell: None, job }))
        }
    }

    /// Whether the program has ended and left nothing behind in its group. Its number can then go to another
    /// program at any time, which is not ours to stop.
    pub(crate) fn is_over(&self) -> bool {
        #[cfg(unix)]
        {
            self.root.is_some_and(|root| !is_there(&format!("-{root}")))
        }
        #[cfg(windows)]
        {
            self.root.is_some_and(|root| self.job.as_ref().map_or_else(|| !windows_pid_alive(root), JobHandle::is_empty))
        }
    }

    /// Leaves the program's children alone, such as a dev server the user asked for.
    pub(crate) fn release(mut self) {
        let _root = self.root.take();
        #[cfg(windows)]
        if let (Some(root), Some(job)) = (_root, self.job.take()) {
            keep_group(root, job);
        }
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            drop(self.guard.take());
            let Some(root) = self.root else { return };
            let mut targets = everything_under(root);
            let told = self.farewell.take().is_some_and(|(input, message)| input.send(message).is_ok());
            // Asked politely first: agents then stop their own commands and save the session.
            if !told {
                signal("-TERM", &targets);
            }
            see_off(move || {
                if told {
                    std::thread::sleep(LAST_MOMENT);
                    // What it started since, too. What was found before may have lost its parent by now.
                    targets.extend(everything_under(root));
                    signal("-TERM", &targets);
                }
                targets
            });
        }
        #[cfg(windows)]
        {
            let job = self.job.take();
            let Some(root) = self.root else { return };
            let told = self.farewell.take().is_some_and(|(input, message)| input.send(message).is_ok());
            ENDING.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                if told {
                    std::thread::sleep(LAST_MOMENT);
                }
                if let Some(job) = job {
                    job.terminate();
                } else {
                    windows_taskkill(root);
                }
                ENDING.fetch_sub(1, Ordering::SeqCst);
            });
        }
    }
}

/// How many times programs were asked to end that may still be there.
static ENDING: AtomicUsize = AtomicUsize::new(0);

/// How many folders wait to be deleted.
static LEFTOVERS: AtomicUsize = AtomicUsize::new(0);

/// Waits until everything that was asked to end is gone, with what it left behind. Once NB Code itself has quit,
/// nobody insists on it.
pub async fn all_ended() {
    while ENDING.load(Ordering::SeqCst) + LEFTOVERS.load(Ordering::SeqCst) > 0 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Deletes a folder as soon as nothing that was asked to end can write there any more. Thousands of small files
/// take a while.
pub(crate) fn delete_later(folder: PathBuf) {
    LEFTOVERS.fetch_add(1, Ordering::SeqCst);
    std::thread::spawn(move || {
        while ENDING.load(Ordering::SeqCst) > 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
        if let Err(error) = std::fs::remove_dir_all(&folder) {
            tracing::warn!("{} could not be deleted: {error}", folder.display());
        }
        LEFTOVERS.fetch_sub(1, Ordering::SeqCst);
    });
}

/// Ends programs by force when they are still there two seconds after they were asked. Some agents hear
/// the polite signal and stay.
#[cfg(unix)]
fn see_off(asked: impl FnOnce() -> Vec<String> + Send + 'static) {
    ENDING.fetch_add(1, Ordering::SeqCst);
    std::thread::spawn(move || {
        let targets = asked();
        let patience = Instant::now() + Duration::from_secs(2);
        while targets.iter().any(|target| is_there(target)) {
            if Instant::now() > patience {
                signal("-KILL", &targets);
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        ENDING.fetch_sub(1, Ordering::SeqCst);
    });
}

/// Ends the commands of a process group. Git needs the moment to take back the lock it has on a project.
pub fn end_group(id: u32) {
    #[cfg(unix)]
    end_one(format!("-{id}"));
    #[cfg(windows)]
    match GROUPS.lock().unwrap_or_else(PoisonError::into_inner).remove(&id).filter(|job| !job.is_empty()) {
        Some(job) => job.terminate(),
        None => windows_taskkill(id),
    }
}

#[cfg(unix)]
fn end_one(target: String) {
    let targets = vec![target];
    signal("-TERM", &targets);
    see_off(|| targets);
}

#[cfg(windows)]
fn end_one(target: String) {
    if let Ok(pid) = target.trim_start_matches('-').parse::<u32>() {
        windows_taskkill(pid);
    }
}

#[cfg(windows)]
pub(crate) fn windows_pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: queries exit code and closes handle immediately.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        ok && code == STILL_ACTIVE as u32
    }
}

#[cfg(windows)]
fn windows_taskkill(pid: u32) {
    if pid <= 4 || pid == std::process::id() {
        return;
    }
    let _ = std::process::Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Whether a process is there, or for a negative number anything in that group.
#[cfg(unix)]
fn is_there(target: &str) -> bool {
    // SAFETY: signal 0 is never sent. It only asks whether one could be.
    target.parse().is_ok_and(|id| unsafe { libc::kill(id, 0) } == 0)
}

#[cfg(unix)]
fn everything_under(root: u32) -> Vec<String> {
    std::iter::once(format!("-{root}")).chain(descendants(root).iter().map(u32::to_string)).collect()
}

#[cfg(unix)]
fn signal(name: &str, targets: &[String]) {
    let _ = std::process::Command::new("/bin/kill")
        .args([name, "--"])
        .args(targets)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(unix)]
fn descendants(root: u32) -> Vec<u32> {
    let listed = std::process::Command::new("/bin/ps").args(["-A", "-o", "pid=,ppid="]).stderr(Stdio::null()).output();
    let listed = listed.map(|out| String::from_utf8_lossy(&out.stdout).into_owned()).unwrap_or_default();
    let pairs: Vec<(u32, u32)> = listed
        .lines()
        .filter_map(|line| {
            let mut ids = line.split_whitespace().map(str::parse);
            Some((ids.next()?.ok()?, ids.next()?.ok()?))
        })
        .collect();
    let mut found = vec![root];
    let mut next = 0;
    while let Some(&parent) = found.get(next) {
        found.extend(pairs.iter().filter(|(_, of)| *of == parent).map(|(pid, _)| pid));
        next += 1;
    }
    found
}

/// A command for `program` that can also find what is installed next to it, such as the `node` an
/// npm-installed agent runs on.
pub(crate) fn command_for(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::env::split_paths(&path).chain(program.parent().map(Into::into));
    if let Ok(path) = std::env::join_paths(dirs) {
        cmd.env("PATH", path);
    }
    cmd
}

/// Codex has its sign-in in a file, and one with a server of its own shows that a key from its settings.
fn needs_keychain(provider: &ProviderInstanceConfig) -> bool {
    provider.driver != ProviderDriverKind::CodexCli && !crate::cli_bridges::has_own_server(provider)
}

/// Puts an agent into the sandbox of its chat, closes to it what it may not write to, and guards Git.
pub(crate) async fn guard(ctx: Option<&crate::ToolContext>, cmd: &mut Command, cwd: &str, provider: &ProviderInstanceConfig) -> Result<()> {
    if let Some(ctx) = ctx {
        hold(policy_of(ctx, cwd), cmd, provider)?;
    }
    guard_git(ctx, cmd, cwd).await
}

/// What a coding agent is held to in this chat.
pub(crate) fn policy_of(ctx: &crate::ToolContext, cwd: &str) -> SandboxPolicy {
    // The person connected these.
    let servers = ctx.mcp.iter().flat_map(|servers| servers.list()).filter_map(|server| server.url);
    let ports: Vec<u16> = servers.flat_map(|url| crate::local_ports::named_in(&url).collect::<Vec<_>>()).collect();
    ctx.sandbox_in(cwd.into()).with_ports(ports)
}

/// Puts a coding agent as a whole under this policy.
pub(crate) fn hold(policy: SandboxPolicy, cmd: &mut Command, provider: &ProviderInstanceConfig) -> std::io::Result<()> {
    // Under these it keeps its sessions and its sign-in.
    let names = match provider.driver {
        ProviderDriverKind::ClaudeCli => &["claude"][..],
        ProviderDriverKind::CodexCli => &["codex"],
        ProviderDriverKind::CursorCli => &["cursor", "cursor-agent"],
        ProviderDriverKind::GrokAcp => &["grok"],
        ProviderDriverKind::MuseCli => &["muse"],
        ProviderDriverKind::AntigravityAcp => &["gemini", "antigravity"],
        _ => &[provider.id.as_str()],
    };
    policy.for_agent(names).with_keychain(needs_keychain(provider)).apply(cmd)
}

/// Agents look at the Git state of a project before anyone asks them to, and without the question about
/// trusting the folder that they ask in a terminal.
pub(crate) async fn guard_git(ctx: Option<&crate::ToolContext>, cmd: &mut Command, cwd: &str) -> Result<()> {
    if !ctx.is_some_and(|c| c.has_full_access()) {
        nb_core::git::for_an_agent(nb_core::git::guard(cmd, Path::new(cwd))).await?;
    }
    Ok(())
}

/// Collects the end of what a program prints on stderr.
pub fn keep_notes(child: &mut Child) -> (Arc<Mutex<Vec<u8>>>, JoinHandle<()>) {
    let notes = Arc::new(Mutex::new(Vec::new()));
    let (stderr, kept) = (child.stderr.take(), notes.clone());
    let reader = tokio::spawn(async move {
        let Some(mut stderr) = stderr else { return };
        let mut chunk = [0u8; 4096];
        while let Ok(read @ 1..) = stderr.read(&mut chunk).await {
            note(&kept, &chunk[..read]);
        }
    });
    (notes, reader)
}

fn note(notes: &Mutex<Vec<u8>>, bytes: &[u8]) {
    let mut notes = notes.lock().unwrap_or_else(|e| e.into_inner());
    notes.extend_from_slice(bytes);
    let extra = notes.len().saturating_sub(KEPT_NOTES);
    notes.drain(..extra);
}

pub(crate) struct CliProcess {
    tree: ProcessTree,
    child: Child,
    input: Option<mpsc::UnboundedSender<String>>,
    /// Only gone once this is dropped.
    stdout: Option<BufReader<ChildStdout>>,
    line: Vec<u8>,
    exited: Option<ExitStatus>,
    notes: Arc<Mutex<Vec<u8>>>,
    notes_reader: JoinHandle<()>,
}

/// An agent that is told to stop is often in the middle of a sentence. With nobody listening it would break off
/// there, before it has heard why, and what it did would not be saved.
impl Drop for CliProcess {
    fn drop(&mut self) {
        let (Some(mut stdout), Ok(runtime)) = (self.stdout.take(), tokio::runtime::Handle::try_current()) else { return };
        if self.tree.root.is_some() {
            runtime.spawn(async move { timeout(FAREWELL, tokio::io::copy_buf(&mut stdout, &mut tokio::io::sink())).await });
        }
    }
}

impl CliProcess {
    /// Starts it where the chat works, on this computer or `away`.
    pub(crate) fn start_at(away: Option<&crate::away::Away>, cmd: &mut Command) -> Result<Self> {
        match away {
            Some(away) => Self::start(&mut away.run_there(cmd, None)),
            None => Self::start(cmd),
        }
    }

    pub(crate) fn start(cmd: &mut Command) -> Result<Self> {
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let program = cmd.as_std().get_program().to_string_lossy().into_owned();
        let (mut child, tree) = ProcessTree::spawn(cmd).with_context(|| match cmd.as_std().get_current_dir() {
            // The system's own words for this are the same as for a missing program.
            Some(folder) if !folder.is_dir() => format!("the folder {} is not there any more", folder.display()),
            _ => format!("could not start {program}"),
        })?;
        let stdout = BufReader::new(child.stdout.take().context("the tool has no output")?);
        let mut stdin = child.stdin.take().context("the tool has no input")?;
        let (input, mut lines) = mpsc::unbounded_channel::<String>();
        // Written on the side, because a long prompt fills the pipe before the tool starts reading.
        tokio::spawn(async move {
            while let Some(line) = lines.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    return;
                }
            }
        });
        let (notes, notes_reader) = keep_notes(&mut child);
        Ok(Self { tree, child, input: Some(input), stdout: Some(stdout), line: Vec::new(), exited: None, notes, notes_reader })
    }

    pub(crate) fn send(&self, text: impl Into<String>) {
        if let Some(input) = &self.input {
            // Fails only when the tool has closed its input, and then its exit says why.
            let _ = input.send(text.into());
        }
    }

    pub(crate) fn end_input(&mut self) {
        self.input = None;
    }

    /// Whether the tool can still be told something.
    pub(crate) fn is_listening(&self) -> bool {
        self.input.is_some() && self.exited.is_none()
    }

    /// The next JSON line, or `None` once the tool has exited. Giving up on it early loses nothing.
    pub(crate) async fn next(&mut self) -> Result<Option<Value>> {
        let Some(stdout) = &mut self.stdout else { return Ok(None) };
        loop {
            let room = (MAX_LINE - self.line.len()) as u64;
            let mut limited = (&mut *stdout).take(room);
            let reading = limited.read_until(b'\n', &mut self.line);
            let read = if self.exited.is_none() {
                tokio::select! {
                    read = reading => read?,
                    status = self.child.wait() => {
                        self.exited = Some(status?);
                        continue;
                    }
                }
            } else {
                // Something the agent left running can hold the pipe open for as long as it likes.
                timeout(LAST_WORDS, reading).await.unwrap_or(Ok(0))?
            };
            if self.line.len() >= MAX_LINE {
                bail!("it printed more than {} MB without ending the line", MAX_LINE / 1024 / 1024);
            }
            let line = std::mem::take(&mut self.line);
            if let Ok(event) = serde_json::from_str(String::from_utf8_lossy(&line).trim()) {
                return Ok(Some(event));
            }
            note(&self.notes, &line);
            if read == 0 {
                if self.exited.is_none() {
                    self.exited = timeout(ENDING_ITSELF, self.child.wait()).await.ok().and_then(Result::ok);
                }
                return Ok(None);
            }
        }
    }

    /// What the tool has printed on the side so far.
    pub(crate) fn notes(&self) -> String {
        String::from_utf8_lossy(&self.notes.lock().unwrap_or_else(|e| e.into_inner())).trim().to_string()
    }

    /// The same after something went wrong. When the tool has exited, its last words can still be on the way.
    pub(crate) async fn last_notes(&mut self) -> String {
        if self.exited.is_some() && !self.notes_reader.is_finished() {
            let _ = timeout(LAST_WORDS, &mut self.notes_reader).await;
        }
        self.notes()
    }

    /// What to tell the tool if its turn is dropped, so that it can end its work in order. `None` when it has none.
    pub(crate) fn set_farewell(&mut self, message: Option<String>) {
        self.tree.farewell = self.input.clone().zip(message);
    }

    /// Ends a tool that keeps helpers of its own in its process group. What it started for the user has
    /// left that group and stays.
    pub(crate) async fn stop_with_helpers(mut self) {
        self.input = None;
        let group = self.child.id().map(|pid| format!("-{pid}"));
        let _ = timeout(Duration::from_secs(1), self.child.wait()).await;
        if let Some(group) = group {
            end_one(group);
        }
        self.tree.root = None;
    }

    /// Ends a tool that would otherwise wait for the next request. What it started for the user stays.
    pub(crate) async fn stop(mut self) {
        self.input = None;
        if timeout(Duration::from_secs(1), self.child.wait()).await.is_err()
            && let Some(pid) = self.child.id()
        {
            end_one(pid.to_string());
        }
        self.tree.root = None;
    }

    /// Waits for the tool to end, and returns its exit code.
    pub(crate) async fn code(&mut self) -> Option<i32> {
        self.input = None;
        if self.exited.is_none() {
            self.exited = timeout(Duration::from_secs(10), self.child.wait()).await.ok().and_then(Result::ok);
        }
        self.exited?.code()
    }

    /// Waits for the tool to end. Returns whether it succeeded and what it printed on the side.
    pub(crate) async fn finish(mut self) -> (bool, String) {
        self.code().await;
        let mut notes = self.last_notes().await;
        if self.exited.is_some() {
            self.tree.root = None;
        }
        if let Some(status) = self.exited.filter(|status| !status.success() && notes.trim().is_empty()) {
            // `exit status: 143` or `signal: 9 (SIGKILL)`: somebody else ended it.
            notes = status.to_string();
        }
        (self.exited.is_some_and(|status| status.success()), notes)
    }
}

/// What to tell the user about a failed run, and whether the reason is a missing login.
pub(crate) fn explain_failure(cli: &AgentCli, detail: &str) -> (bool, String) {
    explain(cli.name, &cli.signed_out(), detail)
}

/// The same for an agent that is not one of the built-in tools. `signed_out` says how to sign in again.
pub(crate) fn explain(name: &str, signed_out: &str, detail: &str) -> (bool, String) {
    let signs =
        ["not logged in", "please run /login", "authentication_failed", "authentication required", "please sign in", "401 unauthorized"];
    let detail = &nb_core::redact_text(detail);
    let refusal = detail.lines().find(|line| {
        let line = line.to_lowercase();
        signs.iter().any(|sign| line.contains(sign))
    });
    let message = if let Some(line) = refusal {
        // Behind a 401 there can also be a wrong key, which only the tool's own words show.
        let quote = if line.contains("401") { format!(" ({})", clip(line, 200)) } else { String::new() };
        signed_out.to_string() + &quote
    } else if detail.trim().is_empty() {
        format!("{name} stopped without saying why.")
    } else {
        format!("{name} stopped: {}", clip(detail, 600))
    };
    (refusal.is_some(), message)
}

/// The last `max` characters, because tools end with the reason.
pub(crate) fn clip(text: &str, max: usize) -> String {
    let skip = text.chars().count().saturating_sub(max);
    text.chars().skip(skip).collect::<String>().trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn shell(script: &str) -> CliProcess {
        CliProcess::start(Command::new("/bin/bash").args(["-c", script])).unwrap()
    }

    /// A `sleep` that only this run of the tests has, because others run on the same computer.
    #[cfg(unix)]
    fn nap(seconds: &str) -> String {
        format!("sleep {seconds}{}", std::process::id())
    }

    #[cfg(unix)]
    fn running(marker: &str) -> bool {
        let listed = std::process::Command::new("/bin/ps").args(["-A", "-o", "args="]).output().unwrap();
        String::from_utf8_lossy(&listed.stdout).lines().any(|line| line.trim() == marker)
    }

    #[cfg(unix)]
    async fn until(what: impl Fn() -> bool) {
        let started = Instant::now();
        while !what() {
            assert!(started.elapsed() < Duration::from_secs(60), "timed out");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_missing_folder_is_not_called_a_missing_program() {
        let error = |program: &str, folder: &str| {
            CliProcess::start(Command::new(program).current_dir(folder)).err().expect("cannot start").to_string()
        };
        assert_eq!(error("/bin/bash", "/no/such/project"), "the folder /no/such/project is not there any more");
        assert_eq!(error("/no/such/agent", "/"), "could not start /no/such/agent");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reads_split_broken_and_unfinished_lines() {
        let mut cli =
            shell(r#"printf '{"n":"h\303'; sleep 0.1; printf '\251"}\nnot json\n{"n":"\377"}\n{"n":"last"}'; echo why >&2; exit 3"#);
        let mut seen = Vec::new();
        while let Some(event) = cli.next().await.unwrap() {
            seen.push(event["n"].as_str().unwrap().to_string());
        }
        assert_eq!(seen, ["hé", "\u{fffd}", "last"]);
        let (ok, notes) = cli.finish().await;
        assert!(!ok);
        assert!(notes.contains("not json") && notes.contains("why"), "{notes}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_line_without_an_end_ends_the_turn() {
        let mut cli = shell("head -c 70000000 /dev/zero | tr '\\0' x; sleep 20");
        let error = cli.next().await.unwrap_err().to_string();
        assert_eq!(error, "it printed more than 64 MB without ending the line");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_dropped_turn_lets_the_tool_hear_the_last_message_while_it_still_talks() {
        let heard = std::env::temp_dir().join(nb_core::new_id("nb-heard"));
        let left = nap("300.0628");
        let note = format!("sleep 0.2; echo '{{}}' && echo \"$line\" > {}", heard.display());
        for (listens, message) in
            [("read -r line".to_string(), Some("cancel\n")), (format!("line=signal; trap '{}; exit' TERM; read -r _", note), None)]
        {
            let mut cli = shell(&format!(r#"echo '{{"n":1}}'; {listens}; {note}; exec {left}"#));
            assert!(cli.next().await.unwrap().is_some());
            cli.set_farewell(message.map(Into::into));
            drop(cli);
            until(|| std::fs::read_to_string(&heard).is_ok_and(|text| text == message.unwrap_or("signal\n"))).await;
            until(|| !running(&left)).await;
            std::fs::remove_file(&heard).unwrap();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_reason_is_heard_when_the_output_ends_before_the_agent() {
        for busy in ["0", "0.1", "1"] {
            let mut cli = shell(&format!("exec >&-; sleep {busy}; echo 'out of memory' >&2; exit 137"));
            assert!(cli.next().await.unwrap().is_none());
            assert_eq!(cli.last_notes().await, "out of memory");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_finished_agent_takes_its_helpers_along_but_not_the_users_programs() {
        let (helper, program) = (nap("300.0629"), nap("300.0630"));
        let mut cli = shell(&format!(r#"{helper} & set -m; {program} & echo '{{"n":1}}'; cat >/dev/null"#));
        assert!(cli.next().await.unwrap().is_some());
        until(|| running(&helper) && running(&program)).await;
        cli.stop_with_helpers().await;
        until(|| !running(&helper)).await;
        assert!(running(&program), "what it started for the user goes on");
        std::process::Command::new("/usr/bin/pkill").args(["-f", &program]).status().unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_that_ignores_the_signal_ends_all_the_same() {
        let stubborn = |nap: &str| shell(&format!(r#"trap '' TERM; echo '{{"n":1}}'; while :; do {nap}; done"#));
        let (first, second) = (nap("0.30631"), nap("0.30632"));
        let mut finished = stubborn(&first);
        let mut stopped = stubborn(&second);
        assert!(finished.next().await.unwrap().is_some() && stopped.next().await.unwrap().is_some());
        finished.stop_with_helpers().await;
        drop(stopped);
        timeout(Duration::from_secs(30), all_ended()).await.unwrap();
        until(|| !running(&first) && !running(&second)).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_long_prompt_reaches_the_tool() {
        let mut cli = shell(r#"printf '{"n":%s}\n' "$(wc -c)""#);
        cli.send("é".repeat(400_000));
        cli.end_input();
        assert_eq!(cli.next().await.unwrap().unwrap()["n"], 800_000);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_leftover_that_holds_the_output_open_does_not_hold_the_turn() {
        let started = Instant::now();
        let left = nap("300.0625");
        let mut cli = shell(&format!(r#"{left} & echo '{{"n":1}}'"#));
        assert_eq!(cli.next().await.unwrap().unwrap()["n"], 1);
        assert!(cli.next().await.unwrap().is_none());
        assert!(cli.finish().await.0);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(running(&left), "the agent's own background work goes on");
        std::process::Command::new("/usr/bin/pkill").args(["-f", &left]).status().unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_a_turn_stops_commands_in_their_own_group() {
        // `set -m` gives the command its own process group, as the real agents do.
        let command = nap("300.0626");
        let mut cli = shell(&format!(r#"set -m; {command} & echo '{{"n":1}}'; wait"#));
        assert!(cli.next().await.unwrap().is_some());
        until(|| running(&command)).await;
        drop(cli);
        until(|| !running(&command)).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_ends_when_nb_code_is_killed() {
        let command = nap("300.0627");
        let mut cli = shell(&format!(r#"set -m; {command} & echo '{{"n":1}}'; wait"#));
        assert!(cli.next().await.unwrap().is_some());
        until(|| running(&command)).await;
        // What the system does with the pipes of a killed process.
        drop(cli.tree.guard.as_mut().unwrap().stdin.take());
        until(|| !running(&command)).await;
        assert!(!cli.finish().await.0);
    }

    /// The system does that to a program that is held while NB Code goes away.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_that_is_hung_up_on_leaves_nothing_behind() {
        let command = nap("300.0628");
        let mut cli = shell(&format!(r#"set -m; {command} & echo '{{"n":1}}'; wait"#));
        assert!(cli.next().await.unwrap().is_some());
        until(|| running(&command)).await;
        let root = cli.tree.root.unwrap() as i32;
        let hangs_up = std::thread::spawn(move || {
            let mut status = 0;
            // SAFETY: waits for a child of this process and sends it signals.
            unsafe {
                libc::waitpid(root, &mut status, libc::WUNTRACED);
                libc::kill(root, libc::SIGHUP);
                libc::kill(root, libc::SIGCONT);
            }
            libc::WIFSTOPPED(status)
        });
        drop(cli.tree.guard.as_mut().unwrap().stdin.take());
        until(|| !running(&command)).await;
        assert!(hangs_up.join().unwrap(), "it was held first");
    }

    #[test]
    fn a_signed_out_tool_says_how_to_sign_in() {
        let codex = nb_core::ProviderDriverKind::CodexCli.cli().unwrap();
        let (signed_out, message) = explain_failure(&codex, "CODEX_HOME is /home/me/.codex\nNot logged in\nSee the help");
        assert!(signed_out);
        assert_eq!(message, codex.signed_out());
        let (_, message) = explain_failure(&codex, "ERROR: starting\nstatus 401 Unauthorized: invalid x-api-key");
        assert_eq!(message, codex.signed_out() + " (status 401 Unauthorized: invalid x-api-key)");
        assert_eq!(explain_failure(&codex, "").1, "Codex stopped without saying why.");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_job_object_terminates_process_tree_on_drop_and_reports_missing_folder() {
        let missing = CliProcess::start(Command::new("cmd.exe").current_dir(r"C:\no\such\nb-code-dir"))
            .err()
            .expect("missing dir should fail")
            .to_string();
        assert!(missing.contains("is not there any more"), "{missing}");

        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/C", "ping -n 30 127.0.0.1 >nul"]);
        let (child, tree) = ProcessTree::spawn(&mut cmd).unwrap();
        let pid = child.id().unwrap();
        assert!(windows_pid_alive(pid));
        drop(tree);
        timeout(Duration::from_secs(10), all_ended()).await.unwrap();
        assert!(!windows_pid_alive(pid), "dropped ProcessTree must terminate Windows child");
    }
}
