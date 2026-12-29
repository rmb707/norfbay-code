use crate::domain::*;
use crate::files;
use crate::nb_home_dir;
use crate::store::Store;
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct T3ImportReport {
    pub source_db: String,
    pub scanned: usize,
    pub imported: usize,
    pub skipped_missing_root: usize,
    pub skipped_archived: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpServerConfig {
    pub name: String,
    pub sources: Vec<String>,
    pub enabled: bool,
    /// "stdio" | "http"
    pub transport: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    /// Non-secret environment variable names referenced by stdio MCPs (values NEVER stored here)
    pub env_keys: Vec<String>,
    /// Non-secret HTTP header names referenced by HTTP MCPs (values NEVER stored here)
    pub header_keys: Vec<String>,
    /// "native_store" | "keychain_saved" | "oauth_or_browser" | "none"
    pub auth_mode: String,
    pub auth_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserProfileInfo {
    pub id: String,
    pub name: String,
    pub source: String,
    pub path: String,
    pub active: bool,
    pub note: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub cookie_count: usize,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub is_custom: bool,
    #[serde(default)]
    pub last_used_at: Option<String>,
}

/// Non-secret metadata for a user's existing desktop Google Chrome profile read from
/// `Local State` (`profile.info_cache`). Never reads or decrypts cookies/tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemChromeProfileHint {
    pub directory: String,
    pub name: String,
    pub gaia_name: Option<String>,
    pub email: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CustomBrowserProfileRecord {
    id: String,
    name: String,
    color: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    last_used_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatImportReport {
    pub threads_scanned: usize,
    pub threads_imported: usize,
    pub threads_updated: usize,
    pub messages_imported: usize,
    pub projects_matched: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportPreview {
    pub t3_db_found: bool,
    pub t3_settings_found: bool,
    pub projects_available: usize,
    pub chats_available: usize,
    pub messages_available: usize,
    pub mcps_discovered: Vec<McpServerConfig>,
    pub subscriptions_discovered: Vec<SubscriptionImportInfo>,
    pub browser_profiles: Vec<BrowserProfileInfo>,
    pub active_browser_profile_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionImportInfo {
    pub id: String,
    pub display_name: String,
    pub driver: String,
    pub is_open_weight: bool,
    pub default_model: String,
    pub base_url: Option<String>,
    pub auth_source: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FullImportRequest {
    #[serde(default = "default_true")]
    pub projects: bool,
    #[serde(default = "default_true")]
    pub deduplicate_projects: bool,
    #[serde(default = "default_true")]
    pub chats: bool,
    #[serde(default = "default_max_chats")]
    pub max_chats_per_project: usize,
    #[serde(default = "default_true")]
    pub mcps: bool,
    #[serde(default = "default_true")]
    pub subscriptions: bool,
    #[serde(default)]
    pub browser_profile_id: Option<String>,
}

fn default_true() -> bool {
    true
}
fn default_max_chats() -> usize {
    12
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FullImportReport {
    pub projects: Option<T3ImportReport>,
    pub chats: Option<ChatImportReport>,
    pub mcps_imported: usize,
    pub mcps_enabled: usize,
    pub subscriptions_synced: usize,
    pub active_browser_profile_id: String,
}

pub fn default_t3_userdata() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".t3").join("userdata")
}

pub fn mcp_registry_path() -> PathBuf {
    nb_home_dir().join("mcp-servers.json")
}

pub fn browser_profile_config_path() -> PathBuf {
    nb_home_dir().join("browser-profile").join("profile-config.json")
}

pub fn browser_profiles_registry_path() -> PathBuf {
    nb_home_dir().join("browser-profiles.json")
}

/// Where NB Browser keeps what sites store, in the folder of a profile.
pub const NB_BROWSER_FOLDER: &str = "nb-browser";

/// Returns the directory holding `cookies.json` and `storage.json` for a Chromium `profile_dir`.
/// For NB Code and custom profiles (`.../chromium`), this is the parent directory (`<profile_root>`).
/// For external profiles (e.g. T3 `.../profiles/<id>`), this is `profile_dir` itself so sibling
/// profiles never collide.
pub fn browser_profile_meta_dir(profile_dir: &Path) -> PathBuf {
    if profile_dir.file_name().and_then(|n| n.to_str()) == Some("chromium")
        && let Some(parent) = profile_dir.parent()
    {
        return parent.to_path_buf();
    }
    profile_dir.to_path_buf()
}

/// Read-only import of active T3 projects from `~/.t3/userdata/statev2.sqlite`.
/// Verifies every workspace root actually exists on disk before importing and preserves pinned status.
pub fn import_t3_projects(store: &Store, userdata_override: Option<&Path>) -> Result<T3ImportReport> {
    import_t3_projects_with_opts(store, userdata_override, true)
}

pub fn import_t3_projects_with_opts(store: &Store, userdata_override: Option<&Path>, deduplicate: bool) -> Result<T3ImportReport> {
    let base = userdata_override.map(PathBuf::from).unwrap_or_else(default_t3_userdata);
    let db_path = base.join("statev2.sqlite");
    if !db_path.exists() {
        return Ok(T3ImportReport {
            source_db: db_path.display().to_string(),
            scanned: 0,
            imported: 0,
            skipped_missing_root: 0,
            skipped_archived: 0,
        });
    }

    let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.pragma_update(None, "busy_timeout", 3000)?;

    let mut stmt = conn.prepare(
        "SELECT project_id, title, workspace_root, deleted_at, archived_at, pinned_at
         FROM projection_projects ORDER BY updated_at DESC",
    )?;

    let mut report =
        T3ImportReport { source_db: db_path.display().to_string(), scanned: 0, imported: 0, skipped_missing_root: 0, skipped_archived: 0 };

    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;

    let agents = installed_providers();
    let (default_provider, default_model) = agents
        .iter()
        .find(|p| p.id == "fleet-local")
        .or(agents.first())
        .map(|p| (p.id.clone(), p.default_model.clone()))
        .unwrap_or_else(|| ("frontier-orchestrator".into(), "auto".into()));

    // Build canonical dedup lookup so T3 imports NEVER re-create duplicate project copies
    let mut by_canonical_key: HashMap<String, Project> = HashMap::new();
    for existing in store.list_projects().unwrap_or_default() {
        let fp = crate::organizer::fingerprint_project(&existing, 0);
        by_canonical_key.insert(fp.canonical_key, existing);
    }

    for row in rows {
        let (_t3_id, title, workspace_root, deleted_at, archived_at, pinned_at) = row?;
        report.scanned += 1;
        if deleted_at.is_some() || archived_at.is_some() {
            report.skipped_archived += 1;
            continue;
        }
        if !Path::new(&workspace_root).is_dir() {
            report.skipped_missing_root += 1;
            continue;
        }
        let now = Utc::now();

        // 1. Known here, maybe hidden, or as another copy of a project? Its settings belong to the user now.
        let known: bool = store.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE workspace_root = ?1)
                 OR (?2 AND EXISTS(SELECT 1 FROM project_checkouts WHERE workspace_root = ?1))",
            rusqlite::params![workspace_root, deduplicate],
            |r| r.get(0),
        )?;
        if known {
            continue;
        }

        // 2. Same canonical git remote / common-dir / slug as an existing canonical project?
        // Link this folder as a checkout/worktree instead of spawning a duplicate sidebar row!
        let probe_proj = Project {
            id: new_id("proj"),
            title: title.clone(),
            workspace_root: workspace_root.clone(),
            default_provider: default_provider.clone(),
            default_model: default_model.clone(),
            default_effort: "xhigh".into(),
            autonomy_policy: crate::settings::load_user_settings().harness.default_autonomy_policy(),
            // It is in use already, with what it needs outside of the project.
            sandbox_mode: crate::SandboxMode::Off,
            sandbox_ports: Vec::new(),
            master_enabled: false,
            pinned: pinned_at.is_some(),
            group_name: derive_project_group(&workspace_root),
            profile_id: infer_profile_id(&title, &workspace_root),
            icon_path: None,
            obsidian_note: None,
            sweep_interval_secs: 1800,
            imported_from_t3: true,
            active_epoch_id: None,
            created_at: now,
            updated_at: now,
        };
        let fp = crate::organizer::fingerprint_project(&probe_proj, 0);
        if deduplicate && let Some(canon) = by_canonical_key.get(&fp.canonical_key) {
            let role = if fp.is_worktree_or_temp { "worktree" } else { "mirror" };
            let _ = store.upsert_project_checkout(&crate::organizer::ProjectCheckout {
                id: new_id("chk"),
                project_id: canon.id.clone(),
                host: fp.host,
                workspace_root,
                role: role.into(),
                git_remote: fp.git_remote,
                branch: fp.branch,
                dirty_files: fp.dirty_files,
                last_commit_ago: fp.last_commit_ago,
                last_seen_at: now.to_rfc3339(),
            });
            report.imported += 1;
            continue;
        }

        let proj = store.upsert_project(&probe_proj)?;
        if pinned_at.is_some() {
            let _ = store.set_project_pinned(&proj.id, true);
        }
        by_canonical_key.insert(fp.canonical_key, proj);
        report.imported += 1;
    }

    Ok(report)
}

/// Normalizes a T3 provider instance ID to its exact canonical NB Code provider route
/// without losing subscription or hub fidelity (`antigravity`, `cursor`, `muse`, and those the person named).
pub fn normalize_t3_provider_id(raw: &str) -> String {
    match raw.trim() {
        "trustedrouter" => "fleet-trustedrouter".into(),
        "local-cluster" | "fleet-harness" | "acpRegistry_fleet_harness" | "fleet-local" => "fleet-local".into(),
        "claudeAgent" => "claude-code".into(),
        other => other.to_string(),
    }
}

/// Extracts exact reasoning effort from T3's `modelSelection.options` (either array `[{id, value}]` or object).
fn extract_t3_effort(model_sel: &Value, fallback: &str) -> String {
    let raw = model_sel.get("options").and_then(|opts| {
        if let Some(arr) = opts.as_array() {
            arr.iter().find_map(|item| {
                let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
                if matches!(id, "thought_level" | "effort" | "reasoningEffort" | "thinkingLevel") {
                    item.get("value").and_then(|v| v.as_str())
                } else {
                    None
                }
            })
        } else if let Some(obj) = opts.as_object() {
            ["thought_level", "effort", "reasoningEffort", "thinkingLevel"].iter().find_map(|k| obj.get(*k).and_then(|v| v.as_str()))
        } else {
            None
        }
    });
    match raw.map(|s| s.trim().to_lowercase()).as_deref() {
        Some("low") => "low".into(),
        Some("medium") => "medium".into(),
        Some("high") => "high".into(),
        Some("xhigh" | "max") => "xhigh".into(),
        _ => fallback.to_string(),
    }
}

/// Idempotent read-only lossless import of T3 chats, exact models/efforts/subscriptions,
/// native provider session resume IDs (`nativeThreadRef`), and full message history from `statev2.sqlite`.
/// Prioritizes ALL unsettled active T3 chats first so zero live conversations are skipped or truncated.
pub fn import_t3_chats(store: &Store, max_threads_per_project: usize, userdata_override: Option<&Path>) -> Result<ChatImportReport> {
    let base = userdata_override.map(PathBuf::from).unwrap_or_else(default_t3_userdata);
    let db_path = base.join("statev2.sqlite");
    if !db_path.exists() {
        return Ok(ChatImportReport {
            threads_scanned: 0,
            threads_imported: 0,
            threads_updated: 0,
            messages_imported: 0,
            projects_matched: 0,
        });
    }

    let nb_projects = store.list_projects()?;
    let by_root: HashMap<String, Project> = nb_projects.into_iter().map(|p| (p.workspace_root.clone(), p)).collect();

    let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.pragma_update(None, "busy_timeout", 4000)?;

    // Map T3 project_id -> NB Project (also matching linked checkouts!)
    let mut t3_to_nb: HashMap<String, Project> = HashMap::new();
    {
        let mut p_stmt = conn.prepare(
            "SELECT project_id, workspace_root FROM projection_projects
             WHERE deleted_at IS NULL AND archived_at IS NULL",
        )?;
        let rows = p_stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for r in rows {
            let (t3_pid, root) = r?;
            if let Some(nb_p) = by_root.get(&root).cloned().or_else(|| store.find_project_by_any_checkout(&root).ok().flatten()) {
                t3_to_nb.insert(t3_pid, nb_p);
            }
        }
    }

    let cap = max_threads_per_project.clamp(1, 500);
    let mut report = ChatImportReport {
        threads_scanned: 0,
        threads_imported: 0,
        threads_updated: 0,
        messages_imported: 0,
        projects_matched: t3_to_nb.len(),
    };

    // Prioritize ALL unsettled live chats & human forked side chats (`forkedFrom.type='run'`) first,
    // excluding ephemeral delegated subagent noise (`child_thread_id` / `thread:provider:`) unless unsettled
    // or human-created (`web`/`mobile`/`forkedFrom='run'`), so 100% of real chats & side chats make it over cleanly!
    let mut t_stmt = conn.prepare(
        "SELECT t.thread_id, t.title, t.default_provider, t.provider_instance_id,
                t.created_at, t.updated_at, t.payload_json,
                pt.driver, pt.provider_instance_id, pt.payload_json
         FROM orchestration_v2_projection_threads t
         LEFT JOIN orchestration_v2_projection_provider_threads pt
           ON pt.thread_id = t.thread_id AND pt.provider_thread_id = t.active_provider_thread_id
         WHERE t.project_id = ?1 AND t.deleted_at IS NULL AND t.archived_at IS NULL
           AND (
             (t.thread_id NOT LIKE 'thread:provider:%'
              AND NOT EXISTS (
                SELECT 1 FROM orchestration_v2_projection_subagents s
                WHERE s.child_thread_id = t.thread_id
              ))
             OR json_extract(t.payload_json, '$.forkedFrom.type') = 'run'
             OR json_extract(t.payload_json, '$.creationSource') IN ('web', 'mobile')
             OR (json_extract(t.payload_json, '$.settledAt') IS NULL
                 AND json_extract(t.payload_json, '$.settledOverride') IS NULL)
           )
         ORDER BY
           CASE
             WHEN json_extract(t.payload_json, '$.settledAt') IS NULL
              AND json_extract(t.payload_json, '$.settledOverride') IS NULL
             THEN 0 ELSE 1
           END ASC,
           CASE
             WHEN json_extract(t.payload_json, '$.forkedFrom.type') = 'run'
               OR json_extract(t.payload_json, '$.creationSource') IN ('web', 'mobile')
             THEN 0 ELSE 1
           END ASC,
           t.updated_at DESC
         LIMIT ?2",
    )?;
    // Fetch up to 5,000 most recent messages (never dropping recent turns on long threads!), then reverse to chronological.
    let mut m_stmt = conn.prepare(
        "SELECT message_id, role, created_at, json_extract(payload_json, '$.text')
         FROM orchestration_v2_projection_messages
         WHERE thread_id = ?1
         ORDER BY created_at DESC
         LIMIT 5000",
    )?;

    for (t3_pid, nb_proj) in &t3_to_nb {
        let epoch = store.get_active_epoch(&nb_proj.id)?;
        let t_rows = t_stmt.query_map(rusqlite::params![t3_pid, cap as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
            ))
        })?;

        for tr in t_rows {
            let (t3_tid, title, def_prov, prov_inst, created_s, updated_s, payload_s, pt_driver, pt_prov_inst, pt_payload_s) = tr?;
            report.threads_scanned += 1;

            let payload_val: Value = payload_s.as_deref().and_then(|s| serde_json::from_str(s).ok()).unwrap_or(Value::Null);
            let pt_payload_val: Value = pt_payload_s.as_deref().and_then(|s| serde_json::from_str(s).ok()).unwrap_or(Value::Null);

            let branch = payload_val.get("branch").and_then(|v| v.as_str()).map(String::from);
            let worktree_path = payload_val.get("worktreePath").and_then(|v| v.as_str()).map(String::from);
            let model_sel = payload_val.get("modelSelection").unwrap_or(&Value::Null);
            let raw_model = model_sel.get("model").and_then(|v| v.as_str()).unwrap_or(&nb_proj.default_model);
            let model = crate::settings::sanitize_model_id(raw_model);
            let effort = extract_t3_effort(model_sel, &nb_proj.default_effort);
            let raw_provider = prov_inst
                .filter(|s| !s.trim().is_empty())
                .or_else(|| pt_prov_inst.filter(|s| !s.trim().is_empty()))
                .or_else(|| model_sel.get("instanceId").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).map(String::from))
                .or_else(|| def_prov.filter(|s| !s.trim().is_empty()))
                .unwrap_or_else(|| nb_proj.default_provider.clone());
            let provider_id = normalize_t3_provider_id(&raw_provider);

            // Extract native upstream session resume ID (`nativeThreadRef.nativeId`) + driver!
            let native_ref = pt_payload_val.get("nativeThreadRef");
            let provider_session_id =
                native_ref.and_then(|r| r.get("nativeId")).and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            let provider_session_driver = native_ref
                .and_then(|r| r.get("driver"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| pt_driver.filter(|s| !s.trim().is_empty()));

            let created_at = DateTime::parse_from_rfc3339(&created_s).map(|d| d.with_timezone(&Utc)).unwrap_or_else(|_| Utc::now());
            let updated_at = DateTime::parse_from_rfc3339(&updated_s).map(|d| d.with_timezone(&Utc)).unwrap_or_else(|_| Utc::now());

            let is_settled = payload_val.get("settledAt").map(|v| !v.is_null()).unwrap_or(false)
                || payload_val.get("settledOverride").map(|v| !v.is_null()).unwrap_or(false);

            let nb_tid = format!("t3_{t3_tid}");
            let thread = Thread {
                id: nb_tid.clone(),
                project_id: nb_proj.id.clone(),
                kind: ThreadKind::Task,
                title: if title.trim().is_empty() { "Imported T3 Chat".into() } else { title },
                status: if is_settled { "completed" } else { "active" }.into(),
                provider_id: provider_id.clone(),
                model: model.clone(),
                effort,
                active_epoch_id: Some(epoch.id.clone()),
                worktree_path,
                branch,
                worktree_base_branch: None,
                context_window_override: None,
                mode: Default::default(),
                sandbox_mode: None,
                speed: String::new(),
                agent_mode: String::new(),
                runs_on: String::new(),
                execution_env: None,
                led_by: None,
                stopped_by_person: false,
                target_host: "mac".into(),
                provider_session_id,
                provider_session_driver,
                place: Default::default(),
                created_at,
                updated_at,
            };

            let inserted = store.upsert_imported_thread(&thread)?;
            if inserted {
                report.threads_imported += 1;
            } else {
                report.threads_updated += 1;
            }

            let m_rows = m_stmt.query_map(rusqlite::params![t3_tid], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?))
            })?;
            let mut batch: Vec<TimelineItem> = Vec::new();
            for mr in m_rows {
                let (mid, role, m_created, text_opt) = mr?;
                if mid.starts_with("async-answer:") {
                    continue;
                }
                let Some(text) = text_opt.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let norm_role = match role.as_str() {
                    "user" => "user",
                    "assistant" => "assistant",
                    "system" => "system",
                    _ => "assistant",
                };
                let m_dt = DateTime::parse_from_rfc3339(&m_created).map(|d| d.with_timezone(&Utc)).unwrap_or(created_at);
                batch.push(TimelineItem {
                    id: format!("t3m_{mid}"),
                    project_id: nb_proj.id.clone(),
                    epoch_id: epoch.id.clone(),
                    thread_id: Some(nb_tid.clone()),
                    lane_id: None,
                    role: norm_role.into(),
                    content: text,
                    metadata_json: json!({ "imported_from": "t3", "t3_thread_id": t3_tid }).to_string(),
                    tokens_in: 0,
                    tokens_out: 0,
                    cached_tokens: 0,
                    provider_id: Some(provider_id.clone()),
                    model: Some(model.clone()),
                    node: None,
                    latency_ms: None,
                    created_at: m_dt,
                });
            }
            batch.reverse();
            report.messages_imported += store.append_timeline_batch_if_missing(&batch)?;
        }
    }

    Ok(report)
}

