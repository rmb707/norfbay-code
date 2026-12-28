use crate::processes;
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use nb_core::Store;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::process::Command;

/// Below the 10 seconds after which the page asks again and drops this request.
const SCAN_TIMEOUT: Duration = Duration::from_secs(8);
const ENRICH_TIMEOUT: Duration = Duration::from_secs(2);
const KILL_TIMEOUT: Duration = Duration::from_secs(2);

const GONE: &str = "It is not running any more.";

/// Always-excluded infrastructure and system ports.
const PROTECTED_PORTS: &[u16] = &[22, 53, 631, 5353, 7337, 7338];

/// Case-insensitive process name prefixes excluded as protected/system/desktop IPC services.
const PROTECTED_PROCESS_PREFIXES: &[&str] = &[
    "nbd",
    "nb-code",
    "controlce",
    "rapportd",
    "airplay",
    "sharingd",
    "identitys",
    "mdns",
    "launchd",
    "tailscale",
    "ssh",
    "adb",
    "llama-server",
    "llama-ser",
    "ollama",
    "docker",
    "com.docker",
    "com.docke",
    "postgres",
    "redis-server",
    "redis-ser",
    "mysqld",
    "antigravi",
    "discord",
    "sccache",
    "clickhous",
    "t3-code",
    "cursor",
    "electron",
    "spotify",
    "raycast",
    "language_",
    "litellm",
    "searxng",
    "obsidian",
    "google",
    "chrome",
    "safari",
    "firefox",
    "slack",
    "zoom",
    "figma",
    "claude",
    "codex",
    "muse",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DetectedDevServer {
    pub pid: u32,
    pub port: u16,
    pub host: String,
    pub url: String,
    pub process: String,
    pub command: String,
    pub cwd: Option<String>,
    pub uptime: String,
    pub matches_project: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RawListenEntry {
    pid: u32,
    process: String,
    host: String,
    port: u16,
}

/// Shared 5s TTL + singleflight cache for raw listening sockets + ps/cwd enrichment.
/// Eliminates concurrent `lsof` + `ps` subprocess storms when multiple tabs or projects poll.
const SCAN_CACHE_TTL: Duration = Duration::from_secs(2);

#[derive(Clone)]
struct CachedRawScan {
    at: Instant,
    candidates: Vec<RawListenEntry>,
    ps_map: HashMap<u32, (String, String)>,
    cwd_map: HashMap<u32, String>,
}

static LAST_SCAN: Mutex<Option<CachedRawScan>> = Mutex::new(None);
/// Held by the one scan at work, while those that need its result wait for it.
static SCANNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn last_scan() -> Option<CachedRawScan> {
    LAST_SCAN.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

async fn scan_now() -> Result<CachedRawScan> {
    let scan = scan_raw_uncached().await?;
    *LAST_SCAN.lock().unwrap_or_else(|e| e.into_inner()) = Some(scan.clone());
    Ok(scan)
}

/// Several windows ask at the same moment, and it takes a while to look at every program of the computer.
async fn recent_scan() -> Result<CachedRawScan> {
    let recent = || last_scan().filter(|last| last.at.elapsed() < SCAN_CACHE_TTL);
    if let Some(last) = recent() {
        return Ok(last);
    }
    let _turn = SCANNING.lock().await;
    match recent() {
        Some(last) => Ok(last),
        None => scan_now().await,
    }
}

#[cfg(target_os = "linux")]
fn kernel_address(hex: &str, is_v6: bool) -> Option<String> {
    let group = |at: usize| u32::from_str_radix(hex.get(at..at + 8)?, 16).ok().map(u32::to_ne_bytes);
    if !is_v6 {
        return Some(std::net::Ipv4Addr::from(group(0)?).to_string());
    }
    let mut bytes = [0; 16];
    for (index, part) in bytes.chunks_mut(4).enumerate() {
        part.copy_from_slice(&group(index * 8)?);
    }
    Some(std::net::Ipv6Addr::from(bytes).to_canonical().to_string())
}

/// Fast native Linux `/proc` listening socket + process enrichment (zero `lsof`/`ss`/`ps` forks, ~1-2ms cold).
#[cfg(target_os = "linux")]
fn scan_raw_linux_proc() -> Option<CachedRawScan> {
    let mut inode_to_addrs: HashMap<String, Vec<(String, u16)>> = HashMap::new();
    let parse_table = |path: &str, is_v6: bool, map: &mut HashMap<String, Vec<(String, u16)>>| -> bool {
        let Ok(content) = std::fs::read_to_string(path) else { return false };
        for line in content.lines().skip(1) {
            let mut cols = line.split_whitespace();
            let (_sl, Some(local), _rem, Some(st)) = (cols.next(), cols.next(), cols.next(), cols.next()) else { continue };
            // 0A == TCP_LISTEN
            if st != "0A" {
                continue;
            }
            let Some(inode) = cols.nth(5) else { continue };
            if inode == "0" {
                continue;
            }
            let Some((addr_hex, port_hex)) = local.split_once(':') else { continue };
            let Ok(port) = u16::from_str_radix(port_hex, 16) else { continue };
            if port == 0 {
                continue;
            }
            let Some(host) = kernel_address(addr_hex, is_v6) else { continue };
            map.entry(inode.to_string()).or_default().push((host, port));
        }
        true
    };
    let ok4 = parse_table("/proc/net/tcp", false, &mut inode_to_addrs);
    let ok6 = parse_table("/proc/net/tcp6", true, &mut inode_to_addrs);
    if !ok4 && !ok6 {
        return None;
    }
    if inode_to_addrs.is_empty() {
        return Some(CachedRawScan { at: Instant::now(), candidates: Vec::new(), ps_map: HashMap::new(), cwd_map: HashMap::new() });
    }
    let mut raw_entries: Vec<RawListenEntry> = Vec::new();
    let mut ps_map: HashMap<u32, (String, String)> = HashMap::new();
    let mut cwd_map: HashMap<u32, String> = HashMap::new();
    let Ok(proc_dir) = std::fs::read_dir("/proc") else { return None };
    for entry in proc_dir.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else { continue };
        let mut matched = false;
        let mut process_name: Option<String> = None;
        for fd in fds.flatten() {
            let Ok(link) = std::fs::read_link(fd.path()) else { continue };
            let Some(link_str) = link.to_str() else { continue };
            let Some(inode) = link_str.strip_prefix("socket:[").and_then(|s| s.strip_suffix(']')) else { continue };
            if let Some(addrs) = inode_to_addrs.get(inode) {
                let pname = process_name.get_or_insert_with(|| {
                    std::fs::read_to_string(format!("/proc/{pid}/comm")).map(|s| s.trim().to_string()).unwrap_or_default()
                });
                for (host, port) in addrs {
                    raw_entries.push(RawListenEntry { pid, process: pname.clone(), host: host.clone(), port: *port });
                }
                matched = true;
            }
        }
        if matched {
            if let Ok(raw_cmd) = std::fs::read(format!("/proc/{pid}/cmdline")) {
                let cmd =
                    raw_cmd.split(|&b| b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s)).collect::<Vec<_>>().join(" ");
                ps_map.insert(pid, (String::new(), cmd));
            }
            if let Ok(cwd) = std::fs::read_link(format!("/proc/{pid}/cwd")) {
                cwd_map.insert(pid, cwd.display().to_string());
            }
        }
    }
    let candidates = filter_and_dedup_entries(raw_entries, std::process::id());
    Some(CachedRawScan { at: Instant::now(), candidates, ps_map, cwd_map })
}

async fn scan_raw_uncached() -> Result<CachedRawScan> {
    #[cfg(target_os = "linux")]
    if let Ok(Some(native)) = tokio::task::spawn_blocking(scan_raw_linux_proc).await {
        return Ok(native);
    }
    let candidates = filter_and_dedup_entries(listening_sockets(SCAN_TIMEOUT).await?, std::process::id());
    if candidates.is_empty() {
        return Ok(CachedRawScan { at: Instant::now(), candidates, ps_map: HashMap::new(), cwd_map: HashMap::new() });
    }

    let mut unique_pids: Vec<u32> = Vec::with_capacity(candidates.len());
    let mut seen_pids = HashSet::with_capacity(candidates.len());
    for entry in &candidates {
        if seen_pids.insert(entry.pid) {
            unique_pids.push(entry.pid);
        }
    }

    #[cfg(unix)]
    let (ps_map, cwd_map) = {
        let pid_csv = unique_pids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let ps_args = ["-p", pid_csv.as_str(), "-o", "pid=,etime=,command="];
        let cwd_args = ["-a", "-p", pid_csv.as_str(), "-d", "cwd", "-F", "pn"];
        let (ps_out, cwd_out) = tokio::join!(
            run_command_stdout("ps", Some("/bin/ps"), &ps_args, ENRICH_TIMEOUT),
            run_command_stdout("lsof", Some("/usr/sbin/lsof"), &cwd_args, ENRICH_TIMEOUT),
        );

        let ps_map = ps_out.as_deref().map(parse_ps_output).unwrap_or_default();
        let cwd_map = match cwd_out {
            Some(out) => parse_lsof_cwd_output(&out),
            None => unique_pids
                .iter()
                .filter_map(|pid| Some((*pid, std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?.display().to_string())))
                .collect(),
        };
        (ps_map, cwd_map)
    };
    #[cfg(windows)]
    let (ps_map, cwd_map) = {
        // Windows doesn't tell in which folder a program runs. The command mostly names it: npm starts scripts by their path.
        let command = |pid: &u32| Some((*pid, (String::new(), nb_providers::windows_processes::command(*pid)?)));
        (unique_pids.iter().filter_map(command).collect::<HashMap<_, _>>(), HashMap::new())
    };
    Ok(CachedRawScan { at: Instant::now(), candidates, ps_map, cwd_map })
}

/// Scans locally listening TCP sockets and returns active, non-protected dev servers.
///
/// Project-matched servers (matching `project_root` or `extra_worktree` by `cwd` or command line)
/// are sorted first, followed by ascending port order.
pub async fn scan_local_dev_servers(project_root: Option<&Path>, extra_worktree: Option<&Path>) -> Result<Vec<DetectedDevServer>> {
    let raw = recent_scan().await?;
    if raw.candidates.is_empty() {
        return Ok(Vec::new());
    }

    let mut roots: Vec<&Path> = Vec::new();
    if let Some(root) = project_root {
        roots.push(root);
    }
    if let Some(wt) = extra_worktree {
        roots.push(wt);
    }

    Ok(assemble_dev_servers(raw.candidates, &raw.ps_map, &raw.cwd_map, &roots))
}

/// The ports these processes listen on, lowest first.
pub async fn ports_of(pids: &[u32]) -> Vec<u16> {
    let all = listening_sockets(ENRICH_TIMEOUT).await.unwrap_or_default();
    let mut ports: Vec<u16> = all.iter().filter(|entry| pids.contains(&entry.pid)).map(|entry| entry.port).collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// A search that did not finish is an error: "no servers" would hide the ones that run.
async fn listening_sockets(limit: Duration) -> Result<Vec<RawListenEntry>> {
    let text = |found: std::process::Output| String::from_utf8_lossy(&found.stdout).into_owned();
    #[cfg(unix)]
    let search = async {
        let args = ["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pcn"];
        match run_command_raw("lsof", Some("/usr/sbin/lsof"), &args, limit).await {
            Ok(found) => Ok(parse_lsof_listen_output(&text(found))),
            // Many Linux systems come without lsof but have ss.
            Err(_) => run_command_raw("ss", None, &["-ltnpH"], limit).await.map(|found| parse_ss_output(&text(found))),
        }
    };
    #[cfg(windows)]
    let search = async {
        let found = run_command_raw("netstat", None, &["-ano"], limit).await?;
        let names = run_command_stdout("tasklist", None, &["/FO", "CSV", "/NH"], ENRICH_TIMEOUT)
            .await
            .as_deref()
            .map(parse_tasklist_csv)
            .unwrap_or_default();
        Ok::<_, anyhow::Error>(parse_netstat_output(&text(found), &names))
    };
    tokio::time::timeout(limit, search).await.map_err(Into::into).flatten().context("Could not check which servers are running. Try again.")
}

/// Stops a dev server of this project.
///
/// It looks again at what is running, so that nothing else can be ended: no system process, no server of another project
/// and no program that got the number of a server that is gone.
pub async fn stop_local_dev_server(store: &Store, project_id: &str, pid: u32) -> Result<()> {
    let own_pid = std::process::id();
    let min_pid = if cfg!(windows) { 4 } else { 1 };
    if pid <= min_pid || pid == own_pid {
        bail!("Refusing to stop protected PID {pid}");
    }

    let started = processes::started(pid).await.context(GONE)?;
    // Whoever looks meanwhile would keep what they see for others, and the server is still there.
    let _turn = SCANNING.lock().await;
    // Not from memory: it can have started just now.
    let raw = scan_now().await?;
    let active = assemble_dev_servers(raw.candidates, &raw.ps_map, &raw.cwd_map, &[]);
    let server = active.iter().find(|srv| srv.pid == pid).context(GONE)?;
    if !is_of_project(server, project_id, &project_folders(store)?) {
        bail!("This server doesn't belong to this project.");
    }
    let ended = end_server(pid, started).await;
    *LAST_SCAN.lock().unwrap_or_else(|e| e.into_inner()) = None;
    ended
}

/// The folder of every project, and the copies that its chats and helpers work in.
fn project_folders(store: &Store) -> Result<Vec<(String, PathBuf)>> {
    let mut folders = Vec::new();
    for project in store.list_projects()?.into_iter().chain(store.list_hidden_projects()?) {
        let chats = store.list_threads(&project.id, true)?.into_iter().filter_map(|thread| thread.worktree_path);
        let helpers = store.list_lanes(&project.id)?.into_iter().filter_map(|lane| lane.worktree_path);
        let own = std::iter::once(project.workspace_root).chain(chats).chain(helpers).filter(|folder| !folder.trim().is_empty());
        folders.extend(own.map(|folder| (project.id.clone(), PathBuf::from(folder))));
    }
    Ok(folders)
}

/// Where a server runs says whose it is. Its command only counts when it runs in no project at all. A project can be in the
/// folder of another one, so the innermost folder decides.
fn is_of_project(server: &DetectedDevServer, project_id: &str, folders: &[(String, PathBuf)]) -> bool {
    let decide = |cwd: Option<&str>, command: &str| {
        let around = folders.iter().filter(|(_, folder)| matches_project_roots(cwd, command, &[folder]));
        let around: Vec<_> = around.map(|(id, folder)| (id, canonical_or_raw(folder).components().count())).collect();
        let innermost = around.iter().map(|(_, depth)| *depth).max()?;
        Some(around.iter().any(|(id, depth)| *id == project_id && *depth == innermost))
    };
    decide(server.cwd.as_deref(), "").or_else(|| decide(None, &server.command)).unwrap_or(false)
}

/// Numbers are used again. What was found out about `pid` is only true of the program that started at `started`.
async fn end_server(pid: u32, started: DateTime<Utc>) -> Result<()> {
    if processes::started(pid).await != Some(started) {
        bail!(GONE);
    }

    let pid_str = pid.to_string();
    #[cfg(unix)]
    let output = run_command_raw("kill", Some("/bin/kill"), &["-TERM", &pid_str], KILL_TIMEOUT)
        .await
        .with_context(|| format!("Failed to execute kill -TERM {pid}"))?;
    #[cfg(windows)]
    let output = run_command_raw("taskkill", None, &["/T", "/F", "/PID", &pid_str], KILL_TIMEOUT)
        .await
        .with_context(|| format!("Failed to execute taskkill /PID {pid}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.is_empty() {
            bail!("stopping PID {pid} exited with status {}", output.status);
        }
        bail!("stopping PID {pid} failed: {stderr}");
    }

    Ok(())
}

async fn run_command_raw(program: &str, fallback: Option<&str>, args: &[&str], timeout: Duration) -> Result<std::process::Output> {
    let first = spawn_and_wait(program, args, timeout).await;
    match first {
        Ok(out) => Ok(out),
        Err(err) => {
            let is_not_found = err.downcast_ref::<std::io::Error>().is_some_and(|io_err| io_err.kind() == ErrorKind::NotFound);
            if is_not_found && let Some(fb) = fallback {
                return spawn_and_wait(fb, args, timeout).await;
            }
            Err(err)
        }
    }
}

async fn spawn_and_wait(program: &str, args: &[&str], timeout: Duration) -> Result<std::process::Output> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .with_context(|| format!("{program} timed out after {}ms", timeout.as_millis()))??;
    Ok(output)
}

async fn run_command_stdout(program: &str, fallback: Option<&str>, args: &[&str], timeout: Duration) -> Option<String> {
    let out = run_command_raw(program, fallback, args, timeout).await.ok()?;
    if out.stdout.is_empty() && !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn assemble_dev_servers(
    candidates: Vec<RawListenEntry>,
    ps_map: &HashMap<u32, (String, String)>,
    cwd_map: &HashMap<u32, String>,
    roots: &[&Path],
) -> Vec<DetectedDevServer> {
    let mut servers = Vec::with_capacity(candidates.len());

    for entry in candidates {
        let (raw_etime, command) = ps_map.get(&entry.pid).cloned().unwrap_or_else(|| (String::new(), entry.process.clone()));

        // Secondary guard: verify the full executable basename reported by `ps` is also non-protected
        // (catches macOS lsof command-name truncation).
        if let Some(exe_name) = command_executable_basename(&command)
            && (is_protected_process_name(exe_name) || is_protected_port(entry.port, exe_name))
        {
            continue;
        }

        let cwd = cwd_map.get(&entry.pid).cloned();
        let (host, url) = normalize_host_and_url(&entry.host, entry.port);
        let uptime = format_etime(&raw_etime);
        // Linux reports the name of the main thread, and Node calls that one "MainThread".
        let process = match command_executable_basename(&command) {
            Some(exe_name) if entry.process == "MainThread" => exe_name.to_string(),
            _ => entry.process,
        };
        let matches_project = matches_project_roots(cwd.as_deref(), &command, roots);

        servers.push(DetectedDevServer { pid: entry.pid, port: entry.port, host, url, process, command, cwd, uptime, matches_project });
    }

    servers.sort_by(|a, b| b.matches_project.cmp(&a.matches_project).then_with(|| a.port.cmp(&b.port)).then_with(|| a.pid.cmp(&b.pid)));

    servers
}

#[cfg(any(unix, test))]
fn parse_lsof_listen_output(stdout: &str) -> Vec<RawListenEntry> {
    let mut results = Vec::new();
    let mut current_pid: Option<u32> = None;
    let mut current_process = String::new();

    for raw_line in stdout.lines() {
        let line = raw_line.trim_end_matches('\r');
        let mut chars = line.chars();
        let Some(tag) = chars.next() else {
            continue;
        };
        let rest = chars.as_str();
        match tag {
            'p' => {
                current_pid = rest.trim().parse::<u32>().ok();
                current_process.clear();
            }
            'c' => {
                current_process = unescape_lsof_field(rest);
            }
            'n' => {
                let Some(pid) = current_pid else {
                    continue;
                };
                if let Some((host, port)) = parse_lsof_address(rest) {
                    results.push(RawListenEntry { pid, process: current_process.clone(), host, port });
                }
            }
            _ => {}
        }
    }

    results
}

/// Parses Windows `tasklist /FO CSV /NH` lines (`"node.exe","4201","Console","1","42,000 K"`).
#[cfg(any(windows, test))]
fn parse_tasklist_csv(stdout: &str) -> HashMap<u32, String> {
    let mut map = HashMap::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix('"') else { continue };
        let Some((image, rest)) = rest.split_once("\",\"") else { continue };
        let Some((pid_str, _)) = rest.split_once('"') else { continue };
        if let Ok(pid) = pid_str.trim().parse::<u32>()
            && pid > 0
        {
            let name = image.strip_suffix(".exe").or_else(|| image.strip_suffix(".EXE")).unwrap_or(image);
            map.insert(pid, name.to_string());
        }
    }
    map
}

/// Reads the lines of `netstat -ano` for programs that listen. Windows writes their state in its own language, but only
/// they have port 0 at the other end.
#[cfg(any(windows, test))]
fn parse_netstat_output(stdout: &str, names: &HashMap<u32, String>) -> Vec<RawListenEntry> {
    stdout
        .lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            let [proto, local, other_end, _state, .., pid_str] = cols.as_slice() else { return None };
            if !proto.eq_ignore_ascii_case("TCP") || !other_end.ends_with(":0") {
                return None;
            }
            let pid: u32 = pid_str.parse().ok()?;
            let (host, port) = parse_lsof_address(local)?;
            let process = names.get(&pid).cloned().unwrap_or_else(|| "unknown".into());
            Some(RawListenEntry { pid, process, host, port })
        })
        .collect()
}

