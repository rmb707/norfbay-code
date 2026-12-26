use serde::{Deserialize, Serialize};

/// Semantic category badge shown on each feature highlight in What's New and incoming update popups.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
pub enum ChangeBadgeKind {
    New,
    Harness,
    Improved,
    Security,
    Fix,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseHighlight {
    pub badge: ChangeBadgeKind,
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub action_section: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseEntry {
    pub version: String,
    pub released_at: String,
    #[serde(default = "default_channel")]
    pub channel: String,
    pub headline: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub html_url: Option<String>,
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub git_commit: Option<String>,
    #[serde(default)]
    pub highlights: Vec<ReleaseHighlight>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseManifest {
    #[serde(default = "default_schema")]
    pub schema_version: u32,
    #[serde(default = "default_product")]
    pub product: String,
    /// Where NB Code is developed and released on GitHub. This is the only place that names it.
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub latest: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub releases: Vec<ReleaseEntry>,
}

fn default_channel() -> String {
    "stable".into()
}
fn default_schema() -> u32 {
    1
}
fn default_product() -> String {
    "NB Code".into()
}

/// Embedded release manifest compiled directly into `nb-core` so offline & distributed builds
/// always have complete structured release highlights and What's New badge data.
const EMBEDDED_MANIFEST_JSON: &str = include_str!("../../../releases/manifest.json");

pub fn current_app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn load_embedded_manifest() -> ReleaseManifest {
    serde_json::from_str(EMBEDDED_MANIFEST_JSON).unwrap_or_else(|_| ReleaseManifest {
        schema_version: 1,
        product: "NB Code".into(),
        repo: String::new(),
        latest: std::collections::HashMap::new(),
        releases: vec![],
    })
}

pub fn current_release_entry() -> Option<ReleaseEntry> {
    let cur = current_app_version();
    let manifest = load_embedded_manifest();
    manifest.releases.iter().find(|r| r.version == cur).cloned().or_else(|| manifest.releases.into_iter().next())
}

/// Compares two version strings cleanly across SemVer (`0.2.0` vs `0.1.0`),
/// Meta build-suffixed versions (`1.5.2-R12000.1` vs `1.5.1-R11278.1`),
/// and Cursor date-hash versions (`2026.12.15-99da7c2` vs `2026.12.04-3564be9`).
pub fn is_version_newer(candidate: &str, current: &str) -> bool {
    let cand = normalize_version(candidate);
    let curr = normalize_version(current);
    if cand.is_empty() || curr.is_empty() || cand == curr {
        return false;
    }

    let (c_core, c_pre) = split_prerelease(&cand);
    let (u_core, u_pre) = split_prerelease(&curr);
    let c_nums = extract_numeric_tuple(c_core);
    let u_nums = extract_numeric_tuple(u_core);
    if !c_nums.is_empty() && !u_nums.is_empty() {
        let len = c_nums.len().max(u_nums.len());
        for i in 0..len {
            let a = *c_nums.get(i).unwrap_or(&0);
            let b = *u_nums.get(i).unwrap_or(&0);
            if a != b {
                return a > b;
            }
        }
        return match (c_pre, u_pre) {
            (None, Some(_)) => true,
            (Some(_), None) => false,
            (Some(a), Some(b)) => a > b,
            (None, None) => false,
        };
    }

    cand > curr
}

fn split_prerelease(v: &str) -> (&str, Option<&str>) {
    for marker in ["-alpha", "-beta", "-rc", "-canary", "-nightly"] {
        if let Some(idx) = v.find(marker) {
            return (&v[..idx], Some(&v[idx + 1..]));
        }
    }
    (v, None)
}

pub fn normalize_version(raw: &str) -> String {
    let trimmed = raw.trim();
    let trimmed = trimmed.strip_prefix('v').unwrap_or(trimmed);
    // Strip trailing parenthetical labels like "2.1.353 (Claude Code)"
    let base = trimmed.split_whitespace().next().unwrap_or(trimmed);
    base.trim().to_string()
}

fn extract_numeric_tuple(v: &str) -> Vec<u64> {
    // Split off git hash suffix for date versions like "2026.12.15-99da7c2" while keeping "-R11278.1"
    let mut parts = Vec::new();
    let mut current = String::new();
    for ch in v.chars() {
        if ch.is_ascii_digit() {
            current.push(ch);
        } else {
            if !current.is_empty() {
                if let Ok(n) = current.parse::<u64>() {
                    parts.push(n);
                }
                current.clear();
            }
            // Stop before a hex git hash segment like "-3564be9" or "-99da7c2"
            if ch == '-' {
                let rest = &v[v.find('-').map(|i| i + 1).unwrap_or(v.len())..];
                let is_hex_hash = rest.len() >= 6
                    && rest.len() <= 12
                    && rest.chars().all(|c| c.is_ascii_hexdigit())
                    && rest.chars().any(|c| c.is_ascii_alphabetic());
                if is_hex_hash {
                    break;
                }
            }
        }
    }
    if !current.is_empty()
        && let Ok(n) = current.parse::<u64>()
    {
        parts.push(n);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_manifest_parses_with_current_version() {
        let m = load_embedded_manifest();
        assert!(!m.releases.is_empty());
        let cur = current_release_entry().expect("current release exists");
        assert_eq!(cur.version, current_app_version());
        assert!(!cur.highlights.is_empty());
    }

    #[test]
    fn version_comparison_handles_semver_cursor_and_muse() {
        assert!(is_version_newer("0.2.0", "0.1.0"));
        assert!(!is_version_newer("0.2.0", "0.2.0"));
        assert!(!is_version_newer("0.1.9", "0.2.0"));
        assert!(is_version_newer("2.1.354", "2.1.353"));
        assert!(is_version_newer("2026.12.15-99da7c2", "2026.12.04-3564be9"));
        assert!(!is_version_newer("2026.12.04-3564be9", "2026.12.15-99da7c2"));
        assert!(!is_version_newer("2026.12.15-99da7c2", "2026.12.15-99da7c2"));
        assert!(is_version_newer("1.5.2-R12000.1", "1.5.1-R11278.1"));
        assert!(is_version_newer("1.5.1-R11280.1", "1.5.1-R11278.1"));
        assert!(!is_version_newer("1.5.1-R11278.1", "1.5.1-R11278.1"));
        assert!(is_version_newer("v0.3.0", "0.2.0"));
        assert!(is_version_newer("0.3.0", "0.3.0-beta.1"));
    }
}