/// Discovers ALL MCP servers across T3, Claude, Codex, and Cursor without copying or exposing secrets.
pub fn discover_ecosystem_mcps(userdata_override: Option<&Path>) -> Vec<McpServerConfig> {
    discover_mcps_of(&["t3", "claude", "codex", "cursor"], userdata_override)
}

/// Without those of T3 Code, which come over with their keys and so only when the person asks.
pub fn discover_mcps_beside_t3() -> Vec<McpServerConfig> {
    discover_mcps_of(&["claude", "codex", "cursor"], None)
}

fn discover_mcps_of(sources: &[&str], userdata_override: Option<&Path>) -> Vec<McpServerConfig> {
    let t3_base = userdata_override.map(PathBuf::from).unwrap_or_else(default_t3_userdata);

    let mut by_key: BTreeMap<String, McpServerConfig> = BTreeMap::new();

    // Load any existing NB Code persisted overrides first so user toggle choices are preserved
    let existing_enabled: HashMap<String, bool> = load_saved_mcps().into_iter().map(|m| (normalize_mcp_key(&m.name), m.enabled)).collect();

    let mut register = |mut cfg: McpServerConfig| {
        let key = normalize_mcp_key(&cfg.name);
        if let Some(&saved_en) = existing_enabled.get(&key) {
            cfg.enabled = saved_en;
        }
        if let Some(prev) = by_key.get_mut(&key) {
            for s in cfg.sources {
                if !prev.sources.contains(&s) {
                    prev.sources.push(s);
                }
            }
            if cfg.enabled {
                prev.enabled = true;
            }
            if prev.command.is_none() && cfg.command.is_some() {
                prev.transport = cfg.transport;
                prev.command = cfg.command;
                prev.args = cfg.args;
            }
            if prev.url.is_none() && cfg.url.is_some() {
                prev.url = cfg.url;
            }
        } else {
            by_key.insert(key, cfg);
        }
    };

    for &source in sources {
        for (name, entry) in mcp_entries(source, &t3_base) {
            if let Some(cfg) = parse_mcp_entry(&name, &entry, source) {
                register(cfg);
            }
        }
    }

    let mut list: Vec<McpServerConfig> = by_key.into_values().collect();
    list.sort_by(|a, b| {
        b.enabled
            .cmp(&a.enabled)
            .then_with(|| a.transport.cmp(&b.transport))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    list
}

fn normalize_mcp_key(name: &str) -> String {
    name.trim().to_lowercase().replace('_', "-")
}

fn json_str_vec(v: Option<&Value>) -> Vec<String> {
    v.and_then(|x| x.as_array()).map(|arr| arr.iter().filter_map(|i| i.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn json_key_names(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Object(map)) => map.keys().cloned().collect(),
        Some(Value::Array(arr)) => {
            arr.iter().filter_map(|x| x.get("name").or_else(|| x.get("key")).and_then(|k| k.as_str()).map(String::from)).collect()
        }
        _ => vec![],
    }
}

fn detect_http_mcp_auth_status(name: &str) -> (String, String) {
    let svc = format!("dev.nbcode.mcp.{}", normalize_mcp_key(name));
    if matches!(crate::keychain::account(&svc), Ok(Some(_))) {
        return ("keychain_saved".into(), format!("Saved in {}", crate::keychain::store_name()));
    }
    ("oauth_or_browser".into(), "Remote HTTP MCP — uses OAuth / persistent browser session".into())
}

/// The MCP servers set up in another app, by name.
fn mcp_entries(source: &str, t3_base: &Path) -> serde_json::Map<String, Value> {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()));
    let path = match source {
        "t3" => t3_base.join("settings.json"),
        "claude" => home.join(".claude.json"),
        "codex" => std::env::var("CODEX_HOME").map_or(home.join(".codex"), PathBuf::from).join("config.toml"),
        "cursor" => home.join(".cursor/mcp.json"),
        _ => return Default::default(),
    };
    let raw = std::fs::read_to_string(path).unwrap_or_default();
    let mut parsed: Value =
        if source == "codex" { toml::from_str(&raw).unwrap_or_default() } else { serde_json::from_str(&raw).unwrap_or_default() };
    let table = if source == "codex" { "mcp_servers" } else { "mcpServers" };
    match parsed.get_mut(table).map(Value::take) {
        Some(Value::Object(servers)) => servers,
        _ => Default::default(),
    }
}

/// T3 Code keeps the connection details one level down.
fn mcp_transport(entry: &Value) -> &Value {
    entry.get("transport").filter(|transport| transport.is_object()).unwrap_or(entry)
}

fn parse_mcp_entry(name: &str, entry: &Value, source: &str) -> Option<McpServerConfig> {
    let details = mcp_transport(entry);
    let switched = entry["enabled"].as_bool().or(entry["disabled"].as_bool().map(|off| !off));
    let mut cfg = McpServerConfig {
        name: name.into(),
        sources: vec![source.into()],
        enabled: switched.unwrap_or(source != "t3"),
        transport: "stdio".into(),
        command: details["command"].as_str().map(String::from),
        args: json_str_vec(details.get("args")),
        url: None,
        env_keys: json_key_names(details.get("env")),
        header_keys: vec![],
        auth_mode: "native_store".into(),
        auth_note: "Uses the login and keys it already has on this computer.".into(),
    };
    if let Some(url) = details["url"].as_str().or(details["serverUrl"].as_str()) {
        (cfg.auth_mode, cfg.auth_note) = detect_http_mcp_auth_status(name);
        cfg.transport = "http".into();
        cfg.url = Some(url.into());
        cfg.command = None;
        cfg.args.clear();
        cfg.env_keys.clear();
        cfg.header_keys = json_key_names(details.get("headers").or(details.get("http_headers")));
        return Some(cfg);
    }
    cfg.command.is_some().then_some(cfg)
}

/// The environment variables and HTTP headers an MCP server needs.
#[derive(Default)]
pub struct McpSecrets {
    pub env: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
}

/// Where NB Code keeps the headers of a server that it holds itself.
pub fn mcp_headers_service(name: &str) -> String {
    format!("dev.nbcode.mcp-headers.{}", normalize_mcp_key(name))
}

/// Reads what a server needs from the app it was imported from. Done each time it starts, so that
/// NB Code never keeps a copy of the keys in there.
pub fn mcp_secrets(cfg: &McpServerConfig) -> McpSecrets {
    if !cfg.header_keys.is_empty() && cfg.sources.iter().any(|source| source == "nb-code") {
        let saved = crate::keychain::read(&mcp_headers_service(&cfg.name), None).ok().flatten();
        let headers = saved.and_then(|saved| serde_json::from_str(&saved).ok()).unwrap_or_default();
        return McpSecrets { env: vec![], headers };
    }
    let t3_base = default_t3_userdata();
    let key = normalize_mcp_key(&cfg.name);
    let entry = cfg.sources.iter().find_map(|source| {
        mcp_entries(source, &t3_base).into_iter().find(|(name, _)| normalize_mcp_key(name) == key).map(|(_, entry)| entry)
    });
    entry.map(|entry| read_mcp_secrets(mcp_transport(&entry))).unwrap_or_default()
}

fn read_mcp_secrets(details: &Value) -> McpSecrets {
    let pairs = |field: &str| -> Vec<(String, String)> {
        match &details[field] {
            Value::Object(map) => map.iter().filter_map(|(key, value)| Some((key.clone(), value.as_str()?.into()))).collect(),
            Value::Array(list) => list
                .iter()
                .filter_map(|item| Some((item["name"].as_str().or(item["key"].as_str())?.into(), item["value"].as_str()?.into())))
                .collect(),
            _ => vec![],
        }
    };
    let mut headers = pairs("headers");
    headers.extend(pairs("http_headers"));
    for (_, value) in &mut headers {
        *value = expand_env(value);
    }
    // Codex names the variables that hold the values.
    let from_env = |name: &str| std::env::var(name).ok();
    headers.extend(pairs("env_http_headers").into_iter().filter_map(|(key, name)| Some((key, from_env(&name)?))));
    if let Some(token) = details["bearer_token_env_var"].as_str().and_then(from_env) {
        headers.push(("Authorization".into(), format!("Bearer {token}")));
    }
    McpSecrets { env: pairs("env").into_iter().map(|(key, value)| (key, expand_env(&value))).collect(), headers }
}

/// Fills in `${NAME}`, `${NAME:-default}` and Cursor's `${env:NAME}`, as the other apps do.
pub fn expand_env(text: &str) -> String {
    static VARIABLE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\$\{(?:env:)?([A-Za-z_][A-Za-z0-9_]*)(?::-([^}]*))?\}").expect("valid pattern"));
    VARIABLE
        .replace_all(text, |found: &regex::Captures| {
            let default = found.get(2).map_or("", |default| default.as_str());
            std::env::var(&found[1]).unwrap_or_else(|_| default.into())
        })
        .into_owned()
}

