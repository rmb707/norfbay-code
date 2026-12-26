//! The processes behind a command, so that ending it leaves none of them running.

use chrono::{DateTime, Utc};
#[cfg(any(target_os = "macos", test))]
use chrono::{Local, NaiveDateTime, TimeZone};
use std::time::Duration;
#[cfg(target_os = "macos")]
use tokio::process::Command;

/// Process start timestamps can round by up to a second across OS queries.
const SAME_MOMENT: chrono::Duration = chrono::Duration::seconds(2);

#[derive(Debug, Clone, PartialEq)]
pub struct Process {
    pub pid: u32,
    parent: u32,
    group: u32,
    pub started: DateTime<Utc>,
}

impl Process {
    /// Numbers are used again, so the start has to match too.
    fn is(&self, pid: u32, started: DateTime<Utc>) -> bool {
        self.pid == pid && (self.started - started).abs() <= SAME_MOMENT
    }
}

/// Protected PIDs that NB Code must never terminate (kernel/init/system/self).
fn is_protected_pid(pid: u32) -> bool {
    let min_user_pid = if cfg!(windows) { 4 } else { 1 };
    pid <= min_user_pid || pid == std::process::id()
}

#[cfg(target_os = "macos")]
async fn all() -> Vec<Process> {
    let listed = Command::new("ps").args(["-A", "-o", "pid=,ppid=,pgid=,lstart="]).env("LC_ALL", "C").output().await;
    listed.map(|out| parse(&String::from_utf8_lossy(&out.stdout))).unwrap_or_default()
}

#[cfg(target_os = "linux")]
async fn all() -> Vec<Process> {
    tokio::task::spawn_blocking(linux::all).await.unwrap_or_default()
}

#[cfg(target_os = "windows")]
async fn all() -> Vec<Process> {
    tokio::task::spawn_blocking(windows_proc::all).await.unwrap_or_default()
}

/// Reads lines such as `  42     1    42 Tue Dec  1 09:05:07 2026`.
#[cfg(any(target_os = "macos", test))]
fn parse(listed: &str) -> Vec<Process> {
    let line = |line: &str| {
        let mut words = line.split_whitespace();
        let mut number = || words.next()?.parse().ok();
        let (pid, parent, group) = (number()?, number()?, number()?);
        let started = NaiveDateTime::parse_from_str(&words.collect::<Vec<_>>().join(" "), "%a %b %e %H:%M:%S %Y").ok()?;
        Some(Process { pid, parent, group, started: Local.from_local_datetime(&started).earliest()?.into() })
    };
    listed.lines().filter_map(line).collect()
}

/// Windows keeps the number of a parent that is gone, and gives that number to another program. What is older than
/// the program with the number was not started by it.
fn is_child(process: &Process, parent: &Process) -> bool {
    process.pid != parent.pid && (cfg!(not(windows)) || process.started >= parent.started)
}

/// The group `leader` leads, and everything its members started, also in groups of their own.
fn of(all: &[Process], leader: u32) -> Vec<Process> {
    if is_protected_pid(leader) {
        return Vec::new();
    }
    let mut found: Vec<&Process> = all.iter().filter(|process| process.group == leader || process.pid == leader).collect();
    let mut next = 0;
    while let Some(&parent) = found.get(next) {
        found.extend(all.iter().filter(|process| process.parent == parent.pid && process.group != leader && is_child(process, parent)));
        next += 1;
    }
    found.into_iter().filter(|process| !is_protected_pid(process.pid)).cloned().collect()
}

/// When the system says this process started.
pub async fn started(pid: u32) -> Option<DateTime<Utc>> {
    all().await.iter().find(|process| process.pid == pid).map(|process| process.started)
}

pub async fn pids(leader: u32) -> Vec<u32> {
    of(&all().await, leader).iter().map(|process| process.pid).collect()
}

