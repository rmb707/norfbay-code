use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepowiseSnapshot {
    pub binary_available: bool,
    pub indexed: bool,
    pub index_age_secs: Option<u64>,
    pub health_summary: String,
    pub doc_drift_summary: String,
    pub events_summary: String,
}

/// Puts it into the sandbox of the project, because it reads settings there that an agent can write.
pub type Hold<'a> = &'a (dyn Fn(&mut Command) -> std::io::Result<()> + Sync);

/// Native bridge to `~/.local/bin/repowise` with strict timeouts and freshness reporting.
#[derive(Debug, Clone)]
pub struct RepowiseBridge {
    pub binary: PathBuf,
}

impl RepowiseBridge {
    pub fn discover() -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        let local = PathBuf::from(home).join(".local/bin/repowise");
        if local.exists() {
            return Self { binary: local };
        }
        Self { binary: PathBuf::from("repowise") }
    }

    pub fn is_available(&self) -> bool {
        use std::sync::{LazyLock, Mutex};
        use std::time::Instant;
        static CACHE: LazyLock<Mutex<Option<(PathBuf, Instant, bool)>>> = LazyLock::new(Mutex::default);
        const TTL: Duration = Duration::from_secs(60);
        if let Ok(guard) = CACHE.lock()
            && let Some((ref path, at, avail)) = *guard
            && *path == self.binary
            && at.elapsed() < TTL
        {
            return avail;
        }
        let avail = self.binary.exists() || which_exists("repowise");
        if let Ok(mut guard) = CACHE.lock() {
            *guard = Some((self.binary.clone(), Instant::now(), avail));
        }
        avail
    }

    pub async fn snapshot(&self, workspace_root: &Path, hold: Hold<'_>) -> RepowiseSnapshot {
        let available = self.is_available();
        let rw_dir = workspace_root.join(".repowise");
        let indexed = has_index(workspace_root);
        let index_age_secs = rw_dir.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).map(|d| d.as_secs());

        if !available || !indexed {
            return RepowiseSnapshot {
                binary_available: available,
                indexed,
                index_age_secs,
                health_summary: if !available {
                    "Repowise is not installed on this machine".into()
                } else {
                    "This project has not been indexed yet".into()
                },
                doc_drift_summary: String::new(),
                events_summary: String::new(),
            };
        }

        let (health, drift, events) = tokio::join!(
            self.run_bounded(workspace_root, &["health"], 1600, hold),
            self.run_bounded(workspace_root, &["doc-drift"], 1200, hold),
            self.run_bounded(workspace_root, &["events"], 1200, hold),
        );

        RepowiseSnapshot {
            binary_available: true,
            indexed: true,
            index_age_secs,
            health_summary: health.unwrap_or_else(|e| e.to_string()),
            // A failed check says nothing about the documents, and any text here becomes a finding.
            doc_drift_summary: drift.unwrap_or_default(),
            events_summary: events.unwrap_or_else(|e| e.to_string()),
        }
    }

    pub async fn query_context(&self, workspace_root: &Path, topic: &str, hold: Hold<'_>) -> String {
        if !self.is_available() || !has_index(workspace_root) {
            return "Repowise index not available for this repository.".into();
        }
        self.run_bounded(workspace_root, &["search", topic], 3200, hold).await.unwrap_or_else(|e| e.to_string())
    }

    async fn run_bounded(&self, workspace_root: &Path, args: &[&str], max_chars: usize, hold: Hold<'_>) -> Result<String> {
        let mut repowise = Command::new(&self.binary);
        repowise.args(args).current_dir(workspace_root);
        nb_core::git::guard(&mut repowise, workspace_root).await?;
        hold(&mut repowise)?;
        repowise.kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(6), repowise.output())
            .await
            .context("repowise timed out (>6s)")?
            .context("repowise could not start")?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stdout.trim().is_empty() && !out.status.success() {
            bail!("repowise {} failed: {}", args[0], stderr.trim());
        }
        let text = if stdout.trim().is_empty() { stderr.trim() } else { stdout.trim() };
        let (shown, left_out) = nb_core::beginning(text, max_chars);
        Ok(if left_out > 0 { format!("{shown}\n[... truncated to {max_chars} chars]") } else { shown })
    }
}

/// One in a copy from outside doesn't count: it can be a link to that of another project.
fn has_index(workspace_root: &Path) -> bool {
    workspace_root.join(".repowise").is_dir() && nb_core::outside::copy_of(workspace_root).is_none()
}

fn which_exists(bin: &str) -> bool {
    std::env::var_os("PATH").map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(bin).is_file())).unwrap_or(false)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn fake(name: &str, script: &str) -> (PathBuf, RepowiseBridge) {
        let root = std::env::temp_dir().join(format!("nb-repowise-{name}-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".repowise")).unwrap();
        let binary = root.join("repowise");
        // Written by another process. A program that the other test starts at this moment would inherit our open
        // file, and Linux runs nothing that can still be written to.
        let write = "printf '#!/bin/sh\\n%s\\n' \"$1\" > \"$0\" && chmod +x \"$0\"";
        assert!(std::process::Command::new("/bin/sh").arg("-c").arg(write).arg(&binary).arg(script).status().unwrap().success());
        (root, RepowiseBridge { binary })
    }

    #[tokio::test]
    async fn a_failed_check_is_not_reported_as_drift() {
        let (root, repowise) = fake("fails", "echo \"No such command '$1'\" >&2; exit 2");
        let snapshot = repowise.snapshot(&root, &|_| Ok(())).await;
        assert_eq!(snapshot.doc_drift_summary, "");
        assert_eq!(snapshot.health_summary, "repowise health failed: No such command 'health'");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_key_in_a_long_answer_is_not_told_in_part() {
        let (root, repowise) = fake("key", "cat answer");
        let secret = "NotAKey9x".repeat(40);
        std::fs::write(root.join("answer"), format!("{{\"d\":\"{secret}\",\"kty\":\"RSA\"}}{}", " and more".repeat(20))).unwrap();
        let told = repowise.run_bounded(&root, &["search"], 100, &|_| Ok(())).await.unwrap();
        assert!(!told.contains("NotAKey9x") && told.contains("truncated"), "{told}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_slow_check_is_stopped() {
        let (root, repowise) = fake("slow", "sleep 1; touch finished");
        let run = repowise.run_bounded(&root, &["health"], 100, &|_| Ok(()));
        assert!(tokio::time::timeout(Duration::from_millis(300), run).await.is_err());
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(!root.join("finished").exists(), "it kept running after nobody waited for it");
        std::fs::remove_dir_all(root).unwrap();
    }
}