#[cfg(any(unix, test))]
/// Reads lines such as `LISTEN 0 511 127.0.0.1:5173 0.0.0.0:* users:(("node",pid=42,fd=21))`. Servers of
/// other users come without a process and are left out.
fn parse_ss_output(stdout: &str) -> Vec<RawListenEntry> {
    stdout
        .lines()
        .filter_map(|line| {
            let (host, port) = parse_lsof_address(line.split_whitespace().nth(3)?)?;
            let (_, owner) = line.split_once("users:((\"")?;
            let (process, rest) = owner.split_once('"')?;
            let pid = rest.strip_prefix(",pid=")?.split(',').next()?.parse().ok()?;
            Some(RawListenEntry { pid, process: process.to_string(), host, port })
        })
        .collect()
}

#[cfg(any(unix, test))]
fn unescape_lsof_field(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1] == b'x'
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 2]), hex_val(bytes[i + 3]))
        {
            out.push((hi << 4) | lo);
            i += 4;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(any(unix, test))]
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_lsof_address(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains("->") {
        return None;
    }

    // Strip optional trailing " (LISTEN)" suffix if present.
    let addr = trimmed.strip_suffix(" (LISTEN)").or_else(|| trimmed.strip_suffix(" (listen)")).unwrap_or(trimmed).trim();

    let (host_raw, port_raw) = addr.rsplit_once(':')?;
    let port = port_raw.trim().parse::<u16>().ok()?;
    if port == 0 {
        return None;
    }

    let host_unbracketed = host_raw.trim().strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(host_raw.trim());

    // Strip IPv6 scope/zone identifier (e.g. "fe80::1%lo0" -> "fe80::1").
    let host_clean = host_unbracketed.split('%').next().unwrap_or(host_unbracketed).trim();

    if host_clean.is_empty() {
        return None;
    }

    Some((host_clean.to_string(), port))
}

