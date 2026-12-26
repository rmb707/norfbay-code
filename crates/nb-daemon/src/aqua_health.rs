//! macOS Aqua session & Security.framework (`OSStatus -26276`) health monitor.
//!
//! When macOS `WindowServer` crashes and restarts, any detached background `nbd`
//! process that survived the crash remains attached to the dead Aqua Mach
//! bootstrap namespace. Subsequent TLS certificate evaluations (`SecTrust`) and
//! Keychain operations in `nbd` or its spawned ACP/CLI children fail with
//! `OSStatus -26276` (`errSecInternalComponent`).
//!
//! This module captures the `WindowServer` PID at daemon startup, tracks any
//! runtime `-26276` / `errSecInternalComponent` faults across providers and
//! Keychain calls, and exposes a low-latency snapshot on `GET /api/health` so
//! `NB Code.app` (running inside the live Aqua session) can checkpoint active
//! runs and respawn `nbd` cleanly into the live Aqua session.

use serde::{Deserialize, Serialize};
#[cfg(target_os = "macos")]
use std::process::{Command, Stdio};
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const WS_CACHE_TTL: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SecTrustFault {
    pub at_ms: i64,
    pub source: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AquaHealthSnapshot {
    pub boot_windowserver_pid: Option<u32>,
    pub current_windowserver_pid: Option<u32>,
    pub windowserver_changed: bool,
    pub session_manager: Option<String>,
    pub sec_trust_fault_count: u64,
    pub last_sec_trust_fault: Option<SecTrustFault>,
    pub needs_respawn: bool,
    pub reason: Option<String>,
}

pub struct AquaSessionHealth {
    boot_windowserver_pid: Option<u32>,
    boot_session_manager: Option<String>,
    sec_trust_fault_count: AtomicU64,
    last_sec_trust_fault: RwLock<Option<SecTrustFault>>,
    ws_cache: RwLock<Option<(Instant, Option<u32>)>>,
}

impl AquaSessionHealth {
    /// Captures the live macOS `WindowServer` PID and `launchctl managername`
    /// once at daemon startup.
    pub fn capture_at_boot() -> Self {
        let env_ws = std::env::var("NB_CODE_WINDOWSERVER_PID").ok().and_then(|s| s.trim().parse::<u32>().ok()).filter(|&pid| pid > 0);
        let live_ws = query_windowserver_pid();
        let boot_windowserver_pid = live_ws.or(env_ws);
        let boot_session_manager = query_session_manager();
        let now = Instant::now();
        Self {
            boot_windowserver_pid,
            boot_session_manager,
            sec_trust_fault_count: AtomicU64::new(0),
            last_sec_trust_fault: RwLock::new(None),
            ws_cache: RwLock::new(Some((now, live_ws))),
        }
    }

    #[cfg(test)]
    pub fn with_boot_state(boot_windowserver_pid: Option<u32>, boot_session_manager: Option<String>) -> Self {
        Self {
            boot_windowserver_pid,
            boot_session_manager,
            sec_trust_fault_count: AtomicU64::new(0),
            last_sec_trust_fault: RwLock::new(None),
            ws_cache: RwLock::new(Some((Instant::now(), boot_windowserver_pid))),
        }
    }

    pub fn boot_windowserver_pid(&self) -> Option<u32> {
        self.boot_windowserver_pid
    }

    pub fn boot_session_manager(&self) -> Option<&str> {
        self.boot_session_manager.as_deref()
    }

    /// Scans an error or stderr string for macOS `OSStatus -26276` /
    /// `errSecInternalComponent` signatures and records the fault if matched.
    pub fn record_if_sec_trust_fault(&self, source: &str, text: &str) -> bool {
        if !detect_osstatus_26276(text) {
            return false;
        }
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        let detail = compact_fault_excerpt(text);
        let count = self.sec_trust_fault_count.fetch_add(1, Ordering::Relaxed) + 1;
        if let Ok(mut guard) = self.last_sec_trust_fault.write() {
            *guard = Some(SecTrustFault { at_ms: now_ms, source: source.to_string(), detail: detail.clone() });
        }
        tracing::error!(
            source,
            sec_trust_fault_count = count,
            detail = %detail,
            "Detected macOS Security.framework OSStatus -26276 (stale Aqua Mach bootstrap session); flagging daemon for live Aqua respawn"
        );
        true
    }

    fn current_windowserver_pid_cached(&self) -> Option<u32> {
        if let Ok(guard) = self.ws_cache.read()
            && let Some((at, cached)) = *guard
            && at.elapsed() < WS_CACHE_TTL
        {
            return cached;
        }
        let fresh = query_windowserver_pid();
        if let Ok(mut guard) = self.ws_cache.write() {
            *guard = Some((Instant::now(), fresh));
        }
        fresh
    }

    pub fn snapshot(&self) -> AquaHealthSnapshot {
        let current_ws = self.current_windowserver_pid_cached();
        let fault_count = self.sec_trust_fault_count.load(Ordering::Relaxed);
        let last_fault = self.last_sec_trust_fault.read().ok().and_then(|g| g.clone());
        evaluate_aqua_health(self.boot_windowserver_pid, current_ws, fault_count, last_fault, self.boot_session_manager.clone())
    }
}

pub fn evaluate_aqua_health(
    boot_windowserver_pid: Option<u32>,
    current_windowserver_pid: Option<u32>,
    sec_trust_fault_count: u64,
    last_sec_trust_fault: Option<SecTrustFault>,
    session_manager: Option<String>,
) -> AquaHealthSnapshot {
    let windowserver_changed = match (boot_windowserver_pid, current_windowserver_pid) {
        (Some(boot), Some(cur)) => boot != cur,
        _ => false,
    };

    let reason = if windowserver_changed {
        Some(format!(
            "WindowServer PID changed (boot={} -> live={}); daemon is attached to a stale macOS Aqua session",
            boot_windowserver_pid.unwrap_or_default(),
            current_windowserver_pid.unwrap_or_default()
        ))
    } else if sec_trust_fault_count > 0 {
        let detail =
            last_sec_trust_fault.as_ref().map(|f| format!("{}: {}", f.source, f.detail)).unwrap_or_else(|| "OSStatus -26276".to_string());
        Some(format!("Detected macOS Security.framework OSStatus -26276 ({sec_trust_fault_count} fault(s)): {detail}"))
    } else {
        None
    };

    let needs_respawn = windowserver_changed || sec_trust_fault_count > 0;
    AquaHealthSnapshot {
        boot_windowserver_pid,
        current_windowserver_pid,
        windowserver_changed,
        session_manager,
        sec_trust_fault_count,
        last_sec_trust_fault,
        needs_respawn,
        reason,
    }
}

/// Returns true when `text` contains a macOS Security.framework `OSStatus -26276`
/// (`errSecInternalComponent`) TLS / Keychain / Mach bootstrap session failure.
pub fn detect_osstatus_26276(text: &str) -> bool {
    let lc = text.to_ascii_lowercase();
    if lc.contains("errsecinternalcomponent") {
        return true;
    }
    if !lc.contains("-26276") {
        return false;
    }
    lc.contains("osstatus")
        || lc.contains("sectrust")
        || lc.contains("errsec")
        || lc.contains("x509")
        || lc.contains("security")
        || lc.contains("keychain")
        || lc.contains("tls")
        || lc.contains("certificate")
        || lc.contains("(-26276)")
        || lc.contains("status -26276")
        || lc.contains("status: -26276")
        || lc.contains("status=-26276")
        || lc.contains("error -26276")
        || lc.contains("code -26276")
        || lc.contains("code=-26276")
}

fn compact_fault_excerpt(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| detect_osstatus_26276(l)).unwrap_or_else(|| text.trim());
    let cleaned: String = line.chars().take(240).collect();
    if cleaned.is_empty() { "OSStatus -26276".to_string() } else { cleaned }
}

