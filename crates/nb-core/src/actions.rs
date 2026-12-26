//! The commands a project can run: which of them its owner agreed to, and how each went last.

use crate::store::Store;
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The last run of one action in one folder. Running it again replaces it, so whatever shows the action shows
/// how it is now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionRun {
    /// Also the name of its terminal tab.
    pub id: String,
    pub project_id: String,
    /// The thread whose separate copy it runs in. None in the project folder.
    pub thread_id: Option<String>,
    pub action: String,
    pub name: String,
    pub command: String,
    /// The checkout it runs in.
    pub root: String,
    pub status: RunStatus,
    pub exit_code: Option<i32>,
    /// Where its web server answers.
    pub url: Option<String>,
    /// The end of what it printed, once it has ended.
    pub output: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    /// The process and when the system says it started, to find what a crash of NB Code left running.
    pub process: Option<(u32, DateTime<Utc>)>,
    /// The agent of the thread knows how this ended.
    pub told: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// It has to run before the agent starts, and hasn't yet.
    Waiting,
    Running,
    Ok,
    Failed,
    Stopped,
    /// The person said to go on without it.
    Skipped,
}

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS agreed_commands (
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        digest TEXT NOT NULL,
        command TEXT NOT NULL,
        created_at TEXT NOT NULL,
        PRIMARY KEY (project_id, digest)
    );
    CREATE TABLE IF NOT EXISTS action_runs (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        thread_id TEXT REFERENCES threads(id) ON DELETE CASCADE,
        body TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS outside_copies (
        root TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE
    );
    -- `until` is NULL where whoever wrote the files may write to the project anyway.
    CREATE TABLE IF NOT EXISTS outside_commands_allowed (
        root TEXT PRIMARY KEY,
        until TEXT
    );";

impl Store {
    /// Remembers that the owner agreed to exactly this command. `digest` covers everything they were shown.
    pub fn agree_to_command(&self, project_id: &str, digest: &str, command: &str) -> Result<()> {
        self.connection().execute(
            "INSERT OR IGNORE INTO agreed_commands (project_id, digest, command, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![project_id, digest, command, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn agreed_to_command(&self, project_id: &str, digest: &str) -> Result<bool> {
        let find = "SELECT 1 FROM agreed_commands WHERE project_id = ?1 AND digest = ?2";
        Ok(self.connection().query_row(find, params![project_id, digest], |_| Ok(())).optional()?.is_some())
    }

    /// Remembers that someone who can't write to the repository wrote the files of this copy.
    pub fn mark_outside_copy(&self, project_id: &str, root: &str) -> Result<()> {
        self.mark_outside_copy_of(project_id, root, "")
    }

    /// The same, when it is known whose files they are, such as `pull request #42 by mona`.
    pub fn mark_outside_copy_of(&self, project_id: &str, root: &str, whose: &str) -> Result<()> {
        // First, so that it also holds when the database can't be written.
        let database = self.connection().path().filter(|path| !path.is_empty()).map(PathBuf::from);
        crate::outside::remember(database.as_deref(), [(root, whose)]);
        let project: Option<String> = self
            .connection()
            .query_row("SELECT workspace_root FROM projects WHERE id = ?1", params![project_id], |row| row.get(0))
            .optional()?;
        if let Some(project) = project {
            crate::outside::belongs_to(root.as_ref(), project.as_ref());
            if crate::outside::has_sandbox() && !crate::outside::is_strangers(project.as_ref()) {
                let _ = crate::git::own_repository::allow_usual_ways_if_new(project.as_ref());
            }
        }
        let mark = "INSERT INTO outside_copies (root, project_id, whose) VALUES (?1, ?2, ?3)
            ON CONFLICT(root) DO UPDATE SET whose = excluded.whose WHERE whose = ?4 OR whose = '' AND excluded.whose != ?4";
        let conn = self.connection();
        conn.execute(mark, params![root, project_id, whose, crate::outside::FROM_BOAT])?;
        conn.execute(
            "UPDATE outside_copies SET branch = COALESCE((SELECT branch FROM threads WHERE worktree_path = ?1 AND branch IS NOT NULL LIMIT 1), '')
             WHERE root = ?1 AND branch = ''",
            params![root],
        )?;
        Ok(())
    }

    pub(crate) fn remember_outside_copies(&self, database: Option<&Path>) -> Result<()> {
        let conn = self.connection();
        let find = "SELECT root, whose, workspace_root FROM outside_copies JOIN projects ON projects.id = project_id";
        let mut statement = conn.prepare(find)?;
        let copies: Vec<(String, String, String)> =
            statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
        crate::outside::remember(database, copies.iter().map(|(copy, whose, _)| (copy.as_str(), whose.as_str())));
        for (copy, _, project) in &copies {
            crate::outside::belongs_to(copy.as_ref(), project.as_ref());
        }
        Ok(())
    }

    /// Whose files are in a copy that was marked without noting that.
    pub fn learn_whose_copy(&self, root: &str, whose: &str) -> Result<()> {
        crate::outside::learn(root, whose);
        self.connection().execute("UPDATE outside_copies SET whose = ?2 WHERE root = ?1 AND whose = ''", params![root, whose])?;
        Ok(())
    }

    /// Files that someone outside wrote stay theirs in every copy of them.
    pub fn mark_copy_of(&self, project_id: &str, from: &str, root: &str) -> Result<()> {
        let (from, copy) = (std::path::Path::new(from), std::path::Path::new(root));
        let Some(whose) = crate::outside::noted(from) else { return Ok(()) };
        self.mark_outside_copy_of(project_id, root, &whose)?;
        crate::outside::has_files_of(copy, from)
    }

    /// Takes back what the owner agreed to in this copy, because other files came from outside since.
    pub fn outside_copy_has_changed(&self, root: &str) -> Result<()> {
        let change = "UPDATE outside_copies SET changed_at = ?2 WHERE root = ?1";
        self.connection().execute(change, params![root, chrono::Utc::now().to_rfc3339()])?;
        crate::outside::has_changed(std::path::Path::new(root))
    }

    /// When files last came from outside, if that is known.
    pub fn outside_copy_changed_at(&self, root: &str) -> Result<Option<String>> {
        let find = "SELECT changed_at FROM outside_copies WHERE root = ?1";
        Ok(self.connection().query_row(find, params![root], |row| row.get(0)).optional()?)
    }

    /// Their folders, and whose files are in each.
    pub fn outside_copies(&self) -> Result<Vec<(String, String)>> {
        let conn = self.connection();
        let mut statement = conn.prepare("SELECT root, whose FROM outside_copies")?;
        Ok(statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Copies from outside that used this branch, including ones whose chat or folder is gone.
    pub fn outside_copies_of_branch(&self, project_id: &str, branch: &str) -> Result<Vec<String>> {
        let conn = self.connection();
        let mut statement = conn.prepare("SELECT root FROM outside_copies WHERE project_id = ?1 AND branch = ?2")?;
        Ok(statement.query_map(params![project_id, branch], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn is_outside_copy(&self, root: &str) -> Result<bool> {
        let find = "SELECT 1 FROM outside_copies WHERE root = ?1";
        Ok(self.connection().query_row(find, params![root], |_| Ok(())).optional()?.is_some())
    }

    pub fn save_action_run(&self, run: &ActionRun) -> Result<()> {
        self.connection().execute(
            "INSERT INTO action_runs (id, project_id, thread_id, body) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET thread_id = excluded.thread_id, body = excluded.body",
            params![run.id, run.project_id, run.thread_id, serde_json::to_string(run)?],
        )?;
        Ok(())
    }

    /// Of one project or of all. One that another version wrote is left out.
    pub fn list_action_runs(&self, project_id: Option<&str>) -> Result<Vec<ActionRun>> {
        let conn = self.connection();
        let mut statement = conn.prepare("SELECT body FROM action_runs WHERE ?1 IS NULL OR project_id = ?1 ORDER BY rowid")?;
        let bodies = statement.query_map(params![project_id], |row| row.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(bodies.iter().filter_map(|body| serde_json::from_str(body).ok()).collect())
    }

    pub fn get_action_run(&self, id: &str) -> Result<Option<ActionRun>> {
        let find = "SELECT body FROM action_runs WHERE id = ?1";
        let body: Option<String> = self.connection().query_row(find, params![id], |row| row.get(0)).optional()?;
        Ok(body.and_then(|body| serde_json::from_str(&body).ok()))
    }

    /// Changes a stored run in one step. `None` when it's gone.
    pub fn edit_action_run(&self, id: &str, change: impl FnOnce(&mut ActionRun)) -> Result<Option<ActionRun>> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let body: Option<String> = tx.query_row("SELECT body FROM action_runs WHERE id = ?1", params![id], |row| row.get(0)).optional()?;
        let Some(body) = body else { return Ok(None) };
        let mut run: ActionRun = serde_json::from_str(&body)?;
        change(&mut run);
        tx.execute("UPDATE action_runs SET body = ?2 WHERE id = ?1", params![id, serde_json::to_string(&run)?])?;
        tx.commit()?;
        Ok(Some(run))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agreement_holds_for_one_project_and_exactly_one_command() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        store.agree_to_command(&thread.project_id, "a1", "npm ci").unwrap();
        store.agree_to_command(&thread.project_id, "a1", "npm ci").unwrap();
        assert!(store.agreed_to_command(&thread.project_id, "a1").unwrap());
        assert!(!store.agreed_to_command(&thread.project_id, "a2").unwrap());
        assert!(!store.agreed_to_command("another", "a1").unwrap());
    }

    #[test]
    fn a_run_is_replaced_by_the_next_and_goes_with_its_thread() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        let run = |id: &str, thread_id: Option<String>, status| ActionRun {
            id: id.into(),
            project_id: thread.project_id.clone(),
            thread_id,
            action: "test".into(),
            name: "Test".into(),
            command: "npm test".into(),
            root: "/tmp/p".into(),
            status,
            exit_code: None,
            url: None,
            output: String::new(),
            started_at: Utc::now(),
            ended_at: None,
            process: None,
            told: false,
        };
        store.save_action_run(&run("in-copy", Some(thread.id.clone()), RunStatus::Running)).unwrap();
        store.save_action_run(&run("in-project", None, RunStatus::Running)).unwrap();
        store.save_action_run(&run("in-copy", Some(thread.id.clone()), RunStatus::Failed)).unwrap();
        store.edit_action_run("in-project", |run| run.status = RunStatus::Ok).unwrap();
        let listed = store.list_action_runs(Some(&thread.project_id)).unwrap();
        assert_eq!(listed.iter().map(|run| run.status).collect::<Vec<_>>(), [RunStatus::Failed, RunStatus::Ok]);

        store.delete_thread(&thread.id).unwrap();
        assert!(store.get_action_run("in-copy").unwrap().is_none());
        assert!(store.edit_action_run("in-copy", |_| {}).unwrap().is_none());
        assert!(store.get_action_run("in-project").unwrap().is_some());
    }
}
