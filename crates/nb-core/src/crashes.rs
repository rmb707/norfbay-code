//! What failed in NB Code itself, kept on this computer: one entry for each kind of failure, with how often it happened
//! and in which version. It has no text of a chat or a file, and nothing sends it anywhere.
use crate::files;
use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, TryLockError};
use std::time::Instant;

const MOST_ENTRIES: usize = 200;
const TIMES_KEPT: usize = 5;
/// An error that comes a thousand times a second may not wear out the disk.
const PAUSE: std::time::Duration = std::time::Duration::from_secs(5);
const LONGEST_TEXT: usize = 400;
const LONGEST_NAME: usize = 120;
/// The app writes on in a new file after this.
const WINDOW_FILE_FULL: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    Engine,
    Window,
    Page,
    Display,
}

/// One failure, as whoever saw it tells it.
#[derive(Debug, Clone)]
pub struct Failure {
    pub part: Part,
    pub kind: String,
    pub text: String,
    /// Where in the code, or which window.
    pub place: String,
    pub at: DateTime<Utc>,
    pub version: String,
    pub commit: String,
}

/// How it went on with a window that failed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowCase {
    id: String,
    /// What the app tried, such as `reload`.
    tried: Vec<String>,
    /// `None` while it is open.
    came_back: Option<bool>,
    after_ms: Option<u64>,
    /// How busy the computer was, as the app read it.
    load: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Time {
    pub at: DateTime<Utc>,
    pub version: String,
    pub window: Option<WindowCase>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub fingerprint: String,
    pub part: Part,
    pub kind: String,
    /// The text, place, version and commit of the last time.
    pub text: String,
    pub place: String,
    pub version: String,
    pub commit: String,
    pub first_version: String,
    pub first_at: DateTime<Utc>,
    pub last_at: DateTime<Utc>,
    pub count: u64,
    /// The last few times, the newest last.
    pub times: Vec<Time>,
    /// The version that ran when someone said that it is fixed.
    pub fixed_in: Option<String>,
    /// It happened again in a later version than that.
    pub is_back: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct PendingIps {
    id: String,
    fingerprint: String,
    at: DateTime<Utc>,
    noticed_at: DateTime<Utc>,
    #[serde(default)]
    started_at: Option<DateTime<Utc>>,
    alive_at: DateTime<Utc>,
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default)]
    version: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    entries: Vec<Entry>,
    /// Cases in the app's files that are counted already.
    windows: BTreeSet<String>,
    /// Unenriched `app_ended` crashes still waiting briefly for a late macOS `.ips` report.
    pending_ips: Vec<PendingIps>,
}

#[derive(Default)]
struct Kept {
    record: Record,
    is_changed: bool,
    saved: Option<Instant>,
}

pub struct Crashes {
    home: PathBuf,
    kept: Mutex<Kept>,
}

fn file(home: &Path) -> PathBuf {
    home.join("crashes.json")
}

/// What is saved, for when NB Code isn't running.
pub fn saved(home: &Path) -> Vec<Entry> {
    newest_first(files::read::<Record>(&file(home)).entries)
}

fn newest_first(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.last_at));
    entries
}

