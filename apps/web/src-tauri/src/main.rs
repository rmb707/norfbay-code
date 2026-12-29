#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_running;
mod background;
mod drag_out;
#[cfg(not(target_os = "macos"))]
mod first_page;
mod menu_bar;
mod notifications;
#[cfg(any(target_os = "macos", test))]
mod picture;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder};
use tauri::{Manager, WebviewUrl};

fn daemon_port() -> u16 {
    std::env::var("NB_CODE_PORT").ok().and_then(|s| s.trim().parse::<u16>().ok()).unwrap_or(7337)
}

fn daemon_alive() -> bool {
    let addr = format!("127.0.0.1:{}", daemon_port());
    addr.parse().ok().and_then(|sa| TcpStream::connect_timeout(&sa, Duration::from_millis(180)).ok()).is_some()
}

/// NB Code's folder, found the same way as in the daemon.
fn nb_home() -> PathBuf {
    match std::env::var("NB_CODE_HOME") {
        Ok(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
        _ => {
            #[cfg(windows)]
            let base = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
            #[cfg(not(windows))]
            let base = std::env::var("HOME").unwrap_or_default();
            PathBuf::from(base).join(".nb-code")
        }
    }
}

/// Without this, Windows opens a console window for every program that this app starts.
#[cfg(windows)]
fn without_console(command: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
}

fn daemon_bin_name() -> &'static str {
    if cfg!(windows) { "nbd.exe" } else { "nbd" }
}

/// Whether an update is replacing the daemon right now, so that this app doesn't start the old one again.
fn swap_in_progress() -> bool {
    std::fs::read_to_string(nb_home().join("swap.lock")).is_ok_and(|pid| is_update(pid.trim()))
}

/// A power cut during an update leaves the lock behind, and its number may belong to any other program by now.
fn is_update(pid: &str) -> bool {
    #[cfg(unix)]
    {
        let command =
            Command::new("/bin/ps").args(["-ww", "-o", "command=", "-p", pid]).stdin(Stdio::null()).stderr(Stdio::null()).output();
        command.is_ok_and(|out| {
            let command = String::from_utf8_lossy(&out.stdout);
            ["safe-swap.sh", "nb-code-update"].iter().any(|script| command.contains(script))
        })
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn rich_shell_path() -> String {
    #[cfg(unix)]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        let existing = std::env::var("PATH").unwrap_or_default();
        let base = format!(
            "{home}/.local/bin:{home}/.cargo/bin:/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:{home}/.bun/bin:/usr/bin:/bin:/usr/sbin:/sbin"
        );
        if existing.is_empty() { base } else { format!("{base}:{existing}") }
    }
    #[cfg(windows)]
    {
        let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_else(|_| ".".into());
        let home_path = PathBuf::from(home);
        let mut dirs = vec![home_path.join(".local").join("bin"), home_path.join(".cargo").join("bin"), home_path.join(".bun").join("bin")];
        if let Some(existing) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&existing));
        }
        std::env::join_paths(dirs).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

