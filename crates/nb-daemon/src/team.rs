use chrono::Utc;
use nb_core::{
    Project, TeamCollisionCheck, TeamCollisionHit, TeamConfig, TeamEvent, TeamIntentLease, TeamPeerSnapshot, TeamPresence,
    canonical_repo_slug, discover_tailscale_status, fingerprint_project, load_user_settings, new_id, normalize_team_rel_path,
    record_peer_sync_time, redact_text,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use crate::app_view::clip;
use crate::orchestrator::AppState;

static REPO_SLUG_CACHE: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();
static SELF_PEER_ID_CACHE: OnceLock<String> = OnceLock::new();

/// Resolves a deterministic, cross-machine canonical repository slug (`owner/repo`)
/// so teammates with different local paths match automatically over Tailscale.
pub fn repo_slug_for_project(project: &Project) -> String {
    let cache = REPO_SLUG_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(guard) = cache.read()
        && let Some(hit) = guard.get(&project.workspace_root)
    {
        return hit.clone();
    }
    let fp = fingerprint_project(project, 0);
    let slug = canonical_repo_slug(&project.title, fp.git_remote.as_deref());
    if let Ok(mut guard) = cache.write() {
        guard.insert(project.workspace_root.clone(), slug.clone());
    }
    slug
}

/// Resolves this machine's stable Tailscale/host peer ID (`NB_CODE_PEER_ID` override supported for tests).
pub fn resolve_self_peer_id() -> String {
    if let Ok(override_id) = std::env::var("NB_CODE_PEER_ID")
        && !override_id.trim().is_empty()
    {
        return override_id.trim().to_string();
    }
    SELF_PEER_ID_CACHE
        .get_or_init(|| {
            if let Ok(out) = std::process::Command::new("scutil").args(["--get", "LocalHostName"]).output()
                && out.status.success()
            {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    return s.to_lowercase();
                }
            }
            if let Ok(out) = std::process::Command::new("hostname").output()
                && out.status.success()
            {
                let s = String::from_utf8_lossy(&out.stdout).trim().split('.').next().unwrap_or("").to_string();
                if !s.is_empty() {
                    return s.to_lowercase();
                }
            }
            "mac".into()
        })
        .clone()
}

/// Converts a provider ID into a privacy-safe engine badge for peers (never exposes accounts/tokens).
pub fn engine_label_for_provider(provider_id: &str) -> String {
    let p = provider_id.trim().to_lowercase();
    if p == "fleet-local" || p.contains("local") || p.contains("glimmer") {
        "Local model".into()
    } else if p.contains("trustedrouter") || p.contains("openrouter") {
        "Open Router".into()
    } else {
        "Own Frontier Seat".into()
    }
}

fn quick_git_head_and_branch(workspace_root: &str) -> (String, String) {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    use std::time::{Duration, Instant};
    static HEAD_CACHE: LazyLock<Mutex<HashMap<String, (Instant, (String, String))>>> = LazyLock::new(Mutex::default);
    const HEAD_TTL: Duration = Duration::from_secs(5);
    {
        let cache = HEAD_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, val)) = cache.get(workspace_root)
            && at.elapsed() < HEAD_TTL
        {
            return val.clone();
        }
    }
    let root = Path::new(workspace_root);
    if !root.join(".git").exists() {
        return ("workspace".into(), "none".into());
    }
    let git = nb_core::git::blocking_commands(root);
    let run = |args: &[&str]| git.as_ref().ok().and_then(|git| git(args).ok()?.output().ok());
    let branch = run(&["branch", "--show-current"])
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "detached".into());
    let sha = run(&["rev-parse", "--short", "HEAD"])
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unborn".into());
    let res = (branch, sha);
    let mut cache = HEAD_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 256 {
        cache.retain(|_, (at, _)| at.elapsed() < HEAD_TTL);
    }
    cache.insert(workspace_root.to_string(), (Instant::now(), res.clone()));
    res
}

/// Updates this machine's local presence record for a project so peers see live branch/intent/status.
pub async fn refresh_local_presence(state: &AppState, project: &Project, status: &str, active_intent: &str, engine_label: &str) {
    if load_user_settings().team.enabled
        && let Some(at) = look_at(project).await
    {
        note_presence(state, at, status, active_intent, engine_label);
    }
}