#[cfg(any(target_os = "macos", test))]
pub fn parse_pgrep_windowserver_pid(stdout: &str) -> Option<u32> {
    stdout.lines().filter_map(|line| line.trim().parse::<u32>().ok()).find(|&pid| pid > 0)
}

#[cfg(target_os = "macos")]
pub fn query_windowserver_pid() -> Option<u32> {
    let out = Command::new("/usr/bin/pgrep").args(["-x", "WindowServer"]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_pgrep_windowserver_pid(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(not(target_os = "macos"))]
pub fn query_windowserver_pid() -> Option<u32> {
    None
}

#[cfg(target_os = "macos")]
fn query_session_manager() -> Option<String> {
    let out = Command::new("/bin/launchctl").arg("managername").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if val.is_empty() { None } else { Some(val) }
}

#[cfg(not(target_os = "macos"))]
fn query_session_manager() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_real_osstatus_26276_variants_and_rejects_unrelated_numbers() {
        assert!(detect_osstatus_26276("Post https://cloudcode-pa.googleapis.com: x509: OSStatus -26276"));
        assert!(detect_osstatus_26276("SecTrustEvaluateWithError failed with error -26276"));
        assert!(detect_osstatus_26276("security: SecKeychainSearchCopyNext: errSecInternalComponent"));
        assert!(detect_osstatus_26276("macOS Keychain read failed (status=-26276)"));
        assert!(detect_osstatus_26276("TLS handshake failed (-26276)"));

        // Negative cases: unrelated prose or other OSStatus codes must not trip self-heal
        assert!(!detect_osstatus_26276("Balance delta: -26276 points"));
        assert!(!detect_osstatus_26276("OSStatus -25300 errSecItemNotFound"));
        assert!(!detect_osstatus_26276("HTTP 502 Bad Gateway"));
    }

    #[test]
    fn parses_windowserver_pid_from_pgrep_output() {
        assert_eq!(parse_pgrep_windowserver_pid("38147\n"), Some(38147));
        assert_eq!(parse_pgrep_windowserver_pid("  102\n405\n"), Some(102));
        assert_eq!(parse_pgrep_windowserver_pid(""), None);
        assert_eq!(parse_pgrep_windowserver_pid("0\nnot-a-pid\n"), None);
    }

    #[test]
    fn evaluates_healthy_vs_windowserver_changed_vs_sec_trust_fault() {
        let healthy = evaluate_aqua_health(Some(38147), Some(38147), 0, None, Some("Aqua".into()));
        assert!(!healthy.windowserver_changed);
        assert!(!healthy.needs_respawn);
        assert!(healthy.reason.is_none());

        let changed = evaluate_aqua_health(Some(12000), Some(38147), 0, None, Some("Aqua".into()));
        assert!(changed.windowserver_changed);
        assert!(changed.needs_respawn);
        assert!(changed.reason.as_deref().unwrap_or("").contains("12000 -> live=38147"));

        let faulted = evaluate_aqua_health(
            Some(38147),
            Some(38147),
            1,
            Some(SecTrustFault { at_ms: 1_700_000_000_000, source: "antigravity".into(), detail: "x509: OSStatus -26276".into() }),
            Some("Aqua".into()),
        );
        assert!(!faulted.windowserver_changed);
        assert!(faulted.needs_respawn);
        assert!(faulted.reason.as_deref().unwrap_or("").contains("OSStatus -26276"));
    }

    #[test]
    fn tracker_records_only_matching_faults_and_flips_needs_respawn() {
        let tracker = AquaSessionHealth::with_boot_state(Some(38147), Some("Aqua".into()));
        assert!(!tracker.record_if_sec_trust_fault("acp", "transient HTTP 502"));
        assert!(!tracker.snapshot().needs_respawn);

        assert!(tracker.record_if_sec_trust_fault("antigravity", "line 1\nx509: OSStatus -26276 while loading models\nline 3"));
        let snap = tracker.snapshot();
        assert!(snap.needs_respawn);
        assert_eq!(snap.sec_trust_fault_count, 1);
        assert_eq!(snap.last_sec_trust_fault.as_ref().map(|f| f.detail.as_str()), Some("x509: OSStatus -26276 while loading models"));
    }
}