/// When a web build was made. ISO times sort as text; no build file sorts first.
fn built_at(dist: &std::path::Path) -> String {
    std::fs::read_to_string(dist.join("nb-build.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|build| build["built_at"].as_str().map(String::from))
        .unwrap_or_default()
}

fn bundled_daemon_paths() -> Option<(PathBuf, PathBuf)> {
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let bin = exe_dir.join(daemon_bin_name());
    if !bin.is_file() {
        return None;
    }
    let dist = exe_dir.join(if cfg!(target_os = "macos") {
        "../Resources/dist"
    } else if cfg!(windows) {
        "dist"
    } else {
        "../lib/NB Code/dist"
    });
    dist.join("index.html").is_file().then_some((bin, dist))
}

/// The daemon inside this app, when it is newer than the one an update left in NB Code's folder. That is
/// so after someone put a newer app in place by hand.
fn newer_bundled_daemon(installed_dist: &std::path::Path) -> Option<(PathBuf, PathBuf)> {
    let (bin, dist) = bundled_daemon_paths()?;
    let is_newer = built_at(&dist) > built_at(installed_dist);
    is_newer.then_some((bin, dist))
}

fn resolve_daemon_bundle() -> Option<(PathBuf, PathBuf)> {
    let bin_name = daemon_bin_name();
    let releases = nb_home().join("releases");
    let (release_bin, release_dist) = (releases.join("current").join(bin_name), releases.join("current/dist"));
    if release_bin.is_file() && release_dist.join("index.html").is_file() {
        return newer_bundled_daemon(&release_dist).or(Some((release_bin, release_dist)));
    }
    let (lkg_bin, lkg_dist) = (releases.join("previous").join(bin_name), releases.join("previous/dist"));
    if lkg_bin.is_file() && lkg_dist.join("index.html").is_file() {
        return Some((lkg_bin, lkg_dist));
    }
    if let Ok(repo) = std::env::var("NB_CODE_REPO_ROOT").map(PathBuf::from) {
        for bin in [repo.join("target/release").join(bin_name), repo.join("target/debug").join(bin_name)] {
            if bin.is_file() {
                return Some((bin, repo.join("apps/web/dist")));
            }
        }
    }
    bundled_daemon_paths()
}

fn open_daemon_log() -> std::io::Result<std::fs::File> {
    let folder = nb_home().join("logs");
    std::fs::create_dir_all(&folder)?;
    std::fs::OpenOptions::new().create(true).append(true).open(folder.join("nbd.log"))
}

fn append_daemon_log(line: &str) {
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if let Ok(mut f) = open_daemon_log() {
        let _ = writeln!(f, "[nb-code-desktop ts={ts}] {line}");
    }
}

#[cfg(any(target_os = "macos", test))]
fn parse_pgrep_first_pid(raw: &str) -> Option<u32> {
    raw.lines().filter_map(|line| line.trim().parse::<u32>().ok()).find(|&pid| pid > 0)
}

/// Parses POSIX/macOS `ps -o etime=` (`[[dd-]hh:]mm:ss`) into elapsed seconds.
#[cfg(any(target_os = "macos", test))]
fn parse_ps_etime_secs(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let (days, rest) = match s.split_once('-') {
        Some((d, r)) => (d.trim().parse::<u64>().ok()?, r.trim()),
        None => (0u64, s),
    };
    let parts: Vec<u64> = rest.split(':').map(|p| p.trim().parse::<u64>().ok()).collect::<Option<Vec<_>>>()?;
    let hms = match parts.as_slice() {
        [mm, ss] => mm.checked_mul(60)?.checked_add(*ss)?,
        [hh, mm, ss] => hh.checked_mul(3600)?.checked_add(mm.checked_mul(60)?)?.checked_add(*ss)?,
        _ => return None,
    };
    days.checked_mul(86_400)?.checked_add(hms)
}

#[cfg(target_os = "macos")]
fn current_windowserver_pid() -> Option<u32> {
    let out = Command::new("/usr/bin/pgrep").args(["-x", "WindowServer"]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_pgrep_first_pid(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(not(target_os = "macos"))]
fn current_windowserver_pid() -> Option<u32> {
    None
}

#[cfg(target_os = "macos")]
fn process_elapsed_secs(pid: u32) -> Option<u64> {
    let out =
        Command::new("/bin/ps").args(["-p", &pid.to_string(), "-o", "etime="]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_ps_etime_secs(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(not(target_os = "macos"))]
fn process_elapsed_secs(_pid: u32) -> Option<u64> {
    None
}

#[cfg(target_os = "macos")]
fn listening_pids_on_port(port: u16) -> Vec<u32> {
    let Ok(out) = Command::new("/usr/sbin/lsof")
        .args(["-tiTCP:".to_string() + &port.to_string(), "-sTCP:LISTEN".to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().parse::<u32>().ok()).filter(|&pid| pid > 0).collect()
}

#[cfg(not(target_os = "macos"))]
fn listening_pids_on_port(_port: u16) -> Vec<u32> {
    Vec::new()
}

#[cfg(target_os = "macos")]
fn is_nbd_process(pid: u32) -> bool {
    let Ok(out) = Command::new("/bin/ps").args(["-p", &pid.to_string(), "-o", "comm="]).stdin(Stdio::null()).stderr(Stdio::null()).output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let comm = String::from_utf8_lossy(&out.stdout).trim().to_string();
    comm == "nbd" || comm.ends_with("/nbd")
}

#[cfg(target_os = "macos")]
fn pid_is_alive(pid: u32) -> bool {
    Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn decode_http_response_body(raw: &[u8]) -> Option<Vec<u8>> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let headers = std::str::from_utf8(&raw[..split]).ok()?;
    let body = &raw[split + 4..];
    let is_chunked = headers.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    if !is_chunked {
        return Some(body.to_vec());
    }
    let mut out = Vec::new();
    let mut rest = body;
    loop {
        let crlf = rest.windows(2).position(|w| w == b"\r\n")?;
        let size_line = std::str::from_utf8(&rest[..crlf]).ok()?;
        let size_hex = size_line.split(';').next()?.trim();
        let size = usize::from_str_radix(size_hex, 16).ok()?;
        rest = &rest[crlf + 2..];
        if size == 0 {
            break;
        }
        if rest.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
    Some(out)
}

/// The key the daemon keeps for this computer's own programs (`nb_core::access_key`).
fn access_key() -> Option<String> {
    let raw = std::fs::read(nb_home().join("access-key.json")).ok()?;
    let key: String = serde_json::from_slice(&raw).ok()?;
    (key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())).then_some(key)
}

/// Gives NB Code's own window the key before any script runs, and only on its own origin.
fn window_init_script(origin: &str, key: Option<&str>) -> String {
    let mut script = String::from("window.__nbShowsNotices = true;");
    if let Some(key) = key {
        let origin = serde_json::json!(origin);
        let key = serde_json::json!(key);
        script.push_str(&format!(
            "if (self === top && self.origin === {origin}) Object.defineProperty(self, '__nbKey', {{ value: {key} }});"
        ));
    }
    script
}

fn http_local_request(port: u16, method: &str, path: &str, json_body: Option<&str>, timeout: Duration) -> Option<serde_json::Value> {
    let addr = format!("127.0.0.1:{port}").parse().ok()?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(250)).ok()?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let key_header = access_key().map(|key| format!("X-NB-Key: {key}\r\n")).unwrap_or_default();
    let body_bytes = json_body.unwrap_or("").as_bytes();
    let req = if json_body.is_some() {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{key_header}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body_bytes.len()
        )
    } else {
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{key_header}Connection: close\r\n\r\n")
    };
    stream.write_all(req.as_bytes()).ok()?;
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).ok()?;
    }
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let body = decode_http_response_body(&raw)?;
    serde_json::from_slice(&body).ok()
}

#[derive(Debug, Default, Clone)]
struct DaemonHealth {
    pid: Option<u32>,
    boot_windowserver_pid: Option<u32>,
    sec_trust_fault_count: u64,
    aqua_needs_respawn: bool,
    aqua_reason: Option<String>,
}

fn fetch_daemon_health(port: u16) -> Option<DaemonHealth> {
    let val = http_local_request(port, "GET", "/api/health", None, Duration::from_millis(800))?;
    let pid = val.get("pid").and_then(|v| v.as_u64()).map(|n| n as u32);
    let aqua = val.get("aqua_session");
    let boot_windowserver_pid = aqua.and_then(|a| a.get("boot_windowserver_pid")).and_then(|v| v.as_u64()).map(|n| n as u32);
    let sec_trust_fault_count = aqua.and_then(|a| a.get("sec_trust_fault_count")).and_then(|v| v.as_u64()).unwrap_or(0);
    let aqua_needs_respawn = aqua.and_then(|a| a.get("needs_respawn")).and_then(|v| v.as_bool()).unwrap_or(false);
    let aqua_reason = aqua.and_then(|a| a.get("reason")).and_then(|v| v.as_str()).map(|s| s.to_string());
    Some(DaemonHealth { pid, boot_windowserver_pid, sec_trust_fault_count, aqua_needs_respawn, aqua_reason })
}

#[derive(Debug, Clone)]
struct RespawnCheckInput {
    health: DaemonHealth,
    current_ws_pid: Option<u32>,
    nbd_elapsed_secs: Option<u64>,
    ws_elapsed_secs: Option<u64>,
}

/// Pure decision function determining whether a running `nbd` must be respawned
/// into `NB Code.app`'s live macOS Aqua session.
fn evaluate_respawn_decision(input: &RespawnCheckInput) -> Option<String> {
    if input.health.aqua_needs_respawn || input.health.sec_trust_fault_count > 0 {
        return Some(input.health.aqua_reason.clone().unwrap_or_else(|| {
            format!("daemon reported OSStatus -26276 / SecTrust fault (count={})", input.health.sec_trust_fault_count)
        }));
    }
    if let (Some(boot_ws), Some(cur_ws)) = (input.health.boot_windowserver_pid, input.current_ws_pid)
        && boot_ws != cur_ws
    {
        return Some(format!("running nbd boot WindowServer PID {boot_ws} != live WindowServer PID {cur_ws}"));
    }
    // Fallback for older nbd binaries (or missing boot_windowserver_pid): compare process uptimes.
    // A 2s margin avoids sub-second rounding noise when WindowServer and nbd start together.
    if let (Some(nbd_et), Some(ws_et)) = (input.nbd_elapsed_secs, input.ws_elapsed_secs)
        && nbd_et > ws_et.saturating_add(2)
    {
        let ws_label = input.current_ws_pid.map(|p| p.to_string()).unwrap_or_else(|| "unknown".into());
        return Some(format!("running nbd (uptime {nbd_et}s) predates live WindowServer PID {ws_label} (uptime {ws_et}s)"));
    }
    None
}

/// Anti-thrash guard preventing repeated kill/respawn loops while still allowing
/// immediate self-heal whenever WindowServer restarts with a fresh PID.
struct RespawnGuard {
    last_ws_pid: Option<u32>,
    recent_respawns: Vec<Instant>,
}

impl RespawnGuard {
    const COOLDOWN: Duration = Duration::from_secs(20);
    const WINDOW: Duration = Duration::from_secs(300);
    const MAX_PER_WINDOW: usize = 3;

    fn new() -> Self {
        Self { last_ws_pid: None, recent_respawns: Vec::new() }
    }

    fn allow_respawn(&mut self, current_ws_pid: Option<u32>, now: Instant) -> bool {
        if current_ws_pid.is_some() && current_ws_pid != self.last_ws_pid {
            self.recent_respawns.clear();
            self.last_ws_pid = current_ws_pid;
        }
        self.recent_respawns.retain(|&at| now.saturating_duration_since(at) < Self::WINDOW);
        if let Some(&last) = self.recent_respawns.last()
            && now.saturating_duration_since(last) < Self::COOLDOWN
        {
            return false;
        }
        self.recent_respawns.len() < Self::MAX_PER_WINDOW
    }

    fn record_respawn(&mut self, current_ws_pid: Option<u32>, now: Instant) {
        self.last_ws_pid = current_ws_pid;
        self.recent_respawns.push(now);
    }
}

/// The process number of the daemon it has started.
fn spawn_daemon_in_live_aqua() -> Option<u32> {
    let (bin, dist) = resolve_daemon_bundle()?;

    let log_out = open_daemon_log().map(Stdio::from).unwrap_or_else(|_| Stdio::null());
    let log_err = open_daemon_log().map(Stdio::from).unwrap_or_else(|_| Stdio::null());

    let bind = format!("127.0.0.1:{}", daemon_port());
    let mut cmd = Command::new(bin);
    cmd.env("PATH", rich_shell_path())
        .env("NB_CODE_WEB_DIST", dist)
        .env("NB_CODE_BIND", bind)
        .env("NB_CODE_ROLE", "live")
        .stdin(Stdio::null())
        .stdout(log_out)
        .stderr(log_err);
    if let Some(ws_pid) = current_windowserver_pid() {
        cmd.env("NB_CODE_WINDOWSERVER_PID", ws_pid.to_string());
    }
    #[cfg(windows)]
    without_console(&mut cmd);
    let mut daemon = match cmd.spawn() {
        Ok(daemon) => daemon,
        Err(problem) => {
            append_daemon_log(&format!("The daemon could not be started: {problem}"));
            return None;
        }
    };

    // The window that opens after this shows an empty page when nothing answers yet, and has no key when that isn't made
    // yet. A slow computer needs a while when it starts.
    let longest = if cfg!(target_os = "macos") { 45 } else { 600 };
    for _ in 0..longest {
        if daemon_alive() || !matches!(daemon.try_wait(), Ok(None)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Some(daemon.id())
}

/// What an update calls the new app with, see `start_for_update`. It is only there when Info.plist has `NBStartsDaemon`.
#[cfg(target_os = "macos")]
const START_DAEMON: &str = "--start-daemon";

/// Starts the daemon for an update, tells it which process that is, and ends without a window.
///
/// macOS counts what a program starts as part of the app that is at its beginning. An update runs under the daemon that it
/// replaces, so a daemon it started itself would still belong to the app from before. macOS doesn't know that one any more
/// and keeps everything from the local network, whatever the person allowed.
#[cfg(target_os = "macos")]
fn start_for_update() {
    let Some(pid) = spawn_daemon_in_live_aqua() else { return };
    let (note, place) = (nb_home().join("started-daemon.new"), nb_home().join("started-daemon"));
    if let Err(problem) = std::fs::write(&note, pid.to_string()).and_then(|()| std::fs::rename(&note, &place)) {
        append_daemon_log(&format!("The update could not be told that the daemon runs: {problem}"));
    }
}

#[cfg(target_os = "macos")]
fn stop_stale_nbd_on_port(port: u16, hinted_pid: Option<u32>) -> bool {
    let mut pids = listening_pids_on_port(port);
    if let Some(p) = hinted_pid
        && !pids.contains(&p)
    {
        pids.push(p);
    }
    let nbd_pids: Vec<u32> = pids.into_iter().filter(|&p| is_nbd_process(p)).collect();
    if nbd_pids.is_empty() {
        return !daemon_alive();
    }

    for &pid in &nbd_pids {
        let _ = Command::new("/bin/kill")
            .args(["-TERM", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    for _ in 0..50 {
        let any_alive = nbd_pids.iter().any(|&p| pid_is_alive(p));
        let port_busy = !listening_pids_on_port(port).is_empty();
        if !any_alive && !port_busy {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    for &pid in &nbd_pids {
        if pid_is_alive(pid) {
            let _ = Command::new("/bin/kill")
                .args(["-KILL", &pid.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    for _ in 0..25 {
        if listening_pids_on_port(port).is_empty() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    listening_pids_on_port(port).is_empty()
}

/// Only on a Mac can the daemon lose the session it needs.
#[cfg(not(target_os = "macos"))]
fn stop_stale_nbd_on_port(_port: u16, _hinted_pid: Option<u32>) -> bool {
    !daemon_alive()
}

fn respawn_daemon_into_live_aqua(port: u16, nbd_pid: Option<u32>, reason: &str) -> bool {
    if swap_in_progress() {
        return false;
    }
    append_daemon_log(&format!(
        "Aqua session self-heal triggered: {reason} (stale_nbd_pid={nbd_pid:?}). Checkpointing active runs & respawning nbd into live Aqua session…"
    ));

    // Best-effort checkpoint so active chats & subagent lanes auto-resume cleanly right after respawn.
    if let Ok(payload) = serde_json::to_string(&serde_json::json!({ "reason": reason })) {
        let _ = http_local_request(port, "POST", "/api/system/prepare-aqua-respawn", Some(&payload), Duration::from_millis(2500));
    }

    if !stop_stale_nbd_on_port(port, nbd_pid) {
        append_daemon_log(&format!("Aqua session self-heal aborted: port :{port} did not release cleanly"));
        return false;
    }

    spawn_daemon_in_live_aqua();
    if daemon_alive() {
        let fresh_pid = fetch_daemon_health(port).and_then(|h| h.pid);
        append_daemon_log(&format!(
            "Aqua session self-heal succeeded: fresh nbd running in live Aqua session (pid={fresh_pid:?}, windowserver_pid={:?})",
            current_windowserver_pid()
        ));
        true
    } else {
        append_daemon_log("Aqua session self-heal warning: spawned nbd not yet listening on port");
        false
    }
}

fn ensure_daemon_running(guard: &mut RespawnGuard) {
    if swap_in_progress() {
        return;
    }
    let port = daemon_port();
    if !daemon_alive() {
        spawn_daemon_in_live_aqua();
        return;
    }

    let current_ws_pid = current_windowserver_pid();
    let health = fetch_daemon_health(port).unwrap_or_default();
    let nbd_pid = health.pid.or_else(|| listening_pids_on_port(port).into_iter().next());
    let nbd_elapsed_secs = nbd_pid.and_then(process_elapsed_secs);
    let ws_elapsed_secs = current_ws_pid.and_then(process_elapsed_secs);

    let check = RespawnCheckInput { health, current_ws_pid, nbd_elapsed_secs, ws_elapsed_secs };
    if let Some(reason) = evaluate_respawn_decision(&check) {
        let now = Instant::now();
        if guard.allow_respawn(current_ws_pid, now) {
            guard.record_respawn(current_ws_pid, now);
            let _ = respawn_daemon_into_live_aqua(port, nbd_pid, &reason);
        } else {
            append_daemon_log(&format!("Aqua session self-heal throttled by cooldown/cap (reason: {reason})"));
        }
    }
}

const ZOOM_MIN: f64 = 0.5;
const ZOOM_MAX: f64 = 3.0;

struct ZoomState(Arc<Mutex<f64>>);

fn clamp_zoom(factor: f64) -> f64 {
    ((factor * 20.0).round() / 20.0).clamp(ZOOM_MIN, ZOOM_MAX)
}

fn zoom_file_path() -> PathBuf {
    nb_home().join("ui-zoom.txt")
}

fn load_saved_zoom() -> f64 {
    std::fs::read_to_string(zoom_file_path()).ok().and_then(|s| s.trim().parse::<f64>().ok()).map(clamp_zoom).unwrap_or(1.0)
}

fn save_zoom(factor: f64) {
    let path = zoom_file_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, format!("{factor:.2}"));
}

fn apply_zoom(app: &tauri::AppHandle, factor: f64) -> f64 {
    let clamped = clamp_zoom(factor);
    save_zoom(clamped);
    for win in app.webview_windows().values() {
        let _ = win.set_zoom(clamped);
        let _ = win.eval(format!(
            "document.documentElement.style.zoom = ''; document.documentElement.style.removeProperty('--nb-zoom'); window.__nbNativeZoom = {clamped:.2}; window.__nbNativeZoomEnabled = true; window.dispatchEvent(new CustomEvent('nb-zoom', {{ detail: {clamped:.2} }}));"
        ));
    }
    clamped
}

#[tauri::command]
fn set_native_zoom(app: tauri::AppHandle, state: tauri::State<'_, ZoomState>, factor: f64) -> f64 {
    let next = clamp_zoom(factor);
    if let Ok(mut z) = state.0.lock() {
        *z = next;
    }
    apply_zoom(&app, next)
}

/// `scale` is how many screen pixels one point of the window has.
fn dispatch_native_drag_drop<F: FnOnce(&str)>(ev: &tauri::DragDropEvent, scale: f64, eval_js: F) {
    if drag_out::is_active() {
        return;
    }
    let point = |at: &tauri::PhysicalPosition<f64>| format!("x: {:.1}, y: {:.1}", at.x / scale, at.y / scale);
    match ev {
        tauri::DragDropEvent::Enter { paths, .. } => {
            let count = paths.len();
            eval_js(&format!(
                "window.dispatchEvent(new CustomEvent('nb-native-drag-state', {{ detail: {{ active: true, count: {count} }} }}));"
            ));
        }
        tauri::DragDropEvent::Over { position } => {
            let at = point(position);
            eval_js(&format!("window.dispatchEvent(new CustomEvent('nb-native-drag-state', {{ detail: {{ active: true, {at} }} }}));"));
        }
        tauri::DragDropEvent::Leave => {
            eval_js("window.dispatchEvent(new CustomEvent('nb-native-drag-state', { detail: { active: false, count: 0 } }));");
        }
        tauri::DragDropEvent::Drop { paths, position } => {
            let at = point(position);
            let path_strs: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            if let Ok(payload) = serde_json::to_string(&path_strs) {
                eval_js(&format!(
                    "window.dispatchEvent(new CustomEvent('nb-native-drag-state', {{ detail: {{ active: false, count: 0 }} }})); window.dispatchEvent(new CustomEvent('nb-native-file-drop', {{ detail: {{ paths: {payload}, {at} }} }}));"
                ));
            }
        }
        _ => {}
    }
}

fn parse_keep_awake_json(raw: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| v.get("harness")?.get("keep_awake_while_open")?.as_bool())
        .unwrap_or(true)
}

fn read_keep_awake_setting() -> bool {
    std::fs::read_to_string(nb_home().join("settings.json")).map(|s| parse_keep_awake_json(&s)).unwrap_or(false)
}

struct KeepAwakeGuard {
    #[cfg(not(target_os = "windows"))]
    child: Option<std::process::Child>,
    #[cfg(target_os = "linux")]
    stdin_hold: Option<std::process::ChildStdin>,
    #[cfg(target_os = "windows")]
    stop: Option<std::sync::mpsc::Sender<()>>,
    #[cfg(target_os = "windows")]
    worker: Option<std::thread::JoinHandle<()>>,
}

impl KeepAwakeGuard {
    fn new() -> Self {
        Self {
            #[cfg(not(target_os = "windows"))]
            child: None,
            #[cfg(target_os = "linux")]
            stdin_hold: None,
            #[cfg(target_os = "windows")]
            stop: None,
            #[cfg(target_os = "windows")]
            worker: None,
        }
    }

    #[cfg(target_os = "macos")]
    fn sync(&mut self, enabled: bool) {
        if let Some(ref mut c) = self.child
            && matches!(c.try_wait(), Ok(Some(_)) | Err(_))
        {
            self.child = None;
        }
        if enabled {
            if self.child.is_none() {
                let own_pid = std::process::id().to_string();
                match Command::new("/usr/bin/caffeinate")
                    .args(["-d", "-i", "-w", &own_pid])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(child) => {
                        append_daemon_log(&format!("Keep-awake enabled (caffeinate pid={} watching app pid={own_pid})", child.id()));
                        self.child = Some(child);
                    }
                    Err(e) => {
                        append_daemon_log(&format!("Keep-awake warning: failed starting caffeinate: {e}"));
                    }
                }
            }
        } else if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
            append_daemon_log("Keep-awake disabled (caffeinate stopped)");
        }
    }

    #[cfg(target_os = "linux")]
    fn sync(&mut self, enabled: bool) {
        if let Some(ref mut c) = self.child
            && matches!(c.try_wait(), Ok(Some(_)) | Err(_))
        {
            self.child = None;
            self.stdin_hold = None;
        }
        if enabled {
            if self.child.is_none() {
                match Command::new("systemd-inhibit")
                    .args(["--what=sleep:idle", "--who=NB Code", "--why=NB Code is open", "--mode=block", "cat"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(mut child) => {
                        let stdin_hold = child.stdin.take();
                        append_daemon_log(&format!("Keep-awake enabled (systemd-inhibit pid={})", child.id()));
                        self.stdin_hold = stdin_hold;
                        self.child = Some(child);
                    }
                    Err(e) => {
                        append_daemon_log(&format!("Keep-awake warning: failed starting systemd-inhibit: {e}"));
                    }
                }
            }
        } else if let Some(mut c) = self.child.take() {
            drop(self.stdin_hold.take());
            let _ = c.kill();
            let _ = c.wait();
            append_daemon_log("Keep-awake disabled (systemd-inhibit stopped)");
        }
    }

    #[cfg(target_os = "windows")]
    fn sync(&mut self, enabled: bool) {
        use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
        if self.worker.as_ref().is_some_and(|w| w.is_finished()) {
            self.stop = None;
            if let Some(w) = self.worker.take() {
                let _ = w.join();
            }
        }
        if enabled {
            if self.worker.is_none() {
                let (tx, rx) = std::sync::mpsc::channel::<()>();
                match std::thread::Builder::new().name("nb-desktop-keep-awake".into()).spawn(move || {
                    // SAFETY: `SetThreadExecutionState` is scoped to this thread.
                    unsafe {
                        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
                    }
                    let _ = rx.recv();
                    unsafe {
                        SetThreadExecutionState(ES_CONTINUOUS);
                    }
                }) {
                    Ok(worker) => {
                        self.stop = Some(tx);
                        self.worker = Some(worker);
                        append_daemon_log("Keep-awake enabled (Windows SetThreadExecutionState)");
                    }
                    Err(e) => append_daemon_log(&format!("Keep-awake warning: failed starting Windows keep-awake thread: {e}")),
                }
            }
        } else if let Some(tx) = self.stop.take() {
            drop(tx);
            if let Some(w) = self.worker.take() {
                let _ = w.join();
            }
            append_daemon_log("Keep-awake disabled (Windows SetThreadExecutionState cleared)");
        }
    }
}

impl Drop for KeepAwakeGuard {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        drop(self.stdin_hold.take());
        #[cfg(not(target_os = "windows"))]
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        #[cfg(target_os = "windows")]
        {
            drop(self.stop.take());
            if let Some(w) = self.worker.take() {
                let _ = w.join();
            }
        }
    }
}

fn open_external_url(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = Command::new("/usr/bin/open").arg(url).status();
    #[cfg(target_os = "linux")]
    let _ = Command::new("xdg-open").arg(url).status();
    #[cfg(target_os = "windows")]
    let _ = Command::new("rundll32.exe").args(["url.dll,FileProtocolHandler", url]).status();
}

/// Opens a window: the main one, or one for a thread or browser page. It shows only NB Code's own pages,
/// so nothing else can pass for the app or use its window; links to anywhere else go to the browser.
fn open_window<R: tauri::Runtime>(app: &impl Manager<R>, label: &str, query: &[(&str, &str)]) -> tauri::Result<tauri::WebviewWindow<R>> {
    let mut config = app.config().app.windows[0].clone();
    let WebviewUrl::External(mut home) = config.url else {
        unreachable!("the window loads the daemon's address");
    };
    let _ = home.set_port(Some(daemon_port()));
    if !query.is_empty() {
        home.query_pairs_mut().extend_pairs(query);
    }
    config.url = WebviewUrl::External(home.clone());
    config.label = label.into();
    #[cfg(not(target_os = "macos"))]
    let page = home.clone();
    if label != "main" {
        (config.width, config.height) = (820.0, 860.0);
        (config.min_width, config.min_height) = (Some(420.0), Some(420.0));
    }
    let init_script = window_init_script(&home.origin().ascii_serialization(), access_key().as_deref());
    let builder = tauri::WebviewWindowBuilder::from_config(app, &config)?
        // Without it the page asks the daemon to show notices, as it does in older versions of this app.
        .initialization_script(&init_script)
        .on_navigation(move |url| url.origin() == home.origin() || url.scheme() == "about")
        .on_new_window(|url, _| {
            if matches!(url.scheme(), "http" | "https") {
                std::thread::spawn(move || open_external_url(url.as_str()));
            }
            tauri::webview::NewWindowResponse::Deny
        });
    let builder = if label == "main" {
        background::PAGE_IS_THERE.store(false, Ordering::Relaxed);
        builder
    } else {
        // The title can change while this window is open.
        builder.on_document_title_changed(|window, title| {
            let _ = window.set_title(&title);
        })
    };
    #[cfg(target_os = "macos")]
    return builder.build();
    #[cfg(not(target_os = "macos"))]
    first_page::build(builder, page)
}

/// Gives a thread a window of its own, or brings the one it has to the front.
#[tauri::command]
async fn open_thread_window(app: tauri::AppHandle, thread_id: String) -> Result<(), String> {
    open_secondary(&app, "thread", &thread_id, &[("thread", &thread_id), ("pane", "1")])
}

#[tauri::command]
async fn open_browser_window<R: tauri::Runtime>(app: tauri::AppHandle<R>, session_id: String) -> Result<(), String> {
    open_secondary(&app, "browser", &session_id, &[("browser", &session_id)])
}

fn open_secondary<R: tauri::Runtime>(app: &tauri::AppHandle<R>, kind: &str, id: &str, query: &[(&str, &str)]) -> Result<(), String> {
    // The id becomes part of a window label.
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("That {kind} has no usable ID."));
    }
    let label = format!("{kind}-{id}");
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.unminimize();
        return window.set_focus().map_err(|e| e.to_string());
    }
    open_window(app, &label, query).map(drop).map_err(|e| e.to_string())
}

/// Opens a thread in the main window, with a side panel if one is named. The main window may have been closed since.
#[tauri::command]
async fn show_in_main_window(app: tauri::AppHandle, thread_id: String, panel: Option<String>) -> Result<(), String> {
    let Some(window) = app.get_webview_window("main") else {
        let mut query = vec![("thread", thread_id.as_str())];
        query.extend(panel.as_deref().map(|panel| ("panel", panel)));
        return open_window(&app, "main", &query).map(drop).map_err(|e| e.to_string());
    };
    let request = serde_json::json!({ "threadId": thread_id, "panel": panel });
    let _ = window.unminimize();
    window
        .eval(format!("window.dispatchEvent(new CustomEvent('nb-open-thread', {{ detail: {request} }}));"))
        .and_then(|()| window.set_focus())
        .map_err(|e| e.to_string())
}

fn context<R: tauri::Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

/// Whether a variable can open the window to other programs, for example with a port to steer it by. The window holds
/// the access key. Windows sets such a variable for every program that starts later, and its own web view obeys it.
fn opens_the_window(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    name.starts_with("WEBVIEW2_") || name.starts_with("WEBKIT_INSPECTOR_")
}

fn main() {
    for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_str().is_some_and(opens_the_window)) {
        // SAFETY: nothing else runs yet.
        unsafe { std::env::remove_var(name) };
    }
    #[cfg(target_os = "macos")]
    if std::env::args().nth(1).as_deref() == Some(START_DAEMON) {
        return start_for_update();
    }
    #[cfg(not(target_os = "macos"))]
    first_page::remember_log();
    let mut initial_guard = RespawnGuard::new();
    let keep_awake_guard = Arc::new(Mutex::new(KeepAwakeGuard::new()));
    if let Ok(mut ka) = keep_awake_guard.lock() {
        ka.sync(read_keep_awake_setting());
    }
    ensure_daemon_running(&mut initial_guard);
    // Self-healing watchdog: restarts nbd if it stops OR if its macOS Aqua Mach bootstrap
    // session predates the live WindowServer PID / hits OSStatus -26276, and syncs keep-awake.
    let ka_loop = keep_awake_guard.clone();
    std::thread::spawn(move || {
        let mut guard = initial_guard;
        loop {
            std::thread::sleep(Duration::from_secs(6));
            app_running::heartbeat();
            if let Ok(mut ka) = ka_loop.lock() {
                ka.sync(read_keep_awake_setting());
            }
            ensure_daemon_running(&mut guard);
        }
    });
    let zoom_state = Arc::new(Mutex::new(load_saved_zoom()));
    let zoom_for_menu = zoom_state.clone();
    let zoom_for_load = zoom_state.clone();

    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.on_web_content_process_terminate(|page| picture::on_page_ended(page.label()));
    // Closing the window leaves the app in the tray, so starting it again has to bring that one back.
    #[cfg(not(target_os = "macos"))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| background::open(app, None)));
    builder
        .manage(ZoomState(zoom_state.clone()))
        .invoke_handler(tauri::generate_handler![set_native_zoom, open_thread_window, open_browser_window, show_in_main_window, drag_out::start_file_drag])
        .setup(move |app| {
            // Start the running note only once this copy is known to stay (after single-instance checks).
            app_running::start(nb_home());
            let check_updates = MenuItemBuilder::with_id("check_updates", "Check for Updates…")
                .build(app)?;
            let whats_new = MenuItemBuilder::with_id("whats_new", "What's New in NB Code…")
                .build(app)?;
            let app_menu = SubmenuBuilder::new(app, "NB Code")
                .about(None)
                .item(&check_updates)
                .item(&whats_new)
                .separator();
            #[cfg(target_os = "macos")]
            let app_menu = app_menu.services().separator().hide().hide_others().show_all().separator();
            let app_menu = app_menu.quit().build()?;

            // A browser has this key for itself. A window like this one does nothing without a menu item.
            let paste_as_text = MenuItemBuilder::with_id("paste_as_text", "Paste as Text")
                .accelerator("CmdOrCtrl+Shift+V")
                .build(app)?;
            let edit_menu = SubmenuBuilder::new(app, "Edit")
                .undo()
                .redo()
                .separator()
                .cut()
                .copy()
                .paste()
                .item(&paste_as_text)
                .select_all()
                .build()?;

            let zoom_in = MenuItemBuilder::with_id("zoom_in", "Zoom In")
                .accelerator("CmdOrCtrl+=")
                .build(app)?;
            let zoom_in_plus = MenuItemBuilder::with_id("zoom_in_plus", "Zoom In (+)")
                .accelerator("CmdOrCtrl+Shift+=")
                .build(app)?;
            let zoom_out = MenuItemBuilder::with_id("zoom_out", "Zoom Out")
                .accelerator("CmdOrCtrl+-")
                .build(app)?;
            let zoom_reset = MenuItemBuilder::with_id("zoom_reset", "Actual Size")
                .accelerator("CmdOrCtrl+0")
                .build(app)?;

            let view_menu = SubmenuBuilder::new(app, "View")
                .item(&zoom_in)
                .item(&zoom_in_plus)
                .item(&zoom_out)
                .item(&zoom_reset)
                .separator()
                .item(&PredefinedMenuItem::fullscreen(app, None)?)
                .build()?;

            let window_menu = SubmenuBuilder::new(app, "Window")
                .minimize()
                .maximize()
                .close_window()
                .build()?;

            let menu = MenuBuilder::new(app)
                .item(&app_menu)
                .item(&edit_menu)
                .item(&view_menu)
                .item(&window_menu)
                .build()?;

            app.set_menu(menu)?;
            #[cfg(target_os = "linux")]
            first_page::make_menu_readable();

            let initial = *zoom_state.lock().unwrap();
            let _ = open_window(app, "main", &[])?.set_zoom(initial);
            background::start(app.handle());
            #[cfg(target_os = "macos")]
            picture::start(app.handle());
            Ok(())
        })
        .on_window_event(|win, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && menu_bar::is_shown(win.app_handle())
                && win.app_handle().webview_windows().len() == 1
            {
                // The tray/menu bar item brings it back, and notices still come.
                api.prevent_close();
                #[cfg(target_os = "macos")]
                let _ = win.app_handle().hide();
                #[cfg(not(target_os = "macos"))]
                let _ = win.hide();
            }
            if let tauri::WindowEvent::DragDrop(ev) = event
                && let Some(wv) = win.app_handle().get_webview_window(win.label()) {
                    dispatch_native_drag_drop(ev, win.scale_factor().unwrap_or(1.0), |js| {
                        let _ = wv.eval(js);
                    });
                }
        })
        .on_webview_event(|wv, event| {
            if let tauri::WebviewEvent::DragDrop(ev) = event {
                dispatch_native_drag_drop(ev, wv.window().scale_factor().unwrap_or(1.0), |js| {
                    let _ = wv.eval(js);
                });
            }
        })
        .on_page_load(move |win, payload| {
            #[cfg(target_os = "macos")]
            picture::on_page_load(win.label(), payload.event());
            if win.label() == "main" {
                background::PAGE_IS_THERE.store(payload.event() == tauri::webview::PageLoadEvent::Finished, Ordering::Relaxed);
            }
            let current = *zoom_for_load.lock().unwrap();
            let _ = win.set_zoom(current);
            let _ = win.eval(format!(
                "document.documentElement.style.zoom = ''; document.documentElement.style.removeProperty('--nb-zoom'); window.__nbNativeZoom = {current:.2}; window.__nbNativeZoomEnabled = true; window.dispatchEvent(new CustomEvent('nb-zoom', {{ detail: {current:.2} }}));"
            ));
        })
        .on_menu_event(move |app, event| match event.id().as_ref() {
            "zoom_in" | "zoom_in_plus" => {
                let next = {
                    let mut z = zoom_for_menu.lock().unwrap();
                    *z = clamp_zoom(*z + 0.1);
                    *z
                };
                apply_zoom(app, next);
            }
            "zoom_out" => {
                let next = {
                    let mut z = zoom_for_menu.lock().unwrap();
                    *z = clamp_zoom(*z - 0.1);
                    *z
                };
                apply_zoom(app, next);
            }
            "zoom_reset" => {
                {
                    let mut z = zoom_for_menu.lock().unwrap();
                    *z = 1.0;
                }
                apply_zoom(app, 1.0);
            }
            "paste_as_text" => {
                let app = app.clone();
                std::thread::spawn(move || {
                    let (Some(text), Some(win)) = (clipboard_text(), app.get_webview_window("main")) else { return };
                    let _ = win.eval(paste_script(&text));
                });
            }
            "check_updates" => {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.eval("window.dispatchEvent(new CustomEvent('nb-open-updates'));");
                }
            }
            "whats_new" => {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.eval("window.dispatchEvent(new CustomEvent('nb-open-whats-new'));");
                }
            }
            item => {
                menu_bar::chosen(app, item);
            }
        })
        .build(context())
        .expect("error building NB Code desktop app")
        .run(|_app, event| {
            if matches!(event, tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit) {
                app_running::asked_to_end();
            }
        });
}

fn clipboard_text() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        // Started from an icon there is no locale, and without one it replaces every letter that isn't ASCII.
        let out = Command::new("/usr/bin/pbpaste").env("LC_ALL", "en_US.UTF-8").output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        (!text.is_empty()).then_some(text)
    }
    #[cfg(target_os = "linux")]
    {
        for (prog, args) in [
            ("wl-paste", &["--no-newline"][..]),
            ("xclip", &["-o", "-selection", "clipboard"][..]),
            ("xsel", &["--clipboard", "--output"][..]),
        ] {
            if let Ok(out) = Command::new(prog).args(args).output()
                && out.status.success()
            {
                let text = String::from_utf8_lossy(&out.stdout).into_owned();
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        const READ: &str = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; [Console]::Out.Write((Get-Clipboard -Raw))";
        let mut read = Command::new("powershell.exe");
        let out = without_console(read.args(["-NoProfile", "-NonInteractive", "-Command", READ])).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        (!text.is_empty()).then_some(text)
    }
}

fn paste_script(text: &str) -> String {
    format!("window.dispatchEvent(new CustomEvent('nb-paste-text', {{ detail: {{ text: {} }} }}));", serde_json::json!(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_opens_the_window_to_other_programs_is_known() {
        for name in ["WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", "webview2_user_data_folder", "WEBKIT_INSPECTOR_HTTP_SERVER"] {
            assert!(opens_the_window(name), "{name}");
        }
        for name in ["NB_CODE_HOME", "PATH", "MY_WEBVIEW2_"] {
            assert!(!opens_the_window(name), "{name}");
        }
    }

    #[test]
    fn pasted_text_stays_text() {
        let script = paste_script("\"');alert(1)//\nzweite Zeile");
        assert!(script.contains(r#"{ text: "\"');alert(1)//\nzweite Zeile" }"#), "{script}");
    }

    #[cfg(unix)]
    #[test]
    fn a_lock_from_an_update_that_ended_does_not_count() {
        let mut other = Command::new("sleep").arg("30").spawn().unwrap();
        let mut update = Command::new("/bin/bash").args(["-c", "sleep 30; true", "nb-code-update"]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(is_update(&update.id().to_string()));
        assert!(!is_update(&other.id().to_string()));
        assert!(!is_update("") && !is_update("not a number"));
        for child in [&mut other, &mut update] {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    #[test]
    fn daemon_binary_name_matches_platform() {
        if cfg!(windows) {
            assert_eq!(daemon_bin_name(), "nbd.exe");
        } else {
            assert_eq!(daemon_bin_name(), "nbd");
        }
    }

    #[test]
    fn one_browser_window_per_session_on_the_apps_own_page() {
        let app = tauri::test::mock_builder().build(context()).unwrap();
        let open = |id: &str| tauri::async_runtime::block_on(open_browser_window(app.handle().clone(), id.to_owned()));
        for bad in ["", "../bad", "a&thread=t", "https://example.com"] {
            assert!(open(bad).is_err());
        }
        open("brw_1").unwrap();
        open("brw_1").unwrap();
        assert_eq!(app.webview_windows().len(), 1);
        let window = app.get_webview_window("browser-brw_1").unwrap();
        assert_eq!(window.url().unwrap().query(), Some("browser=brw_1"));
    }

    #[test]
    fn only_the_apps_own_page_can_ask_the_window_for_something() {
        use tauri::test::{INVOKE_KEY, get_ipc_response, mock_builder};
        let app = mock_builder()
            // The real command would save this zoom as the owner's.
            .invoke_handler(|invoke| {
                invoke.resolver.resolve(());
                true
            })
            .build(context())
            .unwrap();
        let main = open_window(&app, "main", &[]).unwrap();
        let thread = open_window(&app, "thread-thr_1", &[("thread", "thr_1"), ("pane", "1")]).unwrap();
        assert_eq!(thread.url().unwrap().query(), Some("thread=thr_1&pane=1"));
        let browser = open_window(&app, "browser-brw_1", &[("browser", "brw_1")]).unwrap();
        let ask = |window: &tauri::WebviewWindow<_>, cmd: &str, url: &str| {
            let request = tauri::webview::InvokeRequest {
                cmd: cmd.into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: url.parse().unwrap(),
                body: Default::default(),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.into(),
            };
            get_ipc_response(window, request).is_ok()
        };
        assert!(!ask(&browser, "open_browser_window", "http://127.0.0.1:7337/?browser=brw_1"));
        for window in [&main, &thread] {
            for command in ["set_native_zoom", "open_thread_window", "open_browser_window", "show_in_main_window", "start_file_drag"] {
                assert!(ask(window, command, "http://127.0.0.1:7337/?thread=t1"));
                assert!(!ask(window, command, "http://127.0.0.1:8080/"));
                assert!(!ask(window, command, "https://evil.example/"));
            }
            assert!(!ask(window, "plugin:window|close", "http://127.0.0.1:7337/"));
        }
    }

    #[test]
    fn outbound_drag_suppresses_inbound_drop_events() {
        let mut called = false;
        let ev = tauri::DragDropEvent::Enter {
            paths: vec![PathBuf::from("/tmp/example.mp4")],
            position: tauri::PhysicalPosition::new(10.0, 20.0),
        };
        drag_out::set_active_for_test(true);
        dispatch_native_drag_drop(&ev, 2.0, |_| called = true);
        drag_out::set_active_for_test(false);
        assert!(!called, "inbound drag events must be suppressed during outbound drag");

        dispatch_native_drag_drop(&ev, 2.0, |_| called = true);
        assert!(called, "inbound drag events resume once outbound drag ends");
    }

    #[test]
    fn parses_macos_ps_etime_formats() {
        assert_eq!(parse_ps_etime_secs("08:37"), Some(517));
        assert_eq!(parse_ps_etime_secs("  30:36\n"), Some(1836));
        assert_eq!(parse_ps_etime_secs("01:02:03"), Some(3723));
        assert_eq!(parse_ps_etime_secs("2-03:04:05"), Some(2 * 86400 + 3 * 3600 + 4 * 60 + 5));
        assert_eq!(parse_ps_etime_secs(""), None);
        assert_eq!(parse_ps_etime_secs("invalid"), None);
    }

    #[test]
    fn a_web_build_without_a_date_counts_as_the_oldest() {
        let dir = std::env::temp_dir().join(format!("nb-built-at-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(built_at(&dir), "");
        std::fs::write(dir.join("nb-build.json"), r#"{"sha":"a","built_at":"2027-01-02T03:04:05Z"}"#).unwrap();
        assert!(built_at(&dir).as_str() > "2026-12-31T23:59:59Z");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parses_pgrep_windowserver_pid() {
        assert_eq!(parse_pgrep_first_pid("38147\n"), Some(38147));
        assert_eq!(parse_pgrep_first_pid(" 100\n200\n"), Some(100));
        assert_eq!(parse_pgrep_first_pid("0\n"), None);
    }

    #[test]
    fn decodes_plain_and_chunked_http_bodies() {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
        assert_eq!(decode_http_response_body(plain).as_deref(), Some(&b"{\"ok\":true}"[..]));

        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n{\"ok\":\r\n5\r\ntrue}\r\n0\r\n\r\n";
        assert_eq!(decode_http_response_body(chunked).as_deref(), Some(&b"{\"ok\":true}"[..]));
    }

    #[test]
    fn evaluates_aqua_respawn_decisions_for_all_triggers() {
        // 1. Healthy daemon booted under current WindowServer with shorter uptime
        let healthy = RespawnCheckInput {
            health: DaemonHealth {
                pid: Some(49215),
                boot_windowserver_pid: Some(38147),
                sec_trust_fault_count: 0,
                aqua_needs_respawn: false,
                aqua_reason: None,
            },
            current_ws_pid: Some(38147),
            nbd_elapsed_secs: Some(517),
            ws_elapsed_secs: Some(1836),
        };
        assert!(evaluate_respawn_decision(&healthy).is_none());

        // 2. WindowServer PID changed after crash
        let ws_changed = RespawnCheckInput {
            health: DaemonHealth {
                pid: Some(11111),
                boot_windowserver_pid: Some(9000),
                sec_trust_fault_count: 0,
                aqua_needs_respawn: false,
                aqua_reason: None,
            },
            current_ws_pid: Some(38147),
            nbd_elapsed_secs: Some(500),
            ws_elapsed_secs: Some(1836),
        };
        let r_ws = evaluate_respawn_decision(&ws_changed).expect("should respawn on WS mismatch");
        assert!(r_ws.contains("9000") && r_ws.contains("38147"));

        // 3. Pre-v0.7.2 daemon without boot_windowserver_pid whose uptime predates live WindowServer
        let predates = RespawnCheckInput {
            health: DaemonHealth {
                pid: Some(22222),
                boot_windowserver_pid: None,
                sec_trust_fault_count: 0,
                aqua_needs_respawn: false,
                aqua_reason: None,
            },
            current_ws_pid: Some(38147),
            nbd_elapsed_secs: Some(2400),
            ws_elapsed_secs: Some(1836),
        };
        let r_pre = evaluate_respawn_decision(&predates).expect("should respawn when nbd predates WS");
        assert!(r_pre.contains("predates live WindowServer PID 38147"));

        // 4. Within 2s rounding tolerance -> do NOT respawn
        let jitter = RespawnCheckInput {
            health: DaemonHealth {
                pid: Some(22222),
                boot_windowserver_pid: None,
                sec_trust_fault_count: 0,
                aqua_needs_respawn: false,
                aqua_reason: None,
            },
            current_ws_pid: Some(38147),
            nbd_elapsed_secs: Some(1838),
            ws_elapsed_secs: Some(1836),
        };
        assert!(evaluate_respawn_decision(&jitter).is_none());

        // 5. Runtime OSStatus -26276 SecTrust fault reported by nbd
        let faulted = RespawnCheckInput {
            health: DaemonHealth {
                pid: Some(49215),
                boot_windowserver_pid: Some(38147),
                sec_trust_fault_count: 1,
                aqua_needs_respawn: true,
                aqua_reason: Some("Detected OSStatus -26276 in antigravity".into()),
            },
            current_ws_pid: Some(38147),
            nbd_elapsed_secs: Some(100),
            ws_elapsed_secs: Some(1836),
        };
        let r_fault = evaluate_respawn_decision(&faulted).expect("should respawn on -26276");
        assert!(r_fault.contains("-26276"));
    }

    #[test]
    fn respawn_guard_enforces_cooldown_cap_and_resets_on_new_windowserver() {
        let mut guard = RespawnGuard::new();
        let t0 = Instant::now();
        assert!(guard.allow_respawn(Some(100), t0));
        guard.record_respawn(Some(100), t0);

        // Cooldown blocks immediate re-trigger within 20s
        assert!(!guard.allow_respawn(Some(100), t0 + Duration::from_secs(5)));

        // Allowed after cooldown (2nd and 3rd respawn)
        let t1 = t0 + Duration::from_secs(25);
        assert!(guard.allow_respawn(Some(100), t1));
        guard.record_respawn(Some(100), t1);

        let t2 = t1 + Duration::from_secs(25);
        assert!(guard.allow_respawn(Some(100), t2));
        guard.record_respawn(Some(100), t2);

        // 4th respawn within 5m for same WindowServer PID is capped
        let t3 = t2 + Duration::from_secs(25);
        assert!(!guard.allow_respawn(Some(100), t3));

        // New WindowServer PID resets guard immediately!
        assert!(guard.allow_respawn(Some(200), t3));
    }

    #[test]
    fn parses_keep_awake_setting_with_safe_default_true() {
        assert!(parse_keep_awake_json("{}"));
        assert!(parse_keep_awake_json(r#"{"harness":{}}"#));
        assert!(parse_keep_awake_json(r#"{"harness":{"keep_awake_while_open":true}}"#));
        assert!(!parse_keep_awake_json(r#"{"harness":{"keep_awake_while_open":false}}"#));
        assert!(parse_keep_awake_json("not-json"));
    }

    #[test]
    fn window_init_script_scopes_key_to_own_origin_and_top_frame() {
        let k = "a".repeat(64);
        let with_key = window_init_script("http://127.0.0.1:7337", Some(&k));
        assert!(with_key.contains("self === top && self.origin === \"http://127.0.0.1:7337\""));
        assert!(with_key.contains(&k));
        let without_key = window_init_script("http://127.0.0.1:7337", None);
        assert!(!without_key.contains("__nbKey"));
    }
}
