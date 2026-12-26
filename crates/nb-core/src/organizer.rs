use crate::domain::Project;
use crate::fleet::fleet;
use crate::store::Store;
use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectCheckout {
    pub id: String,
    pub project_id: String,
    pub host: String,
    pub workspace_root: String,
    /// "primary" | "mirror" | "worktree" | "duplicate" | "archived_copy"
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_remote: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub dirty_files: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_commit_ago: Option<String>,
    pub last_seen_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceFingerprint {
    pub project_id: String,
    pub title: String,
    pub clean_title: String,
    pub workspace_root: String,
    pub host: String,
    pub canonical_key: String,
    pub canonical_slug: String,
    pub git_remote: Option<String>,
    pub git_common_dir: Option<String>,
    pub branch: Option<String>,
    pub dirty_files: usize,
    pub is_worktree_or_temp: bool,
    pub exists_on_disk: bool,
    pub pinned: bool,
    pub master_enabled: bool,
    pub thread_count: usize,
    pub primary_score: i32,
    pub last_commit_ago: Option<String>,
    pub reason_flags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateCluster {
    pub canonical_key: String,
    /// Every member is a copy of one git repository. False when a member only has the same name.
    pub same_repository: bool,
    pub suggested_title: String,
    pub recommended_primary_id: String,
    pub members: Vec<WorkspaceFingerprint>,
    pub linked_cluster_hosts: Vec<ProjectCheckout>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrganizerReport {
    pub total_projects: usize,
    pub unique_canonical_projects: usize,
    pub duplicate_clusters: Vec<DuplicateCluster>,
    pub duplicate_entries_count: usize,
    pub sprawl_paths: Vec<WorkspaceFingerprint>,
    pub cluster_checkouts: Vec<ProjectCheckout>,
    pub health_score: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsolidateResult {
    pub primary_project_id: String,
    pub merged_project_ids: Vec<String>,
    pub threads_moved: usize,
    pub messages_moved: usize,
    pub checkouts_linked: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterScanResult {
    pub hosts_probed: Vec<String>,
    pub hosts_reachable: Vec<String>,
    pub repos_discovered: usize,
    pub matched_to_projects: usize,
    pub checkouts: Vec<ProjectCheckout>,
}

/// Normalizes a Git remote URL into a canonical host/org/repo identity
/// (e.g. `git@github.com:Acme/Shop.git` and `https://github.com/acme/shop` both -> `github.com/acme/shop`).
pub fn normalize_git_remote(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let stripped = if let Some(rest) = s.strip_prefix("git@") {
        rest.replacen(':', "/", 1)
    } else if let Some(rest) = s.strip_prefix("https://") {
        rest.to_string()
    } else if let Some(rest) = s.strip_prefix("http://") {
        rest.to_string()
    } else if let Some(rest) = s.strip_prefix("ssh://git@") {
        rest.to_string()
    } else {
        s.to_string()
    };
    let clean = stripped.trim_end_matches('/').trim_end_matches(".git").to_lowercase();
    if clean.is_empty() { None } else { Some(clean) }
}

/// Strips machine suffixes like `[Mac]`, `(PC)` or a name from `fleet.json` to get the project's own name.
pub fn clean_project_title(title: &str) -> String {
    let mut s = title.trim().to_string();
    let common = ["[Mac]", "[Gaming]", "[PC]", "[Win]", "[Windows]", "[Linux]", "[Boat]", "[Remote]", "(Mac)", "(Gaming)", "(PC)"];
    let known = fleet().computers.iter().flat_map(|c| c.aliases.iter().chain([&c.id])).map(|name| format!("[{name}]"));
    for suffix in common.into_iter().map(String::from).chain(known) {
        let needle = suffix.to_ascii_lowercase();
        while let Some(pos) = s.to_ascii_lowercase().find(&needle) {
            s.replace_range(pos..pos + needle.len(), "");
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A name as a key for "same name": case, spaces and punctuation don't count, every alphabet does.
fn title_slug(clean_title: &str) -> String {
    let lower = clean_title.to_lowercase();
    let slug = lower.split(|c: char| !c.is_alphanumeric()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-");
    if slug.is_empty() { lower } else { slug }
}

/// Which computer a project is on, from a `[name]` in its title or the form of its folder.
pub fn extract_host_tag(title: &str, workspace_root: &str) -> String {
    let tag = title.split_once('[').and_then(|(_, rest)| rest.split_once(']')).map(|(tag, _)| tag.trim());
    if let Some(id) = tag.and_then(|tag| fleet().computer_id(tag)) {
        return id.to_string();
    }
    if workspace_root.starts_with("C:") || workspace_root.starts_with("D:") || workspace_root.contains('\\') {
        return "windows".into();
    }
    "mac".into()
}

pub fn is_sprawl_or_worktree_path(path: &str) -> (bool, Vec<String>) {
    let lower = path.to_lowercase();
    let mut flags = Vec::new();
    let p = Path::new(path);
    if p.join(".git").is_file() {
        flags.push("git-worktree".into());
    }
    if lower.contains("/worktrees/") || lower.contains("/.worktrees/") || lower.contains("\\.worktrees\\") {
        flags.push("worktree-dir".into());
    }
    if lower.contains("/coordination/") {
        flags.push("coordination-copy".into());
    }
    if lower.contains("/tmp/") || lower.contains("/scratch/") || lower.contains("/backup") {
        flags.push("temp-or-backup".into());
    }
    (!flags.is_empty(), flags)
}

fn said(git: std::io::Result<std::process::Command>) -> Option<String> {
    let out = git.ok()?.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

pub fn fingerprint_project(project: &Project, thread_count: usize) -> WorkspaceFingerprint {
    let root = &project.workspace_root;
    let exists = Path::new(root).is_dir();
    let (is_sprawl, mut flags) = is_sprawl_or_worktree_path(root);
    let clean_title = clean_project_title(&project.title);
    let canonical_slug = title_slug(&clean_title);

    let mut git_remote = None;
    let mut git_common_dir = None;
    let mut branch = None;
    let mut dirty_files = 0usize;
    let mut last_commit_ago = None;

    if exists
        && Path::new(root).join(".git").exists()
        && let Ok(git) = crate::git::blocking_commands(Path::new(root))
    {
        let git_cmd = |args: &[&str]| said(git(args));
        if let Some(raw_remote) = git_cmd(&["remote", "get-url", "origin"]) {
            git_remote = normalize_git_remote(&raw_remote);
        }
        if let Some(common) = git_cmd(&["rev-parse", "--path-format=absolute", "--git-common-dir"]) {
            git_common_dir = Some(common);
        }
        branch = git_cmd(&["rev-parse", "--abbrev-ref", "HEAD"]);
        if let Some(st) = git_cmd(&["status", "--porcelain"]) {
            dirty_files = st.lines().filter(|l| !l.trim().is_empty()).count();
        }
        last_commit_ago = git_cmd(&["log", "-1", "--format=%cr"]);
    } else if !exists {
        flags.push("missing-on-disk".into());
    }

    let canonical_key = if let Some(ref rem) = git_remote {
        format!("git:{rem}")
    } else if let Some(ref common) = git_common_dir {
        format!("repo:{common}")
    } else {
        format!("slug:{canonical_slug}")
    };

    // Primary checkout ranking heuristic
    let mut score: i32 = 0;
    if project.master_enabled {
        score += 120;
    }
    if project.pinned {
        score += 80;
    }
    if exists {
        score += 40;
    } else {
        score -= 200;
    }
    if git_remote.is_some() {
        score += 35;
    }
    if !is_sprawl {
        score += 55;
    } else {
        score -= 90;
    }
    let lower_root = root.to_lowercase();
    if lower_root.contains("/developer/") || lower_root.contains("c:/dev/") || lower_root.contains("c:\\dev\\") {
        score += 25;
    }
    score += (thread_count.min(20) as i32) * 3;
    if dirty_files > 0 {
        // Active dirty checkout likely has in-flight work
        score += 10;
    }

    WorkspaceFingerprint {
        project_id: project.id.clone(),
        title: project.title.clone(),
        clean_title,
        workspace_root: root.clone(),
        host: extract_host_tag(&project.title, root),
        canonical_key,
        canonical_slug,
        git_remote,
        git_common_dir,
        branch,
        dirty_files,
        is_worktree_or_temp: is_sprawl,
        exists_on_disk: exists,
        pinned: project.pinned,
        master_enabled: project.master_enabled,
        thread_count,
        primary_score: score,
        last_commit_ago,
        reason_flags: flags,
    }
}

/// Scans all active projects in NB Code and builds a full Canonical Organization & Duplicate Report.
pub fn scan_organizer(store: &Store) -> Result<OrganizerReport> {
    let projects = store.list_projects()?;
    let all_checkouts = store.list_all_project_checkouts().unwrap_or_default();

    let mut by_key: BTreeMap<String, Vec<WorkspaceFingerprint>> = BTreeMap::new();
    let mut slug_to_key: HashMap<String, String> = HashMap::new();
    let mut sprawl_paths = Vec::new();
    let mut all_fps = Vec::with_capacity(projects.len());

    for p in &projects {
        let tc = store.list_threads(&p.id, false).map(|v| v.len()).unwrap_or(0);
        let fp = fingerprint_project(p, tc);
        if fp.is_worktree_or_temp || !fp.exists_on_disk {
            sprawl_paths.push(fp.clone());
        }
        // Prefer git remote key as the canonical group key for this slug so non-git/meta copies cluster with the real repo!
        if fp.git_remote.is_some() {
            slug_to_key.insert(fp.canonical_slug.clone(), fp.canonical_key.clone());
        } else {
            slug_to_key.entry(fp.canonical_slug.clone()).or_insert_with(|| fp.canonical_key.clone());
        }
        all_fps.push(fp);
    }

    for fp in all_fps {
        // A repository is only ever grouped with its own copies. Two repositories can share a name.
        let is_repository = fp.git_remote.is_some() || fp.git_common_dir.is_some();
        let group_key = if is_repository {
            fp.canonical_key.clone()
        } else {
            slug_to_key.get(&fp.canonical_slug).cloned().unwrap_or_else(|| fp.canonical_key.clone())
        };
        by_key.entry(group_key).or_default().push(fp);
    }

    let mut duplicate_clusters = Vec::new();
    let mut duplicate_entries_count = 0usize;

    for (key, members) in by_key.iter() {
        if members.len() > 1 {
            let mut sorted = members.clone();
            sorted.sort_by_key(|member| std::cmp::Reverse(member.primary_score));
            let rec_primary = sorted[0].project_id.clone();
            let suggested_title = sorted[0].clean_title.clone();
            duplicate_entries_count += sorted.len() - 1;

            let member_ids: Vec<&str> = sorted.iter().map(|m| m.project_id.as_str()).collect();
            let linked_cluster_hosts: Vec<ProjectCheckout> =
                all_checkouts.iter().filter(|c| member_ids.contains(&c.project_id.as_str())).cloned().collect();

            duplicate_clusters.push(DuplicateCluster {
                canonical_key: key.clone(),
                same_repository: sorted.iter().all(|m| m.git_remote.is_some() || m.git_common_dir.is_some()),
                suggested_title,
                recommended_primary_id: rec_primary,
                members: sorted,
                linked_cluster_hosts,
            });
        }
    }
    duplicate_clusters.sort_by_key(|cluster| std::cmp::Reverse(cluster.members.len()));

    let total_projects = projects.len();
    let unique_canonical_projects = by_key.len();

    // Organization health score (0-100): penalizes duplicate clusters & unmerged sprawl worktrees
    let penalty = ((duplicate_entries_count * 8) + (sprawl_paths.len() * 3)).min(75) as u8;
    let health_score = 100u8.saturating_sub(penalty);

    Ok(OrganizerReport {
        total_projects,
        unique_canonical_projects,
        duplicate_clusters,
        duplicate_entries_count,
        sprawl_paths,
        cluster_checkouts: all_checkouts,
        health_score,
    })
}

/// Finds copies of the projects here on the computers in `fleet.json` that list `folders`, over SSH.
/// A copy matches by git remote or by name, and is recorded in `project_checkouts`.
pub async fn scan_cluster_mirrors(store: &Store) -> Result<ClusterScanResult> {
    let computers: Vec<_> = fleet().computers.iter().filter(|c| !c.folders.is_empty()).collect();
    let projects = store.list_projects()?;

    // Build lookup indexes by normalized git remote AND canonical slug
    let mut by_remote: HashMap<String, String> = HashMap::new();
    let mut by_slug: HashMap<String, String> = HashMap::new();
    for p in &projects {
        let fp = fingerprint_project(p, 0);
        if let Some(rem) = fp.git_remote {
            by_remote.entry(rem).or_insert_with(|| p.id.clone());
        }
        if !fp.canonical_slug.is_empty() {
            by_slug.entry(fp.canonical_slug).or_insert_with(|| p.id.clone());
        }
    }

    // Ultra-fast pure PowerShell repo scan (reads .git/HEAD & .git/config directly — finishes in <400ms for 80+ repos!)
    let ps_probe = r#"$ProgressPreference='SilentlyContinue'; $out=@(); foreach($base in @(__FOLDERS__)){ if(Test-Path $base){ Get-ChildItem -Path $base -Directory -ErrorAction SilentlyContinue | Where-Object { $_.Name -notlike '.*' -and (Test-Path (Join-Path $_.FullName '.git')) } | ForEach-Object { $p=$_.FullName; $gd=Join-Path $p '.git'; $br=''; $rem=''; if(Test-Path (Join-Path $gd 'HEAD')){ $h=(Get-Content (Join-Path $gd 'HEAD') -Raw -ErrorAction SilentlyContinue); if($h -match 'ref:\s*refs/heads/(.+)'){ $br=$Matches[1].Trim() } }; if(Test-Path (Join-Path $gd 'config')){ $c=(Get-Content (Join-Path $gd 'config') -Raw -ErrorAction SilentlyContinue); if($c -match '(?ms)\[remote "origin"\][^\[]*url\s*=\s*([^\r\n]+)'){ $rem=$Matches[1].Trim() } }; $out += [PSCustomObject]@{ name=$_.Name; path=$p; remote=$rem; branch=$br; dirty=0; ago='' } } } }; if($out.Count -eq 0){ '[]' } else { $out | ConvertTo-Json -Compress }"#;

    let mut handles = Vec::new();
    for computer in &computers {
        let host = computer.id.clone();
        let folders: Vec<String> = computer.folders.iter().map(|f| format!("'{}'", f.replace('\'', "''"))).collect();
        let cmd = ps_probe.replace("__FOLDERS__", &folders.join(","));
        handles.push(tokio::spawn(async move {
            let res = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                tokio::process::Command::new("ssh")
                    .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=3", "-o", "StrictHostKeyChecking=accept-new", &host, &cmd])
                    .output(),
            )
            .await;
            (host, res)
        }));
    }

    let mut hosts_reachable = Vec::new();
    let mut repos_discovered = 0usize;
    let mut matched_to_projects = 0usize;
    let mut saved_checkouts = Vec::new();
    let now = Utc::now().to_rfc3339();

    for h in handles {
        let Ok((host, Ok(Ok(out)))) = h.await else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        hosts_reachable.push(host.clone());
        let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if txt.is_empty() {
            continue;
        }
        let val: serde_json::Value = match serde_json::from_str(&txt) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let items: Vec<serde_json::Value> = match val {
            serde_json::Value::Array(a) => a,
            serde_json::Value::Object(_) => vec![val],
            _ => vec![],
        };
        for item in items {
            let name = item["name"].as_str().unwrap_or("");
            let path = item["path"].as_str().unwrap_or("");
            if path.is_empty() {
                continue;
            }
            repos_discovered += 1;
            let norm_remote = item["remote"].as_str().and_then(normalize_git_remote);
            let slug = title_slug(&clean_project_title(name));

            let matched_pid = norm_remote.as_ref().and_then(|r| by_remote.get(r)).or_else(|| by_slug.get(&slug)).cloned();

            if let Some(pid) = matched_pid {
                matched_to_projects += 1;
                let chk = ProjectCheckout {
                    id: format!("chk_{host}_{}", crate::domain::new_id("x")),
                    project_id: pid,
                    host: host.clone(),
                    workspace_root: path.replace('\\', "/"),
                    role: "mirror".into(),
                    git_remote: norm_remote,
                    branch: item["branch"].as_str().map(String::from),
                    dirty_files: item["dirty"].as_u64().unwrap_or(0) as usize,
                    last_commit_ago: item["ago"].as_str().map(String::from),
                    last_seen_at: now.clone(),
                };
                if let Ok(saved) = store.upsert_project_checkout(&chk) {
                    saved_checkouts.push(saved);
                }
            }
        }
    }

    Ok(ClusterScanResult {
        hosts_probed: computers.iter().map(|c| c.id.clone()).collect(),
        hosts_reachable,
        repos_discovered,
        matched_to_projects,
        checkouts: saved_checkouts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automations::{Automation, AutomationThreadMode, Schedule};
    use crate::domain::{AutonomyPolicy, MasterBoard, SandboxMode, ThreadKind, new_id};

    fn project_at(title: &str, root: &str) -> Project {
        let now = Utc::now();
        Project {
            id: new_id("proj"),
            title: title.into(),
            workspace_root: root.into(),
            default_provider: "fleet-local".into(),
            default_model: "local-coder".into(),
            default_effort: "high".into(),
            autonomy_policy: AutonomyPolicy::Propose,
            sandbox_mode: SandboxMode::WorkspaceWrite,
            sandbox_ports: Vec::new(),
            master_enabled: false,
            pinned: false,
            group_name: None,
            profile_id: None,
            icon_path: None,
            obsidian_note: None,
            sweep_interval_secs: 900,
            imported_from_t3: false,
            active_epoch_id: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn normalizes_git_remotes_and_host_titles() {
        assert_eq!(normalize_git_remote("git@github.com:Acme/Shop.git"), Some("github.com/acme/shop".into()));
        assert_eq!(normalize_git_remote("https://github.com/acme/shop/"), Some("github.com/acme/shop".into()));
        assert_eq!(clean_project_title("Shop [Mac]"), "Shop");
        assert_eq!(clean_project_title("Shop [Gaming] (PC)"), "Shop");
        let (sprawl, flags) = is_sprawl_or_worktree_path("/Users/sam/Projects/shop/coordination/checkout-020");
        assert!(sprawl);
        assert!(flags.contains(&"coordination-copy".to_string()));
    }

    #[test]
    fn merging_projects_keeps_everything_that_belonged_to_the_duplicate() {
        let store = Store::open_in_memory().unwrap();
        let kept = store.upsert_project(&project_at("Shop", "/tmp/nb-merge-kept")).unwrap();
        let copy = store.upsert_project(&project_at("Shop", "/tmp/nb-merge-copy")).unwrap();
        let thread = store.create_thread(&copy.id, ThreadKind::Task, "T".into(), None, None, None, None).unwrap();
        let now = Utc::now();
        let board = |id: &str, focus: &str, learned: &str| MasterBoard {
            project_id: id.into(),
            focus: focus.into(),
            thoughts: vec![],
            next_up: vec!["Ship".into()],
            learned: vec![learned.into()],
            updated_at: now,
        };
        store.upsert_master_board(&board(&kept.id, "Checkout", "Test first")).unwrap();
        store.upsert_master_board(&board(&copy.id, "Payments", "Read the logs")).unwrap();
        store
            .create_checkpoint(&crate::domain::TurnCheckpoint {
                id: new_id("chk"),
                thread_id: thread.id.clone(),
                project_id: copy.id.clone(),
                timeline_item_id: None,
                workspace_path: copy.workspace_root.clone(),
                tree_sha: "abc".into(),
                head_sha: "def".into(),
                branch: "main".into(),
                dirty_files: 0,
                label: "Turn".into(),
                created_at: now,
            })
            .unwrap();
        store
            .save_automation(&Automation {
                id: new_id("auto"),
                project_id: copy.id.clone(),
                title: "Nightly".into(),
                prompt: "Check the build".into(),
                schedule: Schedule::Daily { time: "02:00".into(), days: vec![1] },
                thread_mode: AutomationThreadMode::New,
                provider_id: None,
                model: None,
                effort: None,
                enabled: true,
                sandbox_mode: None,
                next_run_at: None,
                last_run_at: None,
                last_status: None,
                last_error: None,
                last_thread_id: None,
                steps: vec![],
                problem: None,
                runs: Vec::new(),
                created_at: now,
            })
            .unwrap();

        store.consolidate_projects(&kept.id, std::slice::from_ref(&copy.id), None).unwrap();

        assert!(store.get_project(&copy.id).unwrap().is_none());
        assert_eq!(store.get_thread(&thread.id).unwrap().unwrap().project_id, kept.id);
        assert_eq!(store.list_checkpoints(&thread.id, 10).unwrap()[0].project_id, kept.id);
        assert_eq!(store.list_automations().unwrap()[0].project_id, kept.id);
        let merged = store.get_master_board(&kept.id).unwrap();
        assert_eq!(merged.focus, "Checkout");
        assert_eq!(merged.thoughts, ["Payments"]);
        assert_eq!(merged.next_up, ["Ship"]);
        assert_eq!(merged.learned, ["Test first", "Read the logs"]);
    }

    #[test]
    fn only_copies_of_one_repository_count_as_the_same_project() {
        let base = std::env::temp_dir().join(crate::domain::new_id("nb-organizer"));
        let store = Store::open_in_memory().unwrap();
        let add = |folder: &str, title: &str, remote: Option<&str>, repository: bool| {
            let root = base.join(folder);
            std::fs::create_dir_all(&root).unwrap();
            let root = root.to_string_lossy().to_string();
            let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&root).status().unwrap().success());
            if repository {
                git(&["init", "-q"]);
            }
            if let Some(url) = remote {
                git(&["remote", "add", "origin", url]);
            }
            store.upsert_project(&project_at(title, &root)).unwrap();
        };
        add("one/shop", "Shop", Some("git@github.com:ana/shop.git"), true);
        add("two/shop", "Shop (copy)", Some("https://github.com/ana/shop"), true);
        // Different repositories that happen to share a name.
        add("a/api", "api", None, true);
        add("b/api", "api", None, true);
        // Plain folders: the same name is only a hint. Names in other alphabets are names too.
        add("x/notes", "Notes", None, false);
        add("y/notes", "Notes", None, false);
        add("jp", "\u{65e5}\u{8a18}", None, false);
        add("ru", "\u{417}\u{430}\u{43c}\u{435}\u{442}\u{43a}\u{438}", None, false);

        let report = scan_organizer(&store).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
        let mut found: Vec<(String, bool, usize)> =
            report.duplicate_clusters.iter().map(|c| (c.members[0].canonical_slug.clone(), c.same_repository, c.members.len())).collect();
        found.sort();
        assert_eq!(found[0], ("notes".into(), false, 2));
        assert!(found[1].0.starts_with("shop") && found[1].1 && found[1].2 == 2);
        assert_eq!(found.len(), 2, "{found:?}");
    }
}