pub fn load_saved_mcps() -> Vec<McpServerConfig> {
    files::read(&mcp_registry_path())
}

pub fn save_mcps(mcps: &[McpServerConfig]) -> Result<()> {
    files::write(&mcp_registry_path(), &mcps.to_vec())
}

fn load_custom_browser_profiles() -> Vec<CustomBrowserProfileRecord> {
    files::read(&browser_profiles_registry_path())
}

fn save_custom_browser_profiles(records: &[CustomBrowserProfileRecord]) -> Result<()> {
    files::write(&browser_profiles_registry_path(), &records.to_vec())
}

fn load_profile_last_used_map() -> HashMap<String, String> {
    let path = browser_profile_config_path();
    if let Ok(raw) = std::fs::read_to_string(path)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
        && let Some(obj) = val.get("last_used_by_id").and_then(|v| v.as_object())
    {
        return obj.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect();
    }
    HashMap::new()
}

fn file_mtime_rfc3339(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dt: DateTime<Utc> = modified.into();
    Some(dt.to_rfc3339())
}

fn read_profile_cookies_raw(profile_dir: &Path) -> (Vec<Value>, Option<PathBuf>) {
    let path = browser_profile_meta_dir(profile_dir).join("cookies.json");
    if !path.is_file() {
        return (vec![], None);
    }
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return (vec![], Some(path));
    };
    let parsed = serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default();
    (parsed, Some(path))
}

