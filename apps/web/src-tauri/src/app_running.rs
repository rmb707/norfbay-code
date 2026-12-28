//! Notes when the window app is running and when it was asked to end, so an unrequested end is noticed on the next start.
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const SIGN_OF_LIFE: Duration = Duration::from_secs(60);

static WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppRunning {
    pub version: String,
    pub pid: u32,
    pub started_at_ms: i64,
    pub alive_at_ms: i64,
    pub system_start: String,
    pub was_asked_to_end: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct AppEndedLine {
    id: String,
    at: i64,
    started_at: i64,
    pid: u32,
    version: String,
    window: &'static str,
    failed: &'static str,
}

struct State {
    home: PathBuf,
    running: AppRunning,
    last_saved: Instant,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn file(home: &Path) -> PathBuf {
    home.join("desktop-running.json")
}

/// Names the time since the computer was started (same contract as `nb_core::system_start`).
pub fn system_start() -> String {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn sysctlbyname(
                name: *const std::ffi::c_char,
                oldp: *mut std::ffi::c_void,
                oldlenp: *mut usize,
                newp: *mut std::ffi::c_void,
                newlen: usize,
            ) -> i32;
        }
        let mut name = [0u8; 64];
        let mut len = name.len();
        // SAFETY: `sysctlbyname` writes at most `len` bytes into `name` and updates `len`.
        let done = unsafe { sysctlbyname(c"kern.bootsessionuuid".as_ptr(), name.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
        if done == 0 && len > 0 {
            return String::from_utf8_lossy(&name[..len]).trim_end_matches('\0').to_string();
        }
        String::new()
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default().trim().to_string()
    }
    #[cfg(windows)]
    {
        // SAFETY: `GetTickCount64` takes no arguments and cannot fail.
        let on_for = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() } as i64;
        format!("ms:{}", now_ms().saturating_sub(on_for))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        String::new()
    }
}

fn is_same_start(one: &str, other: &str) -> bool {
    if let (Some(a), Some(b)) =
        (one.strip_prefix("ms:").and_then(|s| s.parse::<i64>().ok()), other.strip_prefix("ms:").and_then(|s| s.parse::<i64>().ok()))
    {
        return (a - b).abs() < 30_000;
    }
    one.trim_matches(['\0', '\n', '\r', ' ']) == other.trim_matches(['\0', '\n', '\r', ' '])
}

fn read_last(home: &Path) -> Option<AppRunning> {
    serde_json::from_slice(&std::fs::read(file(home)).ok()?).ok()
}

fn write_atomic(home: &Path, running: &AppRunning) {
    let _ = std::fs::create_dir_all(home);
    let path = file(home);
    let seq = WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = home.join(format!("desktop-running.json.{}.{}.tmp", std::process::id(), seq));
    let Ok(bytes) = serde_json::to_vec_pretty(running) else { return };
    #[cfg(unix)]
    let written = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&tmp).and_then(|mut f| f.write_all(&bytes))
    };
    #[cfg(not(unix))]
    let written = std::fs::write(&tmp, &bytes);
    if written.is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn append_ended(home: &Path, line: &AppEndedLine) {
    let folder = home.join("logs");
    let Ok(text) = serde_json::to_string(line) else { return };
    let _ = std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::OpenOptions::new().create(true).append(true).open(folder.join("window.jsonl")))
        .and_then(|mut f| f.write_all(format!("{text}\n").as_bytes()));
}

fn has_living_owner(last: Option<&AppRunning>, current_start: &str, my_pid: u32, is_pid_alive: impl Fn(u32) -> bool) -> bool {
    let Some(prev) = last else { return false };
    !prev.was_asked_to_end
        && is_same_start(&prev.system_start, current_start)
        && prev.pid > 0
        && prev.pid != my_pid
        && is_pid_alive(prev.pid)
}

fn previous_crash(last: Option<AppRunning>, current_start: &str, is_pid_alive: impl Fn(u32) -> bool) -> Option<AppEndedLine> {
    let last = last?;
    if last.was_asked_to_end || !is_same_start(&last.system_start, current_start) {
        return None;
    }
    if last.pid > 0 && is_pid_alive(last.pid) {
        return None;
    }
    Some(AppEndedLine {
        id: format!("app-{}-{}", last.pid, last.started_at_ms),
        at: last.alive_at_ms,
        started_at: last.started_at_ms,
        pid: last.pid,
        version: last.version,
        window: "app",
        failed: "app_ended",
    })
}

