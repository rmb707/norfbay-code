//! Persistent Project Manager Bot configuration per project.
//! Keeps one dedicated `lead`-mode thread (on any model, e.g. Grok or Helium) anchored to the
//! project's Vision & Tracker, Current Project Direction, and full thread fleet.
use crate::{Store, ThreadKind};
use anyhow::{Result, ensure};
use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS project_managers(
        project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
        thread_id TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        model TEXT NOT NULL,
        effort TEXT NOT NULL DEFAULT 'medium',
        auto_adopt INTEGER NOT NULL DEFAULT 1,
        enabled INTEGER NOT NULL DEFAULT 1,
        updated_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS project_managers_thread ON project_managers(thread_id);
";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectManager {
    pub project_id: String,
    pub thread_id: String,
    pub provider_id: String,
    pub model: String,
    pub effort: String,
    pub auto_adopt: bool,
    pub enabled: bool,
    pub updated_at: String,
}

fn map_manager(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectManager> {
    Ok(ProjectManager {
        project_id: r.get(0)?,
        thread_id: r.get(1)?,
        provider_id: r.get(2)?,
        model: r.get(3)?,
        effort: r.get(4)?,
        auto_adopt: r.get::<_, i64>(5)? != 0,
        enabled: r.get::<_, i64>(6)? != 0,
        updated_at: r.get(7)?,
    })
}

const FIELDS: &str = "project_id,thread_id,provider_id,model,effort,auto_adopt,enabled,updated_at";

impl Store {
    pub fn project_manager(&self, project_id: &str) -> Result<Option<ProjectManager>> {
        Ok(self
            .read_conn()
            .query_row(&format!("SELECT {FIELDS} FROM project_managers WHERE project_id=?1"), params![project_id], map_manager)
            .optional()?)
    }

    pub fn project_manager_by_thread(&self, thread_id: &str) -> Result<Option<ProjectManager>> {
        Ok(self
            .read_conn()
            .query_row(&format!("SELECT {FIELDS} FROM project_managers WHERE thread_id=?1"), params![thread_id], map_manager)
            .optional()?)
    }

    pub fn save_project_manager(&self, manager: &ProjectManager) -> Result<()> {
        ensure!(!manager.project_id.trim().is_empty(), "Missing project ID.");
        ensure!(!manager.thread_id.trim().is_empty(), "Missing manager thread ID.");
        ensure!(!manager.provider_id.trim().is_empty() && !manager.model.trim().is_empty(), "Choose a provider and model for the manager.");
        self.connection().execute(
            "INSERT INTO project_managers(project_id,thread_id,provider_id,model,effort,auto_adopt,enabled,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(project_id) DO UPDATE SET
               thread_id=excluded.thread_id,
               provider_id=excluded.provider_id,
               model=excluded.model,
               effort=excluded.effort,
               auto_adopt=excluded.auto_adopt,
               enabled=excluded.enabled,
               updated_at=excluded.updated_at",
            params![
                manager.project_id,
                manager.thread_id,
                manager.provider_id.trim(),
                manager.model.trim(),
                if manager.effort.trim().is_empty() { "medium" } else { manager.effort.trim() },
                i64::from(manager.auto_adopt),
                i64::from(manager.enabled),
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Adopts all active, unled, non-master, non-stranger threads in `project_id` under `manager_thread_id`.
    /// Never steals threads already led by another leader, never touches the Master thread or archived/outside threads.
    pub fn adopt_unled_project_threads(&self, project_id: &str, manager_thread_id: &str) -> Result<Vec<String>> {
        let Some(manager_thread) = self.get_thread(manager_thread_id)? else {
            anyhow::bail!("The manager thread no longer exists.");
        };
        ensure!(
            manager_thread.project_id == project_id && manager_thread.status != "archived",
            "The manager thread must belong to this project and stay active."
        );
        let candidates: Vec<String> = self
            .list_threads(project_id, false)?
            .into_iter()
            .filter(|t| {
                t.id != manager_thread_id
                    && t.kind != ThreadKind::Master
                    && t.status != "archived"
                    && t.led_by.is_none()
                    && !self.quotes_strangers(&t.id)
            })
            .map(|t| t.id)
            .collect();
        let mut adopted = Vec::new();
        for tid in candidates {
            if self.set_leader(&tid, Some(manager_thread_id)).is_ok_and(|t| t.is_some()) {
                adopted.push(tid);
            }
        }
        Ok(adopted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::{thread_in, thread_with};

    #[test]
    fn project_manager_saves_and_adopts_only_unled_same_project_threads() {
        let (store, master, _) = thread_with(&[("user", "Start")]);
        let p = master.project_id.clone();
        store.set_project_master(&p, Some(&master.id)).unwrap();
        let (mgr_thread, _) = thread_in(&store, &[]);
        let (loose_a, _) = thread_in(&store, &[]);
        let (loose_b, _) = thread_in(&store, &[]);
        let (already_led, _) = thread_in(&store, &[]);
        store.set_leader(&already_led.id, Some(&master.id)).unwrap();

        // Another project's thread must never be adopted.
        let mut other = store.get_project(&p).unwrap().unwrap();
        other.id = "proj_other".into();
        other.title = "Other".into();
        other.workspace_root = "/tmp/other-manager-test".into();
        let other = store.upsert_project(&other).unwrap();
        let other_thread = store.create_thread(&other.id, ThreadKind::Task, "Foreign".into(), None, None, None, None).unwrap();

        let mgr = ProjectManager {
            project_id: p.clone(),
            thread_id: mgr_thread.id.clone(),
            provider_id: "grok-cli".into(),
            model: "grok-4.7".into(),
            effort: "medium".into(),
            auto_adopt: true,
            enabled: true,
            updated_at: Utc::now().to_rfc3339(),
        };
        store.save_project_manager(&mgr).unwrap();
        assert_eq!(store.project_manager(&p).unwrap().unwrap().model, "grok-4.7");
        assert_eq!(store.project_manager_by_thread(&mgr_thread.id).unwrap().unwrap().project_id, p);

        let adopted = store.adopt_unled_project_threads(&p, &mgr_thread.id).unwrap();
        assert!(adopted.contains(&loose_a.id) && adopted.contains(&loose_b.id), "{adopted:?}");
        assert!(!adopted.contains(&master.id) && !adopted.contains(&already_led.id) && !adopted.contains(&mgr_thread.id));
        assert_eq!(store.get_thread(&loose_a.id).unwrap().unwrap().led_by.as_deref(), Some(mgr_thread.id.as_str()));
        assert_eq!(store.get_thread(&already_led.id).unwrap().unwrap().led_by.as_deref(), Some(master.id.as_str()));
        assert_eq!(store.get_thread(&other_thread.id).unwrap().unwrap().led_by, None);

        // Negative case: cannot adopt using a foreign project's manager thread.
        assert!(store.adopt_unled_project_threads(&p, &other_thread.id).is_err());
    }
}
