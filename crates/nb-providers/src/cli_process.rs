//! Runs an agent's command-line tool and reads the JSON lines it prints.

use crate::sandbox::SandboxPolicy;
use anyhow::{Context, Result, bail};
use nb_core::{AgentCli, ProviderDriverKind, ProviderInstanceConfig};
use serde_json::Value;
#[cfg(windows)]
use std::collections::HashMap;
#[cfg(unix)]
use std::collections::HashSet;
#[cfg(unix)]
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
use tokio::sync::{Semaphore, mpsc, oneshot};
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
pub(crate) struct JobHandle(pub(crate) *mut core::ffi::c_void);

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
    pub(crate) fn create_kill_on_close() -> Option<Self> {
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

    pub(crate) fn assign_pid(&self, pid: u32) -> bool {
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
    /// Kernel Job Object with `KILL_ON_JOB_CLOSE` so Windows terminates the whole tree if NB Code exits.
    #[cfg(windows)]
    job: Option<JobHandle>,
}

/// One shared parent-death guardian process for the entire daemon (replaces 1 `/bin/sh` process +
/// 1 pipe per child, eliminating 2,200+ idle `/bin/sh` watchdogs and crash fork-bombs).
/// Reads `+PID` / `-PID` lines from its stdin pipe; if `nbd` dies (`SIGKILL`), stdin hits EOF and
/// the single guardian sends SIGTERM, waits 2s, then SIGKILL to every still-registered PGID.
#[cfg(unix)]
const SHARED_GUARD: &str = r#"pids=""
while IFS= read -r line; do
  case "$line" in
    +*) p="${line#+}"; pids="$pids $p" ;;
    -*) p="${line#-}"; next=""
        for x in $pids; do [ "$x" != "$p" ] && next="$next $x"; done
        pids="$next" ;;
  esac
done
[ -z "$pids" ] && exit 0
list() { ps -A -o pid=,ppid=; }
seen=$(list)
targets=""
for root in $pids; do
  kill -STOP "$root" 2>/dev/null
  targets="$targets -$root"