/// Asks everything `leader` started to end, and ends what is left after `patience`.
pub async fn end(leader: u32, patience: Duration) {
    if is_protected_pid(leader) {
        return;
    }
    let first = of(&all().await, leader);
    if first.is_empty() {
        return;
    }
    signal_term(&first).await;
    let asked = tokio::time::Instant::now();
    loop {
        let now = all().await;
        let left: Vec<Process> = now
            .into_iter()
            .filter(|process| !is_protected_pid(process.pid))
            .filter(|process| process.group == leader || first.iter().any(|known| process.is(known.pid, known.started)))
            .collect();
        if left.is_empty() {
            return;
        }
        if asked.elapsed() >= patience {
            return signal_kill(&left).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Ends what a crash of NB Code left of a command, and nothing else that has its number by now.
pub async fn end_leftover(leader: u32, started: DateTime<Utc>, patience: Duration) {
    if is_protected_pid(leader) {
        return;
    }
    let all = all().await;
    // On Unix, PID 1 starts with the computer; on Windows, PID 4 (System) or missing leader guard suffices.
    let restarted = all.iter().any(|process| process.pid == 1 && process.started > started + SAME_MOMENT);
    let taken = all.iter().any(|process| process.pid == leader && !process.is(leader, started));
    if !restarted && !taken {
        end(leader, patience).await;
    }
}

#[cfg(target_os = "macos")]
async fn signal_term(processes: &[Process]) {
    signal_macos("-TERM", processes).await;
}

#[cfg(target_os = "macos")]
async fn signal_kill(processes: &[Process]) {
    signal_macos("-KILL", processes).await;
}

#[cfg(target_os = "macos")]
async fn signal_macos(name: &str, processes: &[Process]) {
    let pids = processes.iter().map(|process| process.pid.to_string());
    // One that has ended meanwhile is no problem.
    let _ = Command::new("/bin/kill").arg(name).args(pids).stderr(std::process::Stdio::null()).status().await;
}

#[cfg(target_os = "linux")]
async fn signal_term(processes: &[Process]) {
    linux::signal(libc::SIGTERM, processes);
}

#[cfg(target_os = "linux")]
async fn signal_kill(processes: &[Process]) {
    linux::signal(libc::SIGKILL, processes);
}

/// Windows has no signal that asks a program without a window to end.
#[cfg(target_os = "windows")]
async fn signal_term(processes: &[Process]) {
    windows_proc::terminate(processes);
}

#[cfg(target_os = "windows")]
async fn signal_kill(processes: &[Process]) {
    windows_proc::terminate(processes);
}

#[cfg(target_os = "linux")]
mod linux {
    use super::Process;
    use chrono::DateTime;
    use std::fs;

    fn boot_time_secs() -> Option<i64> {
        let stat = fs::read_to_string("/proc/stat").ok()?;
        stat.lines().find_map(|line| line.strip_prefix("btime ")?.trim().parse::<i64>().ok())
    }

    fn ticks_per_sec() -> i64 {
        // SAFETY: `sysconf(_SC_CLK_TCK)` is a read-only POSIX query.
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        if hz > 0 { hz } else { 100 }
    }

    pub(super) fn parse_proc_stat(stat: &str, btime: i64, hz: i64) -> Option<Process> {
        // Format: `pid (comm with spaces/parens) state ppid pgrp session ... starttime(field 22)`
        let open = stat.find('(')?;
        let close = stat.rfind(')')?;
        let pid: u32 = stat[..open].trim().parse().ok()?;
        let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
        // After `)`: index 0=state, 1=ppid, 2=pgrp, ..., 19=starttime
        let parent: u32 = rest.get(1)?.parse().ok()?;
        let group: u32 = rest.get(2)?.parse().ok()?;
        let start_ticks: i64 = rest.get(19)?.parse().ok()?;
        let started_secs = btime.saturating_add(start_ticks / hz);
        let started_nanos = ((start_ticks % hz).max(0) as u32).saturating_mul((1_000_000_000 / hz.max(1)) as u32);
        let started = DateTime::from_timestamp(started_secs, started_nanos)?;
        Some(Process { pid, parent, group, started })
    }

    pub(super) fn all() -> Vec<Process> {
        let Some(btime) = boot_time_secs() else {
            return Vec::new();
        };
        let hz = ticks_per_sec();
        let Ok(entries) = fs::read_dir("/proc") else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let _pid: u32 = name.to_str()?.parse().ok()?;
                let stat = fs::read_to_string(entry.path().join("stat")).ok()?;
                parse_proc_stat(&stat, btime, hz)
            })
            .collect()
    }

    pub(super) fn signal(sig: i32, processes: &[Process]) {
        for process in processes {
            if let Ok(pid) = i32::try_from(process.pid)
                && pid > 1
            {
                // SAFETY: sending a signal to a verified positive PID.
                unsafe { libc::kill(pid, sig) };
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_proc {
    use super::Process;
    use chrono::{DateTime, Utc};
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, TerminateProcess,
    };

    /// 100-nanosecond intervals between 1601-01-01 (Windows FILETIME epoch) and 1970-01-01 (Unix epoch).
    const FILETIME_UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;

    fn filetime_to_utc(ft: FILETIME) -> Option<DateTime<Utc>> {
        let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
        let unix_ticks = ticks.checked_sub(FILETIME_UNIX_EPOCH_TICKS)?;
        let secs = (unix_ticks / 10_000_000) as i64;
        let nanos = ((unix_ticks % 10_000_000) * 100) as u32;
        DateTime::from_timestamp(secs, nanos)
    }

    /// SAFETY: `handle` has to be open.
    unsafe fn started(handle: HANDLE) -> Option<DateTime<Utc>> {
        let none = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut exited, mut kernel, mut user) = (none, none, none, none);
        let ok = unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) } != 0;
        ok.then(|| filetime_to_utc(created)).flatten()
    }

    fn process_started(pid: u32) -> Option<DateTime<Utc>> {
        // SAFETY: the handle is only used while it is open.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let at = started(handle);
            CloseHandle(handle);
            at
        }
    }

    pub(super) fn all() -> Vec<Process> {
        let mut results = Vec::new();
        let groups = nb_providers::groups();
        // SAFETY: standard Win32 ToolHelp32 process snapshot enumeration.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE || snap.is_null() {
                return results;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    let pid = entry.th32ProcessID;
                    let parent = entry.th32ParentProcessID;
                    if pid > 0 {
                        let started = process_started(pid).unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
                        let group = groups.get(&pid).copied().unwrap_or(pid);
                        results.push(Process { pid, parent, group, started });
                    }
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        results
    }

    pub(super) fn terminate(processes: &[Process]) {
        for process in processes {
            // SAFETY: the handle is only used while it is open. A program can't lose its number to another one while
            // it is, so the time it started says whether this is still the one that was found.
            unsafe {
                let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, 0, process.pid);
                if handle.is_null() {
                    continue;
                }
                if started(handle) == Some(process.started) {
                    TerminateProcess(handle, 1);
                }
                CloseHandle(handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_owns_its_group_and_whatever_that_started() {
        let at = "Tue Dec  1 09:05:07 2026";
        let listed =
            format!("1 0 1 {at}\n 50 1 50 {at}\n51 50 50 {at}\n52 51 52 {at}\n53 52 53 {at}\n54 1 50 {at}\n60 1 60 {at}\nnonsense\n");
        let all = parse(&listed);
        assert_eq!(all.len(), 7);
        let mut mine: Vec<u32> = of(&all, 50).iter().map(|process| process.pid).collect();
        mine.sort();
        assert_eq!(mine, [50, 51, 52, 53, 54]);
        assert!(of(&all, 99).is_empty());
        // Negative: protected PIDs (0, 1, self) must never be selected for termination.
        assert!(of(&all, 0).is_empty());
        assert!(of(&all, 1).is_empty());
        assert!(of(&all, std::process::id()).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_stat_handles_spaces_and_parens_in_comm() {
        let line = "4200 (my (dev) app) S 100 4200 100 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 500 0 0";
        let parsed = linux::parse_proc_stat(line, 1_700_000_000, 100).unwrap();
        assert_eq!((parsed.pid, parsed.parent, parsed.group), (4200, 100, 4200));
        assert_eq!(parsed.started.timestamp(), 1_700_000_005);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ending_a_command_ends_what_ignores_it_and_what_left_its_group() {
        use std::io::BufRead;
        let mut command = tokio::process::Command::new("/bin/bash");
        // `set -m` gives the first one a group of its own. The second one doesn't end when asked.
        // Others run the same test on this computer.
        let own = std::process::id();
        command.args(["-c", &format!("set -m; sleep 311.7{own} & set +m; (trap '' TERM; exec sleep 312.7{own}) & wait")]);
        let mut child = command.process_group(0).spawn().unwrap();
        let leader = child.id().unwrap();
        let running =
            || std::process::Command::new("pgrep").args(["-f", &format!("^sleep 31[12].7{own}")]).output().unwrap().stdout.lines().count();
        let until = async |count: usize| {
            let wait = async {
                while running() != count {
                    tokio::time::sleep(Duration::from_millis(20)).await
                }
            };
            tokio::time::timeout(Duration::from_secs(60), wait).await.expect("the number of processes is right");
        };
        until(2).await;
        let began = started(leader).await.unwrap();
        end_leftover(leader, began - chrono::Duration::hours(1), Duration::ZERO).await;
        assert_eq!(pids(leader).await.len(), 3, "another process that has the number was ended");

        end_leftover(leader, began, Duration::from_millis(300)).await;
        child.wait().await.unwrap();
        until(0).await;
    }

    /// The number of a parent that ended is given to another program, which must not take its children along.
    #[cfg(windows)]
    #[test]
    fn an_older_program_is_not_the_child_of_one_that_got_its_parents_number() {
        let at = |pid, parent, secs| Process { pid, parent, group: pid, started: DateTime::from_timestamp(secs, 0).unwrap() };
        let all = [at(500, 400, 1_000), at(501, 500, 1_001), at(700, 500, 10), at(701, 700, 11)];
        let mine: Vec<u32> = of(&all, 500).iter().map(|process| process.pid).collect();
        assert_eq!(mine, [500, 501]);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_end_leftover_respects_start_time_and_kills_matching_tree() {
        let mut child = tokio::process::Command::new("cmd.exe").args(["/C", "ping -n 30 127.0.0.1 >nul"]).spawn().unwrap();
        let leader = child.id().unwrap();
        let began = started(leader).await.expect("windows process should have start time");
        assert!(pids(leader).await.contains(&leader));

        // Negative case: wrong start timestamp (PID reuse) must NOT kill the process.
        end_leftover(leader, began - chrono::Duration::hours(1), Duration::ZERO).await;
        assert!(pids(leader).await.contains(&leader), "mismatched start time must not terminate process");

        // Negative case: protected PIDs must be ignored safely.
        end(0, Duration::ZERO).await;
        end(4, Duration::ZERO).await;
        end(std::process::id(), Duration::ZERO).await;

        // Matching start timestamp terminates the tree cleanly.
        end_leftover(leader, began, Duration::from_millis(300)).await;
        let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await.expect("child exited");
        assert!(!pids(leader).await.contains(&leader));
    }
}