fn is_protected_port(port: u16, process: &str) -> bool {
    if PROTECTED_PORTS.contains(&port) || nb_core::fleet().hidden_ports.contains(&port) {
        return true;
    }
    let proc_lower = process.trim().to_ascii_lowercase();
    match port {
        5000 => proc_lower.starts_with("controlce") || proc_lower.contains("controlcenter"),
        7000 => proc_lower.starts_with("airplay") || proc_lower.starts_with("controlce"),
        _ => false,
    }
}

fn is_protected_process_name(process: &str) -> bool {
    let lower = process.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    PROTECTED_PROCESS_PREFIXES
        .iter()
        .copied()
        .chain(nb_core::fleet().hidden_processes.iter().map(String::as_str))
        .any(|prefix| lower.starts_with(prefix))
}

fn should_exclude_entry(entry: &RawListenEntry, own_pid: u32) -> bool {
    entry.pid <= 1
        || entry.pid == own_pid
        || entry.port >= 49152
        || is_protected_port(entry.port, &entry.process)
        || is_protected_process_name(&entry.process)
}

fn is_wildcard_host(host: &str) -> bool {
    matches!(host, "*" | "0.0.0.0" | "::")
}

fn filter_and_dedup_entries(entries: Vec<RawListenEntry>, own_pid: u32) -> Vec<RawListenEntry> {
    let mut deduped: Vec<RawListenEntry> = Vec::new();
    let mut index_by_key: HashMap<(u32, u16), usize> = HashMap::new();

    for entry in entries {
        if should_exclude_entry(&entry, own_pid) {
            continue;
        }
        let key = (entry.pid, entry.port);
        if let Some(&idx) = index_by_key.get(&key) {
            // Prefer explicit loopback address over wildcard bind if both exist for the same PID+port.
            if is_wildcard_host(&deduped[idx].host) && !is_wildcard_host(&entry.host) {
                deduped[idx] = entry;
            }
        } else {
            index_by_key.insert(key, deduped.len());
            deduped.push(entry);
        }
    }

    deduped
}