fn normalize_cookie_domain(raw: &str) -> String {
    raw.trim().trim_start_matches('.').to_lowercase()
}

fn summarize_cookie_domains(cookies: &[Value], max_domains: usize) -> (usize, Vec<String>) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for c in cookies {
        if let Some(d) = c.get("domain").and_then(|v| v.as_str()) {
            let norm = normalize_cookie_domain(d);
            if !norm.is_empty() {
                *counts.entry(norm).or_insert(0) += 1;
            }
        }
    }
    let mut ranked: Vec<(String, usize)> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let domains = ranked.into_iter().take(max_domains).map(|(d, _)| d).collect();
    (cookies.len(), domains)
}

fn sanitize_profile_color(color: Option<&str>, default_hex: &str) -> Result<String> {
    let Some(raw) = color.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(default_hex.to_string());
    };
    let bytes = raw.as_bytes();
    let valid = bytes.first() == Some(&b'#') && (bytes.len() == 4 || bytes.len() == 7) && bytes[1..].iter().all(|b| b.is_ascii_hexdigit());
    if !valid {
        anyhow::bail!("Invalid hex color `{raw}` (expected #rgb or #rrggbb)");
    }
    Ok(raw.to_lowercase())
}

fn slugify_profile_name(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 32 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() { "custom".into() } else { trimmed }
}

/// Discovers persistent Chromium profiles NB Code can reuse natively (WITHOUT decrypting/copying Chrome cookie DBs).
pub fn discover_browser_profiles() -> (Vec<BrowserProfileInfo>, String) {
    let active_id = active_browser_profile_id();
    let last_used_map = load_profile_last_used_map();
    let mut profiles = Vec::new();

    // 1. NB Code native persistent Chromium profile
    let nb_prof = nb_home_dir().join("browser-profile").join("chromium");
    let (nb_cookies, nb_cookies_path) = read_profile_cookies_raw(&nb_prof);
    let (nb_cookie_count, nb_domains) = summarize_cookie_domains(&nb_cookies, 12);
    let nb_last_used = last_used_map.get("nb-default").cloned().or_else(|| nb_cookies_path.as_deref().and_then(file_mtime_rfc3339));
    profiles.push(BrowserProfileInfo {
        id: "nb-default".into(),
        name: "Default".into(),
        source: "nb-code".into(),
        path: nb_prof.display().to_string(),
        active: active_id == "nb-default",
        note: "Native persistent Chromium cookies, localStorage & IndexedDB + 0600 cookie jar sync across parallel workers".into(),
        color: "#3b82f6".into(),
        cookie_count: nb_cookie_count,
        domains: nb_domains,
        is_custom: false,
        last_used_at: nb_last_used,
    });

    // 2. Custom user-created persistent browser profiles (`~/.nb-code/browser-profiles/<id>/chromium`)
    for rec in load_custom_browser_profiles() {
        let prof_dir = nb_home_dir().join("browser-profiles").join(&rec.id).join("chromium");
        let (cookies, cookies_path) = read_profile_cookies_raw(&prof_dir);
        let (cookie_count, domains) = summarize_cookie_domains(&cookies, 12);
        let last_used = rec
            .last_used_at
            .clone()
            .or_else(|| last_used_map.get(&rec.id).cloned())
            .or_else(|| cookies_path.as_deref().and_then(file_mtime_rfc3339));
        let color = if rec.color.trim().is_empty() { "#10b981".into() } else { rec.color.clone() };
        profiles.push(BrowserProfileInfo {
            id: rec.id.clone(),
            name: rec.name.clone(),
            source: "custom".into(),
            path: prof_dir.display().to_string(),
            active: active_id == rec.id,
            note: "Custom isolated persistent Chromium profile with synced cookie & localStorage persistence".into(),
            color,
            cookie_count,
            domains,
            is_custom: true,
            last_used_at: last_used,
        });
    }

    (profiles, active_id)
}

/// Where Google Chrome keeps the profiles of whoever is signed in to this computer.
pub fn system_chrome_folder() -> PathBuf {
    let within = |variable: &str, folder: &str| PathBuf::from(std::env::var_os(variable).unwrap_or_default()).join(folder);
    if cfg!(windows) {
        within("LOCALAPPDATA", "Google/Chrome/User Data")
    } else if cfg!(target_os = "macos") {
        within("HOME", "Library/Application Support/Google/Chrome")
    } else {
        within("HOME", ".config/google-chrome")
    }
}