fn is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        if pid > i32::MAX as u32 {
            return false;
        }
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: `pid` is in `1..=i32::MAX`, and signal 0 only checks whether that process exists.
        if unsafe { kill(pid as i32, 0) } == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(1) // EPERM
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        // SAFETY: `OpenProcess` queries process existence; handle is closed before returning.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            // SAFETY: reads thread-local last error from the failed `OpenProcess`.
            return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
        }
        let mut code = 0u32;
        // SAFETY: `handle` is valid and `code` is writable.
        let ok = unsafe { GetExitCodeProcess(handle, &mut code) } != 0;
        // SAFETY: closes the handle opened above.
        unsafe { CloseHandle(handle) };
        ok && code == STILL_ACTIVE as u32
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// Checks how the previous window app ended and claims `desktop-running.json` unless another copy is still alive.
fn start_in(home: &Path, sys: &str, my_pid: u32, is_pid_alive: impl Fn(u32) -> bool) -> Option<State> {
    let last = read_last(home);
    if has_living_owner(last.as_ref(), sys, my_pid, &is_pid_alive) {
        return None;
    }
    if let Some(ended) = previous_crash(last, sys, &is_pid_alive) {
        append_ended(home, &ended);
    }
    let now = now_ms();
    let running = AppRunning {
        version: VERSION.into(),
        pid: my_pid,
        started_at_ms: now,
        alive_at_ms: now,
        system_start: sys.into(),
        was_asked_to_end: false,
    };
    write_atomic(home, &running);
    Some(State { home: home.to_path_buf(), running, last_saved: Instant::now() })
}

/// Checks how the previous window app ended, records the new run, and listens for termination signals.
/// Must be called only once this instance is known to stay (in `setup`, after single-instance checks).
pub fn start(home: PathBuf) {
    let sys = system_start();
    let Some(state) = start_in(&home, &sys, std::process::id(), is_alive) else {
        return;
    };
    let _ = STATE.set(Mutex::new(state));
    install_signal_handlers();
}

fn heartbeat_in(state: &Mutex<State>, min_interval: Duration) {
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    if guard.running.was_asked_to_end || guard.last_saved.elapsed() < min_interval {
        return;
    }
    guard.running.alive_at_ms = now_ms();
    guard.last_saved = Instant::now();
    // Hold the lock across the write so a concurrent `asked_to_end` can never be overwritten by an older copy.
    write_atomic(&guard.home, &guard.running);
}

fn asked_to_end_in(state: &Mutex<State>) {
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    if guard.running.was_asked_to_end {
        return;
    }
    guard.running.was_asked_to_end = true;
    guard.running.alive_at_ms = now_ms();
    // Hold the lock across the write so `heartbeat` cannot land an older `was_asked_to_end: false` after this.
    write_atomic(&guard.home, &guard.running);
}

/// Updates `alive_at_ms` every minute while the window app is alive.
pub fn heartbeat() {
    if let Some(state) = STATE.get() {
        heartbeat_in(state, SIGN_OF_LIFE);
    }
}

/// Marks this run as asked to end (Quit, update, SIGTERM/SIGINT/SIGHUP).
pub fn asked_to_end() {
    if let Some(state) = STATE.get() {
        asked_to_end_in(state);
    }
}

#[cfg(unix)]
fn install_signal_handlers() {
    use std::sync::atomic::AtomicI32;
    static PIPE_WR: AtomicI32 = AtomicI32::new(-1);

    unsafe extern "C" {
        fn pipe(fds: *mut i32) -> i32;
        fn read(fd: i32, buf: *mut u8, count: usize) -> isize;
        fn write(fd: i32, buf: *const u8, count: usize) -> isize;
        fn close(fd: i32) -> i32;
        fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
        fn _exit(status: i32) -> !;
    }

    extern "C" fn on_signal(_sig: i32) {
        let fd = PIPE_WR.load(Ordering::Relaxed);
        if fd >= 0 {
            let b = [1u8];
            // SAFETY: `write` to a pipe is async-signal-safe.
            let _ = unsafe { write(fd, b.as_ptr(), 1) };
        }
    }

    let mut fds = [-1i32; 2];
    // SAFETY: `fds` has space for two file descriptors.
    if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
        return;
    }
    PIPE_WR.store(fds[1], Ordering::Relaxed);
    let rd = fds[0];
    // SIGHUP=1, SIGINT=2, SIGTERM=15 on both macOS and Linux.
    for sig in [1, 2, 15] {
        // SAFETY: `on_signal` only calls async-signal-safe `write`.
        unsafe { signal(sig, on_signal) };
    }
    std::thread::spawn(move || {
        let mut buf = [0u8; 1];
        loop {
            // SAFETY: `rd` is owned by this thread and `buf` is 1 byte.
            let n = unsafe { read(rd, buf.as_mut_ptr(), 1) };
            if n == 1 {
                let _ = unsafe { close(rd) };
                asked_to_end();
                // SAFETY: `_exit` ends immediately without running atexit/UI library destructors on a side thread.
                unsafe { _exit(0) };
            }
            if n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(4) {
                // EINTR: interrupted before a byte arrived; keep waiting.
                continue;
            }
            // EOF or read error: do not kill the running app.
            let _ = unsafe { close(rd) };
            return;
        }
    });
}