/// Which repository a project is, with its branch and commit. Waits for Git.
type At = (String, (String, String));

fn at(project: &Project) -> At {
    (repo_slug_for_project(project), quick_git_head_and_branch(&project.workspace_root))
}

async fn look_at(project: &Project) -> Option<At> {
    let project = project.clone();
    tokio::task::spawn_blocking(move || at(&project)).await.ok()
}

fn note_presence(state: &AppState, (slug, (branch, base_sha)): At, status: &str, active_intent: &str, engine_label: &str) {
    let cfg = load_user_settings();
    let peer_id = resolve_self_peer_id();
    let _ = state.store.upsert_team_presence(&TeamPresence {
        peer_id,
        member_name: cfg.team.member_name,
        member_color: cfg.team.member_color,
        repo_slug: slug,
        branch,
        base_sha,
        behind_count: 0,
        status: status.to_string(),
        active_intent: redact_text(active_intent).chars().take(160).collect(),
        engine_label: engine_label.to_string(),
        is_local: true,
        updated_at: Utc::now(),
    });
}

/// Publishes a redacted compact Turn Receipt to local team state so Tailscale peers see what landed
/// without ever sharing raw transcripts, credentials, or tool dumps.
#[allow(clippy::too_many_arguments)]
pub async fn publish_local_turn_receipt(
    state: &AppState,
    project: &Project,
    engine_label: &str,
    summary: &str,
    files_changed: Vec<String>,
    lines_added: usize,
    lines_deleted: usize,
    verify_passed: Option<bool>,
) {
    let cfg = load_user_settings();
    if !cfg.team.enabled || !cfg.team.share_turn_receipts {
        return;
    }
    let trimmed = summary.trim();
    if trimmed.is_empty() {
        return;
    }
    let Some((slug, (branch, sha))) = look_at(project).await else { return };
    let peer_id = resolve_self_peer_id();
    let compact: String = redact_text(trimmed)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(260)
        .collect();
    let _ = state.store.upsert_team_event(&TeamEvent {
        id: new_id("tev"),
        kind: "turn_receipt".into(),
        peer_id,
        member_name: cfg.team.member_name,
        member_color: cfg.team.member_color,
        repo_slug: slug,
        branch,
        commit_sha: if sha == "none" || sha == "unborn" { None } else { Some(sha) },
        engine_label: engine_label.to_string(),
        summary: compact,
        files_changed: files_changed.into_iter().map(|f| normalize_team_rel_path(&f)).filter(|f| !f.is_empty()).take(16).collect(),
        lines_added,
        lines_deleted,
        verify_passed,
        target_member: None,
        acknowledged: true,
        is_local: true,
        created_at: Utc::now(),
    });
}

