//! Persistence for Best-of-N comparison arenas: one prompt dispatched across multiple candidate
//! threads in isolated worktrees, with verification checks and conflict-safe winner selection.

use crate::store::{Store, parse_dt};
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS comparison_arenas (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    source_thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    prompt TEXT NOT NULL,
    base_branch TEXT NOT NULL DEFAULT '',
    base_sha TEXT NOT NULL DEFAULT '',
    base_tree TEXT NOT NULL DEFAULT '',
    verify_cmd TEXT,
    winner_thread_id TEXT,
    status TEXT NOT NULL DEFAULT 'running',
    merged_commit TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_comparison_arenas_project ON comparison_arenas(project_id, created_at DESC);

CREATE TABLE IF NOT EXISTS arena_candidates (
    arena_id TEXT NOT NULL REFERENCES comparison_arenas(id) ON DELETE CASCADE,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    effort TEXT NOT NULL DEFAULT '',
    position INTEGER NOT NULL DEFAULT 0,
    check_status TEXT NOT NULL DEFAULT 'none',
    check_exit_code INTEGER,
    check_output TEXT NOT NULL DEFAULT '',
    check_duration_ms INTEGER,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    outcome TEXT NOT NULL DEFAULT 'pending',
    PRIMARY KEY (arena_id, thread_id)
);
CREATE INDEX IF NOT EXISTS idx_arena_candidates_thread ON arena_candidates(thread_id);
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArenaStatus {
    Running,
    Ready,
    Picked,
}

impl ArenaStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Ready => "ready",
            Self::Picked => "picked",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "ready" => Self::Ready,
            "picked" => Self::Picked,
            _ => Self::Running,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArenaCheckStatus {
    None,
    Running,
    Passed,
    Failed,
}

impl ArenaCheckStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Running => "running",
            Self::Passed => "passed",
            Self::Failed => "failed",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "running" => Self::Running,
            "passed" => Self::Passed,
            "failed" => Self::Failed,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArenaCandidateOutcome {
    Pending,
    Winner,
    Loser,
}

impl ArenaCandidateOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Winner => "winner",
            Self::Loser => "loser",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "winner" => Self::Winner,
            "loser" => Self::Loser,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArenaCandidateRecord {
    pub arena_id: String,
    pub thread_id: String,
    pub provider_id: String,
    pub model: String,
    pub effort: String,
    pub position: usize,
    pub check_status: ArenaCheckStatus,
    pub check_exit_code: Option<i32>,
    pub check_output: String,
    pub check_duration_ms: Option<i64>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub outcome: ArenaCandidateOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonArenaRecord {
    pub id: String,
    pub project_id: String,
    pub source_thread_id: Option<String>,
    pub prompt: String,
    pub base_branch: String,
    pub base_sha: String,
    /// The files that every candidate started with, changes that were not committed included.
    pub base_tree: String,
    pub verify_cmd: Option<String>,
    pub winner_thread_id: Option<String>,
    pub status: ArenaStatus,
    pub merged_commit: Option<String>,
    pub candidates: Vec<ArenaCandidateRecord>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

const SELECT_ARENA: &str = "SELECT id, project_id, source_thread_id, prompt, base_branch, base_sha,
    verify_cmd, winner_thread_id, status, merged_commit, created_at, updated_at, base_tree
    FROM comparison_arenas";

const SELECT_CANDIDATE: &str = "SELECT arena_id, thread_id, provider_id, model, effort, position,
    check_status, check_exit_code, check_output, check_duration_ms, started_at, finished_at, outcome
    FROM arena_candidates";

fn map_arena(r: &Row<'_>) -> rusqlite::Result<ComparisonArenaRecord> {
    let status: String = r.get(8)?;
    let created_at: String = r.get(10)?;
    let updated_at: String = r.get(11)?;
    Ok(ComparisonArenaRecord {
        id: r.get(0)?,
        project_id: r.get(1)?,
        source_thread_id: r.get(2)?,
        prompt: r.get(3)?,
        base_branch: r.get(4)?,
        base_sha: r.get(5)?,
        base_tree: r.get(12)?,
        verify_cmd: r.get(6)?,
        winner_thread_id: r.get(7)?,
        status: ArenaStatus::from_str_lossy(&status),
        merged_commit: r.get(9)?,
        candidates: Vec::new(),
        created_at: parse_dt(&created_at),
        updated_at: parse_dt(&updated_at),
    })
}

fn map_candidate(r: &Row<'_>) -> rusqlite::Result<ArenaCandidateRecord> {
    let position: i64 = r.get(5)?;
    let check_status: String = r.get(6)?;
    let started_at: String = r.get(10)?;
    let finished_at: Option<String> = r.get(11)?;
    let outcome: String = r.get(12)?;
    Ok(ArenaCandidateRecord {
        arena_id: r.get(0)?,
        thread_id: r.get(1)?,
        provider_id: r.get(2)?,
        model: r.get(3)?,
        effort: r.get(4)?,
        position: usize::try_from(position).unwrap_or(0),
        check_status: ArenaCheckStatus::from_str_lossy(&check_status),
        check_exit_code: r.get(7)?,
        check_output: r.get(8)?,
        check_duration_ms: r.get(9)?,
        started_at: parse_dt(&started_at),
        finished_at: finished_at.as_deref().map(parse_dt),
        outcome: ArenaCandidateOutcome::from_str_lossy(&outcome),
    })
}

fn load_candidates(conn: &Connection, arena_id: &str) -> Result<Vec<ArenaCandidateRecord>> {
    let mut stmt = conn.prepare_cached(&format!("{SELECT_CANDIDATE} WHERE arena_id = ?1 ORDER BY position ASC, started_at ASC"))?;
    let rows = stmt.query_map(params![arena_id], map_candidate)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn load_arena(conn: &Connection, arena_id: &str) -> Result<Option<ComparisonArenaRecord>> {
    let Some(mut arena) = conn.query_row(&format!("{SELECT_ARENA} WHERE id = ?1"), params![arena_id], map_arena).optional()? else {
        return Ok(None);
    };
    arena.candidates = load_candidates(conn, &arena.id)?;
    Ok(Some(arena))
}

impl Store {
    pub fn create_arena(&self, arena: &ComparisonArenaRecord) -> Result<()> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO comparison_arenas (
                id, project_id, source_thread_id, prompt, base_branch, base_sha,
                verify_cmd, winner_thread_id, status, merged_commit, created_at, updated_at, base_tree
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                arena.id,
                arena.project_id,
                arena.source_thread_id,
                arena.prompt,
                arena.base_branch,
                arena.base_sha,
                arena.verify_cmd,
                arena.winner_thread_id,
                arena.status.as_str(),
                arena.merged_commit,
                arena.created_at.to_rfc3339(),
                arena.updated_at.to_rfc3339(),
                arena.base_tree,
            ],
        )?;
        for candidate in &arena.candidates {
            let arena_id = if candidate.arena_id.is_empty() { arena.id.as_str() } else { candidate.arena_id.as_str() };
            tx.execute(
                "INSERT INTO arena_candidates (
                    arena_id, thread_id, provider_id, model, effort, position,
                    check_status, check_exit_code, check_output, check_duration_ms,
                    started_at, finished_at, outcome
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    arena_id,
                    candidate.thread_id,
                    candidate.provider_id,
                    candidate.model,
                    candidate.effort,
                    candidate.position as i64,
                    candidate.check_status.as_str(),
                    candidate.check_exit_code,
                    candidate.check_output,
                    candidate.check_duration_ms,
                    candidate.started_at.to_rfc3339(),
                    candidate.finished_at.map(|dt| dt.to_rfc3339()),
                    candidate.outcome.as_str(),
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_arena(&self, arena_id: &str) -> Result<Option<ComparisonArenaRecord>> {
        let conn = self.connection();
        load_arena(&conn, arena_id)
    }

    pub fn find_arena_by_candidate_thread(&self, thread_id: &str) -> Result<Option<ComparisonArenaRecord>> {
        let conn = self.connection();
        let arena_id: Option<String> = conn
            .query_row("SELECT arena_id FROM arena_candidates WHERE thread_id = ?1 ORDER BY rowid DESC LIMIT 1", params![thread_id], |r| {
                r.get(0)
            })
            .optional()?;
        match arena_id {
            Some(id) => load_arena(&conn, &id),
            None => Ok(None),
        }
    }

    pub fn update_arena_status(&self, arena_id: &str, status: ArenaStatus) -> Result<bool> {
        let changed = self.connection().execute(
            "UPDATE comparison_arenas SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![status.as_str(), Utc::now().to_rfc3339(), arena_id],
        )?;
        Ok(changed > 0)
    }

    pub fn update_arena_pick(&self, arena_id: &str, winner_thread_id: &str, merged_commit: Option<&str>) -> Result<bool> {
        let changed = self.connection().execute(
            "UPDATE comparison_arenas
             SET winner_thread_id = ?1,
                 merged_commit = ?2,
                 status = ?3,
                 updated_at = ?4
             WHERE id = ?5",
            params![winner_thread_id, merged_commit, ArenaStatus::Picked.as_str(), Utc::now().to_rfc3339(), arena_id],
        )?;
        Ok(changed > 0)
    }

    pub fn update_arena_verify_cmd(&self, arena_id: &str, verify_cmd: Option<&str>) -> Result<bool> {
        let changed = self.connection().execute(
            "UPDATE comparison_arenas SET verify_cmd = ?1, updated_at = ?2 WHERE id = ?3",
            params![verify_cmd, Utc::now().to_rfc3339(), arena_id],
        )?;
        Ok(changed > 0)
    }

    pub fn update_candidate_check(
        &self,
        arena_id: &str,
        thread_id: &str,
        status: ArenaCheckStatus,
        exit_code: Option<i32>,
        output: &str,
        duration_ms: Option<i64>,
    ) -> Result<bool> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE arena_candidates
             SET check_status = ?1,
                 check_exit_code = ?2,
                 check_output = ?3,
                 check_duration_ms = ?4
             WHERE arena_id = ?5 AND thread_id = ?6",
            params![status.as_str(), exit_code, output, duration_ms, arena_id, thread_id],
        )?;
        if changed > 0 {
            tx.execute("UPDATE comparison_arenas SET updated_at = ?1 WHERE id = ?2", params![Utc::now().to_rfc3339(), arena_id])?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }

    pub fn mark_candidate_finished(&self, arena_id: &str, thread_id: &str) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE arena_candidates SET finished_at = ?1 WHERE arena_id = ?2 AND thread_id = ?3",
            params![now, arena_id, thread_id],
        )?;
        if changed > 0 {
            tx.execute("UPDATE comparison_arenas SET updated_at = ?1 WHERE id = ?2", params![now, arena_id])?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }

    pub fn update_candidate_outcome(&self, arena_id: &str, thread_id: &str, outcome: ArenaCandidateOutcome) -> Result<bool> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE arena_candidates SET outcome = ?1 WHERE arena_id = ?2 AND thread_id = ?3",
            params![outcome.as_str(), arena_id, thread_id],
        )?;
        if changed > 0 {
            tx.execute("UPDATE comparison_arenas SET updated_at = ?1 WHERE id = ?2", params![Utc::now().to_rfc3339(), arena_id])?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AutonomyPolicy, Project, Thread, ThreadKind, new_id};

    fn seed_project_and_threads() -> (Store, Project, Thread, Thread, Thread) {
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now();
        let project = store
            .upsert_project(&Project {
                id: new_id("proj"),
                title: "Arena Test".into(),
                workspace_root: format!("/tmp/{}", new_id("arena-repo")),
                default_provider: "local".into(),
                default_model: "model-a".into(),
                default_effort: "high".into(),
                autonomy_policy: AutonomyPolicy::Propose,
                sandbox_mode: crate::domain::SandboxMode::Off,
                sandbox_ports: Vec::new(),
                master_enabled: false,
                pinned: false,
                group_name: None,
                profile_id: None,
                icon_path: None,
                obsidian_note: None,
                sweep_interval_secs: 1800,
                imported_from_t3: false,
                active_epoch_id: None,
                created_at: now,
                updated_at: now,
            })
            .unwrap();
        let source = store.create_thread(&project.id, ThreadKind::Task, "Source".into(), None, None, None, None).unwrap();
        let cand_a =
            store.create_thread(&project.id, ThreadKind::Task, "Cand A".into(), Some("p1".into()), Some("m1".into()), None, None).unwrap();
        let cand_b =
            store.create_thread(&project.id, ThreadKind::Task, "Cand B".into(), Some("p2".into()), Some("m2".into()), None, None).unwrap();
        (store, project, source, cand_a, cand_b)
    }

    fn make_arena(project_id: &str, source_thread_id: &str, cand_a: &str, cand_b: &str) -> ComparisonArenaRecord {
        let now = Utc::now();
        let arena_id = new_id("arena");
        ComparisonArenaRecord {
            id: arena_id.clone(),
            project_id: project_id.into(),
            source_thread_id: Some(source_thread_id.into()),
            prompt: "Refactor parser cleanly".into(),
            base_branch: "main".into(),
            base_sha: "abc1234".into(),
            base_tree: "def5678".into(),
            verify_cmd: Some("echo ok".into()),
            winner_thread_id: None,
            status: ArenaStatus::Running,
            merged_commit: None,
            candidates: vec![
                ArenaCandidateRecord {
                    arena_id: arena_id.clone(),
                    thread_id: cand_a.into(),
                    provider_id: "p1".into(),
                    model: "m1".into(),
                    effort: "high".into(),
                    position: 0,
                    check_status: ArenaCheckStatus::None,
                    check_exit_code: None,
                    check_output: String::new(),
                    check_duration_ms: None,
                    started_at: now,
                    finished_at: None,
                    outcome: ArenaCandidateOutcome::Pending,
                },
                ArenaCandidateRecord {
                    arena_id,
                    thread_id: cand_b.into(),
                    provider_id: "p2".into(),
                    model: "m2".into(),
                    effort: "medium".into(),
                    position: 1,
                    check_status: ArenaCheckStatus::None,
                    check_exit_code: None,
                    check_output: String::new(),
                    check_duration_ms: None,
                    started_at: now,
                    finished_at: None,
                    outcome: ArenaCandidateOutcome::Pending,
                },
            ],
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn arena_crud_lookup_and_pick() {
        let (store, project, source, cand_a, cand_b) = seed_project_and_threads();
        let arena = make_arena(&project.id, &source.id, &cand_a.id, &cand_b.id);
        store.create_arena(&arena).unwrap();

        let fetched = store.get_arena(&arena.id).unwrap().unwrap();
        assert_eq!(fetched.id, arena.id);
        assert_eq!(fetched.candidates.len(), 2);
        assert_eq!(fetched.candidates[0].thread_id, cand_a.id);
        assert_eq!(fetched.candidates[1].thread_id, cand_b.id);

        let by_cand = store.find_arena_by_candidate_thread(&cand_b.id).unwrap().unwrap();
        assert_eq!(by_cand.id, arena.id);
        assert!(store.find_arena_by_candidate_thread("thr_missing").unwrap().is_none());

        assert!(store.update_arena_verify_cmd(&arena.id, Some("true")).unwrap());
        assert!(store.update_candidate_check(&arena.id, &cand_a.id, ArenaCheckStatus::Passed, Some(0), "all pass", Some(42)).unwrap());
        assert!(store.mark_candidate_finished(&arena.id, &cand_a.id).unwrap());
        assert!(store.update_arena_status(&arena.id, ArenaStatus::Ready).unwrap());

        let ready = store.get_arena(&arena.id).unwrap().unwrap();
        assert_eq!(ready.status, ArenaStatus::Ready);
        assert_eq!(ready.verify_cmd.as_deref(), Some("true"));
        assert_eq!(ready.candidates[0].check_status, ArenaCheckStatus::Passed);
        assert_eq!(ready.candidates[0].check_exit_code, Some(0));
        assert_eq!(ready.candidates[0].check_output, "all pass");
        assert_eq!(ready.candidates[0].check_duration_ms, Some(42));
        assert!(ready.candidates[0].finished_at.is_some());

        assert!(store.update_candidate_outcome(&arena.id, &cand_a.id, ArenaCandidateOutcome::Winner).unwrap());
        assert!(store.update_candidate_outcome(&arena.id, &cand_b.id, ArenaCandidateOutcome::Loser).unwrap());
        assert!(store.update_arena_pick(&arena.id, &cand_a.id, Some("deadbeef")).unwrap());

        let picked = store.get_arena(&arena.id).unwrap().unwrap();
        assert_eq!(picked.status, ArenaStatus::Picked);
        assert_eq!(picked.winner_thread_id.as_deref(), Some(cand_a.id.as_str()));
        assert_eq!(picked.merged_commit.as_deref(), Some("deadbeef"));
        assert_eq!(picked.candidates[0].outcome, ArenaCandidateOutcome::Winner);
        assert_eq!(picked.candidates[1].outcome, ArenaCandidateOutcome::Loser);
    }

    #[test]
    fn arena_foreign_keys_cascade_and_set_null() {
        let (store, project, source, cand_a, cand_b) = seed_project_and_threads();
        let arena = make_arena(&project.id, &source.id, &cand_a.id, &cand_b.id);
        store.create_arena(&arena).unwrap();

        // Deleting the source thread clears source_thread_id without destroying the arena.
        store.connection().execute("DELETE FROM threads WHERE id = ?1", params![source.id]).unwrap();
        let after_source = store.get_arena(&arena.id).unwrap().unwrap();
        assert!(after_source.source_thread_id.is_none());
        assert_eq!(after_source.candidates.len(), 2);

        // Deleting a candidate thread cascades to its arena_candidates row.
        store.connection().execute("DELETE FROM threads WHERE id = ?1", params![cand_b.id]).unwrap();
        let after_cand = store.get_arena(&arena.id).unwrap().unwrap();
        assert_eq!(after_cand.candidates.len(), 1);
        assert_eq!(after_cand.candidates[0].thread_id, cand_a.id);

        // Deleting the project cascades to the arena and all remaining candidates.
        store.connection().execute("DELETE FROM projects WHERE id = ?1", params![project.id]).unwrap();
        assert!(store.get_arena(&arena.id).unwrap().is_none());
        assert!(store.find_arena_by_candidate_thread(&cand_a.id).unwrap().is_none());
    }
}