impl Crashes {
    pub fn open(home: &Path) -> Self {
        let record = files::read(&file(home));
        Self { home: home.into(), kept: Mutex::new(Kept { record, ..Kept::default() }) }
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Counts a failure, and saves it unless something was saved just now. `save` has the rest.
    pub fn note(&self, failure: Failure) -> Result<()> {
        self.note_in(&mut self.kept(), failure)
    }

    /// The same for a panic. It can come from this file, and then its own thread has the record and never gives it back.
    pub fn note_panic(&self, failure: Failure) -> Result<()> {
        for _ in 0..100 {
            match self.kept.try_lock() {
                Ok(mut kept) => return self.note_in(&mut kept, failure),
                Err(TryLockError::Poisoned(e)) => return self.note_in(&mut e.into_inner(), failure),
                Err(TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
        anyhow::bail!("the record was in use")
    }

    fn note_in(&self, kept: &mut Kept, failure: Failure) -> Result<()> {
        kept.record.count(failure, None);
        kept.is_changed = true;
        self.save_in(kept, false)
    }

    /// Saves what waits. Without `at_once`, only if the last time was a while ago.
    pub fn save(&self, at_once: bool) -> Result<()> {
        self.save_in(&mut self.kept(), at_once)
    }

    fn save_in(&self, kept: &mut Kept, at_once: bool) -> Result<()> {
        if !kept.is_changed || (!at_once && kept.saved.is_some_and(|saved| saved.elapsed() < PAUSE)) {
            return Ok(());
        }
        // Also when it fails: a full disk isn't asked again at each error.
        kept.saved = Some(Instant::now());
        files::write(&file(&self.home), &kept.record)?;
        kept.is_changed = false;
        Ok(())
    }

    pub fn entries(&self) -> Vec<Entry> {
        newest_first(self.kept().record.entries.clone())
    }

    /// `false` when there is no such entry.
    pub fn mark_fixed(&self, fingerprint: &str, version: &str) -> Result<bool> {
        let mut kept = self.kept();
        let Some(entry) = kept.record.entries.iter_mut().find(|entry| entry.fingerprint == fingerprint) else { return Ok(false) };
        (entry.fixed_in, entry.is_back) = (Some(version.into()), false);
        kept.is_changed = true;
        self.save_in(&mut kept, true)?;
        Ok(true)
    }

    /// Takes in what the app wrote about its windows. A case that was open before `started` is over: NB Code was quit
    /// meanwhile. Should the window still come back, its next line says so.
    pub fn read_windows(&self, started: DateTime<Utc>) -> Result<()> {
        let system_start = crate::system_start().unwrap_or_default();
        self.read_windows_in(started, Utc::now(), &system_start, default_ips_dir().as_deref(), &mut 0)
    }

    fn read_windows_in(
        &self,
        started: DateTime<Utc>,
        now: DateTime<Utc>,
        system_start: &str,
        ips_dir: Option<&Path>,
        ips_scans: &mut usize,
    ) -> Result<()> {
        let (current, previous) = (self.home.join("logs/window.jsonl"), self.home.join("logs/window.previous.jsonl"));
        // The app may have written its last lines to the file that was moved away, so that one is read again too.
        let mut cases: Vec<WindowLine> = Vec::new();
        for line in lines(&previous)?.into_iter().chain(lines(&current)?) {
            match cases.iter_mut().find(|case| case.id == line.id) {
                Some(case) => *case = line,
                None => cases.push(line),
            }
        }
        if let Some(ended) = dead_desktop_app(&self.home, system_start, is_process_alive)
            && !cases.iter().any(|case| case.id == ended.id)
        {
            cases.push(ended);
        }
        let mut kept = self.kept();
        let record = &mut kept.record;
        let ids: BTreeSet<String> = cases.iter().map(|case| case.id.clone()).collect();
        let mut is_changed = record.windows != ids;
        // Look again for reports that were not there yet, before new cases, so that none is looked for twice in one call.
        // Nothing looks on a timer, so a case that waited too long gets one last look before it is given up.
        if !record.pending_ips.is_empty() {
            let pending = std::mem::take(&mut record.pending_ips);
            let mut still_pending = Vec::new();
            for item in pending {
                let found = ips_dir.and_then(|dir| {
                    *ips_scans += 1;
                    find_matching_ips(dir, item.pid, item.started_at, item.alive_at, now)
                });
                if let Some(ips) = found {
                    record.replace_occurrence(&item.fingerprint, item.at);
                    let failure = app_ended_failure(Some(ips), item.alive_at, item.version);
                    record.count(failure, None);
                    is_changed = true;
                } else if now - item.noticed_at > Duration::seconds(LATE_IPS_WINDOW_SECS) {
                    is_changed = true;
                } else {
                    still_pending.push(item);
                }
            }
            record.pending_ips = still_pending;
        }
        for line in cases {
            let is_counted = record.windows.contains(&line.id);
            if line.failed == "app_ended" {
                // Never scan `.ips` reports for an already-counted app crash; pending late reports were handled above.
                if is_counted {
                    continue;
                }
                let Some(alive_at) = DateTime::from_timestamp_millis(line.at) else { continue };
                let started_at = line.started_at.and_then(DateTime::from_timestamp_millis);
                let ips = ips_dir.and_then(|dir| {
                    *ips_scans += 1;
                    find_matching_ips(dir, line.pid, started_at, alive_at, now)
                });
                let has_ips = ips.is_some();
                let failure = app_ended_failure(ips, alive_at, line.version.clone());
                let fp = record.count(failure, None);
                if !has_ips && ips_dir.is_some() {
                    record.pending_ips.push(PendingIps {
                        id: line.id,
                        fingerprint: fp,
                        at: alive_at,
                        noticed_at: now,
                        started_at,
                        alive_at,
                        pid: line.pid,
                        version: line.version,
                    });
                }
                is_changed = true;
                continue;
            }
            let Some((failure, case)) = line.told(started) else { continue };
            if !is_counted {
                record.count(failure, Some(case));
                continue;
            }
            let known = record.entries.iter_mut().flat_map(|entry| &mut entry.times).filter_map(|time| time.window.as_mut());
            if let Some(known) = known.into_iter().find(|known| known.id == case.id && **known != case) {
                *known = case;
                is_changed = true;
            }
        }
        record.windows = ids;
        kept.is_changed |= is_changed;
        // Moved only once its cases are safe.
        let is_full = std::fs::metadata(&current).is_ok_and(|file| file.len() > WINDOW_FILE_FULL);
        self.save_in(&mut kept, is_full)?;
        if is_full {
            std::fs::rename(&current, &previous)?;
        }
        Ok(())
    }
}

impl Record {
    /// Removes one fallback occurrence when a late `.ips` report arrives so the enriched entry keeps the same total count.
    fn replace_occurrence(&mut self, fingerprint: &str, at: DateTime<Utc>) {
        let Some(pos) = self.entries.iter().position(|entry| entry.fingerprint == fingerprint) else { return };
        if self.entries[pos].count <= 1 {
            self.entries.remove(pos);
            return;
        }
        let entry = &mut self.entries[pos];
        entry.count -= 1;
        if let Some(tpos) = entry.times.iter().rposition(|t| t.at == at) {
            entry.times.remove(tpos);
        }
        if let Some(last) = entry.times.last() {
            entry.last_at = last.at;
            entry.version = last.version.clone();
        }
    }

    fn count(&mut self, failure: Failure, window: Option<WindowCase>) -> String {
        let Failure { part, kind, text, place, at, version, commit } = failure;
        let (kind, version, commit) = (plain(&kind, LONGEST_NAME), plain(&version, LONGEST_NAME), plain(&commit, LONGEST_NAME));
        let (text, place) = (without_content(&text), clean_place(&place));
        // Every `unwrap` that fails says the same, so in the engine the file tells them apart. Its lines move with each change.
        // For window app crashes, the top frame name (without offset) tells two crashes with the same signal apart.
        let key_place = match part {
            Part::Engine => place.rsplitn(3, ':').last().unwrap_or_default(),
            Part::Window if window.is_none() => top_frame_name(&place),
            _ => "",
        };
        let fingerprint = fingerprint(part, &kind, key_place, &text);
        let time = Time { at, version: version.clone(), window };
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.fingerprint == fingerprint) {
            entry.count += 1;
            entry.is_back |= entry.fixed_in.as_ref().is_some_and(|fixed| crate::is_version_newer(&version, fixed));
            // What the app writes about its windows can be older than what is known.
            if at >= entry.last_at {
                (entry.text, entry.place, entry.version, entry.commit, entry.last_at) = (text, place, version, commit, at);
            } else if at < entry.first_at {
                (entry.first_at, entry.first_version) = (at, version);
            }
            entry.times.push(time);
            entry.times.sort_by_key(|time| time.at);
            let too_many = entry.times.len().saturating_sub(TIMES_KEPT);
            entry.times.drain(..too_many);
            return fingerprint;
        }
        self.entries.push(Entry {
            fingerprint: fingerprint.clone(),
            part,
            kind,
            text,
            place,
            first_version: version.clone(),
            version,
            commit,
            first_at: at,
            last_at: at,
            count: 1,
            times: vec![time],
            fixed_in: None,
            is_back: false,
        });
        if self.entries.len() > MOST_ENTRIES
            && let Some(oldest) = (0..self.entries.len()).min_by_key(|&at| self.entries[at].last_at)
        {
            self.entries.remove(oldest);
        }
        fingerprint
    }
}

/// First frame name from a window app crash place (`"frame1 <- frame2"` or `"image+0x123 <- ..."`), without offset.
fn top_frame_name(place: &str) -> &str {
    let first = place.split(" <- ").next().unwrap_or_default().trim();
    first.split('+').next().unwrap_or(first).trim()
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

fn plain(text: &str, limit: usize) -> String {
    let mut text = crate::redact_text(text);
    if let Some(home) = std::env::home_dir().filter(|home| home.parent().is_some()) {
        text = text.replace(&*home.to_string_lossy(), "~");
    }
    text.trim().chars().take(limit).collect()
}

/// Drops any URL query or fragment from `place` before redacting and bounding it.
fn clean_place(place: &str) -> String {
    let cut = place.split(['?', '#']).next().unwrap_or_default();
    plain(cut, LONGEST_NAME)
}

/// Error texts quote what they stumbled over, and that can be a message of a chat or a line of a file.
fn without_content(text: &str) -> String {
    static NAMES: LazyLock<Regex> = LazyLock::new(|| regex(r"^`(?:\w+::\w+\(\)|None|Some|Ok|Err)`$"));
    static TICKS: LazyLock<Regex> = LazyLock::new(|| regex(r"`[^`]*`?"));
    static QUOTES: LazyLock<Regex> = LazyLock::new(|| regex(r#"(?s)".*"|".*$|“.*”|“.*$"#));
    static SENTENCES: LazyLock<Regex> = LazyLock::new(|| regex(r"(^|[\s(:=,])'[^']*\s[^']*'"));
    static FOLDERS: LazyLock<Regex> = LazyLock::new(|| regex(r#"(^|[\s(:='])(?:~|[A-Za-z]:)?[/\\](?:[^\s/\\:'")]+[/\\])+"#));
    let mut text = crate::redact_text(text);
    // What is quoted can have the same marks in it, so everything up to the last one goes.
    if let Some(first) = TICKS.find_iter(&text).find(|quoted| !NAMES.is_match(quoted.as_str())).map(|quoted| quoted.start()) {
        let end = text.rfind('`').filter(|last| *last > first).map_or(text.len(), |last| last + 1);
        text.replace_range(first..end, "`…`");
    }
    let text = QUOTES.replace_all(&text, "\"…\"");
    let text = SENTENCES.replace_all(&text, "$1'…'");
    plain(&FOLDERS.replace_all(&text, "$1…/"), LONGEST_TEXT)
}

/// The same for the same failure, whatever numbers, ids and paths it names.
fn fingerprint(part: Part, kind: &str, file: &str, text: &str) -> String {
    static CHANGING: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}|\S*[/\\]\S*|\b\w*\d\w*\b"));
    let same = CHANGING.replace_all(text, "#");
    hex::encode(&Sha256::digest(format!("{part:?}\n{kind}\n{file}\n{same}"))[..8])
}

#[derive(Debug, Deserialize)]
struct WindowLine {
    id: String,
    /// In milliseconds.
    at: i64,
    #[serde(default)]
    started_at: Option<i64>,
    #[serde(default)]
    pid: Option<u32>,
    failed: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    version: String,
    #[serde(default)]
    window: String,
    #[serde(default)]
    tried: Vec<String>,
    #[serde(default)]
    came_back: Option<bool>,
    #[serde(default)]
    after_ms: Option<u64>,
    #[serde(default)]
    load: Option<i64>,
}

const APP_BUNDLE_ID: &str = "com.norfbay.nbcode";
const APP_IPS_PREFIX: &str = "nb-code-desktop";
const MAX_IPS_BYTES: u64 = 4 * 1024 * 1024;
const LATE_IPS_WINDOW_SECS: i64 = 10 * 60;

#[derive(Debug, Deserialize)]
struct DesktopRunning {
    version: String,
    pid: u32,
    started_at_ms: i64,
    alive_at_ms: i64,
    system_start: String,
    was_asked_to_end: bool,
}

fn dead_desktop_app(home: &Path, system_start: &str, alive: impl Fn(u32) -> bool) -> Option<WindowLine> {
    let raw = std::fs::read(home.join("desktop-running.json")).ok()?;
    let last: DesktopRunning = serde_json::from_slice(&raw).ok()?;
    if last.was_asked_to_end || !is_same_start(&last.system_start, system_start) {
        return None;
    }
    if last.pid > 0 && alive(last.pid) {
        return None;
    }
    Some(WindowLine {
        id: format!("app-{}-{}", last.pid, last.started_at_ms),
        at: last.alive_at_ms,
        started_at: Some(last.started_at_ms),
        pid: Some(last.pid),
        failed: "app_ended".into(),
        reason: None,
        version: last.version,
        window: "app".into(),
        tried: Vec::new(),
        came_back: None,
        after_ms: None,
        load: None,
    })
}

fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        if pid > i32::MAX as u32 {
            return false;
        }
        // SAFETY: `pid` is in `1..=i32::MAX`, and signal 0 only probes process existence.
        if unsafe { libc::kill(pid as libc::pid_t, 0) } == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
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

fn default_ips_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::home_dir().map(|home| home.join("Library/Logs/DiagnosticReports"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

struct IpsCrash {
    kind: String,
    reason: Option<String>,
    frames: String,
    at: Option<DateTime<Utc>>,
}

fn parse_ips_time(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_str(raw.trim(), "%Y-%m-%d %H:%M:%S%.f %z")
        .or_else(|_| DateTime::parse_from_str(raw.trim(), "%Y-%m-%d %H:%M:%S %z"))
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn parse_ips(raw: &str, pid: Option<u32>, window_start: DateTime<Utc>, window_end: DateTime<Utc>) -> Option<IpsCrash> {
    let (hdr_str, body_str) = raw.split_once('\n')?;
    let hdr: serde_json::Value = serde_json::from_str(hdr_str).ok()?;
    let body: serde_json::Value = serde_json::from_str(body_str).ok()?;
    let bundle = hdr["bundleID"].as_str().or_else(|| body["bundleInfo"]["CFBundleIdentifier"].as_str())?;
    if bundle != APP_BUNDLE_ID {
        return None;
    }
    if let (Some(want), Some(got)) = (pid.filter(|&p| p > 0), body["pid"].as_u64().map(|n| n as u32))
        && want != got
    {
        return None;
    }
    let at = body["captureTime"].as_str().and_then(parse_ips_time).or_else(|| hdr["timestamp"].as_str().and_then(parse_ips_time));
    if let Some(captured) = at
        && (captured < window_start || captured > window_end)
    {
        return None;
    }
    let kind = body["exception"]["signal"]
        .as_str()
        .or_else(|| body["exception"]["type"].as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("ended")
        .to_string();
    let asi_lines: Vec<&str> = body["asi"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.values())
        .filter_map(|v| v.as_array())
        .flatten()
        .filter_map(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let reason = asi_lines
        .iter()
        .find(|s| !s.starts_with("Abort Cause"))
        .or_else(|| asi_lines.first())
        .copied()
        .or_else(|| body["termination"]["indicator"].as_str())
        .or_else(|| body["exception"]["type"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let images = body["usedImages"].as_array();
    let frames = body["faultingThread"]
        .as_u64()
        .and_then(|idx| body["threads"].as_array()?.get(idx as usize))
        .and_then(|thread| thread["frames"].as_array())
        .map(|list| {
            list.iter()
                .take(4)
                .map(|frame| {
                    if let Some(sym) = frame["symbol"].as_str().map(|s| s.split('(').next().unwrap_or(s).trim()).filter(|s| !s.is_empty()) {
                        return sym.to_string();
                    }
                    let img = frame["imageIndex"]
                        .as_u64()
                        .and_then(|i| images.and_then(|imgs| imgs.get(i as usize)))
                        .and_then(|im| im["name"].as_str())
                        .unwrap_or("?");
                    let off = frame["imageOffset"].as_u64().unwrap_or(0);
                    format!("{img}+0x{off:x}")
                })
                .collect::<Vec<_>>()
                .join(" <- ")
        })
        .unwrap_or_default();
    Some(IpsCrash { kind, reason, frames, at })
}

fn find_matching_ips(
    dir: &Path,
    pid: Option<u32>,
    started_at: Option<DateTime<Utc>>,
    alive_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Option<IpsCrash> {
    let entries = std::fs::read_dir(dir).ok()?;
    let window_start = started_at.map_or_else(|| alive_at - Duration::seconds(60), |s| s - Duration::seconds(10));
    // With a matching PID, bound by the time of the look rather than `alive_at + 180s` (sleep can leave `alive_at` hours old).
    let window_end = if pid.is_some_and(|p| p > 0) { now.max(alive_at) + Duration::seconds(60) } else { alive_at + Duration::seconds(180) };
    let mut best: Option<IpsCrash> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if !name.starts_with(APP_IPS_PREFIX) || !name.ends_with(".ips") {
            continue;
        }
        if entry.metadata().map_or(true, |m| !m.is_file() || m.len() > MAX_IPS_BYTES) {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else { continue };
        let Some(parsed) = parse_ips(&raw, pid, window_start, window_end) else { continue };
        if best.as_ref().is_none_or(|cur| parsed.at > cur.at) {
            best = Some(parsed);
        }
    }
    best
}

fn app_ended_failure(ips: Option<IpsCrash>, alive_at: DateTime<Utc>, version: String) -> Failure {
    let (at, kind, text, place) = match ips {
        Some(ips) => {
            let at = ips.at.unwrap_or(alive_at);
            let text = match ips.reason {
                Some(reason) => format!("The window app ended: {reason}"),
                None => "The window app ended without being asked".into(),
            };
            (at, ips.kind, text, ips.frames)
        }
        None => (alive_at, "ended".into(), "The window app ended without being asked".into(), String::new()),
    };
    Failure { part: Part::Window, kind, text, place, at, version, commit: String::new() }
}

impl WindowLine {
    /// `None` when its time is no time.
    fn told(self, started: DateTime<Utc>) -> Option<(Failure, WindowCase)> {
        let at = DateTime::from_timestamp_millis(self.at)?;
        let (part, text) = match self.failed.as_str() {
            "no_picture" => (Part::Display, "The window showed no picture"),
            "display_ended" => (Part::Display, "What draws the window ended"),
            "no_answer" => (Part::Window, "The window didn't answer"),
            "page_ended" => (Part::Window, "The page in the window ended"),
            other => (Part::Window, other),
        };
        let text = match &self.reason {
            Some(reason) => format!("{text}: {reason}"),
            None => text.into(),
        };
        let failure = Failure { part, kind: self.failed, text, place: self.window, at, version: self.version, commit: String::new() };
        let case = WindowCase {
            id: self.id,
            tried: self.tried.iter().map(|tried| plain(tried, LONGEST_NAME)).collect(),
            came_back: self.came_back.or((at < started).then_some(false)),
            after_ms: self.after_ms,
            load: self.load,
        };
        Some((failure, case))
    }
}

/// The lines that are written to the end and can be read.
fn lines(path: &Path) -> Result<Vec<WindowLine>> {
    let text = match std::fs::read(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        found => String::from_utf8_lossy(&found?).into_owned(),
    };
    let whole = text.rfind('\n').map_or("", |end| &text[..end]);
    Ok(whole.lines().filter_map(|line| serde_json::from_str(line).ok()).collect())
}

impl WindowCase {
    /// How it went on, in words.
    fn outcome(&self) -> String {
        let after = self.after_ms.map(|ms| format!(" after {:.1} s", ms as f64 / 1000.0)).unwrap_or_default();
        let outcome = match self.came_back {
            Some(true) => format!("came back{after}"),
            Some(false) => "didn't come back before NB Code was quit".into(),
            None => "has not come back yet".into(),
        };
        let tried = if self.tried.is_empty() { String::new() } else { format!(", tried: {}", self.tried.join(", ")) };
        let load = self.load.map(|load| format!(", load {load}")).unwrap_or_default();
        outcome + &tried + &load
    }
}

impl Entry {
    /// For someone who looks for the cause. Times are UTC, because it is read elsewhere.
    pub fn report(&self) -> String {
        let when = |at: DateTime<Utc>| at.format("%Y-%m-%d %H:%M:%S UTC").to_string();
        let build = if self.commit.is_empty() { self.version.clone() } else { format!("{} ({})", self.version, self.commit) };
        let mut text = format!(
            "{:?}, {}: {}\nHappened {}\nFirst: {} in {}\nLast: {} in {build}\n",
            self.part,
            self.kind,
            self.text,
            if self.count == 1 { "once".into() } else { format!("{} times", self.count) },
            when(self.first_at),
            self.first_version,
            when(self.last_at),
        );
        if !self.place.is_empty() {
            text += &format!("Where: {}\n", self.place);
        }
        if let Some(fixed) = &self.fixed_in {
            text += &format!("Fixed in {fixed}{}\n", if self.is_back { ", and back after that" } else { "" });
        }
        for time in self.times.iter().rev() {
            let outcome = time.window.as_ref().map(|case| format!(", {}", case.outcome())).unwrap_or_default();
            text += &format!("- {} in {}{outcome}\n", when(time.at), time.version);
        }
        text
    }
}

/// The NB Code that runs, or ran last. It says by itself when it was asked to end, so one that doesn't say it was cut off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Running {
    pub version: String,
    pub commit: String,
    pub started_at: DateTime<Utc>,
    pub alive_at: DateTime<Utc>,
    /// Names the time since the computer was started.
    pub system_start: String,
    pub was_asked_to_end: bool,
}

impl Running {
    fn file(home: &Path) -> PathBuf {
        home.join("running.json")
    }

    /// The one before. `None` also for a file that can't be read, which says nothing about how it ended.
    pub fn last(home: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(Self::file(home)).ok()?).ok()
    }

    pub fn save(&self, home: &Path) -> Result<()> {
        Ok(files::write_private(&Self::file(home), &serde_json::to_vec_pretty(self)?)?)
    }

    /// What is wrong with how it ended, seen from a computer that was started at `system_start`.
    pub fn failure(self, system_start: &str) -> Option<Failure> {
        if self.was_asked_to_end {
            return None;
        }
        let (kind, text) = if is_same_start(&self.system_start, system_start) {
            ("ended", "NB Code ended without being asked")
        } else {
            ("restarted", "The computer restarted or lost power while NB Code was running")
        };
        Some(Failure {
            part: Part::Engine,
            kind: kind.into(),
            text: text.into(),
            place: String::new(),
            at: self.alive_at,
            version: self.version,
            commit: self.commit,
        })
    }
}

/// Windows only says how long it has been on, so there the start is a time, and setting the clock moves it a little.
fn is_same_start(one: &str, other: &str) -> bool {
    let parse_ms = |s: &str| {
        s.strip_prefix("ms:")
            .and_then(|n| n.parse::<i64>().ok())
            .and_then(DateTime::from_timestamp_millis)
            .or_else(|| s.parse::<DateTime<Utc>>().ok())
    };
    match (parse_ms(one), parse_ms(other)) {
        (Some(one), Some(other)) => (one - other).abs() < Duration::seconds(30),
        _ => one.trim_matches(['\0', '\n', '\r', ' ']) == other.trim_matches(['\0', '\n', '\r', ' ']),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::Folder;

    fn failure(text: &str) -> Failure {
        Failure {
            part: Part::Engine,
            kind: "panic".into(),
            text: text.into(),
            place: "crates/a/src/b.rs:12".into(),
            at: Utc::now(),
            version: "1.2.0".into(),
            commit: "abc1234".into(),
        }
    }

    #[test]
    fn the_same_words_from_another_file_are_another_failure() {
        let mut record = Record::default();
        for place in ["crates/a/src/b.rs:12:5", "crates/a/src/b.rs:90:1", "crates/a/src/c.rs:12:5", r"C:\a\d.rs:1:1", r"C:\a\e.rs:1:1"] {
            record.count(Failure { place: place.into(), ..failure("called `Option::unwrap()` on a `None` value") }, None);
        }
        assert_eq!(record.entries.iter().map(|entry| entry.count).collect::<Vec<_>>(), [2, 1, 1, 1]);
        // The file of a page has another name in each version.
        for place in ["assets/index-a1.js:1:1", "assets/index-b2.js:1:1"] {
            record.count(Failure { part: Part::Page, place: place.into(), ..failure("x is undefined") }, None);
        }
        assert_eq!(record.entries.last().unwrap().count, 2);
    }

    #[test]
    fn a_panic_while_its_own_thread_has_the_record_does_not_wait_for_ever() {
        let folder = Folder::new();
        let crashes = Crashes::open(&folder.0);
        let kept = crashes.kept();
        assert!(crashes.note_panic(failure("in the middle")).is_err());
        drop(kept);
        crashes.note_panic(failure("after that")).unwrap();
        assert_eq!(crashes.entries().len(), 1);
    }

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
    }

    #[test]
    fn the_same_failure_is_one_entry_whatever_it_names() {
        let folder = Folder::new();
        let crashes = Crashes::open(&folder.0);
        for text in [
            "thread thr_ba7d753a has 3 of 12 parts in /tmp/one/a.txt",
            "thread thr_0f2b1d8a has 14 of 9 parts in /var/two/b.txt",
            "thread 6fa459ea-ee8a-3ca4-894e-db77e160355e has 1 of 2 parts in C:\\work\\c.txt",
        ] {
            crashes.note(failure(text)).unwrap();
        }
        crashes.note(failure("thread has no parts")).unwrap();
        crashes.note(Failure { part: Part::Page, ..failure("thread has no parts") }).unwrap();
        crashes.note(Failure { kind: "TypeError".into(), ..failure("thread has no parts") }).unwrap();
        let mut counts: Vec<u64> = crashes.entries().iter().map(|entry| entry.count).collect();
        counts.sort_unstable();
        assert_eq!(counts, [1, 1, 1, 3]);
    }

    #[test]
    fn an_entry_says_when_first_and_last_and_in_which_version() {
        let folder = Folder::new();
        let crashes = Crashes::open(&folder.0);
        for n in 0..9 {
            crashes.note(Failure { at: at(n), version: format!("1.{n}.0"), ..failure("it broke") }).unwrap();
        }
        // One the app wrote down earlier and that is read only now.
        crashes.note(Failure { at: at(-5), version: "1.0.0-old".into(), ..failure("it broke") }).unwrap();
        let entries = crashes.entries();
        let [entry] = &entries[..] else { panic!("{entries:?}") };
        assert_eq!((entry.count, entry.first_at, entry.last_at), (10, at(-5), at(8)));
        assert_eq!((entry.first_version.as_str(), entry.version.as_str()), ("1.0.0-old", "1.8.0"));
        assert_eq!(entry.times.iter().map(|time| time.at).collect::<Vec<_>>(), [at(4), at(5), at(6), at(7), at(8)]);
    }

    #[test]
    fn the_oldest_kind_makes_room() {
        let folder = Folder::new();
        let crashes = Crashes::open(&folder.0);
        let name = |n: usize| "x".repeat(n + 1);
        for n in 0..MOST_ENTRIES + 3 {
            // The very first one happens again, so it isn't the oldest any more.
            crashes.note(Failure { at: at(n as i64), ..failure(&name(n)) }).unwrap();
            crashes.note(Failure { at: at(n as i64), ..failure(&name(0)) }).unwrap();
        }
        let kinds: BTreeSet<usize> = crashes.entries().iter().map(|entry| entry.text.len()).collect();
        assert_eq!(kinds.len(), MOST_ENTRIES);
        assert!(kinds.contains(&1) && !kinds.contains(&2) && !kinds.contains(&4) && kinds.contains(&5), "{kinds:?}");
    }

    #[test]
    fn keys_and_what_people_wrote_stay_out() {
        let folder = Folder::new();
        let crashes = Crashes::open(&folder.0);
        let key = format!("sk-ant-api03-{}", "a1B2c3D4".repeat(6));
        let home = std::env::home_dir().unwrap();
        for text in [
            format!("the server said no to {key}"),
            "byte index 7 is out of bounds of `our secret plan has a ` in it`".into(),
            "called `Result::unwrap()` on an `Err` value: Error(\"invalid type: string \\\"our secret plan\\\"\", line: 1)".into(),
            "Unexpected token 'o', \"our secret plan\"... is not valid JSON".into(),
            "Unexpected token in \"our secret plan that is cut o".into(),
            "Can't find variable: 'our secret plan'".into(),
            format!("could not open {}/secret/plan/notes.md", home.display()),
        ] {
            crashes.note(Failure { place: format!("{}/src/a.rs:1", home.display()), ..failure(&text) }).unwrap();
        }
        crashes.save(true).unwrap();
        let saved = std::fs::read_to_string(file(&folder.0)).unwrap();
        for private in ["a1B2c3D4", "secret", "plan", &*home.to_string_lossy()] {
            assert!(!saved.contains(private), "{private} is in {saved}");
        }
        let texts: Vec<String> = crashes.entries().into_iter().map(|entry| entry.text).collect();
        assert!(texts.iter().any(|text| text.starts_with("called `Result::unwrap()` on an `Err` value")), "{texts:?}");
        assert!(texts.iter().any(|text| text.ends_with("notes.md")), "{texts:?}");
    }

    #[test]
    fn a_damaged_file_costs_only_what_is_damaged() {
        let folder = Folder::new();
        std::fs::write(file(&folder.0), "{ \"entries\": [ {").unwrap();
        let crashes = Crashes::open(&folder.0);
        assert!(crashes.entries().is_empty());
        crashes.note(failure("it broke")).unwrap();
        crashes.save(true).unwrap();

        let mut saved: serde_json::Value = serde_json::from_slice(&std::fs::read(file(&folder.0)).unwrap()).unwrap();
        saved["entries"].as_array_mut().unwrap().push(serde_json::json!({ "part": "from_the_future" }));
        saved["more"] = true.into();
        std::fs::write(file(&folder.0), saved.to_string()).unwrap();
        assert_eq!(Crashes::open(&folder.0).entries().len(), 1);
    }

    #[test]
    fn a_storm_is_counted_whole_and_written_seldom() {
        let folder = Folder::new();
        let crashes = Crashes::open(&folder.0);
        let on_disk = || saved(&folder.0).first().map_or(0, |entry| entry.count);
        for n in 0..2_000 {
            crashes.note(failure(&format!("part {n} broke"))).unwrap();
        }
        assert_eq!(on_disk(), 1, "only the first is written at once");
        crashes.save(false).unwrap();
        assert_eq!(on_disk(), 1);
        crashes.save(true).unwrap();
        assert_eq!(on_disk(), 2_000);
    }

    #[test]
    fn it_is_back_only_in_a_later_version_than_the_fix() {
        let folder = Folder::new();
        let crashes = Crashes::open(&folder.0);
        let happens = |version: &str| {
            crashes.note(Failure { version: version.into(), ..failure("it broke") }).unwrap();
            crashes.entries()[0].is_back
        };
        assert!(!happens("1.2.0"));
        let id = crashes.entries()[0].fingerprint.clone();
        assert!(crashes.mark_fixed(&id, "1.3.0").unwrap());
        assert!(!crashes.mark_fixed("something else", "1.3.0").unwrap());
        assert!(!happens("1.2.0"), "a window that was still open");
        assert!(!happens("1.3.0"));
        assert!(happens("1.10.0"));
        assert!(happens("1.3.0"), "it stays back until someone fixes it again");
        assert!(Crashes::open(&folder.0).mark_fixed(&id, "1.10.0").unwrap());
        assert!(!saved(&folder.0)[0].is_back);
    }

    fn running() -> Running {
        Running {
            version: "1.2.0".into(),
            commit: "abc1234".into(),
            started_at: at(0),
            alive_at: at(60),
            system_start: "one".into(),
            was_asked_to_end: false,
        }
    }

    #[test]
    fn how_the_last_one_ended() {
        let cut_off = running().failure("one").unwrap();
        assert_eq!((cut_off.kind.as_str(), cut_off.at, cut_off.version.as_str()), ("ended", at(60), "1.2.0"));
        assert_eq!(running().failure("two").unwrap().kind, "restarted");
        assert!(Running { was_asked_to_end: true, ..running() }.failure("one").is_none());
        assert!(Running { was_asked_to_end: true, ..running() }.failure("two").is_none());

        let since = |seconds| at(seconds).to_rfc3339();
        assert_eq!(Running { system_start: since(0), ..running() }.failure(&since(2)).unwrap().kind, "ended");
        assert_eq!(Running { system_start: since(0), ..running() }.failure(&since(90)).unwrap().kind, "restarted");
    }

    #[test]
    fn a_note_that_cannot_be_read_says_nothing() {
        let folder = Folder::new();
        assert_eq!(Running::last(&folder.0), None);
        running().save(&folder.0).unwrap();
        assert_eq!(Running::last(&folder.0), Some(running()));
        std::fs::write(Running::file(&folder.0), "{ \"version\": ").unwrap();
        assert_eq!(Running::last(&folder.0), None);
    }

    /// Adds to the app's file, as the app does.
    fn write(folder: &Folder, text: &str) {
        use std::io::Write;
        std::fs::create_dir_all(folder.0.join("logs")).unwrap();
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(folder.0.join("logs/window.jsonl")).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    fn line(id: &str, seconds: i64, failed: &str, rest: &str) -> String {
        let at = at(seconds).timestamp_millis();
        format!("{{\"id\":\"{id}\",\"at\":{at},\"version\":\"1.2.0\",\"window\":\"main\",\"failed\":\"{failed}\"{rest}}}\n")
    }

    const OPEN: &str = r#","tried":[],"came_back":null,"after_ms":null,"load":112"#;
    const BACK: &str = r#","tried":["new_page"],"came_back":true,"after_ms":7400"#;
    const TRIES: &str = r#","tried":["new_page"],"came_back":null,"after_ms":null,"load":112"#;

    fn outcomes(crashes: &Crashes) -> Vec<(u64, Vec<Option<bool>>)> {
        let of = |entry: Entry| (entry.count, entry.times.iter().map(|time| time.window.as_ref().unwrap().came_back).collect());
        crashes.entries().into_iter().map(of).collect()
    }

    #[test]
    fn each_case_of_a_window_counts_once() {
        let folder = Folder::new();
        let crashes = Crashes::open(&folder.0);
        crashes.read_windows(at(0)).unwrap();
        assert!(crashes.entries().is_empty(), "there is no file yet");

        write(&folder, &line("a", 1, "no_picture", OPEN));
        crashes.read_windows(at(0)).unwrap();
        assert_eq!(outcomes(&crashes), [(1, vec![None])]);
        // One line for each try, and one when it's back.
        write(&folder, &line("a", 1, "no_picture", TRIES).repeat(2));
        write(&folder, &line("a", 1, "no_picture", BACK));
        write(&folder, &line("b", 9, "no_picture", OPEN));
        crashes.read_windows(at(0)).unwrap();
        crashes.read_windows(at(0)).unwrap();
        assert_eq!(outcomes(&crashes), [(2, vec![Some(true), None])]);
        let entry = &crashes.entries()[0];
        assert_eq!((entry.part, entry.place.as_str(), entry.version.as_str()), (Part::Display, "main", "1.2.0"));
        assert!(entry.report().contains("came back after 7.4 s, tried: new_page"), "{}", entry.report());
        crashes.save(true).unwrap();

        // The next start finds the second one still open.
        let next = Crashes::open(&folder.0);
        next.read_windows(at(20)).unwrap();
        assert_eq!(outcomes(&next), [(2, vec![Some(true), Some(false)])]);
        assert!(next.entries()[0].report().contains("didn't come back before NB Code was quit"));
        // Only the engine had started again, and the window comes back after all.
        write(&folder, &line("b", 9, "no_picture", BACK));
        next.read_windows(at(20)).unwrap();
        assert_eq!(outcomes(&next), [(2, vec![Some(true), Some(true)])]);
    }

    #[test]
    fn what_the_app_says_in_a_later_version_is_shown_as_it_is() {
        let folder = Folder::new();
        let crashes = Crashes::open(&folder.0);
        write(&folder, &line("a", 1, "no_answer", OPEN));
        write(&folder, &line("b", 2, "page_ended", BACK));
        write(&folder, &line("c", 3, "display_ended", r#","reason":"Unresponsive""#));
        write(&folder, &line("d", 4, "from_the_future", ""));
        crashes.read_windows(at(0)).unwrap();
        let found: Vec<_> = crashes.entries().into_iter().map(|entry| (entry.part, entry.kind, entry.text)).collect();
        let expected = [
            (Part::Window, "from_the_future", "from_the_future"),
            (Part::Display, "display_ended", "What draws the window ended: Unresponsive"),
            (Part::Window, "page_ended", "The page in the window ended"),
            (Part::Window, "no_answer", "The window didn't answer"),
        ];
        assert_eq!(found, expected.map(|(part, kind, text)| (part, kind.to_string(), text.to_string())));
    }

    #[test]
    fn a_broken_line_costs_only_itself() {
        let folder = Folder::new();
        let crashes = Crashes::open(&folder.0);
        let last = line("c", 3, "no_answer", BACK);
        let (half, rest) = last.split_at(40);
        write(&folder, &(line("a", 1, "no_answer", BACK) + "{\"id\":\"x\",\n\nnonsense\n" + &line("b", 2, "no_answer", BACK) + half));
        crashes.read_windows(at(0)).unwrap();
        assert_eq!(crashes.entries()[0].count, 2, "the last line is still being written");
        write(&folder, rest);
        crashes.read_windows(at(0)).unwrap();
        assert_eq!(crashes.entries()[0].count, 3);
    }

    #[test]
    fn a_full_file_is_moved_away_and_nothing_counts_twice_or_is_lost() {
        let folder = Folder::new();
        let crashes = Crashes::open(&folder.0);
        let previous = folder.0.join("logs/window.previous.jsonl");
        let many = |from: usize, name: &str| {
            (0..2_000).map(|n| line(&format!("{name}{n}"), (from + n) as i64, "no_answer", BACK)).collect::<String>()
        };
        write(&folder, &(many(0, "a") + &line("open", 5_000, "no_answer", OPEN)));
        crashes.read_windows(at(0)).unwrap();
        assert!(previous.exists() && !folder.0.join("logs/window.jsonl").exists());
        assert_eq!(saved(&folder.0)[0].count, 2_001, "what is moved away is saved");

        // A line that the app was just writing went to the file that was moved.
        let mut moved = std::fs::read_to_string(&previous).unwrap();
        moved += &line("late", 5_001, "no_answer", BACK);
        std::fs::write(&previous, moved).unwrap();
        write(&folder, &line("open", 5_000, "no_answer", BACK));
        let next = Crashes::open(&folder.0);
        next.read_windows(at(0)).unwrap();
        assert_eq!(next.entries()[0].count, 2_002);
        assert!(outcomes(&next)[0].1.iter().all(|back| *back == Some(true)));

        // The next full one takes its place.
        write(&folder, &many(6_000, "b"));
        next.read_windows(at(0)).unwrap();
        next.read_windows(at(0)).unwrap();
        assert_eq!(next.entries()[0].count, 4_002);
    }

    #[test]
    fn place_drops_query_and_fragment() {
        let folder = Folder::new();
        let crashes = Crashes::open(&folder.0);
        crashes.note(Failure { part: Part::Page, place: "chat/view?thread=thr_secret&k=abc#section".into(), ..failure("broken") }).unwrap();
        crashes.note(Failure { part: Part::Page, place: "?project=proj_secret#top".into(), ..failure("also broken") }).unwrap();
        let places: Vec<_> = crashes.entries().into_iter().map(|e| e.place).collect();
        assert!(places.contains(&"chat/view".to_string()) && places.contains(&String::new()), "{places:?}");
        assert!(places.iter().all(|p| !p.contains('?') && !p.contains('#') && !p.contains("secret")), "{places:?}");
    }

    #[test]
    fn is_process_alive_distinguishes_live_and_dead_processes() {
        let my_pid = std::process::id();
        assert!(is_process_alive(my_pid), "current process must count as alive on every OS");
        assert!(!is_process_alive(0));
        #[cfg(unix)]
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        #[cfg(windows)]
        let mut child = std::process::Command::new("cmd").args(["/C", "exit", "0"]).spawn().unwrap();
        let dead_pid = child.id();
        let _ = child.wait().unwrap();
        assert!(!is_process_alive(dead_pid), "exited process must count as dead");

        // A live desktop app in desktop-running.json must never be reported as crashed.
        let folder = Folder::new();
        std::fs::write(
            folder.0.join("desktop-running.json"),
            serde_json::json!({
                "version": "0.16.1", "pid": my_pid, "started_at_ms": at(0).timestamp_millis(),
                "alive_at_ms": at(10).timestamp_millis(), "system_start": "boot-one", "was_asked_to_end": false
            })
            .to_string(),
        )
        .unwrap();
        assert!(dead_desktop_app(&folder.0, "boot-one", is_process_alive).is_none());
    }

    #[test]
    fn desktop_app_crash_counts_once_enriches_from_ips_and_ignores_quit_update_and_reboot() {
        let folder = Folder::new();
        let reports = folder.0.join("ips");
        std::fs::create_dir_all(&reports).unwrap();
        let started_ms = at(0).timestamp_millis();
        let alive_ms = at(60).timestamp_millis();

        let dead_pid = 2_000_000_000u32;
        let ips_ts = (at(65)).format("%Y-%m-%d %H:%M:%S.0000 +0000").to_string();
        // Non-nb-code-desktop filename must be ignored even if its JSON mentions our bundle id.
        let wrong_name = format!(
            "{{\"bundleID\":\"com.norfbay.nbcode\",\"timestamp\":\"{ips_ts}\"}}\n{{\"pid\":{dead_pid},\"captureTime\":\"{ips_ts}\",\"exception\":{{\"signal\":\"SIGBUS\"}},\"asi\":{{\"x\":[\"wrong filename\"]}}}}"
        );
        std::fs::write(reports.join("other-2026.ips"), wrong_name).unwrap();
        // Matching filename with wrong bundle id must be ignored.
        let other_bundle = format!(
            "{{\"bundleID\":\"com.other.app\",\"timestamp\":\"{ips_ts}\"}}\n{{\"pid\":{dead_pid},\"captureTime\":\"{ips_ts}\",\"exception\":{{\"signal\":\"SIGSEGV\"}},\"asi\":{{\"x\":[\"wrong app\"]}}}}"
        );
        std::fs::write(reports.join("nb-code-desktop-other.ips"), other_bundle).unwrap();
        let matching_ips = format!(
            "{{\"bundleID\":\"com.norfbay.nbcode\",\"timestamp\":\"{ips_ts}\"}}\n{{\"pid\":{dead_pid},\"captureTime\":\"{ips_ts}\",\"bundleInfo\":{{\"CFBundleIdentifier\":\"com.norfbay.nbcode\"}},\"exception\":{{\"signal\":\"SIGTRAP\",\"type\":\"EXC_BREAKPOINT\"}},\"asi\":{{\"libsystem_malloc.dylib\":[\"BUG IN CLIENT OF LIBMALLOC: memory corruption of free block ghp_abcdefghijklmnopqrstuvwxyz0123456789\",\"Abort Cause 123\"]}},\"faultingThread\":0,\"threads\":[{{\"frames\":[{{\"symbol\":\"_xzm_xzone_malloc_freelist_outlined\",\"imageIndex\":0,\"imageOffset\":1}},{{\"symbol\":\"A8_image_mark_image(BltDepth const*, int)\",\"imageIndex\":0,\"imageOffset\":2}},{{\"symbol\":\"ripl_Mark\",\"imageIndex\":0,\"imageOffset\":3}}]}}],\"usedImages\":[{{\"name\":\"nb-code-desktop\"}}]}}"
        );
        std::fs::write(reports.join("nb-code-desktop-match.ips"), matching_ips).unwrap();

        // 1. Quit or update (was_asked_to_end = true): no crash entry, zero .ips scans.
        let asked = serde_json::json!({
            "version": "0.16.1", "pid": dead_pid, "started_at_ms": started_ms, "alive_at_ms": alive_ms,
            "system_start": "boot-one", "was_asked_to_end": true
        });
        std::fs::write(folder.0.join("desktop-running.json"), asked.to_string()).unwrap();
        let crashes = Crashes::open(&folder.0);
        let mut scans = 0;
        crashes.read_windows_in(at(70), at(70), "boot-one", Some(&reports), &mut scans).unwrap();
        assert!(crashes.entries().is_empty() && scans == 0);

        // 2. Mac restart (different system_start): no crash entry of the app, zero .ips scans.
        let unasked = serde_json::json!({
            "version": "0.16.1", "pid": dead_pid, "started_at_ms": started_ms, "alive_at_ms": alive_ms,
            "system_start": "boot-one", "was_asked_to_end": false
        });
        std::fs::write(folder.0.join("desktop-running.json"), unasked.to_string()).unwrap();
        crashes.read_windows_in(at(70), at(70), "boot-two", Some(&reports), &mut scans).unwrap();
        assert!(crashes.entries().is_empty() && scans == 0);

        // 3. Killed hard on same boot: scanned ONCE, enriched from .ips, subsequent health checks do ZERO scans!
        crashes.read_windows_in(at(70), at(70), "boot-one", Some(&reports), &mut scans).unwrap();
        assert_eq!(scans, 1, "first look scans .ips once");
        crashes.read_windows_in(at(75), at(75), "boot-one", Some(&reports), &mut scans).unwrap();
        assert_eq!(scans, 1, "already-counted crash must not scan .ips again");
        let line = format!(
            "{{\"id\":\"app-{dead_pid}-{started_ms}\",\"at\":{alive_ms},\"started_at\":{started_ms},\"pid\":{dead_pid},\"version\":\"0.16.1\",\"window\":\"app\",\"failed\":\"app_ended\"}}\n"
        );
        write(&folder, &line);
        std::fs::write(
            folder.0.join("desktop-running.json"),
            serde_json::json!({
                "version": "0.16.1", "pid": 100000, "started_at_ms": at(80).timestamp_millis(),
                "alive_at_ms": at(80).timestamp_millis(), "system_start": "boot-one", "was_asked_to_end": true
            })
            .to_string(),
        )
        .unwrap();
        crashes.read_windows_in(at(85), at(85), "boot-one", Some(&reports), &mut scans).unwrap();
        assert_eq!(scans, 1, "re-reading window.jsonl must still do zero .ips scans");
        let entries = crashes.entries();
        assert_eq!(entries.len(), 1, "{entries:?}");
        let entry = &entries[0];
        assert_eq!((entry.part, entry.kind.as_str(), entry.count), (Part::Window, "SIGTRAP", 1));
        assert!(entry.text.contains("memory corruption of free block") && !entry.text.contains("ghp_"), "{}", entry.text);
        assert_eq!(entry.place, "_xzm_xzone_malloc_freelist_outlined <- A8_image_mark_image <- ripl_Mark");
        assert!(entry.times[0].window.is_none());
    }

    #[test]
    fn late_ips_enriches_same_entry_after_sleep_and_stops_after_ten_minutes() {
        let folder = Folder::new();
        let reports = folder.0.join("ips");
        std::fs::create_dir_all(&reports).unwrap();
        let dead_pid = 2_000_000_010u32;
        let started = at(0);
        let alive = at(60);
        // Simulate Mac sleeping for 2 hours after `alive_at` before crash & daemon look.
        let noticed = alive + Duration::hours(2);
        std::fs::write(
            folder.0.join("desktop-running.json"),
            serde_json::json!({
                "version": "0.16.1", "pid": dead_pid, "started_at_ms": started.timestamp_millis(),
                "alive_at_ms": alive.timestamp_millis(), "system_start": "boot-one", "was_asked_to_end": false
            })
            .to_string(),
        )
        .unwrap();
        let crashes = Crashes::open(&folder.0);
        let mut scans = 0;
        // First look: .ips has not arrived yet -> 1 fallback entry.
        crashes.read_windows_in(noticed, noticed, "boot-one", Some(&reports), &mut scans).unwrap();
        assert_eq!(scans, 1);
        assert_eq!(crashes.entries().len(), 1);
        assert_eq!((crashes.entries()[0].kind.as_str(), crashes.entries()[0].count), ("ended", 1));

        // 5 minutes later, macOS finishes writing the .ips (with timestamp 2h after `alive_at`, proving PID match ignores 180s cap).
        let ips_time = noticed - Duration::seconds(2);
        let ips_ts = ips_time.format("%Y-%m-%d %H:%M:%S.0000 +0000").to_string();
        let late_ips = format!(
            "{{\"bundleID\":\"com.norfbay.nbcode\",\"timestamp\":\"{ips_ts}\"}}\n{{\"pid\":{dead_pid},\"captureTime\":\"{ips_ts}\",\"exception\":{{\"signal\":\"SIGTRAP\"}},\"asi\":{{\"malloc\":[\"memory corruption\"]}},\"faultingThread\":0,\"threads\":[{{\"frames\":[{{\"symbol\":\"menu_draw\",\"imageIndex\":0,\"imageOffset\":1}}]}}],\"usedImages\":[{{\"name\":\"nb-code-desktop\"}}]}}"
        );
        std::fs::write(reports.join("nb-code-desktop-late.ips"), late_ips).unwrap();
        let later = noticed + Duration::minutes(5);
        crashes.read_windows_in(noticed, later, "boot-one", Some(&reports), &mut scans).unwrap();
        let entries = crashes.entries();
        assert_eq!(entries.len(), 1, "late .ips must replace fallback entry, not duplicate it: {entries:?}");
        assert_eq!((entries[0].kind.as_str(), entries[0].count, entries[0].place.as_str()), ("SIGTRAP", 1, "menu_draw"));
        // Subsequent checks must do zero scans now that it is enriched.
        let scans_after = scans;
        crashes.read_windows_in(noticed, later + Duration::seconds(30), "boot-one", Some(&reports), &mut scans).unwrap();
        assert_eq!(scans, scans_after);

        // A second crash whose .ips never arrives gets one last look after 10 minutes, and none after that.
        let dead_pid2 = 2_000_000_011u32;
        std::fs::write(
            folder.0.join("desktop-running.json"),
            serde_json::json!({
                "version": "0.16.1", "pid": dead_pid2, "started_at_ms": at(500).timestamp_millis(),
                "alive_at_ms": at(560).timestamp_millis(), "system_start": "boot-one", "was_asked_to_end": false
            })
            .to_string(),
        )
        .unwrap();
        let noticed2 = later + Duration::minutes(1);
        crashes.read_windows_in(noticed2, noticed2, "boot-one", Some(&reports), &mut scans).unwrap();
        let expired = noticed2 + Duration::minutes(11);
        let scans_before_expire = scans;
        crashes.read_windows_in(noticed2, expired, "boot-one", Some(&reports), &mut scans).unwrap();
        assert_eq!(scans, scans_before_expire + 1, "one last look");
        crashes.read_windows_in(noticed2, expired + Duration::hours(1), "boot-one", Some(&reports), &mut scans).unwrap();
        assert_eq!(scans, scans_before_expire + 1, "then it is given up");
        assert_eq!(crashes.entries().iter().map(|entry| entry.count).sum::<u64>(), 2);
    }

    /// Nobody opened Health for an hour, and the report came in between.
    #[test]
    fn a_report_that_came_long_before_the_next_look_is_still_taken_in() {
        let folder = Folder::new();
        let reports = folder.0.join("ips");
        std::fs::create_dir_all(&reports).unwrap();
        let (pid, noticed) = (2_000_000_012u32, at(70));
        let running = serde_json::json!({
            "version": "0.16.2", "pid": pid, "started_at_ms": at(0).timestamp_millis(),
            "alive_at_ms": at(60).timestamp_millis(), "system_start": "boot-one", "was_asked_to_end": false
        });
        std::fs::write(folder.0.join("desktop-running.json"), running.to_string()).unwrap();
        let crashes = Crashes::open(&folder.0);
        let mut scans = 0;
        crashes.read_windows_in(noticed, noticed, "boot-one", Some(&reports), &mut scans).unwrap();
        assert_eq!(crashes.entries()[0].kind, "ended");

        let time = at(65).format("%Y-%m-%d %H:%M:%S.0000 +0000").to_string();
        let head = serde_json::json!({ "bundleID": "com.norfbay.nbcode", "timestamp": time });
        let body = serde_json::json!({
            "pid": pid, "captureTime": time, "exception": { "signal": "SIGTRAP" }, "faultingThread": 0,
            "threads": [{ "frames": [{ "symbol": "menu_draw", "imageIndex": 0, "imageOffset": 1 }] }],
            "usedImages": [{ "name": "nb-code-desktop" }]
        });
        std::fs::write(reports.join("nb-code-desktop-late.ips"), format!("{head}\n{body}")).unwrap();
        for hours in [1, 2] {
            crashes.read_windows_in(noticed, noticed + Duration::hours(hours), "boot-one", Some(&reports), &mut scans).unwrap();
            let entries = crashes.entries();
            assert_eq!(entries.len(), 1, "{entries:?}");
            assert_eq!((entries[0].kind.as_str(), entries[0].count, entries[0].place.as_str()), ("SIGTRAP", 1, "menu_draw"));
            assert_eq!(scans, 2, "found once, then never looked for again");
        }
    }

    #[test]
    fn window_app_crashes_with_different_top_frames_stay_separate_while_offsets_merge() {
        let mut record = Record::default();
        let app_crash = |place: &str| Failure {
            part: Part::Window,
            kind: "SIGSEGV".into(),
            text: "The window app ended without being asked".into(),
            place: place.into(),
            at: at(1),
            version: "0.16.1".into(),
            commit: String::new(),
        };
        record.count(app_crash("draw_menu <- app_main"), None);
        record.count(app_crash("layout_tab <- app_main"), None);
        record.count(app_crash("nb-code-desktop+0x100 <- other+0x10"), None);
        record.count(app_crash("nb-code-desktop+0x200 <- other+0x99"), None);
        let mut counts: Vec<(&str, u64)> = record.entries.iter().map(|e| (top_frame_name(&e.place), e.count)).collect();
        counts.sort_unstable();
        assert_eq!(counts, [("draw_menu", 1), ("layout_tab", 1), ("nb-code-desktop", 2)]);
    }
}