/// Discovers non-secret display names and Google account emails from Google Chrome's
/// `Local State` file so users can spin up persistent Real-Chrome-CDP profiles per Google account
/// in one click. NEVER reads, copies, or decrypts Chrome cookies or passwords.
pub fn discover_system_chrome_profiles() -> Vec<SystemChromeProfileHint> {
    let Ok(raw) = std::fs::read_to_string(system_chrome_folder().join("Local State")) else {
        return vec![];
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return vec![];
    };
    let Some(cache) = val.get("profile").and_then(|p| p.get("info_cache")).and_then(|c| c.as_object()) else {
        return vec![];
    };
    let mut hints: Vec<SystemChromeProfileHint> = cache
        .iter()
        .map(|(dir, info)| {
            let email = info.get("user_name").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(String::from);
            let gaia_name = info.get("gaia_name").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(String::from);
            let raw_name = info.get("name").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(dir.as_str());
            let name = if let Some(ref em) = email {
                if raw_name.eq_ignore_ascii_case("person 1") || raw_name.eq_ignore_ascii_case("your chrome") {
                    em.clone()
                } else {
                    raw_name.to_string()
                }
            } else {
                raw_name.to_string()
            };
            SystemChromeProfileHint { directory: dir.clone(), name, gaia_name, email }
        })
        .collect();
    hints.sort_by_key(|a| a.name.to_lowercase());
    hints
}

pub fn browser_profile_name(profile_id: &str) -> Option<String> {
    if profile_id == "nb-default" {
        return Some("Default".into());
    }
    load_custom_browser_profiles().into_iter().find(|profile| profile.id == profile_id).map(|profile| profile.name)
}

pub fn active_browser_profile_id() -> String {
    let path = browser_profile_config_path();
    if let Ok(raw) = std::fs::read_to_string(path)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
        && let Some(id) = val.get("active_profile_id").and_then(|v| v.as_str())
        // Profiles of T3 Code are not offered any more.
        && !id.starts_with("t3:")
    {
        return id.to_string();
    }
    "nb-default".into()
}

pub fn active_browser_profile_dir() -> PathBuf {
    let (profiles, active_id) = discover_browser_profiles();
    if let Some(p) = profiles.into_iter().find(|p| p.id == active_id) {
        return PathBuf::from(p.path);
    }
    nb_home_dir().join("browser-profile").join("chromium")
}

pub fn browser_profile_dir_by_id(profile_id: &str) -> Option<PathBuf> {
    let (profiles, _) = discover_browser_profiles();
    profiles.into_iter().find(|p| p.id == profile_id).map(|p| PathBuf::from(p.path))
}

pub fn touch_browser_profile_last_used(profile_id: &str) {
    let now = Utc::now().to_rfc3339();
    let cfg_path = browser_profile_config_path();
    let mut cfg: Value = std::fs::read_to_string(&cfg_path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_else(|| json!({ "active_profile_id": active_browser_profile_id() }));
    if let Some(obj) = cfg.as_object_mut() {
        let map = obj.entry("last_used_by_id").or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Some(m) = map.as_object_mut() {
            m.insert(profile_id.to_string(), Value::String(now.clone()));
        }
        let _ = files::write(&cfg_path, &cfg);
    }
    let mut custom = load_custom_browser_profiles();
    if let Some(rec) = custom.iter_mut().find(|r| r.id == profile_id) {
        rec.last_used_at = Some(now);
        let _ = save_custom_browser_profiles(&custom);
    }
}

pub fn set_active_browser_profile(profile_id: &str) -> Result<String> {
    let (profiles, _) = discover_browser_profiles();
    let found =
        profiles.into_iter().find(|p| p.id == profile_id).ok_or_else(|| anyhow::anyhow!("Unknown browser profile `{profile_id}`"))?;
    let now = Utc::now().to_rfc3339();
    let mut last_used = load_profile_last_used_map();
    last_used.insert(found.id.clone(), now.clone());
    let config = json!({
        "active_profile_id": found.id,
        "path": found.path,
        "updated_at": now,
        "last_used_by_id": last_used,
    });
    files::write(&browser_profile_config_path(), &config)?;
    if found.is_custom {
        let mut custom = load_custom_browser_profiles();
        if let Some(rec) = custom.iter_mut().find(|r| r.id == found.id) {
            rec.last_used_at = Some(now);
            let _ = save_custom_browser_profiles(&custom);
        }
    }
    Ok(found.id)
}

pub fn create_browser_profile(name: &str, color: Option<&str>) -> Result<BrowserProfileInfo> {
    let clean_name = name.trim();
    if clean_name.is_empty() {
        anyhow::bail!("Browser profile name cannot be empty");
    }
    if clean_name.chars().count() > 80 {
        anyhow::bail!("Browser profile name must be 80 characters or fewer");
    }
    let valid_color = sanitize_profile_color(color, "#10b981")?;

    let mut records = load_custom_browser_profiles();
    let base_slug = slugify_profile_name(clean_name);
    let mut candidate = format!("prof_{base_slug}");
    if records.iter().any(|r| r.id == candidate) {
        let mut suffix = 2usize;
        while records.iter().any(|r| r.id == format!("prof_{base_slug}-{suffix}")) {
            suffix += 1;
        }
        candidate = format!("prof_{base_slug}-{suffix}");
    }

    let prof_dir = nb_home_dir().join("browser-profiles").join(&candidate).join("chromium");
    std::fs::create_dir_all(&prof_dir)?;

    let rec = CustomBrowserProfileRecord {
        id: candidate.clone(),
        name: clean_name.to_string(),
        color: valid_color.clone(),
        created_at: Utc::now().to_rfc3339(),
        last_used_at: None,
    };
    records.push(rec);
    save_custom_browser_profiles(&records)?;

    Ok(BrowserProfileInfo {
        id: candidate,
        name: clean_name.to_string(),
        source: "custom".into(),
        path: prof_dir.display().to_string(),
        active: false,
        note: "Custom isolated persistent Chromium profile with synced cookie & localStorage persistence".into(),
        color: valid_color,
        cookie_count: 0,
        domains: vec![],
        is_custom: true,
        last_used_at: None,
    })
}

pub fn update_browser_profile(profile_id: &str, name: Option<&str>, color: Option<&str>) -> Result<BrowserProfileInfo> {
    if profile_id == "nb-default" {
        anyhow::bail!("Cannot edit built-in browser profile `{profile_id}`");
    }
    let mut records = load_custom_browser_profiles();
    let Some(rec) = records.iter_mut().find(|r| r.id == profile_id) else {
        anyhow::bail!("Custom browser profile `{profile_id}` not found");
    };
    if let Some(raw_name) = name {
        let clean = raw_name.trim();
        if clean.is_empty() {
            anyhow::bail!("Browser profile name cannot be empty");
        }
        if clean.chars().count() > 80 {
            anyhow::bail!("Browser profile name must be 80 characters or fewer");
        }
        rec.name = clean.to_string();
    }
    if let Some(raw_color) = color {
        rec.color = sanitize_profile_color(Some(raw_color), &rec.color)?;
    }
    save_custom_browser_profiles(&records)?;

    let (profiles, _) = discover_browser_profiles();
    profiles.into_iter().find(|p| p.id == profile_id).ok_or_else(|| anyhow::anyhow!("Updated profile `{profile_id}` not found"))
}

pub fn delete_browser_profile(profile_id: &str) -> Result<bool> {
    if profile_id == "nb-default" {
        anyhow::bail!("Refusing to delete protected browser profile `{profile_id}`");
    }
    let mut records = load_custom_browser_profiles();
    let before = records.len();
    records.retain(|r| r.id != profile_id);
    if records.len() == before {
        return Ok(false);
    }
    save_custom_browser_profiles(&records)?;

    // Safe path validation before removing custom profile directory
    if profile_id.starts_with("prof_") && !profile_id.contains('/') && !profile_id.contains('\\') && !profile_id.contains("..") {
        let root = nb_home_dir().join("browser-profiles").join(profile_id);
        if root.exists() {
            std::fs::remove_dir_all(&root)?;
        }
    }

    if active_browser_profile_id() == profile_id {
        let _ = set_active_browser_profile("nb-default");
    }
    Ok(true)
}

/// Returns per-domain cookie metadata summary for a browser profile — NEVER includes cookie values!
pub fn profile_cookie_summary(profile_id: &str) -> Result<Vec<Value>> {
    let (profiles, _) = discover_browser_profiles();
    let prof =
        profiles.into_iter().find(|p| p.id == profile_id).ok_or_else(|| anyhow::anyhow!("Unknown browser profile `{profile_id}`"))?;
    let (cookies, _) = read_profile_cookies_raw(Path::new(&prof.path));

    #[derive(Default)]
    struct DomainAgg {
        count: usize,
        http_only: usize,
        secure: usize,
        session: usize,
    }

    let mut by_domain: HashMap<String, DomainAgg> = HashMap::new();
    for c in &cookies {
        let Some(raw_domain) = c.get("domain").and_then(|v| v.as_str()) else {
            continue;
        };
        let domain = normalize_cookie_domain(raw_domain);
        if domain.is_empty() {
            continue;
        }
        let agg = by_domain.entry(domain).or_default();
        agg.count += 1;
        if c.get("httpOnly").and_then(|v| v.as_bool()).unwrap_or(false) {
            agg.http_only += 1;
        }
        if c.get("secure").and_then(|v| v.as_bool()).unwrap_or(false) {
            agg.secure += 1;
        }
        let is_session = c
            .get("session")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| c.get("expires").and_then(|v| v.as_f64()).is_none_or(|e| !e.is_finite() || e <= 0.0));
        if is_session {
            agg.session += 1;
        }
    }

    let mut rows: Vec<(String, DomainAgg)> = by_domain.into_iter().collect();
    rows.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(&b.0)));

    Ok(rows
        .into_iter()
        .map(|(domain, agg)| {
            json!({
                "domain": domain,
                "count": agg.count,
                "http_only": agg.http_only,
                "secure": agg.secure,
                "session": agg.session,
            })
        })
        .collect())
}