fn command_executable_basename(command: &str) -> Option<&str> {
    let first = command.split_whitespace().next()?;
    let trimmed = first.trim_matches(|c| c == '"' || c == '\'');
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if base.is_empty() { None } else { Some(base) }
}

#[cfg(any(unix, test))]
fn parse_ps_output(stdout: &str) -> HashMap<u32, (String, String)> {
    let mut map = HashMap::new();
    for raw_line in stdout.lines() {
        let line = raw_line.trim_end_matches('\r').trim_start();
        if line.is_empty() {
            continue;
        }
        let Some((pid_str, rest)) = split_first_token(line) else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        let Some((etime_str, cmd_rest)) = split_first_token(rest) else {
            continue;
        };
        map.insert(pid, (etime_str.to_string(), cmd_rest.trim().to_string()));
    }
    map
}

#[cfg(any(unix, test))]
fn split_first_token(s: &str) -> Option<(&str, &str)> {
    let trimmed = s.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => Some((&trimmed[..idx], trimmed[idx..].trim_start())),
        None => Some((trimmed, "")),
    }
}

#[cfg(any(unix, test))]
fn parse_lsof_cwd_output(stdout: &str) -> HashMap<u32, String> {
    let mut map = HashMap::new();
    let mut current_pid: Option<u32> = None;
    let mut in_cwd = true;

    for raw_line in stdout.lines() {
        let line = raw_line.trim_end_matches('\r');
        let mut chars = line.chars();
        let Some(tag) = chars.next() else {
            continue;
        };
        let rest = chars.as_str();
        match tag {
            'p' => {
                current_pid = rest.trim().parse::<u32>().ok();
                in_cwd = true;
            }
            'f' => {
                in_cwd = rest.trim() == "cwd";
            }
            'n' => {
                if in_cwd && let Some(pid) = current_pid {
                    let cwd = unescape_lsof_field(rest);
                    if !cwd.is_empty() {
                        map.insert(pid, cwd);
                    }
                }
            }
            _ => {}
        }
    }

    map
}

