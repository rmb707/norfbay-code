//! A project owns its loops. A chat can disappear without taking the work with it.
use crate::store::Store;
use anyhow::{Result, ensure};
use rusqlite::{OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS project_loops (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL DEFAULT 0,
        active INTEGER NOT NULL,
        body TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS project_loops_by_project ON project_loops(project_id);
    CREATE INDEX IF NOT EXISTS project_loops_active ON project_loops(active) WHERE active = 1;
";

impl Store {
    pub fn active_loops(&self) -> Result<Vec<(String, String)>> {
        let conn = self.read_conn();
        let mut query = conn.prepare_cached("SELECT project_id,id FROM project_loops WHERE active=1 ORDER BY rowid")?;
        Ok(query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn project_loops<T: DeserializeOwned>(&self, project: &str) -> Result<Vec<T>> {
        let conn = self.read_conn();
        let mut query = conn.prepare_cached("SELECT body FROM project_loops WHERE project_id=?1 ORDER BY rowid DESC")?;
        query.query_map([project], |r| r.get::<_, String>(0))?.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    pub fn project_loop<T: DeserializeOwned>(&self, project: &str, id: &str) -> Result<Option<(i64, T)>> {
        let row: Option<(i64, String)> = self
            .read_conn()
            .query_row("SELECT revision,body FROM project_loops WHERE project_id=?1 AND id=?2", params![project, id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        row.map(|(v, json)| Ok((v, serde_json::from_str(&json)?))).transpose()
    }

    pub fn insert_loop(&self, project: &str, id: &str, body: &impl Serialize) -> Result<()> {
        self.connection().execute(
            "INSERT INTO project_loops(id,project_id,active,body) VALUES(?1,?2,0,?3)",
            params![id, project, serde_json::to_string(body)?],
        )?;
        Ok(())
    }

    /// Persist a worker reservation before launching it. A stale tick cannot undo a pause or a deletion.
    pub fn update_loop(&self, project: &str, id: &str, revision: i64, active: bool, body: &impl Serialize) -> Result<()> {
        let n = self.connection().execute(
            "UPDATE project_loops SET revision=revision+1,active=?4,body=?5 WHERE project_id=?1 AND id=?2 AND revision=?3",
            params![project, id, revision, active, serde_json::to_string(body)?],
        )?;
        ensure!(n == 1, "The loop changed. Refresh and try again.");
        Ok(())
    }

    pub fn delete_loop(&self, project: &str, id: &str, revision: i64) -> Result<()> {
        let n = self.connection().execute(
            "DELETE FROM project_loops WHERE project_id=?1 AND id=?2 AND revision=?3 AND active=0",
            params![project, id, revision],
        )?;
        ensure!(n == 1, "Stop the loop before deleting it.");
        Ok(())
    }
}