/// Builds this machine's strictly-redacted, read-only peer snapshot for Tailscale gossip.
/// Contains ONLY local presence, active claims (if enabled), and compact receipts/handoffs —
/// NEVER credentials, raw transcripts, or remote-execution hooks.
pub fn build_local_snapshot(state: &AppState) -> TeamPeerSnapshot {
    let cfg = load_user_settings();
    let peer_id = resolve_self_peer_id();

    if !cfg.team.enabled {
        return TeamPeerSnapshot {
            protocol_version: 1,
            sovereignty_mode: "strict_byo_seat".into(),
            peer_id,
            member_name: cfg.team.member_name,
            member_color: cfg.team.member_color,
            generated_at: Utc::now(),
            presence: vec![],
            leases: vec![],
            events: vec![],
        };
    }

    // Ensure at least pinned/active local projects have fresh presence frames before sharing
    if let Ok(projects) = state.store.list_projects() {
        let live_threads = state.live_threads.read().map(|g| g.clone()).unwrap_or_default();
        for proj in projects.iter().take(12) {
            let existing =
                state.store.list_team_presence(Some(&repo_slug_for_project(proj)), 120).unwrap_or_default().into_iter().any(|p| p.is_local);
            if !existing {
                let status = if !live_threads.is_empty() { "editing" } else { "idle" };
                note_presence(state, at(proj), status, "", &engine_label_for_provider(&proj.default_provider));
            }
        }
    }

    let presence: Vec<TeamPresence> = state
        .store
        .list_team_presence(None, 900)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.is_local)
        .map(|mut p| {
            p.peer_id = peer_id.clone();
            p.member_name = cfg.team.member_name.clone();
            p.member_color = cfg.team.member_color.clone();
            p.active_intent = redact_text(&p.active_intent);
            p
        })
        .collect();

    let leases: Vec<TeamIntentLease> = if cfg.team.share_active_claims {
        state
            .store
            .list_active_team_leases(None)
            .unwrap_or_default()
            .into_iter()
            .filter(|l| l.is_local)
            .map(|mut l| {
                l.peer_id = peer_id.clone();
                l.member_name = cfg.team.member_name.clone();
                l.member_color = cfg.team.member_color.clone();
                l.intent = redact_text(&l.intent);
                l
            })
            .collect()
    } else {
        vec![]
    };

    let events: Vec<TeamEvent> = state
        .store
        .list_team_events(None, 30)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.is_local && (cfg.team.share_turn_receipts || e.kind != "turn_receipt"))
        .map(|mut e| {
            e.peer_id = peer_id.clone();
            e.member_name = cfg.team.member_name.clone();
            e.member_color = cfg.team.member_color.clone();
            e.summary = redact_text(&e.summary);
            e
        })
        .collect();

    TeamPeerSnapshot {
        protocol_version: 1,
        sovereignty_mode: "strict_byo_seat".into(),
        peer_id,
        member_name: cfg.team.member_name,
        member_color: cfg.team.member_color,
        generated_at: Utc::now(),
        presence,
        leases,
        events,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamIngestStats {
    pub accepted: bool,
    pub peer_id: String,
    pub presence_ingested: usize,
    pub leases_ingested: usize,
    pub events_ingested: usize,
}

/// The longest claim the team settings allow.
const LONGEST_LEASE: chrono::Duration = chrono::Duration::hours(2);

fn short_list(items: &[String]) -> Vec<String> {
    items.iter().take(48).map(|item| item.chars().take(300).collect()).collect()
}

/// `#rrggbb`, because the interface puts it in a style.
fn plain_color(color: &str) -> String {
    let digits = color.strip_prefix('#').unwrap_or_default();
    let valid = digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit());
    if valid { color.to_string() } else { "#60a5fa".into() }
}