fn normalize_host_and_url(raw_host: &str, port: u16) -> (String, String) {
    match raw_host {
        "*" | "0.0.0.0" | "::" => ("localhost".to_string(), format!("http://localhost:{port}")),
        "::1" => ("::1".to_string(), format!("http://localhost:{port}")),
        "127.0.0.1" => ("127.0.0.1".to_string(), format!("http://127.0.0.1:{port}")),
        "localhost" => ("localhost".to_string(), format!("http://localhost:{port}")),
        other if other.contains(':') => (other.to_string(), format!("http://[{other}]:{port}")),
        other => (other.to_string(), format!("http://{other}:{port}")),
    }
}

/// Converts POSIX `ps` `etime` (`[[dd-]hh:]mm:ss`) into a compact readable uptime string.
fn format_etime(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let (days, hms) = match trimmed.split_once('-') {
        Some((d, rest)) => match d.parse::<u64>() {
            Ok(days) => (days, rest),
            Err(_) => return trimmed.to_string(),
        },
        None => (0, trimmed),
    };

    let parts: Vec<&str> = hms.split(':').collect();
    let (hours, mins, secs) = match parts.as_slice() {
        [m, s] => match (m.parse::<u64>(), s.parse::<u64>()) {
            (Ok(m), Ok(s)) => (0, m, s),
            _ => return trimmed.to_string(),
        },
        [h, m, s] => match (h.parse::<u64>(), m.parse::<u64>(), s.parse::<u64>()) {
            (Ok(h), Ok(m), Ok(s)) => (h, m, s),
            _ => return trimmed.to_string(),
        },
        _ => return trimmed.to_string(),
    };

    if days > 0 {
        if hours > 0 { format!("{days}d {hours}h") } else { format!("{days}d") }
    } else if hours > 0 {
        if mins > 0 { format!("{hours}h {mins}m") } else { format!("{hours}h") }
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{secs}s")
    }
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    nb_core::files::real_path(path).unwrap_or_else(|_| path.to_path_buf())
}

fn path_starts_with_boundary(candidate: &Path, root: &Path) -> bool {
    if candidate.starts_with(root) {
        return true;
    }
    let cand_str = candidate.to_string_lossy();
    let root_str = root.to_string_lossy();
    let cand_norm = cand_str.trim_end_matches('/');
    let root_norm = root_str.trim_end_matches('/');
    if root_norm.is_empty() {
        return false;
    }
    cand_norm == root_norm || cand_norm.strip_prefix(root_norm).is_some_and(|rest| rest.starts_with('/'))
}

fn command_mentions_path(command: &str, root: &Path) -> bool {
    let root_str = root.to_string_lossy();
    // Windows takes both slashes, and capitals make no difference there.
    #[cfg(windows)]
    let (command, root_str) = (&command.replace('\\', "/").to_lowercase(), root_str.replace('\\', "/").to_lowercase());
    let needle = root_str.trim_end_matches('/');
    if needle.len() < 2 {
        return false;
    }

    let mut search_from = 0;
    while let Some(rel_idx) = command[search_from..].find(needle) {
        let start = search_from + rel_idx;
        let end = start + needle.len();

        let prev_ok = start == 0
            || command[..start].chars().next_back().is_some_and(|c| c.is_whitespace() || matches!(c, '=' | ':' | '"' | '\'' | '('));
        let next_ok = end == command.len()
            || command[end..].chars().next().is_some_and(|c| c.is_whitespace() || matches!(c, '/' | '"' | '\'' | ':' | ',' | ')'));

        if prev_ok && next_ok {
            return true;
        }
        search_from = start + 1;
    }
    false
}