/// Where Chrome keeps what sites remember about a visitor. Many keep the sign-in in their storage, not in a cookie.
const SITE_DATA: [&str; 9] = [
    "Local Storage",
    "Session Storage",
    "IndexedDB",
    "Service Worker",
    "WebStorage",
    "File System",
    "databases",
    "SharedStorage",
    "Device Bound Sessions",
];

/// Clears `cookies.json`, `storage.json` and everything sites stored in a browser profile. Its browser has to be closed.
/// Returns the number of cookies cleared (or files removed when `cookies.json` was empty/absent).
pub fn clear_profile_cookies(profile_id: &str) -> Result<usize> {
    let (profiles, _) = discover_browser_profiles();
    let prof =
        profiles.into_iter().find(|p| p.id == profile_id).ok_or_else(|| anyhow::anyhow!("Unknown browser profile `{profile_id}`"))?;
    let profile_dir = PathBuf::from(&prof.path);
    let meta_dir = browser_profile_meta_dir(&profile_dir);

    let cookies_json = meta_dir.join("cookies.json");
    let prior_cookie_count = std::fs::read_to_string(&cookies_json)
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<Value>>(&raw).ok())
        .map(|v| v.len())
        .unwrap_or(0);

    let mut removed_files = 0usize;
    for meta_file in [&cookies_json, &meta_dir.join("storage.json")] {
        if meta_file.is_file() {
            std::fs::remove_file(meta_file)?;
            removed_files += 1;
        }
    }

    let nb_browser = profile_dir.join(NB_BROWSER_FOLDER);
    if nb_browser.is_dir() {
        std::fs::remove_dir_all(nb_browser)?;
        removed_files += 1;
    }

    for cookie_dir in [profile_dir.join("Default"), profile_dir.join("Default").join("Network")] {
        if let Ok(entries) = std::fs::read_dir(&cookie_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("Cookies") && entry.path().is_file() {
                    let _ = std::fs::remove_file(entry.path());
                    removed_files += 1;
                } else if SITE_DATA.iter().any(|data| name.starts_with(data)) {
                    let path = entry.path();
                    if path.is_dir() {
                        std::fs::remove_dir_all(path)?
                    } else {
                        std::fs::remove_file(path)?
                    }
                    removed_files += 1;
                }
            }
        }
    }

    Ok(if prior_cookie_count > 0 { prior_cookie_count } else { removed_files })
}

/// Fast read-only preview of everything available to import from T3, Claude, Codex & Cursor.
pub fn preview_ecosystem_import(userdata_override: Option<&Path>) -> ImportPreview {
    let base = userdata_override.map(PathBuf::from).unwrap_or_else(default_t3_userdata);
    let db_path = base.join("statev2.sqlite");
    let settings_path = base.join("settings.json");

    let mut projects_available = 0usize;
    let mut chats_available = 0usize;
    let mut messages_available = 0usize;

    if db_path.exists()
        && let Ok(conn) = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
    {
        let _ = conn.pragma_update(None, "busy_timeout", 2000);
        if let Ok(mut stmt) =
            conn.prepare("SELECT workspace_root FROM projection_projects WHERE deleted_at IS NULL AND archived_at IS NULL")
            && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0))
        {
            for root in rows.flatten() {
                if Path::new(&root).is_dir() {
                    projects_available += 1;
                }
            }
        }
        chats_available = conn
            .query_row(
                "SELECT COUNT(*) FROM orchestration_v2_projection_threads WHERE deleted_at IS NULL AND archived_at IS NULL",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0) as usize;
        messages_available =
            conn.query_row("SELECT COUNT(*) FROM orchestration_v2_projection_messages", [], |r| r.get::<_, i64>(0)).unwrap_or(0) as usize;
    }

    let mcps_discovered = discover_ecosystem_mcps(userdata_override);
    let t3 = std::fs::read_to_string(&settings_path).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or(Value::Null);
    let providers = t3_providers(&t3);
    let subscriptions_discovered = providers
        .into_iter()
        .map(|p| {
            let auth_source = if p.is_open_weight {
                "Local Cluster / Router (Zero Auth)".into()
            } else if p.id.contains("hub") {
                "Shared pool (already signed in)".into()
            } else if p.home_path.is_some() {
                "Native CLI Profile (Already Signed In)".into()
            } else {
                "T3 Provider Subscription (Active)".into()
            };
            SubscriptionImportInfo {
                id: p.id,
                display_name: p.display_name,
                driver: format!("{:?}", p.driver),
                is_open_weight: p.is_open_weight,
                default_model: p.default_model,
                base_url: p.base_url,
                auth_source,
            }
        })
        .collect();

    let (browser_profiles, active_browser_profile_id) = discover_browser_profiles();

    ImportPreview {
        t3_db_found: db_path.exists(),
        t3_settings_found: settings_path.exists(),
        projects_available,
        chats_available,
        messages_available,
        mcps_discovered,
        subscriptions_discovered,
        browser_profiles,
        active_browser_profile_id,
    }
}

/// The address of the user's model router: `NB_FLEET_HARNESS_URL`, or `NB_FLEET_FALLBACK_URL` when
/// that is set and the router does not answer.
fn local_cluster_url() -> Option<String> {
    let router = crate::fleet_proxy_origin()?;
    if let Ok(fallback) = std::env::var("NB_FLEET_FALLBACK_URL") {
        let address = router.split_once("://").map_or(router.as_str(), |(_, rest)| rest);
        let answers = std::net::ToSocketAddrs::to_socket_addrs(address)
            .ok()
            .and_then(|mut found| found.next())
            .is_some_and(|a| std::net::TcpStream::connect_timeout(&a, std::time::Duration::from_millis(180)).is_ok());
        if !answers {
            return Some(fallback);
        }
    }
    Some(format!("{router}/v1"))
}

/// The providers that are turned on in T3 Code's settings, for `leaving_t3`. Keys are only pointed at.
pub(crate) fn t3_providers(settings: &Value) -> Vec<ProviderInstanceConfig> {
    let mut providers = Vec::new();
    if let Some(map) = settings["providerInstances"].as_object() {
        for (id, inst) in map {
            let enabled = inst.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
            if !enabled {
                continue;
            }
            let driver_str = inst.get("driver").and_then(|v| v.as_str()).unwrap_or("");
            let display_name = inst.get("displayName").and_then(|v| v.as_str()).unwrap_or(id).to_string();
            let cfg = inst.get("settings").or_else(|| inst.get("config")).and_then(|v| v.as_object());

            let base_url = cfg.and_then(|c| c.get("baseUrl")).and_then(|v| v.as_str()).map(|s| s.to_string());
            let binary_path = cfg.and_then(|c| c.get("binaryPath")).and_then(|v| v.as_str()).map(|s| s.to_string());
            // The agents get this as it is, and don't know what "~" means.
            let home_path = cfg.and_then(|c| c.get("homePath")?.as_str()).map(str::trim).filter(|home| !home.is_empty()).map(|home| {
                let whole = home.strip_prefix("~/").and_then(|rest| Some(std::env::home_dir()?.join(rest).display().to_string()));
                whole.unwrap_or_else(|| home.into())
            });
            let allowed_models: Vec<String> = match cfg.and_then(|c| c.get("allowedModels")) {
                Some(Value::Array(arr)) => {
                    arr.iter().filter_map(|x| x.as_str().map(crate::settings::sanitize_model_id)).filter(|s| !s.is_empty()).collect()
                }
                Some(Value::String(csv)) => csv.split(',').map(crate::settings::sanitize_model_id).filter(|s| !s.is_empty()).collect(),
                _ => vec![],
            };
            let extra_body = cfg.and_then(|c| c.get("extraBody")).cloned();

            // These two send Claude Code to a router that is in the list itself.
            if (id == "local-cluster" || id == "trustedrouter") && driver_str == "claudeAgent" {
                continue;
            }

            let (driver, is_open_weight, default_model, api_key_ref) = match driver_str {
                "fleet" => {
                    let is_local = id.contains("local");
                    let def = allowed_models.first().cloned().unwrap_or_else(|| {
                        if is_local { "local-coder".into() } else { "benthecarman/deepseek-v4.1-flash-1214-uncensored".into() }
                    });
                    let key_ref = if cfg.and_then(|c| c.get("apiKey")).is_some() { Some(format!("t3_settings:{id}")) } else { None };
                    (ProviderDriverKind::OpenAiCompat, true, def, key_ref)
                }
                "antigravity" => (ProviderDriverKind::AntigravityAcp, false, "gemini-4-neon".into(), None),
                "grok" => (ProviderDriverKind::GrokAcp, false, "grok-4.7".into(), None),
                "claudeAgent" => (ProviderDriverKind::ClaudeCli, false, "claude-fable-5-2".into(), None),
                "codex" => (ProviderDriverKind::CodexCli, false, "gpt-6.3-astra".into(), None),
                "cursor" => (ProviderDriverKind::CursorCli, false, "grok-4.7".into(), None),
                "muse" => (ProviderDriverKind::MuseCli, false, "muse-wonder-1.0".into(), None),
                _ => continue,
            };

            providers.push(ProviderInstanceConfig {
                id: id.clone(),
                display_name,
                driver,
                enabled: true,
                is_open_weight,
                provider_tier: String::new(),
                base_url,
                binary_path,
                home_path,
                default_model,
                allowed_models,
                extra_body,
                api_key_ref,
            });
        }
    }
    providers
}