#[cfg(not(unix))]
fn install_signal_handlers() {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    fn sample() -> AppRunning {
        AppRunning {
            version: "0.16.1".into(),
            pid: 99999,
            started_at_ms: 1_800_000_000_000,
            alive_at_ms: 1_800_000_060_000,
            system_start: "boot-one".into(),
            was_asked_to_end: false,
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("nb-app-running-{tag}-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn killed_hard_records_once_while_quit_update_and_reboot_do_not() {
        let killed = previous_crash(Some(sample()), "boot-one", |_| false).unwrap();
        assert_eq!(
            (killed.id.as_str(), killed.failed, killed.pid, killed.at),
            ("app-99999-1800000000000", "app_ended", 99999, 1_800_000_060_000)
        );
        // Still running -> not a crash.
        assert!(previous_crash(Some(sample()), "boot-one", |_| true).is_none());
        // Normal quit or update (was_asked_to_end = true) -> not a crash.
        assert!(previous_crash(Some(AppRunning { was_asked_to_end: true, ..sample() }), "boot-one", |_| false).is_none());
        // Computer restarted (different system_start) -> no crash entry of the app.
        assert!(previous_crash(Some(sample()), "boot-two", |_| false).is_none());
        // No prior note -> not a crash.
        assert!(previous_crash(None, "boot-one", |_| false).is_none());
    }

    #[test]
    fn is_alive_detects_running_and_exited_processes() {
        assert!(is_alive(std::process::id()), "current process must be detected as alive on all platforms");
        assert!(!is_alive(0));
        #[cfg(unix)]
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        #[cfg(windows)]
        let mut child = std::process::Command::new("cmd").args(["/C", "exit", "0"]).spawn().unwrap();
        let dead_pid = child.id();
        let _ = child.wait().unwrap();
        assert!(!is_alive(dead_pid), "exited child process must not be detected as alive");
    }

    #[test]
    fn second_instance_does_not_overwrite_living_app_note() {
        let dir = temp_dir("second-instance");
        let first_pid = 4242;
        let second_pid = 4343;
        let first_state = start_in(&dir, "boot-one", first_pid, |_| false).unwrap();
        assert_eq!(first_state.running.pid, first_pid);

        // Second copy starts while first_pid is alive: must NOT overwrite desktop-running.json or log a crash.
        let second = start_in(&dir, "boot-one", second_pid, |p| p == first_pid);
        assert!(second.is_none(), "second copy must not claim desktop-running.json while first is alive");
        let on_disk = read_last(&dir).unwrap();
        assert_eq!(on_disk.pid, first_pid);
        assert!(!on_disk.was_asked_to_end);
        assert!(!dir.join("logs/window.jsonl").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn heartbeat_never_undoes_asked_to_end() {
        let dir = temp_dir("heartbeat-race");
        for _ in 0..40 {
            let state = Arc::new(Mutex::new(start_in(&dir, "boot-one", 5555, |_| false).unwrap()));
            let barrier = Arc::new(Barrier::new(2));
            let s1 = state.clone();
            let b1 = barrier.clone();
            let t1 = std::thread::spawn(move || {
                b1.wait();
                for _ in 0..25 {
                    heartbeat_in(&s1, Duration::ZERO);
                }
            });
            let s2 = state.clone();
            let b2 = barrier.clone();
            let t2 = std::thread::spawn(move || {
                b2.wait();
                asked_to_end_in(&s2);
            });
            t1.join().unwrap();
            t2.join().unwrap();
            // Even a subsequent heartbeat must leave was_asked_to_end = true on disk.
            heartbeat_in(&state, Duration::ZERO);
            let on_disk = read_last(&dir).unwrap();
            assert!(on_disk.was_asked_to_end, "heartbeat overwrote asked_to_end on disk");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