/// Strictly passive ingestion of a remote Tailscale peer's snapshot.
/// Never triggers inference, never executes shell commands, never mutates workspace files.
pub fn ingest_peer_snapshot(state: &AppState, snapshot: &TeamPeerSnapshot) -> TeamIngestStats {
    let self_id = resolve_self_peer_id();
    if snapshot.peer_id.trim().is_empty() || snapshot.peer_id.eq_ignore_ascii_case(&self_id) {
        return TeamIngestStats {
            accepted: false,
            peer_id: snapshot.peer_id.clone(),
            presence_ingested: 0,
            leases_ingested: 0,
            events_ingested: 0,
        };
    }

    // Peers write whatever they like, so all of it is kept short, and dated no later than now.
    let peer_id = clip(&snapshot.peer_id, 80);
    let now = Utc::now();
    let mut presence_ingested = 0usize;
    let mut leases_ingested = 0usize;
    let mut events_ingested = 0usize;

    for p in snapshot.presence.iter().take(24) {
        let mut clean = p.clone();
        clean.peer_id = peer_id.clone();
        clean.is_local = false;
        clean.member_name = clip(&clean.member_name, 60);
        clean.member_color = plain_color(&clean.member_color);
        clean.repo_slug = clip(&clean.repo_slug, 200);
        clean.branch = clip(&clean.branch, 200);
        clean.base_sha = clip(&clean.base_sha, 40);
        clean.status = clip(&clean.status, 20);
        clean.engine_label = clip(&clean.engine_label, 40);
        clean.active_intent = clip(&redact_text(&clean.active_intent), 160);
        clean.updated_at = clean.updated_at.min(now);
        if state.store.upsert_team_presence(&clean).is_ok() {
            presence_ingested += 1;
        }
    }

    for l in snapshot.leases.iter().take(48) {
        if l.expires_at <= now || l.id.len() > 80 {
            continue;
        }
        let mut clean = l.clone();
        clean.peer_id = peer_id.clone();
        clean.is_local = false;
        clean.lane_id = None;
        clean.member_name = clip(&clean.member_name, 60);
        clean.member_color = plain_color(&clean.member_color);
        clean.repo_slug = clip(&clean.repo_slug, 200);
        clean.branch = clip(&clean.branch, 200);
        clean.file_paths = short_list(&clean.file_paths);
        clean.symbols = short_list(&clean.symbols);
        clean.intent = clip(&redact_text(&clean.intent), 260);
        clean.created_at = clean.created_at.min(now);
        clean.expires_at = clean.expires_at.min(now + LONGEST_LEASE);
        if state.store.upsert_team_lease(&clean).is_ok() {
            leases_ingested += 1;
        }
    }

    for ev in snapshot.events.iter().filter(|ev| ev.id.len() <= 80).take(40) {
        let mut clean = ev.clone();
        clean.peer_id = peer_id.clone();
        clean.is_local = false;
        clean.acknowledged = false;
        clean.kind = clip(&clean.kind, 20);
        clean.member_name = clip(&clean.member_name, 60);
        clean.member_color = plain_color(&clean.member_color);
        clean.repo_slug = clip(&clean.repo_slug, 200);
        clean.branch = clip(&clean.branch, 200);
        clean.commit_sha = clean.commit_sha.map(|sha| clip(&sha, 40));
        clean.engine_label = clip(&clean.engine_label, 40);
        clean.files_changed = short_list(&clean.files_changed);
        clean.target_member = clean.target_member.map(|name| clip(&name, 60));
        clean.summary = clip(&redact_text(&clean.summary), 1000);
        clean.created_at = clean.created_at.min(now);
        if state.store.upsert_team_event(&clean).is_ok() {
            events_ingested += 1;
        }
    }
    let _ = state.store.prune_remote_team_state();

    TeamIngestStats { accepted: true, peer_id, presence_ingested, leases_ingested, events_ingested }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamSyncResult {
    pub ok: bool,
    pub peers_probed: usize,
    pub peers_synced: usize,
    pub presence_ingested: usize,
    pub leases_ingested: usize,
    pub events_ingested: usize,
    pub errors: Vec<String>,
}

/// Runs bidirectional passive Team Mesh gossip with all reachable Tailscale NB Code peers
/// (or one explicitly specified `peer_url`).
pub async fn sync_team_with_peers(state: Arc<AppState>, specific_peer_url: Option<String>) -> TeamSyncResult {
    let cfg = load_user_settings();
    if !cfg.team.enabled {
        return TeamSyncResult {
            ok: true,
            peers_probed: 0,
            peers_synced: 0,
            presence_ingested: 0,
            leases_ingested: 0,
            events_ingested: 0,
            errors: vec!["Team Mesh is disabled in Settings".into()],
        };
    }

    let peer_urls: Vec<String> = if let Some(u) = specific_peer_url.filter(|s| !s.trim().is_empty()) {
        vec![u.trim().trim_end_matches('/').to_string()]
    } else {
        let ts = discover_tailscale_status(&cfg, 7337).await;
        ts.peers.into_iter().filter(|p| p.online && p.nb_code_reachable).map(|p| p.nb_code_url.trim_end_matches('/').to_string()).collect()
    };

    if peer_urls.is_empty() {
        return TeamSyncResult {
            ok: true,
            peers_probed: 0,
            peers_synced: 0,
            presence_ingested: 0,
            leases_ingested: 0,
            events_ingested: 0,
            errors: vec![],
        };
    }

    let local_snapshot = build_local_snapshot(&state);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1800))
        // Following a peer's redirect would let it send requests as this Mac.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default();

    let mut handles = Vec::new();
    for peer in peer_urls.clone() {
        let cli = client.clone();
        let st = state.clone();
        let snap = local_snapshot.clone();
        handles.push(tokio::spawn(async move {
            let mut err: Option<String> = None;
            let mut stats =
                TeamIngestStats { accepted: false, peer_id: String::new(), presence_ingested: 0, leases_ingested: 0, events_ingested: 0 };
            // 1. Pull peer snapshot (read-only)
            match cli.get(format!("{peer}/api/team/snapshot")).send().await {
                Ok(r) if r.status().is_success() => match r.json::<TeamPeerSnapshot>().await {
                    Ok(remote_snap) => {
                        stats = ingest_peer_snapshot(&st, &remote_snap);
                    }
                    Err(e) => err = Some(format!("{peer} invalid snapshot: {e}")),
                },
                Ok(r) => err = Some(format!("{peer} HTTP {}", r.status())),
                Err(e) => err = Some(format!("{peer} unreachable: {e}")),
            }
            // 2. Push our redacted local snapshot passively
            if err.is_none() {
                let _ = cli.post(format!("{peer}/api/team/gossip")).json(&snap).send().await;
                record_peer_sync_time(&peer);
            }
            (err, stats)
        }));
    }

    let mut peers_synced = 0usize;
    let mut presence_ingested = 0usize;
    let mut leases_ingested = 0usize;
    let mut events_ingested = 0usize;
    let mut errors = Vec::new();

    for h in handles {
        if let Ok((err, stats)) = h.await {
            if let Some(e) = err {
                errors.push(e);
            } else {
                peers_synced += 1;
                presence_ingested += stats.presence_ingested;
                leases_ingested += stats.leases_ingested;
                events_ingested += stats.events_ingested;
            }
        }
    }

    TeamSyncResult {
        ok: errors.is_empty() || peers_synced > 0,
        peers_probed: peer_urls.len(),
        peers_synced,
        presence_ingested,
        leases_ingested,
        events_ingested,
        errors,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamProjectState {
    pub repo_slug: String,
    pub sovereignty_mode: String,
    pub tailscale_only_privacy: bool,
    pub self_peer_id: String,
    pub config: TeamConfig,
    pub presence: Vec<TeamPresence>,
    pub leases: Vec<TeamIntentLease>,
    pub events: Vec<TeamEvent>,
    pub unacked_handoffs: usize,
    pub active_collisions: Vec<TeamCollisionHit>,
    pub collision_checks: Vec<TeamCollisionCheck>,
}

/// Builds the complete live Team Mesh view for a project, including instant detection
/// of any current dirty files overlapping a remote teammate's active lease.
pub fn build_project_team_state(state: &AppState, project: &Project, dirty_files: &[String]) -> TeamProjectState {
    let cfg = load_user_settings();
    let slug = repo_slug_for_project(project);
    let self_peer_id = resolve_self_peer_id();
    let presence = state.store.list_team_presence(Some(&slug), 900).unwrap_or_default();
    let leases = state.store.list_active_team_leases(Some(&slug)).unwrap_or_default();
    let events = state.store.list_team_events(Some(&slug), 40).unwrap_or_default();
    let unacked_handoffs = events.iter().filter(|e| !e.is_local && !e.acknowledged && e.kind == "handoff").count();

    let mut active_collisions = Vec::new();
    let mut collision_checks = Vec::new();
    for f in dirty_files.iter().take(24) {
        let rel = normalize_team_rel_path(f);
        if rel.is_empty() {
            continue;
        }
        if let Ok(hits) = state.store.find_remote_lease_conflicts(&slug, &rel, &[], &[])
            && !hits.is_empty()
        {
            for h in &hits {
                if !active_collisions.iter().any(|x: &TeamCollisionHit| x.lease_id == h.lease_id && x.matched_on == h.matched_on) {
                    active_collisions.push(h.clone());
                }
            }
            collision_checks.push(TeamCollisionCheck {
                has_conflict: true,
                policy: cfg.team.collision_policy,
                file_path: rel,
                conflicts: hits,
            });
        }
    }

    TeamProjectState {
        repo_slug: slug,
        sovereignty_mode: "strict_byo_seat".into(),
        tailscale_only_privacy: true,
        self_peer_id,
        config: cfg.team,
        presence,
        leases,
        events,
        unacked_handoffs,
        active_collisions,
        collision_checks,
    }
}