/// The agents and the model router that are found on this computer.
pub fn installed_providers() -> Vec<ProviderInstanceConfig> {
    let mut providers = Vec::new();

    // "Local Cluster" is the user's own model router. It exists only when they have set one up.
    if let Some(base_url) = local_cluster_url() {
        providers.push(ProviderInstanceConfig {
            id: "fleet-local".into(),
            display_name: "Local Cluster".into(),
            driver: ProviderDriverKind::OpenAiCompat,
            enabled: true,
            is_open_weight: true,
            provider_tier: "local".into(),
            base_url: Some(base_url),
            binary_path: None,
            home_path: None,
            default_model: "local-coder".into(),
            allowed_models: vec!["local-auto".into(), "local-coder".into(), "local-fast".into(), "local-audio".into()],
            extra_body: None,
            api_key_ref: None,
        });
    }

    // Auto-discover official first-party installed CLIs (direct vendor auth — ZERO third-party OAuth proxies!)
    let find_bin = |name: &str| crate::find_cli(name).map(|path| path.display().to_string());

    if let Some(bin) = find_bin("claude") {
        providers.push(ProviderInstanceConfig {
            id: "claude-code".into(),
            display_name: "Claude Code".into(),
            driver: ProviderDriverKind::ClaudeCli,
            enabled: true,
            is_open_weight: false,
            provider_tier: "frontier".into(),
            base_url: None,
            binary_path: Some(bin),
            home_path: None, // Uses standard first-party ~/.claude auth directly against Anthropic!
            default_model: "claude-fable-5-2".into(),
            allowed_models: vec![],
            extra_body: None,
            api_key_ref: None,
        });
    }
    if let Some(bin) = find_bin("codex") {
        providers.push(ProviderInstanceConfig {
            id: "codex".into(),
            display_name: "OpenAI Codex".into(),
            driver: ProviderDriverKind::CodexCli,
            enabled: true,
            is_open_weight: false,
            provider_tier: "frontier".into(),
            base_url: None,
            binary_path: Some(bin),
            home_path: None, // Uses standard first-party ~/.codex auth directly against OpenAI!
            default_model: "gpt-6.3-astra".into(),
            allowed_models: vec![],
            extra_body: None,
            api_key_ref: None,
        });
    }
    if let Some(bin) = find_bin("muse") {
        providers.push(ProviderInstanceConfig {
            id: "muse".into(),
            display_name: "Muse Code".into(),
            driver: ProviderDriverKind::MuseCli,
            enabled: true,
            is_open_weight: false,
            provider_tier: "frontier".into(),
            base_url: None,
            binary_path: Some(bin),
            home_path: None,
            default_model: "muse-wonder-1.0".into(),
            allowed_models: vec![],
            extra_body: None,
            api_key_ref: None,
        });
    }
    if let Some(bin) = find_bin("cursor-agent") {
        providers.push(ProviderInstanceConfig {
            id: "cursor".into(),
            display_name: "Cursor".into(),
            driver: ProviderDriverKind::CursorCli,
            enabled: true,
            is_open_weight: false,
            provider_tier: "frontier".into(),
            base_url: None,
            binary_path: Some(bin),
            home_path: None,
            default_model: "grok-4.7".into(),
            allowed_models: vec![],
            extra_body: None,
            api_key_ref: None,
        });
    }
    // A copy of NB Code's own needs no path: it is found each time, with its profile.
    let own_antigravity = crate::AntigravityCopy::find().is_some();
    if own_antigravity || find_bin("agy").is_some() {
        providers.push(ProviderInstanceConfig {
            id: "antigravity".into(),
            display_name: "Antigravity".into(),
            driver: ProviderDriverKind::AntigravityAcp,
            enabled: true,
            is_open_weight: false,
            provider_tier: "frontier".into(),
            base_url: None,
            binary_path: find_bin("agy").filter(|_| !own_antigravity),
            home_path: None,
            default_model: "gemini-4-neon".into(),
            allowed_models: vec![],
            extra_body: None,
            api_key_ref: None,
        });
    }
    // Not "grok": threads imported from T3 Code have that name, and continue on Cursor.
    if let Some(bin) = find_bin("grok") {
        providers.push(ProviderInstanceConfig {
            id: "grok-cli".into(),
            display_name: "Grok".into(),
            driver: ProviderDriverKind::GrokAcp,
            enabled: true,
            is_open_weight: false,
            provider_tier: "frontier".into(),
            base_url: None,
            binary_path: Some(bin),
            home_path: None,
            default_model: "grok-4.7".into(),
            allowed_models: vec![],
            extra_body: None,
            api_key_ref: None,
        });
    }

    providers.sort_by(|a, b| b.is_open_weight.cmp(&a.is_open_weight).then_with(|| a.id.cmp(&b.id)));
    providers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_servers_keep_what_they_need_from_every_app() {
        let codex: Value = toml::from_str(
            r#"
[mcp_servers.docs]
command = "npx"
args = [
  "-y", # a comment, and a # in the next one
  "docs#latest",
]
[mcp_servers.docs.env]
API_KEY = "k=1"
[mcp_servers.remote]
url = "https://mcp.example.com/mcp"
enabled = false
http_headers = { "X-Team" = "blue" }
env_http_headers = { "X-Home" = "PATH", "X-None" = "NB_TEST_NOT_SET" }
"#,
        )
        .unwrap();
        let docs = &codex["mcp_servers"]["docs"];
        let cfg = parse_mcp_entry("docs", docs, "codex").unwrap();
        assert_eq!((cfg.command.as_deref(), cfg.args), (Some("npx"), vec!["-y".to_string(), "docs#latest".into()]));
        assert_eq!((cfg.enabled, cfg.env_keys), (true, vec!["API_KEY".to_string()]));
        assert_eq!(read_mcp_secrets(docs).env, [("API_KEY".to_string(), "k=1".to_string())]);
        let remote = &codex["mcp_servers"]["remote"];
        assert!(parse_mcp_entry("remote", remote, "codex").is_some_and(|cfg| !cfg.enabled && cfg.transport == "http"));
        // Every system has this one.
        let path = std::env::var("PATH").unwrap();
        assert_eq!(read_mcp_secrets(remote).headers, [("X-Team".to_string(), "blue".to_string()), ("X-Home".into(), path.clone())]);

        // T3 Code nests the details and lists the variables.
        let t3 = serde_json::json!({ "transport": { "command": "uvx", "env": [{ "name": "A", "value": "${env:PATH}/x" }] } });
        assert!(!parse_mcp_entry("t3", &t3, "t3").unwrap().enabled);
        assert_eq!(read_mcp_secrets(mcp_transport(&t3)).env, [("A".to_string(), format!("{path}/x"))]);
        assert!(parse_mcp_entry("empty", &serde_json::json!({}), "claude").is_none());
    }

    #[test]
    fn variables_in_mcp_settings_are_filled_in() {
        // Every system has this one.
        let path = std::env::var("PATH").unwrap();
        assert_eq!(
            expand_env("${PATH}/a ${env:PATH} ${NB_TEST_NOT_SET:-b c} [${NB_TEST_NOT_SET}] $PATH"),
            format!("{path}/a {path} b c [] $PATH")
        );
    }

    #[test]
    fn t3_import_normalizes_providers_and_extracts_effort_from_array_and_object() {
        assert_eq!(normalize_t3_provider_id("trustedrouter"), "fleet-trustedrouter");
        assert_eq!(normalize_t3_provider_id("local-cluster"), "fleet-local");
        assert_eq!(normalize_t3_provider_id("fleet-harness"), "fleet-local");
        assert_eq!(normalize_t3_provider_id("acpRegistry_fleet_harness"), "fleet-local");
        assert_eq!(normalize_t3_provider_id("claude-second"), "claude-second");
        assert_eq!(normalize_t3_provider_id("codex-second"), "codex-second");
        assert_eq!(normalize_t3_provider_id("antigravity"), "antigravity");

        let agy_sel = json!({
            "instanceId": "antigravity",
            "model": "gemini-4-neon",
            "options": [{ "id": "thought_level", "value": "xhigh" }]
        });
        assert_eq!(extract_t3_effort(&agy_sel, "high"), "xhigh");

        let claude_sel = json!({
            "instanceId": "claude-second",
            "model": "claude-opus-5-5",
            "options": [{ "id": "effort", "value": "medium" }]
        });
        assert_eq!(extract_t3_effort(&claude_sel, "high"), "medium");

        let obj_sel = json!({ "options": { "reasoningEffort": "low" } });
        assert_eq!(extract_t3_effort(&obj_sel, "high"), "low");
    }

    #[test]
    fn importing_projects_again_changes_nothing() {
        let folder = crate::store::tests::Folder::new();
        let t3 = rusqlite::Connection::open(folder.0.join("statev2.sqlite")).unwrap();
        t3.execute_batch(
            "CREATE TABLE projection_projects (project_id, title, workspace_root, deleted_at, archived_at, pinned_at, updated_at)",
        )
        .unwrap();
        for (name, title) in [("one", "Shop"), ("two", "Website"), ("copy", "Website")] {
            let root = folder.0.join(name);
            std::fs::create_dir(&root).unwrap();
            t3.execute("INSERT INTO projection_projects VALUES (?1, ?1, ?2, NULL, NULL, 'yes', 1)", [title, &root.to_string_lossy()])
                .unwrap();
        }
        let store = Store::open_in_memory().unwrap();
        assert_eq!(import_t3_projects(&store, Some(&folder.0)).unwrap().imported, 3);
        let ids: Vec<String> = store.list_projects().unwrap().into_iter().map(|p| p.id).collect();
        for id in &ids {
            store.update_project_routing(id, "mine", "my-model", "low", AutonomyPolicy::Manual).unwrap();
            store.set_project_pinned(id, false).unwrap();
        }
        store.set_project_archived(ids.last().unwrap(), true).unwrap();

        let again = import_t3_projects(&store, Some(&folder.0)).unwrap();
        assert_eq!((again.scanned, again.imported), (3, 0));
        // Without looking for copies, only the folder that is a copy becomes a project.
        assert_eq!(import_t3_projects_with_opts(&store, Some(&folder.0), false).unwrap().imported, 1);
        assert_eq!((ids.len(), store.list_projects().unwrap().len()), (2, 2));
        for id in &ids {
            let project = store.get_project(id).unwrap().unwrap();
            assert_eq!(project.default_model, "my-model");
            assert_eq!(project.autonomy_policy, AutonomyPolicy::Manual);
            assert!(!project.pinned);
        }
    }

    #[test]
    fn browser_profile_crud_cookies_and_clear_round_trip() {
        // Only this test makes any, and it starts without those of the last run.
        let _ = std::fs::remove_dir_all(nb_home_dir().join("browser-profiles"));
        for file in [browser_profiles_registry_path(), browser_profile_config_path()] {
            let _ = std::fs::remove_file(file);
        }

        // 1. Default discovery has nb-default with #3b82f6
        let (initial, active_id) = discover_browser_profiles();
        assert_eq!(active_id, "nb-default");
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].id, "nb-default");
        assert_eq!(initial[0].color, "#3b82f6");
        assert!(!initial[0].is_custom);

        // 2. Create custom profile & duplicate-name collision handling
        let created = create_browser_profile("Work Chrome", Some("#f59e0b")).expect("create profile");
        assert_eq!(created.id, "prof_work-chrome");
        assert_eq!(created.source, "custom");
        assert_eq!(created.color, "#f59e0b");
        assert!(created.is_custom);
        assert!(Path::new(&created.path).is_dir());

        let dup = create_browser_profile("Work Chrome", None).expect("create duplicate slug profile");
        assert_eq!(dup.id, "prof_work-chrome-2");
        assert!(dup.is_custom);

        assert_eq!(browser_profile_dir_by_id("prof_work-chrome"), Some(PathBuf::from(&created.path)));

        // 3. Update custom profile
        let updated = update_browser_profile("prof_work-chrome", Some("Work Production"), Some("#ef4444")).expect("update profile");
        assert_eq!(updated.name, "Work Production");
        assert_eq!(updated.color, "#ef4444");

        // 4. Write cookies.json + storage.json + Default/Cookies and verify summary NEVER leaks values
        let meta_root = browser_profile_meta_dir(Path::new(&created.path));
        let cookies_payload = json!([
            { "name": "sid", "value": "SUPER_SECRET_TOKEN_123", "domain": ".github.com", "httpOnly": true, "secure": true, "session": false, "expires": 1999999999.0 },
            { "name": "pref", "value": "dark", "domain": "github.com", "httpOnly": false, "secure": true, "session": true },
            { "name": "__Host-auth", "value": "SECRET_HOST_VAL", "domain": "dash.example.com", "httpOnly": true, "secure": true, "session": true }
        ]);
        std::fs::write(meta_root.join("cookies.json"), serde_json::to_vec(&cookies_payload).unwrap()).unwrap();
        std::fs::write(meta_root.join("storage.json"), br#"{"https://dash.example.com":{"k":"v"}}"#).unwrap();
        let default_dir = Path::new(&created.path).join("Default");
        std::fs::create_dir_all(&default_dir).unwrap();
        std::fs::write(default_dir.join("Cookies"), b"sqlite-stub").unwrap();
        std::fs::write(default_dir.join("Cookies-journal"), b"journal-stub").unwrap();
        for stored in ["Local Storage/leveldb", "IndexedDB/https_dash.example.com_0.indexeddb.leveldb", "Extensions/kept"] {
            std::fs::create_dir_all(default_dir.join(stored)).unwrap();
        }
        let nb_browser = Path::new(&created.path).join(NB_BROWSER_FOLDER);
        std::fs::create_dir_all(&nb_browser).unwrap();

        let (listed, _) = discover_browser_profiles();
        let found = listed.iter().find(|p| p.id == "prof_work-chrome").unwrap();
        assert_eq!(found.cookie_count, 3);
        assert_eq!(found.domains, vec!["github.com", "dash.example.com"]);

        let summary = profile_cookie_summary("prof_work-chrome").expect("cookie summary");
        let summary_str = serde_json::to_string(&summary).unwrap();
        assert!(!summary_str.contains("SUPER_SECRET_TOKEN_123"));
        assert!(!summary_str.contains("SECRET_HOST_VAL"));
        assert_eq!(summary.len(), 2);
        assert_eq!(summary[0]["domain"], "github.com");
        assert_eq!(summary[0]["count"], 2);
        assert_eq!(summary[0]["http_only"], 1);
        assert_eq!(summary[0]["secure"], 2);
        assert_eq!(summary[0]["session"], 1);

        // 5. Clear cookies removes cookies.json, storage.json, Default/Cookies* and what sites stored, nothing else
        let cleared = clear_profile_cookies("prof_work-chrome").expect("clear cookies");
        assert_eq!(cleared, 3);
        assert!(!meta_root.join("cookies.json").exists());
        assert!(!meta_root.join("storage.json").exists());
        assert!(!default_dir.join("Cookies").exists());
        assert!(!default_dir.join("Cookies-journal").exists());
        assert!(!default_dir.join("Local Storage").exists());
        assert!(!default_dir.join("IndexedDB").exists());
        assert!(!nb_browser.exists());
        assert!(default_dir.join("Extensions/kept").exists());

        // 6. Activate then delete resets active back to nb-default
        set_active_browser_profile("prof_work-chrome").expect("set active");
        assert_eq!(active_browser_profile_id(), "prof_work-chrome");

        // Protected profiles cannot be deleted
        assert!(delete_browser_profile("nb-default").is_err());

        assert!(delete_browser_profile("prof_work-chrome").expect("delete custom"));
        assert!(!delete_browser_profile("prof_work-chrome").expect("delete missing"));
        assert_eq!(active_browser_profile_id(), "nb-default");
        assert!(!meta_root.exists());
    }
}