fn matches_project_roots(cwd: Option<&str>, command: &str, roots: &[&Path]) -> bool {
    if roots.is_empty() {
        return false;
    }

    let cwd_raw = cwd.map(PathBuf::from);
    let cwd_canon = cwd_raw.as_deref().map(canonical_or_raw);

    for &root in roots {
        let root_canon = canonical_or_raw(root);

        if let Some(ref c_raw) = cwd_raw
            && path_starts_with_boundary(c_raw, root)
        {
            return true;
        }
        if let Some(ref c_canon) = cwd_canon
            && path_starts_with_boundary(c_canon, &root_canon)
        {
            return true;
        }
        if command_mentions_path(command, root) || command_mentions_path(command, &root_canon) {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn addresses_of_the_kernel_are_read_as_they_are() {
        let read = |hex: &str, is_v6: bool| kernel_address(hex, is_v6).unwrap_or_default();
        assert_eq!(read("0100007F", false), "127.0.0.1");
        assert_eq!(read("00000000", false), "0.0.0.0");
        assert_eq!(read("00000000000000000000000000000000", true), "::");
        assert_eq!(read("00000000000000000000000001000000", true), "::1");
        assert_eq!(read("0000000000000000FFFF00000100007F", true), "127.0.0.1");
        assert_eq!(read("000080FE00000000FF565A02BD7EFE6A", true), "fe80::25a:56ff:6afe:7ebd");
        assert_eq!(kernel_address("0100", false), None);
    }

    #[test]
    fn parse_lsof_listen_output_handles_ipv4_wildcard_ipv6_and_escapes() {
        let sample = "\
p1022
crapportd
f16
n*:54793
p4201
cnode
f21
n127.0.0.1:5173
f22
n[::1]:5173
p4202
cAirPlay\\x20Receiver
f6
n*:7000
p4203
cpython3
f8
n*:3000
p4204
cvite
f10
n[::1]:8080
p4205
cnode
f12
n127.0.0.1:5173->127.0.0.1:61234
";

        let entries = parse_lsof_listen_output(sample);
        assert_eq!(entries.len(), 6);
        assert_eq!(entries[0], RawListenEntry { pid: 1022, process: "rapportd".into(), host: "*".into(), port: 54793 });
        assert_eq!(entries[1], RawListenEntry { pid: 4201, process: "node".into(), host: "127.0.0.1".into(), port: 5173 });
        assert_eq!(entries[2], RawListenEntry { pid: 4201, process: "node".into(), host: "::1".into(), port: 5173 });
        assert_eq!(entries[3], RawListenEntry { pid: 4202, process: "AirPlay Receiver".into(), host: "*".into(), port: 7000 });
        assert_eq!(entries[4], RawListenEntry { pid: 4203, process: "python3".into(), host: "*".into(), port: 3000 });
        assert_eq!(entries[5], RawListenEntry { pid: 4204, process: "vite".into(), host: "::1".into(), port: 8080 });
    }

    #[test]
    fn filters_protected_ports_system_processes_own_pid_and_deduplicates() {
        let sample = "\
p9999
cnode
n127.0.0.1:5173
p100
cnbd
n127.0.0.1:7337
p101
cnode
n127.0.0.1:7337
p102
cnode
n*:7338
p103
collama
n127.0.0.1:11434
p105
cControlCe
n*:5000
p106
cControlCe
n*:7000
p107
cAirPlay Receiver
n*:7000
p108
cpython3
n127.0.0.1:5000
p109
cnode
n*:7000
p110
cnode
f18
n*:5173
f19
n127.0.0.1:5173
p111
cpostgres
n127.0.0.1:5432
p112
credis-server
n127.0.0.1:6379
p113
ccom.docker.backe
n*:8889
";

        let parsed = parse_lsof_listen_output(sample);
        let filtered = filter_and_dedup_entries(parsed, 9999);

        // Expect ONLY: python3 on 5000, node on 7000, and deduplicated node on 5173 (preferring 127.0.0.1)
        assert_eq!(filtered.len(), 3);
        assert_eq!(filtered[0].pid, 108);
        assert_eq!(filtered[0].port, 5000);
        assert_eq!(filtered[1].pid, 109);
        assert_eq!(filtered[1].port, 7000);
        assert_eq!(filtered[2].pid, 110);
        assert_eq!(filtered[2].port, 5173);
        assert_eq!(filtered[2].host, "127.0.0.1");
    }

    #[test]
    fn reads_ss_where_lsof_is_missing() {
        let sample = "\
LISTEN 0      511        127.0.0.1:5173      0.0.0.0:*    users:((\"node\",pid=42,fd=21))
LISTEN 0      4096    127.0.0.53%lo:53        0.0.0.0:*
LISTEN 0      511             [::]:3000          [::]:*    users:((\"next-server\",pid=43,fd=19),(\"node\",pid=44,fd=19))
";
        let entries = parse_ss_output(sample);
        let seen: Vec<_> = entries.iter().map(|e| (e.pid, e.process.as_str(), e.host.as_str(), e.port)).collect();
        assert_eq!(seen, [(42, "node", "127.0.0.1", 5173), (43, "next-server", "::", 3000)]);
    }

    #[test]
    fn parses_windows_netstat_and_tasklist_and_refuses_protected_pids() {
        let tasklist = "\"node.exe\",\"4201\",\"Console\",\"1\",\"42,000 K\"\r\n\"nbd.exe\",\"4202\",\"Console\",\"1\",\"18,000 K\"\r\n";
        let names = parse_tasklist_csv(tasklist);
        assert_eq!(names.get(&4201).map(String::as_str), Some("node"));

        let netstat = "\
  TCP    127.0.0.1:5173         0.0.0.0:0              LISTENING       4201
  TCP    127.0.0.1:7337         0.0.0.0:0              LISTENING       4202
  TCP    127.0.0.1:5173         127.0.0.1:61234        ESTABLISHED     4201
  UDP    0.0.0.0:5353           *:*                                    4201
";
        // The same in German and in Italian.
        for state in ["ABH\u{d6}REN", "IN ASCOLTO"] {
            let line = format!("  TCP    [::1]:5174    [::]:0    {state}    4201\n");
            let found = parse_netstat_output(&line, &names);
            assert_eq!((found.len(), found[0].pid, found[0].port), (1, 4201, 5174), "{state}");
        }
        let entries = parse_netstat_output(netstat, &names);
        assert_eq!(entries.len(), 2);
        let filtered = filter_and_dedup_entries(entries, 9999);
        assert_eq!(filtered.len(), 1);
        assert_eq!((filtered[0].pid, filtered[0].process.as_str(), filtered[0].port), (4201, "node", 5173));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_server_on_windows_belongs_to_the_project_that_its_command_names() {
        let project = std::env::temp_dir().join(nb_core::new_id("nb-Server"));
        std::fs::create_dir_all(&project).unwrap();
        let script = project.join("serve.ps1");
        let port = 20_000 + std::process::id() % 10_000;
        let serve = format!("$l = [Net.Sockets.TcpListener]::new([Net.IPAddress]::IPv6Loopback, {port}); $l.Start(); Start-Sleep 60");
        std::fs::write(&script, serve).unwrap();
        let mut server = tokio::process::Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(script.to_string_lossy().replace('\\', "/").to_uppercase())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let found = loop {
            let all = scan_local_dev_servers(Some(&project), None).await.unwrap();
            if let Some(found) = all.into_iter().find(|one| Some(one.pid) == server.id()) {
                break found;
            }
            assert!(server.try_wait().unwrap().is_none(), "it ended");
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        assert!(found.matches_project, "{}", found.command);
        let (state, other, _) = crate::orchestrator::tests::make_test_state();
        let own = nb_core::Project { id: "proj_own".into(), workspace_root: project.to_string_lossy().into(), ..other.clone() };
        state.store.upsert_project(&own).unwrap();
        assert!(stop_local_dev_server(&state.store, &other.id, found.pid).await.is_err());
        stop_local_dev_server(&state.store, &own.id, found.pid).await.unwrap();
        server.wait().await.unwrap();
        std::fs::remove_dir_all(&project).unwrap();
    }

    #[test]
    fn matches_project_cwd_worktree_and_command_with_path_boundaries() {
        let project = Path::new("/Users/sam/Projects/my-app");
        let worktree = Path::new("/Users/sam/Projects/.worktrees/my-app-feat");

        // Exact cwd match
        assert!(matches_project_roots(Some("/Users/sam/Projects/my-app"), "node server.js", &[project]));
        // Nested subdirectory cwd match
        assert!(matches_project_roots(Some("/Users/sam/Projects/my-app/apps/web"), "vite --port 5173", &[project]));
        // Extra worktree match
        assert!(matches_project_roots(Some("/Users/sam/Projects/.worktrees/my-app-feat/frontend"), "npm run dev", &[project, worktree]));
        // Sibling directory with shared string prefix MUST NOT match
        assert!(!matches_project_roots(Some("/Users/sam/Projects/my-app-other"), "node server.js", &[project]));
        // Command line mentions project path
        assert!(matches_project_roots(Some("/Users/sam"), "node /Users/sam/Projects/my-app/dist/index.js --port 3000", &[project]));
        // Command line mentions sibling path with shared prefix MUST NOT match
        assert!(!matches_project_roots(Some("/Users/sam"), "node /Users/sam/Projects/my-app-other/dist/index.js", &[project]));
    }

    #[test]
    fn assembles_enriches_and_sorts_project_matches_first_then_port_asc() {
        let candidates = vec![
            RawListenEntry { pid: 200, process: "MainThread".into(), host: "*".into(), port: 3000 },
            RawListenEntry { pid: 201, process: "vite".into(), host: "127.0.0.1".into(), port: 5173 },
            RawListenEntry { pid: 202, process: "python3".into(), host: "::1".into(), port: 8000 },
            RawListenEntry { pid: 203, process: "node".into(), host: "127.0.0.1".into(), port: 4040 },
        ];

        let ps_out = "\
  200    01:15:20 node /Users/sam/Projects/other/server.js
  201       04:12 /opt/homebrew/bin/node /Users/sam/Projects/shop/apps/web/node_modules/.bin/vite --port 5173
  202  2-03:04:05 python3 -m http.server 8000
  203       00:45 /opt/homebrew/bin/llama-server --port 4040
";
        let cwd_out = "\
p200
fcwd
n/Users/sam/Projects/other
p201
fcwd
n/Users/sam/Projects/shop/apps/web
p202
fcwd
n/Users/sam/Projects/shop
p203
fcwd
n/Users/sam/Projects/shop
";

        let ps_map = parse_ps_output(ps_out);
        let cwd_map = parse_lsof_cwd_output(cwd_out);
        let project = Path::new("/Users/sam/Projects/shop");

        let servers = assemble_dev_servers(candidates, &ps_map, &cwd_map, &[project]);

        // PID 203 should be excluded by secondary ps executable basename check (`llama-server`).
        assert_eq!(servers.len(), 3);

        // Matched project servers first, sorted by port ASC: 5173, 8000, then non-matched 3000.
        assert_eq!(servers[0].pid, 201);
        assert_eq!(servers[0].port, 5173);
        assert!(servers[0].matches_project);
        assert_eq!(servers[0].url, "http://127.0.0.1:5173");
        assert_eq!(servers[0].uptime, "4m");

        assert_eq!(servers[1].pid, 202);
        assert_eq!(servers[1].port, 8000);
        assert!(servers[1].matches_project);
        assert_eq!(servers[1].url, "http://localhost:8000");
        assert_eq!(servers[1].uptime, "2d 3h");

        assert_eq!(servers[2].pid, 200);
        assert_eq!(servers[2].process, "node");
        assert_eq!(servers[2].port, 3000);
        assert!(!servers[2].matches_project);
        assert_eq!(servers[2].url, "http://localhost:3000");
        assert_eq!(servers[2].uptime, "1h 15m");
    }

    #[test]
    fn formats_posix_etime_values() {
        assert_eq!(format_etime("00:08"), "8s");
        assert_eq!(format_etime("05:42"), "5m");
        assert_eq!(format_etime("01:00:12"), "1h");
        assert_eq!(format_etime("02:14:00"), "2h 14m");
        assert_eq!(format_etime("3-00:10:00"), "3d");
        assert_eq!(format_etime("3-05:10:00"), "3d 5h");
        assert_eq!(format_etime(""), "");
    }

    #[test]
    fn parses_address_edge_cases() {
        assert_eq!(parse_lsof_address("127.0.0.1:5173 (LISTEN)"), Some(("127.0.0.1".into(), 5173)));
        assert_eq!(parse_lsof_address("[fe80::1%en0]:8080"), Some(("fe80::1".into(), 8080)));
        assert_eq!(parse_lsof_address("*:0"), None);
        assert_eq!(parse_lsof_address("127.0.0.1:5173->127.0.0.1:50000"), None);
        assert_eq!(parse_lsof_address(""), None);
    }

    #[tokio::test]
    async fn a_search_that_takes_too_long_is_not_an_empty_list() {
        assert!(listening_sockets(Duration::ZERO).await.is_err());
    }

    #[tokio::test]
    async fn stop_refuses_protected_and_unverified_pids() {
        let (state, project, _) = crate::orchestrator::tests::make_test_state();
        for pid in [0, 1, std::process::id(), u32::MAX].into_iter().chain(cfg!(windows).then_some(4)) {
            assert!(stop_local_dev_server(&state.store, &project.id, pid).await.is_err(), "{pid}");
        }
    }

    #[test]
    fn a_server_belongs_to_the_innermost_project_around_it() {
        let folders = [("shop", "/work/shop"), ("shop", "/copies/shop-1"), ("docs", "/work/shop/docs"), ("blog", "/work/blog")];
        let folders = folders.map(|(id, folder)| (id.to_string(), PathBuf::from(folder)));
        let owners = |cwd: Option<&str>, command: &str| {
            let server = DetectedDevServer {
                pid: 42,
                port: 5173,
                host: "localhost".into(),
                url: "http://localhost:5173".into(),
                process: "node".into(),
                command: command.into(),
                cwd: cwd.map(Into::into),
                uptime: String::new(),
                matches_project: false,
            };
            ["shop", "docs", "blog"].into_iter().filter(|id| is_of_project(&server, id, &folders)).collect::<Vec<_>>()
        };
        assert_eq!(owners(Some("/work/shop/web"), "node server.js"), ["shop"]);
        assert_eq!(owners(Some("/copies/shop-1/web"), "node server.js"), ["shop"]);
        assert_eq!(owners(Some("/work/shop/docs/site"), "node server.js"), ["docs"]);
        // Its folder counts, whatever else its command names.
        assert_eq!(owners(Some("/work/blog"), "node server.js --public /work/shop/public"), ["blog"]);
        assert_eq!(owners(Some("/"), "node /work/shop/docs/server.js"), ["docs"]);
        assert_eq!(owners(None, "node /work/blog/server.js"), ["blog"]);
        assert!(owners(Some("/work/shop-other"), "node server.js").is_empty());
        assert!(owners(None, "node server.js").is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_the_project_of_a_server_stops_it() {
        let (state, project, chat) = crate::orchestrator::tests::make_test_state();
        let store = &state.store;
        let base = std::env::temp_dir().join(nb_core::new_id("nb-servers"));
        let folder = |name: &str| {
            let folder = base.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            folder
        };
        let of = |id: &str, root: &Path| {
            let project = nb_core::Project { id: id.into(), workspace_root: root.to_string_lossy().into(), ..project.clone() };
            store.upsert_project(&project).unwrap();
        };
        let (shop, inside, blog, copy) = (folder("shop"), folder("shop/docs"), folder("blog"), folder("copy"));
        of("proj_shop", &shop);
        of("proj_docs", &inside);
        of("proj_blog", &blog);
        store.set_thread_worktree(&chat.id, Some(copy.to_str().unwrap()), Some("copy"), None).unwrap();

        // Higher ports are not looked at, because the system hands them out.
        let serve = |folder: &Path| {
            let script = "import socket, time\ns = socket.socket()\nfor port in range(20000, 40000):\n  try: s.bind(('127.0.0.1', port)); break\n  except OSError: pass\ns.listen()\nprint('up', flush=True)\ntime.sleep(120)";
            let server = Command::new("python3").args(["-c", script]).current_dir(folder).stdout(Stdio::piped()).kill_on_drop(true).spawn();
            async {
                let mut server = server.unwrap();
                let mut said = [0; 2];
                tokio::io::AsyncReadExt::read_exact(server.stdout.as_mut().unwrap(), &mut said).await.unwrap();
                server
            }
        };
        // Looked at just before they start, so what is remembered doesn't have them.
        scan_local_dev_servers(None, None).await.unwrap();
        let (mut of_shop, mut of_docs, mut of_blog, mut of_copy) = tokio::join!(serve(&shop), serve(&inside), serve(&blog), serve(&copy));
        let pid = |server: &tokio::process::Child| server.id().unwrap();

        for (server, others) in [
            (&of_shop, ["proj_docs", "proj_blog", project.id.as_str()]),
            (&of_docs, ["proj_shop", "proj_blog", project.id.as_str()]),
            (&of_blog, ["proj_shop", "proj_docs", "proj_unknown"]),
            (&of_copy, ["proj_shop", "proj_docs", "proj_blog"]),
        ] {
            for other in others {
                let refused = stop_local_dev_server(store, other, pid(server)).await.unwrap_err().to_string();
                assert!(refused.contains("belong"), "{other}: {refused}");
            }
        }
        // Another program can have the number by now.
        let earlier = processes::started(pid(&of_shop)).await.unwrap() - chrono::Duration::seconds(1);
        assert_eq!(end_server(pid(&of_shop), earlier).await.unwrap_err().to_string(), GONE);
        tokio::time::sleep(Duration::from_millis(200)).await;
        for server in [&mut of_shop, &mut of_docs, &mut of_blog, &mut of_copy] {
            assert!(server.try_wait().unwrap().is_none(), "a refused stop ended it");
        }

        for (server, id) in [(&mut of_shop, "proj_shop"), (&mut of_copy, project.id.as_str()), (&mut of_docs, "proj_docs")] {
            let number = pid(server);
            stop_local_dev_server(store, id, number).await.unwrap();
            let still_there = scan_local_dev_servers(None, None).await.unwrap();
            assert!(!still_there.iter().any(|server| server.pid == number), "{id} is stopped and still in the list");
            tokio::time::timeout(Duration::from_secs(5), server.wait()).await.expect("it goes on").unwrap();
        }
        assert!(of_blog.try_wait().unwrap().is_none(), "nobody stopped this one");
        of_blog.kill().await.unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }
}