done
all=$({ echo "$seen"; list; } | awk -v roots="$pids" '
  BEGIN { n = split(roots, r, " "); for (i = 1; i <= n; i++) if (r[i] != "") want[r[i]] = 1 }
  !($1 in parent) { parent[$1] = $2 }
  END { for (pid in parent) { up = pid; for (d = 0; d < 99 && !(up in want) && up in parent; d++) up = parent[up]; if (up in want) print pid } }')
/bin/kill -TERM -- $targets $all 2>/dev/null
for root in $pids; do kill -CONT "$root" 2>/dev/null; done
sleep 2
/bin/kill -KILL -- $targets $all 2>/dev/null"#;

#[cfg(unix)]
struct SharedGuard {
    stdin: Option<std::process::ChildStdin>,
    child: Option<std::process::Child>,
    tracked: HashSet<u32>,
}

#[cfg(unix)]
impl SharedGuard {
    fn ensure_started(&mut self) -> Option<&mut std::process::ChildStdin> {
        let alive = self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        if !alive {
            self.stdin = None;
            self.child = None;
            let mut cmd = std::process::Command::new("/bin/sh");
            cmd.args(["-c", SHARED_GUARD]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
            {
                use std::os::unix::process::CommandExt;
                cmd.process_group(0);
            }
            if let Ok(mut child) = cmd.spawn() {
                self.stdin = child.stdin.take();
                self.child = Some(child);
                // Re-register any still-tracked roots after guardian restart.
                if let Some(stdin) = self.stdin.as_mut() {
                    for &pid in &self.tracked {
                        let _ = writeln!(stdin, "+{pid}");
                    }
                    let _ = stdin.flush();
                }
            }
        }
        self.stdin.as_mut()
    }

    fn register(&mut self, pid: u32) {
        self.tracked.insert(pid);
        if let Some(stdin) = self.ensure_started()
            && (writeln!(stdin, "+{pid}").is_err() || stdin.flush().is_err())
        {
            self.stdin = None;
        }
    }

    fn unregister(&mut self, pid: u32) {
        if !self.tracked.remove(&pid) {
            return;
        }
        if let Some(stdin) = self.stdin.as_mut()
            && (writeln!(stdin, "-{pid}").is_err() || stdin.flush().is_err())
        {
            self.stdin = None;
        }
    }
}

#[cfg(unix)]
static GUARD_HUB: LazyLock<Mutex<SharedGuard>> =
    LazyLock::new(|| Mutex::new(SharedGuard { stdin: None, child: None, tracked: HashSet::new() }));

#[cfg(unix)]
fn guard_register(pid: u32) {
    GUARD_HUB.lock().unwrap_or_else(PoisonError::into_inner).register(pid);
}

#[cfg(unix)]
fn guard_unregister(pid: u32) {
    GUARD_HUB.lock().unwrap_or_else(PoisonError::into_inner).unregister(pid);
}

impl ProcessTree {
    pub(crate) fn spawn(cmd: &mut Command) -> std::io::Result<(Child, Self)> {
        cmd.env(nb_core::started::AGENT, "1");
        #[cfg(unix)]
        {
            let child = nb_core::started::start(cmd.process_group(0))?;
            let root = child.id();
            if let Some(root) = root {
                guard_register(root);
            }
            Ok((child, Self { root, farewell: None }))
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
            self.root.is_some_and(|root| !is_alive(-(root as i32)))
        }
        #[cfg(windows)]
        {
            self.root.is_some_and(|root| self.job.as_ref().map_or_else(|| !windows_pid_alive(root), JobHandle::is_empty))
        }
    }

    /// Leaves the program's children alone, such as a dev server the user asked for.
    pub(crate) fn release(mut self) {
        let root = self.root.take();
        #[cfg(unix)]
        if let Some(root) = root {
            guard_unregister(root);
        }
        #[cfg(windows)]
        if let (Some(root), Some(job)) = (root, self.job.take()) {
            keep_group(root, job);
        }
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let Some(root) = self.root.take() else { return };
            nb_core::started::forget(root);
            let told = self.farewell.take().is_some_and(|(input, message)| input.send(message).is_ok());
            // Never block the dropping Tokio worker with `/bin/ps` or `/bin/kill`: freeze `root`
            // with SIGSTOP (1µs, non-blocking) so it cannot exit and orphan separate-group children
            // to PID 1 before the shared reaper thread snapshots `list_pid_ppid()`. Until it is gone it stays
            // with the guardian: NB Code can quit before the reaper gets to it, and it would stay frozen forever.
            if !told {
                send_signal(&[root as i32], libc::SIGSTOP);
            }
            enqueue_reap(ReapJob::Tree { root, told });
        }
        #[cfg(windows)]
        {
            let job = self.job.take();
            let Some(root) = self.root.take() else { return };
            nb_core::started::forget(root);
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

/// Single shared background cleanup queue for deferred directory deletions (avoids 1 OS thread per dir).
static CLEANUP_TX: LazyLock<std::sync::mpsc::Sender<PathBuf>> = LazyLock::new(|| {
    let (tx, rx) = std::sync::mpsc::channel::<PathBuf>();
    let _ = std::thread::Builder::new().name("nb-dir-cleanup".into()).spawn(move || {
        while let Ok(folder) = rx.recv() {
            while ENDING.load(Ordering::SeqCst) > 0 {
                std::thread::sleep(Duration::from_millis(20));
            }
            if let Err(error) = std::fs::remove_dir_all(&folder) {
                tracing::warn!("{} could not be deleted: {error}", folder.display());
            }
            LEFTOVERS.fetch_sub(1, Ordering::SeqCst);
        }
    });
    tx
});

/// Deletes a folder as soon as nothing that was asked to end can write there any more. Thousands of small files
/// take a while.
pub(crate) fn delete_later(folder: PathBuf) {
    LEFTOVERS.fetch_add(1, Ordering::SeqCst);
    if CLEANUP_TX.send(folder).is_err() {
        LEFTOVERS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Single shared Unix process reaper thread managing graceful TERM -> KILL escalation for all dropped
/// child process trees without spawning an OS thread or `/bin/ps` + `/bin/kill` subprocess per exit.
#[cfg(unix)]
enum ReapJob {
    Tree { root: u32, told: bool },
    Single(i32),
}

#[cfg(unix)]
struct PendingKill {
    root: Option<u32>,
    targets: Vec<i32>,
    kill_at: Instant,
}

#[cfg(unix)]
struct PendingFarewell {
    root: u32,
    term_at: Instant,
    initial_targets: Vec<i32>,
}

#[cfg(unix)]
static REAPER_TX: LazyLock<std::sync::mpsc::Sender<ReapJob>> = LazyLock::new(|| {
    let (tx, rx) = std::sync::mpsc::channel::<ReapJob>();
    let _ = std::thread::Builder::new().name("nb-proc-reaper".into()).spawn(move || {
        let mut farewells: Vec<PendingFarewell> = Vec::new();
        let mut kills: Vec<PendingKill> = Vec::new();
        loop {
            let now = Instant::now();
            let next_deadline = farewells.iter().map(|f| f.term_at).chain(kills.iter().map(|k| k.kill_at)).min();
            let wait = match next_deadline {
                Some(dl) => dl.saturating_duration_since(now).min(Duration::from_millis(50)),
                None => Duration::from_secs(60),
            };
            let first = if next_deadline.is_none() {
                match rx.recv() {
                    Ok(job) => Some(job),
                    Err(_) => return,
                }
            } else {
                match rx.recv_timeout(wait) {
                    Ok(job) => Some(job),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            };

            let mut incoming = Vec::new();
            if let Some(job) = first {
                incoming.push(job);
            }
            while let Ok(job) = rx.try_recv() {
                incoming.push(job);
            }

            let now = Instant::now();
            // Freeze any due farewell roots BEFORE snapshotting the process table so they cannot
            // orphan separate-group descendants while we enumerate children.
            for f in &farewells {
                if now >= f.term_at {
                    send_signal(&[f.root as i32], libc::SIGSTOP);
                }
            }
            // Collect process table at most ONCE per batch of incoming tree drops / due farewells / due kills.
            let need_table = incoming.iter().any(|j| matches!(j, ReapJob::Tree { .. }))
                || farewells.iter().any(|f| now >= f.term_at)
                || kills.iter().any(|k| k.root.is_some() && now >= k.kill_at);
            let pairs = if need_table { list_pid_ppid() } else { Vec::new() };

            for job in incoming {
                match job {
                    ReapJob::Tree { root, told } => {
                        let targets = targets_under(root, &pairs);
                        if told {
                            farewells.push(PendingFarewell { root, term_at: now + LAST_MOMENT, initial_targets: targets });
                        } else {
                            // `root` was SIGSTOPped in `ProcessTree::drop`; deliver a SINGLE SIGTERM
                            // to the full tree and resume `root` so `trap TERM` handlers run cleanly.
                            send_signal(&targets, libc::SIGTERM);
                            send_signal(&[root as i32], libc::SIGCONT);
                            if targets.iter().any(|&t| is_alive(t)) {
                                kills.push(PendingKill { root: Some(root), targets, kill_at: now + Duration::from_secs(2) });
                            } else {
                                has_ended(Some(root));
                            }
                        }
                    }
                    ReapJob::Single(target) => {
                        if is_alive(target) {
                            kills.push(PendingKill { root: None, targets: vec![target], kill_at: now + Duration::from_secs(2) });
                        } else {
                            has_ended(None);
                        }
                    }
                }
            }

            // Advance farewells whose grace period elapsed (or whose entire tree already exited).
            let mut idx = 0;
            while idx < farewells.len() {
                if now >= farewells[idx].term_at {
                    let mut f = farewells.swap_remove(idx);
                    for t in targets_under(f.root, &pairs) {
                        if !f.initial_targets.contains(&t) {
                            f.initial_targets.push(t);
                        }
                    }
                    send_signal(&f.initial_targets, libc::SIGTERM);
                    send_signal(&[f.root as i32], libc::SIGCONT);
                    if f.initial_targets.iter().any(|&t| is_alive(t)) {
                        kills.push(PendingKill { root: Some(f.root), targets: f.initial_targets, kill_at: now + Duration::from_secs(2) });
                    } else {
                        has_ended(Some(f.root));
                    }
                } else if farewells[idx].initial_targets.iter().all(|&t| !is_alive(t)) {
                    has_ended(Some(farewells.swap_remove(idx).root));
                } else {
                    idx += 1;
                }
            }

            // Reap / SIGKILL expired jobs.
            let mut kidx = 0;
            while kidx < kills.len() {
                let any_alive = kills[kidx].targets.iter().any(|&t| is_alive(t));
                if !any_alive {
                    has_ended(kills.swap_remove(kidx).root);
                } else if now >= kills[kidx].kill_at {
                    let mut job = kills.swap_remove(kidx);
                    if let Some(root) = job.root {
                        for t in targets_under(root, &pairs) {
                            if !job.targets.contains(&t) {
                                job.targets.push(t);
                            }
                        }
                    }
                    send_signal(&job.targets, libc::SIGKILL);
                    has_ended(job.root);
                } else {
                    kidx += 1;
                }
            }
        }
    });
    tx
});

/// Nobody has to insist any more on what was asked to end, also not when NB Code quits.
#[cfg(unix)]
fn has_ended(root: Option<u32>) {
    root.into_iter().for_each(guard_unregister);
    ENDING.fetch_sub(1, Ordering::SeqCst);
}

#[cfg(unix)]
fn enqueue_reap(job: ReapJob) {
    ENDING.fetch_add(1, Ordering::SeqCst);
    if REAPER_TX.send(job).is_err() {
        ENDING.fetch_sub(1, Ordering::SeqCst);
    }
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
    let Ok(id) = target.parse::<i32>() else { return };
    send_signal(&[id], libc::SIGTERM);
    enqueue_reap(ReapJob::Single(id));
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
fn is_alive(id: i32) -> bool {
    // SAFETY: signal 0 is never sent. It only asks whether one could be.
    unsafe { libc::kill(id, 0) == 0 }
}

#[cfg(unix)]
fn send_signal(targets: &[i32], sig: i32) {
    for &id in targets {
        if id == 0 || id == -1 || id == 1 {
            continue;
        }
        // SAFETY: sending a standard POSIX termination signal to a child pid/pgid.
        unsafe {
            libc::kill(id, sig);
        }
    }
}

#[cfg(unix)]
fn targets_under(root: u32, pairs: &[(u32, u32)]) -> Vec<i32> {
    let mut found = vec![root];
    let mut next = 0;
    while let Some(&parent) = found.get(next) {
        for &(pid, ppid) in pairs {
            if ppid == parent && !found.contains(&pid) {
                found.push(pid);
            }
        }
        next += 1;
    }
    let mut targets = Vec::with_capacity(found.len() + 1);
    targets.push(-(root as i32));
    for pid in found {
        targets.push(pid as i32);
    }
    targets
}

/// Native OS `(pid, ppid)` listing with zero `/bin/ps` subprocess forks.
#[cfg(target_os = "macos")]
fn list_pid_ppid() -> Vec<(u32, u32)> {
    const ALL: u32 = 1;
    const SHORT_INFO: i32 = 13;
    let room = unsafe { libc::proc_listpids(ALL, 0, std::ptr::null_mut(), 0) }.max(0) as usize / size_of::<i32>() + 64;
    let mut pids = vec![0i32; room];
    let filled = unsafe { libc::proc_listpids(ALL, 0, pids.as_mut_ptr().cast(), (room * size_of::<i32>()) as i32) };
    pids.truncate(filled.max(0) as usize / size_of::<i32>());
    let mut out = Vec::with_capacity(pids.len());
    let mut info = [0u32; 16];
    let size = size_of::<[u32; 16]>() as i32;
    for pid in pids {
        if pid <= 0 {
            continue;
        }
        let read = unsafe { libc::proc_pidinfo(pid, SHORT_INFO, 0, info.as_mut_ptr().cast(), size) };
        if read == size {
            out.push((pid as u32, info[1]));
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn list_pid_ppid() -> Vec<(u32, u32)> {
    let mut out = Vec::with_capacity(256);
    let Ok(entries) = std::fs::read_dir("/proc") else { return out };
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
        // Format: "<pid> (<comm>) <state> <ppid> ..."
        let Some(after_comm) = stat.rsplit_once(") ").map(|(_, rest)| rest) else { continue };
        let mut fields = after_comm.split_whitespace();
        let _state = fields.next();
        if let Some(ppid) = fields.next().and_then(|s| s.parse::<u32>().ok()) {
            out.push((pid, ppid));
        }
    }
    out
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn list_pid_ppid() -> Vec<(u32, u32)> {
    let listed = std::process::Command::new("/bin/ps").args(["-A", "-o", "pid=,ppid="]).stderr(Stdio::null()).output();
    let listed = listed.map(|out| String::from_utf8_lossy(&out.stdout).into_owned()).unwrap_or_default();
    listed
        .lines()
        .filter_map(|line| {
            let mut ids = line.split_whitespace().map(str::parse);
            Some((ids.next()?.ok()?, ids.next()?.ok()?))
        })
        .collect()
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
    /// Its place among those that start, until it says something.
    starts: Option<oneshot::Sender<()>>,
}

/// How many agents start at the same time. Each keeps a core busy until it is up, so with more of them all would be up later,
/// and hold their memory meanwhile.
static STARTS: LazyLock<Starts> = LazyLock::new(|| Starts::new(at_once(), Duration::from_secs(5)));

struct Starts {
    places: Arc<Semaphore>,
    /// One that says nothing for this long gives its place back.
    longest: Duration,
}

/// How far helpers go behind chats: they still get about a third of what a chat gets when both want all of it.
#[cfg(unix)]
const BEHIND: i32 = 5;

fn at_once() -> usize {
    std::thread::available_parallelism().map_or(4, |cores| cores.get()).clamp(4, 16)
}

impl Starts {
    fn new(places: usize, longest: Duration) -> Self {
        Self { places: Arc::new(Semaphore::new(places)), longest }
    }

    async fn start(&self, cmd: &mut Command) -> Result<CliProcess> {
        let place = self.places.clone().acquire_owned().await?;
        let mut cli = CliProcess::start(cmd)?;
        let (starts, is_up) = oneshot::channel();
        cli.starts = Some(starts);
        let longest = self.longest;
        tokio::spawn(async move {
            let _ = timeout(longest, is_up).await;
            drop(place);
        });
        Ok(cli)
    }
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

    /// Starts it as soon as few enough others are starting.
    pub(crate) async fn start_in_turn(cmd: &mut Command) -> Result<Self> {
        STARTS.start(cmd).await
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
        Ok(Self {
            tree,
            child,
            input: Some(input),
            stdout: Some(stdout),
            line: Vec::new(),
            exited: None,
            notes,
            notes_reader,
            starts: None,
        })
    }

    /// What helpers do can wait a little: when the computer is busy, the chats that a person looks at go first. What it starts
    /// from now on goes second too.
    pub(crate) fn goes_second(&self) {
        let Some(id) = self.child.id() else { return };
        #[cfg(unix)]
        // SAFETY: It only takes numbers. The program is ours and not waited for yet, so its id is still its own.
        let went = unsafe { libc::setpriority(libc::PRIO_PROCESS, id as _, BEHIND) } == 0;
        #[cfg(windows)]
        let went = {
            use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, SetPriorityClass};
            // SAFETY: The handle belongs to the child, which outlives this call.
            self.child.raw_handle().is_some_and(|handle| unsafe { SetPriorityClass(handle as _, BELOW_NORMAL_PRIORITY_CLASS) } != 0)
        };
        if !went {
            tracing::debug!("program {id} goes on beside the chats: {}", std::io::Error::last_os_error());
        }
    }

    pub(crate) fn send(&self, text: impl Into<String>) {
        if let Some(input) = &self.input {
            // Fails only when the tool has closed its input, and then its exit says why.
            let _ = input.send(text.into());
        }
    }

    /// The number of the program, as long as it hasn't ended.
    pub(crate) fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// How it ended, such as `exit status: 143`. `None` while it runs.
    pub(crate) fn how_it_ended(&self) -> Option<ExitStatus> {
        self.exited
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
            self.starts = None;
            if self.line.len() >= MAX_LINE {
                bail!("it printed more than {} MB without ending the line", MAX_LINE / 1024 / 1024);
            }
            // Parse directly from the reusable line buffer without reallocating on every stdout line.
            let parsed = serde_json::from_slice::<Value>(self.line.trim_ascii()).ok().or_else(|| {
                let text = String::from_utf8_lossy(&self.line);
                serde_json::from_str::<Value>(text.trim()).ok()
            });
            if let Some(event) = parsed {
                self.line.clear();
                if self.line.capacity() > 64 * 1024 {
                    self.line.shrink_to(16 * 1024);
                }
                return Ok(Some(event));
            }
            note(&self.notes, &self.line);
            self.line.clear();
            if self.line.capacity() > 64 * 1024 {
                self.line.shrink_to(16 * 1024);
            }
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
        let pid = self.child.id();
        let group = pid.map(|pid| format!("-{pid}"));
        let _ = timeout(Duration::from_secs(1), self.child.wait()).await;
        if let Some(group) = group {
            end_one(group);
        }
        if let Some(root) = self.tree.root.take() {
            #[cfg(unix)]
            guard_unregister(root);
            nb_core::started::forget(root);
        }
    }

    /// Ends a tool that would otherwise wait for the next request. What it started for the user stays.
    pub(crate) async fn stop(mut self) {
        self.input = None;
        if timeout(Duration::from_secs(1), self.child.wait()).await.is_err()
            && let Some(pid) = self.child.id()
        {
            end_one(pid.to_string());
        }
        if let Some(root) = self.tree.root.take() {
            #[cfg(unix)]
            guard_unregister(root);
            nb_core::started::forget(root);
        }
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
    async fn helpers_and_what_they_start_go_behind_chats() {
        let nice = async |goes_second: bool| {
            let mut cli = shell("read; echo \"[$(ps -o nice= -p $$), $(bash -c 'ps -o nice= -p $$')]\"");
            if goes_second {
                cli.goes_second();
            }
            cli.send("go\n");
            cli.next().await.unwrap().unwrap()
        };
        let usual = nice(false).await[0].as_i64().unwrap();
        assert_eq!(nice(true).await, serde_json::json!([usual.max(BEHIND.into()), usual.max(BEHIND.into())]));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_a_few_start_at_the_same_time() {
        async fn begin(starts: &Starts, script: &str) -> CliProcess {
            let mut cmd = Command::new("/bin/bash");
            cmd.args(["-c", script]);
            timeout(Duration::from_secs(60), starts.start(&mut cmd)).await.expect("a place gets free").unwrap()
        }
        // Places of their own: other tests start agents at the same time.
        let starts = Starts::new(2, Duration::from_secs(600));
        // They are up at once, stay, and take nobody's place.
        let mut up = Vec::new();
        for _ in 0..4 {
            let mut cli = begin(&starts, "echo '{}'; exec cat").await;
            assert!(cli.next().await.unwrap().is_some());
            up.push(cli);
        }
        // As many as may start say nothing. The next one waits for one of them.
        let mut silent = vec![begin(&starts, "exec cat").await, begin(&starts, "exec cat").await];
        let mut cat = Command::new("/bin/cat");
        assert!(timeout(Duration::from_millis(300), starts.start(&mut cat)).await.is_err(), "all places are taken");
        silent.pop();
        silent.push(begin(&starts, "exec cat").await);

        // But not for ever.
        let starts = Starts::new(1, Duration::from_millis(300));
        let _silent = begin(&starts, "exec cat").await;
        begin(&starts, "exec cat").await;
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
    fn simulate_nb_code_killed(tree: &ProcessTree) {
        if let Some(root) = tree.root {
            use std::io::Write;
            use std::os::unix::process::CommandExt;
            let mut cmd = std::process::Command::new("/bin/sh");
            cmd.args(["-c", SHARED_GUARD]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
            if let Ok(mut guard) = cmd.spawn()
                && let Some(mut stdin) = guard.stdin.take()
            {
                let _ = writeln!(stdin, "+{root}");
                let _ = stdin.flush();
                // Closing stdin mirrors the OS closing pipes when `nbd` is SIGKILLed.
                drop(stdin);
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_ends_when_nb_code_is_killed() {
        let command = nap("300.0627");
        let mut cli = shell(&format!(r#"set -m; {command} & echo '{{"n":1}}'; wait"#));
        assert!(cli.next().await.unwrap().is_some());
        until(|| running(&command)).await;
        // What the system does with the pipes of a killed process.
        simulate_nb_code_killed(&cli.tree);
        until(|| !running(&command)).await;
        assert!(!cli.finish().await.0);
    }

    /// The quit drops what still works at its very end, when nobody is left to insist.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_program_dropped_at_the_very_end_does_not_outlive_nb_code() {
        const QUITS_WITH: &str = "NB_TEST_QUITS_WITH";
        if let Ok(command) = std::env::var(QUITS_WITH) {
            let mut cli = shell(&format!(r#"trap '' TERM; echo '{{"n":1}}'; exec {command}"#));
            assert!(cli.next().await.unwrap().is_some());
            drop(cli);
            std::process::exit(0);
        }
        let command = nap("300.0633");
        let mut nb_code = std::process::Command::new(std::env::current_exe().unwrap());
        nb_code.args(["--exact", "cli_process::tests::a_program_dropped_at_the_very_end_does_not_outlive_nb_code"]);
        assert!(nb_code.env(QUITS_WITH, &command).status().unwrap().success());
        until(|| !running(&command)).await;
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
        simulate_nb_code_killed(&cli.tree);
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
