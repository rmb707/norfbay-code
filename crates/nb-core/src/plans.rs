//! Structured implementation plans produced in Plan mode and tracked through Build execution.

use crate::store::{Store, parse_dt};
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS thread_plans (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        timeline_item_id TEXT,
        title TEXT NOT NULL,
        summary TEXT NOT NULL DEFAULT '',
        steps_json TEXT NOT NULL DEFAULT '[]',
        checks_json TEXT NOT NULL DEFAULT '[]',
        open_questions_json TEXT NOT NULL DEFAULT '[]',
        state TEXT NOT NULL DEFAULT 'draft',
        revision_feedback TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_thread_plans_thread ON thread_plans(thread_id, updated_at DESC);
";

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanState {
    #[default]
    Draft,
    Approved,
    Executing,
    Completed,
}

impl PlanState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Approved => "approved",
            Self::Executing => "executing",
            Self::Completed => "completed",
        }
    }

    pub fn from_str_lossy(value: &str) -> Self {
        match value {
            "approved" => Self::Approved,
            "executing" => Self::Executing,
            "completed" => Self::Completed,
            _ => Self::Draft,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStepStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
    Skipped,
}

impl PlanStepStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Skipped => "skipped",
        }
    }

    pub fn from_str_lossy(value: &str) -> Self {
        match value {
            "in_progress" => Self::InProgress,
            "completed" => Self::Completed,
            "skipped" => Self::Skipped,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub status: PlanStepStatus,
    #[serde(default = "default_true")]
    pub checked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadPlan {
    pub id: String,
    pub thread_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_item_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub steps: Vec<PlanStep>,
    #[serde(default)]
    pub checks: Vec<String>,
    #[serde(default)]
    pub open_questions: Vec<String>,
    #[serde(default)]
    pub state: PlanState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_feedback: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

const PLAN_COLUMNS: &str = "id, thread_id, project_id, timeline_item_id, title, summary, steps_json, checks_json, open_questions_json, state, revision_feedback, created_at, updated_at";

fn map_plan(row: &rusqlite::Row<'_>) -> rusqlite::Result<ThreadPlan> {
    let steps_json: String = row.get(6)?;
    let checks_json: String = row.get(7)?;
    let open_questions_json: String = row.get(8)?;
    let state_s: String = row.get(9)?;
    let created_s: String = row.get(11)?;
    let updated_s: String = row.get(12)?;
    Ok(ThreadPlan {
        id: row.get(0)?,
        thread_id: row.get(1)?,
        project_id: row.get(2)?,
        timeline_item_id: row.get(3)?,
        title: row.get(4)?,
        summary: row.get(5)?,
        steps: serde_json::from_str(&steps_json).unwrap_or_default(),
        checks: serde_json::from_str(&checks_json).unwrap_or_default(),
        open_questions: serde_json::from_str(&open_questions_json).unwrap_or_default(),
        state: PlanState::from_str_lossy(&state_s),
        revision_feedback: row.get(10)?,
        created_at: parse_dt(&created_s),
        updated_at: parse_dt(&updated_s),
    })
}

impl Store {
    pub fn create_plan(&self, plan: &ThreadPlan) -> Result<()> {
        self.connection().execute(
            "INSERT INTO thread_plans
             (id, thread_id, project_id, timeline_item_id, title, summary, steps_json, checks_json,
              open_questions_json, state, revision_feedback, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                plan.id,
                plan.thread_id,
                plan.project_id,
                plan.timeline_item_id,
                plan.title,
                plan.summary,
                serde_json::to_string(&plan.steps)?,
                serde_json::to_string(&plan.checks)?,
                serde_json::to_string(&plan.open_questions)?,
                plan.state.as_str(),
                plan.revision_feedback,
                plan.created_at.to_rfc3339(),
                plan.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn get_plan(&self, plan_id: &str) -> Result<Option<ThreadPlan>> {
        let sql = format!("SELECT {PLAN_COLUMNS} FROM thread_plans WHERE id = ?1");
        Ok(self.read_conn().prepare_cached(&sql)?.query_row(params![plan_id], map_plan).optional()?)
    }

    pub fn latest_plan_for_thread(&self, thread_id: &str) -> Result<Option<ThreadPlan>> {
        let sql = format!("SELECT {PLAN_COLUMNS} FROM thread_plans WHERE thread_id = ?1 ORDER BY updated_at DESC, rowid DESC LIMIT 1");
        Ok(self.read_conn().prepare_cached(&sql)?.query_row(params![thread_id], map_plan).optional()?)
    }

    pub fn update_plan(&self, plan: &ThreadPlan) -> Result<bool> {
        self.update_plan_if(plan, None)
    }

    /// Only when nobody changed the plan since it was `seen`. Of two who say yes at the same moment one gets `false`.
    pub fn update_plan_seen(&self, plan: &ThreadPlan, seen: &ThreadPlan) -> Result<bool> {
        self.update_plan_if(plan, Some(seen))
    }

    fn update_plan_if(&self, plan: &ThreadPlan, seen: Option<&ThreadPlan>) -> Result<bool> {
        let changed = self.connection().execute(
            "UPDATE thread_plans
             SET timeline_item_id = ?1,
                 title = ?2,
                 summary = ?3,
                 steps_json = ?4,
                 checks_json = ?5,
                 open_questions_json = ?6,
                 state = ?7,
                 revision_feedback = ?8,
                 updated_at = ?9
             WHERE id = ?10 AND (?11 IS NULL OR (updated_at = ?11 AND state = ?12))",
            params![
                plan.timeline_item_id,
                plan.title,
                plan.summary,
                serde_json::to_string(&plan.steps)?,
                serde_json::to_string(&plan.checks)?,
                serde_json::to_string(&plan.open_questions)?,
                plan.state.as_str(),
                plan.revision_feedback,
                plan.updated_at.to_rfc3339(),
                plan.id,
                seen.map(|seen| seen.updated_at.to_rfc3339()),
                seen.map(|seen| seen.state.as_str()),
            ],
        )?;
        Ok(changed > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AutonomyPolicy, Project, ThreadKind, new_id};
    use chrono::Duration;

    fn seed_thread(store: &Store) -> (Project, crate::domain::Thread) {
        let now = Utc::now();
        let project = store
            .upsert_project(&Project {
                id: new_id("proj"),
                title: "Plan Test".into(),
                workspace_root: format!("/tmp/nb-plan-test-{}", new_id("ws")),
                default_provider: "fleet-local".into(),
                default_model: "local-coder".into(),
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
        let thread = store.create_thread(&project.id, ThreadKind::Task, "Plan thread".into(), None, None, None, None).unwrap();
        (project, thread)
    }

    fn sample_plan(project_id: &str, thread_id: &str, title: &str, at: DateTime<Utc>) -> ThreadPlan {
        ThreadPlan {
            id: new_id("plan"),
            thread_id: thread_id.into(),
            project_id: project_id.into(),
            timeline_item_id: Some("msg_1".into()),
            title: title.into(),
            summary: "Refactor plan handling".into(),
            steps: vec![
                PlanStep {
                    id: "step_1".into(),
                    text: "Add storage table".into(),
                    files: vec!["crates/nb-core/src/plans.rs".into()],
                    status: PlanStepStatus::Pending,
                    checked: true,
                },
                PlanStep {
                    id: "step_2".into(),
                    text: "Wire API routes".into(),
                    files: vec!["crates/nb-daemon/src/plan_mode.rs".into()],
                    status: PlanStepStatus::Pending,
                    checked: true,
                },
            ],
            checks: vec!["cargo test -p nb-core".into()],
            open_questions: vec!["Keep older drafts?".into()],
            state: PlanState::Draft,
            revision_feedback: None,
            created_at: at,
            updated_at: at,
        }
    }

    #[test]
    fn plan_crud_ordering_and_cascade_delete() {
        let store = Store::open_in_memory().unwrap();
        let (project, thread) = seed_thread(&store);
        let t0 = Utc::now();
        let older = sample_plan(&project.id, &thread.id, "First draft", t0);
        let newer = sample_plan(&project.id, &thread.id, "Revised draft", t0 + Duration::seconds(10));

        store.create_plan(&older).unwrap();
        store.create_plan(&newer).unwrap();

        let fetched = store.get_plan(&older.id).unwrap().unwrap();
        assert_eq!(fetched, older);

        assert_eq!(store.latest_plan_for_thread(&thread.id).unwrap().unwrap().id, newer.id);

        let mut updated = older.clone();
        updated.title = "Approved draft".into();
        updated.state = PlanState::Executing;
        updated.steps[0].status = PlanStepStatus::InProgress;
        updated.steps[1].checked = false;
        updated.steps[1].status = PlanStepStatus::Skipped;
        updated.revision_feedback = Some("Focus on step 1 first".into());
        updated.updated_at = t0 + Duration::seconds(20);
        assert!(store.update_plan(&updated).unwrap());
        let seen = store.get_plan(&updated.id).unwrap().unwrap();
        let mut first = seen.clone();
        (first.state, first.updated_at) = (PlanState::Executing, seen.updated_at + Duration::seconds(1));
        assert!(store.update_plan_seen(&first, &seen).unwrap());
        assert!(!store.update_plan_seen(&seen, &seen).unwrap(), "it changed in between");
        assert_eq!(store.get_plan(&updated.id).unwrap().unwrap().state, PlanState::Executing);
        assert!(store.update_plan(&updated).unwrap());

        let reloaded = store.get_plan(&updated.id).unwrap().unwrap();
        assert_eq!(reloaded, updated);
        assert_eq!(store.latest_plan_for_thread(&thread.id).unwrap().unwrap().id, updated.id);

        assert!(store.delete_thread(&thread.id).unwrap());
        assert!(store.get_plan(&updated.id).unwrap().is_none(), "deleting thread cascades to thread_plans");
        assert!(store.latest_plan_for_thread(&thread.id).unwrap().is_none());
    }

    #[test]
    fn plan_enums_round_trip_and_fall_back_safely() {
        for state in [PlanState::Draft, PlanState::Approved, PlanState::Executing, PlanState::Completed] {
            assert_eq!(PlanState::from_str_lossy(state.as_str()), state);
        }
        assert_eq!(PlanState::from_str_lossy("future_state"), PlanState::Draft);

        for status in [PlanStepStatus::Pending, PlanStepStatus::InProgress, PlanStepStatus::Completed, PlanStepStatus::Skipped] {
            assert_eq!(PlanStepStatus::from_str_lossy(status.as_str()), status);
        }
        assert_eq!(PlanStepStatus::from_str_lossy("future_status"), PlanStepStatus::Pending);
    }
}
