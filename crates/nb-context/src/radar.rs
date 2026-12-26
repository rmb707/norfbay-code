use crate::obsidian::{ObsidianBridge, ObsidianCard, thread_key_for_project};
use crate::repowise::{Hold, RepowiseBridge, RepowiseSnapshot};
use chrono::Utc;
use nb_core::{AgentRole, Finding, Project, new_id};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitRadar {
    pub is_git_repo: bool,
    pub branch: String,
    pub head_sha: String,
    pub dirty_count: usize,
    pub untracked_count: usize,
    pub dirty_sample: Vec<String>,
    pub ahead: usize,
    pub behind: usize,
    pub has_network_remote: bool,
    pub worktrees: Vec<String>,
    #[serde(default)]
    pub lines_added: usize,
    #[serde(default)]
    pub lines_deleted: usize,
    #[serde(default)]
    pub changed_files: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectRadar {
    pub project_id: String,
    pub workspace_root: String,
    pub scanned_at: String,
    pub git: GitRadar,
    pub repowise: RepowiseSnapshot,
    pub obsidian_card: Option<ObsidianCard>,
    pub detected_findings: Vec<Finding>,
}

/// Scans live Git state, Repowise index/health/doc-drift, and Obsidian card,
/// then synthesizes deterministic, actionable Findings for the Project Master.
pub async fn scan_project_radar(
    project: &Project,
    obsidian: Option<&ObsidianBridge>,
    repowise: &RepowiseBridge,
    hold: Hold<'_>,
) -> ProjectRadar {
    let root = Path::new(&project.workspace_root);
    let (git, rw) = tokio::join!(scan_git(root), repowise.snapshot(root, hold));
    let card = obsidian.map(|o| {
        let key = thread_key_for_project(&project.id, &project.workspace_root);
        o.read_card(&key, &project.title)
    });
    let detected_findings = synthesize_findings(project, &git, &rw, card.as_ref());

    ProjectRadar {
        project_id: project.id.clone(),
        workspace_root: project.workspace_root.clone(),
        scanned_at: Utc::now().to_rfc3339(),
        git,
        repowise: rw,
        obsidian_card: card,
        detected_findings,
    }
}

async fn run_git(root: &Path, args: &[&str]) -> Option<String> {
    let mut git = nb_core::git::command(root, args).await.ok()?;
    let out = nb_core::running::output(&mut git, Duration::from_secs(4)).await.ok()?;
    if out.status.success() { Some(String::from_utf8_lossy(&out.stdout).trim().to_string()) } else { None }
}

async fn scan_git(root: &Path) -> GitRadar {
    if !root.is_dir() {
        return GitRadar {
            is_git_repo: false,
            branch: String::new(),
            head_sha: String::new(),
            dirty_count: 0,
            untracked_count: 0,
            dirty_sample: vec![],
            ahead: 0,
            behind: 0,
            has_network_remote: false,
            worktrees: vec![],
            lines_added: 0,
            lines_deleted: 0,
            changed_files: 0,
        };
    }

    let head = run_git(root, &["rev-parse", "--short", "HEAD"]).await;
    if head.is_none() {
        return GitRadar {
            is_git_repo: root.join(".git").exists(),
            branch: run_git(root, &["branch", "--show-current"]).await.unwrap_or_else(|| "unborn".into()),
            head_sha: "none".into(),
            dirty_count: 0,
            untracked_count: 0,
            dirty_sample: vec![],
            ahead: 0,
            behind: 0,
            has_network_remote: false,
            worktrees: vec![],
            lines_added: 0,
            lines_deleted: 0,
            changed_files: 0,
        };
    }

    let (branch, porcelain, numstat, remotes, worktrees_raw, ahead_behind) = tokio::join!(
        run_git(root, &["branch", "--show-current"]),
        run_git(root, &["status", "--porcelain=v1", "-z", "--untracked-files=all"]),
        run_git(root, &["diff", "HEAD", "--numstat"]),
        run_git(root, &["remote", "-v"]),
        run_git(root, &["worktree", "list", "--porcelain"]),
        run_git(root, &["rev-list", "--left-right", "--count", "@{u}...HEAD"]),
    );

    let mut lines_added = 0usize;
    let mut lines_deleted = 0usize;
    if let Some(ns) = numstat {
        for line in ns.lines() {
            let mut parts = line.split('\t');
            let a = parts.next().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
            let d = parts.next().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
            lines_added += a;
            lines_deleted += d;
        }
    }

    let mut dirty_count = 0usize;
    let mut untracked_count = 0usize;
    let mut dirty_sample = Vec::new();
    let mut untracked_checked = 0usize;
    if let Some(p) = porcelain {
        let mut lines = p.split('\0').filter(|line| !line.is_empty());
        while let Some(line) = lines.next() {
            if line.starts_with(['R', 'C']) {
                lines.next(); // The old name.
            }
            if line.starts_with("??") {
                untracked_count += 1;
                if untracked_checked < 32 && line.len() > 3 {
                    let rel = &line[3..];
                    if !rel.contains("node_modules/") && !rel.starts_with("target/") {
                        let full = root.join(rel);
                        if let Ok(meta) = nb_core::inside::metadata(&full)
                            && meta.is_file()
                            && meta.len() <= 262_144
                            && let Ok(txt) = nb_core::inside::read_to_string(&full)
                        {
                            lines_added += txt.lines().count();
                            untracked_checked += 1;
                        }
                    }
                }
            } else {
                dirty_count += 1;
            }
            if dirty_sample.len() < 12 {
                dirty_sample.push(line.to_string());
            }
        }
    }

    let has_network_remote = remotes
        .as_deref()
        .map(|r| r.contains("github.com") || r.contains("https://") || r.contains("git@") || r.contains("ssh://"))
        .unwrap_or(false);

    let worktrees = worktrees_raw
        .as_deref()
        .map(|raw| raw.lines().filter_map(|l| l.strip_prefix("worktree ").map(|s| s.to_string())).collect::<Vec<_>>())
        .unwrap_or_default();

    let (behind, ahead) = ahead_behind
        .as_deref()
        .and_then(|s| {
            let mut it = s.split_whitespace();
            let b = it.next()?.parse::<usize>().ok()?;
            let a = it.next()?.parse::<usize>().ok()?;
            Some((b, a))
        })
        .unwrap_or((0, 0));

    let changed_files = dirty_count + untracked_count;

    GitRadar {
        is_git_repo: true,
        branch: branch.unwrap_or_else(|| "detached".into()),
        head_sha: head.unwrap_or_default(),
        dirty_count,
        untracked_count,
        dirty_sample,
        ahead,
        behind,
        has_network_remote,
        worktrees,
        lines_added,
        lines_deleted,
        changed_files,
    }
}

fn synthesize_findings(project: &Project, git: &GitRadar, rw: &RepowiseSnapshot, card: Option<&ObsidianCard>) -> Vec<Finding> {
    let mut out = Vec::new();
    let now = Utc::now();

    if git.is_git_repo && !git.has_network_remote {
        out.push(Finding {
            id: new_id("find"),
            project_id: project.id.clone(),
            source: "git".into(),
            severity: "warn".into(),
            title: "No private GitHub/network remote configured".into(),
            detail: format!("{} has no network git remote; commits are not backed up off-machine.", project.workspace_root),
            suggested_role: AgentRole::Scout,
            suggested_prompt:
                "Inspect git remotes and branch state, and prepare the exact command to attach a private GitHub backup remote.".into(),
            status: "open".into(),
            lane_id: None,
            created_at: now,
        });
    }

    if git.ahead > 0 {
        out.push(Finding {
            id: new_id("find"),
            project_id: project.id.clone(),
            source: "git".into(),
            severity: "warn".into(),
            title: format!("{} unpushed commit(s) on {}", git.ahead, git.branch),
            detail: format!("HEAD {} is ahead of upstream by {} commits.", git.head_sha, git.ahead),
            suggested_role: AgentRole::Verifier,
            suggested_prompt: format!(
                "Verify tests pass on branch {} (HEAD {}) before pushing unpushed commits.",
                git.branch, git.head_sha
            ),
            status: "open".into(),
            lane_id: None,
            created_at: now,
        });
    }

    if git.dirty_count >= 8 {
        out.push(Finding {
            id: new_id("find"),
            project_id: project.id.clone(),
            source: "git".into(),
            severity: "info".into(),
            title: format!("{} uncommitted tracked modifications in workspace", git.dirty_count),
            detail: git.dirty_sample.join("\n"),
            suggested_role: AgentRole::Reviewer,
            suggested_prompt:
                "Review all uncommitted diffs in this workspace, check for regressions or dead code, and recommend clean commit grouping."
                    .into(),
            status: "open".into(),
            lane_id: None,
            created_at: now,
        });
    }

    if git.worktrees.len() > 2 {
        out.push(Finding {
            id: new_id("find"),
            project_id: project.id.clone(),
            source: "git".into(),
            severity: "info".into(),
            title: format!("{} linked git worktrees present", git.worktrees.len() - 1),
            detail: git.worktrees.join("\n"),
            suggested_role: AgentRole::Scout,
            suggested_prompt: "Audit linked git worktrees for pushed/clean stale checkouts that can be safely pruned.".into(),
            status: "open".into(),
            lane_id: None,
            created_at: now,
        });
    }

    if rw.binary_available && !rw.indexed {
        out.push(Finding {
            id: new_id("find"),
            project_id: project.id.clone(),
            source: "repowise".into(),
            severity: "info".into(),
            title: "Repowise index missing for this repository".into(),
            detail: "Indexing with Repowise unlocks fast symbol maps, health hotspots, and doc-drift checks.".into(),
            suggested_role: AgentRole::Verifier,
            suggested_prompt: "Check whether repowise init/update should index this repository and report index coverage.".into(),
            status: "open".into(),
            lane_id: None,
            created_at: now,
        });
    } else if !rw.doc_drift_summary.trim().is_empty()
        && !rw.doc_drift_summary.to_lowercase().contains("no drift")
        && !rw.doc_drift_summary.split_whitespace().any(|word| word == "0")
    {
        out.push(Finding {
            id: new_id("find"),
            project_id: project.id.clone(),
            source: "repowise".into(),
            severity: "warn".into(),
            title: "Repowise detected documentation drift".into(),
            detail: rw.doc_drift_summary.chars().take(600).collect(),
            suggested_role: AgentRole::Scout,
            suggested_prompt: "Inspect the Repowise doc-drift findings and propose concrete doc or code updates.".into(),
            status: "open".into(),
            lane_id: None,
            created_at: now,
        });
    }

    if let Some(c) = card {
        for next_item in ObsidianBridge::extract_next_items(&c.markdown).into_iter().take(2) {
            out.push(Finding {
                id: new_id("find"),
                project_id: project.id.clone(),
                source: "obsidian".into(),
                severity: "info".into(),
                title: format!("Obsidian Next: {}", next_item.chars().take(84).collect::<String>()),
                detail: format!("From {}:\n{}", c.path, next_item),
                suggested_role: AgentRole::Builder,
                suggested_prompt: next_item,
                status: "open".into(),
                lane_id: None,
                created_at: now,
            });
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn files_in_a_new_folder_are_counted_one_by_one() {
        let root = std::env::temp_dir().join(format!("nb-radar-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("app/[é]")).unwrap();
        let git = |args: &[&str]| {
            let identity = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
            let done = std::process::Command::new("git").args(identity).args(args).current_dir(&root).status().unwrap();
            assert!(done.success());
        };
        std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);
        git(&["mv", "a.txt", "b.txt"]);
        std::fs::write(root.join("app/[é]/page one.tsx"), "1\n2\n3\n").unwrap();
        std::fs::write(root.join("app/other.txt"), "1\n").unwrap();
        let seen = scan_git(&root).await;
        assert_eq!((seen.dirty_count, seen.untracked_count, seen.changed_files, seen.lines_added), (1, 2, 3, 4));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn drift_findings(summary: &str) -> usize {
        let now = Utc::now();
        let project: Project = serde_json::from_value(serde_json::json!({
            "id": "p", "title": "Shop", "workspace_root": "/tmp/shop", "default_provider": "codex",
            "default_model": "m", "default_effort": "high", "autonomy_policy": "propose", "master_enabled": true,
            "pinned": false, "obsidian_note": null, "sweep_interval_secs": 900, "imported_from_t3": false,
            "active_epoch_id": null, "created_at": now, "updated_at": now,
        }))
        .unwrap();
        let git = GitRadar {
            is_git_repo: false,
            branch: String::new(),
            head_sha: String::new(),
            dirty_count: 0,
            untracked_count: 0,
            dirty_sample: vec![],
            ahead: 0,
            behind: 0,
            has_network_remote: false,
            worktrees: vec![],
            lines_added: 0,
            lines_deleted: 0,
            changed_files: 0,
        };
        let repowise = RepowiseSnapshot {
            binary_available: true,
            indexed: true,
            index_age_secs: None,
            health_summary: String::new(),
            doc_drift_summary: summary.into(),
            events_summary: String::new(),
        };
        synthesize_findings(&project, &git, &repowise, None).len()
    }

    #[test]
    fn ten_outdated_documents_are_a_finding_and_none_are_not() {
        assert_eq!(drift_findings("10 documents are outdated"), 1);
        assert_eq!(drift_findings("0 documents are outdated"), 0);
        assert_eq!(drift_findings("No drift found"), 0);
        assert_eq!(drift_findings(""), 0);
    }
}
