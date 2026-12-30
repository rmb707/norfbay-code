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
    /// One query for the sidebar, regardless of how many projects are open.
    /// Keep task reports, commands and chat history out of navigation.
    pub fn loop_summaries(&self) -> Result<Vec<serde_json::Value>> {
        let conn = self.read_conn();
        let mut query = conn.prepare_cached(
            "SELECT b.id,b.project_id,substr(b.body ->> 'goal',1,120), b.body ->> 'status', b.body ->> 'next_at',
                    count(*),sum(t.value ->> 'status' = 'done'),sum(t.value ->> 'status' = 'running'),
                    sum(t.value ->> 'status' IN ('blocked','review','approval')),sum(t.value ->> 'status' = 'queued')
             FROM project_loops b JOIN json_each(b.body,'$.tasks') t
             GROUP BY b.id ORDER BY b.rowid DESC",
        )?;
        let rows = query.query_map([], |r| {
            Ok(serde_json::json!({
                "id":r.get::<_,String>(0)?, "project_id":r.get::<_,String>(1)?,
                "goal":r.get::<_,String>(2)?, "status":r.get::<_,String>(3)?, "next_at":r.get::<_,Option<String>>(4)?,
                "total":r.get::<_,i64>(5)?, "done":r.get::<_,i64>(6)?, "running":r.get::<_,i64>(7)?, "attention":r.get::<_,i64>(8)?, "queued":r.get::<_,i64>(9)?
            }))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Find unfinished boards with a newer worker receipt, including ones waiting for a decision.
    pub fn loops_with_followups(&self) -> Result<Vec<(String, String)>> {
        let conn = self.read_conn();
        let mut query = conn.prepare_cached(
            "SELECT DISTINCT b.project_id,b.id FROM project_loops b JOIN json_each(b.body,'$.tasks') t
             JOIN subagent_lanes l ON l.id = t.value ->> 'lane_id' AND l.project_id = b.project_id
             WHERE b.body ->> 'status' IN ('running','blocked','paused','budget','scheduled')
             AND t.value ->> 'status' = 'done' AND t.value ->> 'command' = '' AND l.status = 'completed'
             AND (l.updated_at != (t.value ->> 'checked_at') OR instr(t.value ->> 'evidence','stopped here, because this step was not allowed or did not work.') > 0)",
        )?;
        Ok(query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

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

impl Store {
    /// Link all approved leads or none. The same master must not drive two live copies of a plan.
    pub fn accept_loop_handoffs(&self, plans: &[serde_json::Value]) -> Result<()> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        for plan in plans {
            let project = plan["project_id"].as_str().ok_or_else(|| anyhow::anyhow!("Missing project"))?;
            let id = plan["id"].as_str().ok_or_else(|| anyhow::anyhow!("Missing loop"))?;
            let sources = plan["sources"].as_array().ok_or_else(|| anyhow::anyhow!("Missing leads"))?;
            ensure!(!sources.is_empty(), "Choose a project lead.");
            for source in sources {
                let thread = source["id"].as_str().ok_or_else(|| anyhow::anyhow!("Missing thread"))?;
                let present: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1 AND project_id=?2 AND status!='archived' AND title=?3)",
                    params![thread, project, source["title"].as_str()],
                    |r| r.get(0),
                )?;
                ensure!(present, "A source thread changed during review. Check it again.");
                let linked: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM project_loops b, json_each(b.body,'$.sources') s
                    WHERE json_extract(s.value,'$.id')=?1 AND json_extract(b.body,'$.status') NOT IN ('stopped','completed'))",
                    [thread],
                    |r| r.get(0),
                )?;
                ensure!(!linked, "A source already has an unfinished loop. Open it from the project.");
            }
            tx.execute(
                "INSERT INTO project_loops(id,project_id,active,body) VALUES(?1,?2,?3,?4)",
                params![id, project, plan["status"] == "running", serde_json::to_string(plan)?],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

impl Store {
    /// The owner approved this exact group of revisions. A competing pause, retry,
    /// change of project or deletion invalidates the entire proposal.
    pub fn apply_loop_repairs<T: Serialize>(&self, updates: &[(String, String, i64, T)]) -> Result<()> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        for (project, id, revision, board) in updates {
            let changed = tx.execute(
                "UPDATE project_loops SET body=?4,active=1,revision=revision+1 WHERE project_id=?1 AND id=?2 AND revision=?3 AND active=0",
                params![project, id, revision, serde_json::to_string(board)?],
            )?;
            ensure!(changed == 1, "The plan changed before approval. No repairs started.");
        }
        tx.commit()?;
        Ok(())
    }
}
