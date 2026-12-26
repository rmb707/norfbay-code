//! Which pull requests belong to a thread, and what NB Code keeps an eye on for it.

use crate::store::Store;
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PullRequestLink {
    pub thread_id: String,
    /// Its page, such as `https://github.com/owner/repo/pull/42`. Names it everywhere in NB Code.
    pub url: String,
    pub number: u64,
    pub title: String,
    /// The state in one word, as it was last read: `draft`, `running`, `failed`, `ready` and so on.
    pub status: String,
    /// Who opened it, when its commits come from a fork.
    #[serde(default)]
    pub fork_by: Option<String>,
    #[serde(default)]
    pub watch: Option<PullRequestWatch>,
    pub created_at: DateTime<Utc>,
}

/// What the agent was already told, so that it's told only once, also after a restart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PullRequestWatch {
    pub since: DateTime<Utc>,
    /// The commit `told_checks` and `told_conflict` are about.
    #[serde(default)]
    pub head: String,
    #[serde(default)]
    pub told_checks: Vec<String>,
    #[serde(default)]
    pub told_conflict: bool,
    /// Comments up to this moment are known. Several can share it, so those are listed.
    pub comments_until: DateTime<Utc>,
    #[serde(default)]
    pub comments_at_until: Vec<String>,
    /// How often the agent was woken.
    #[serde(default)]
    pub wakes: u32,
    /// Reads in a row that the host refused.
    #[serde(default)]
    pub refusals: u32,
    /// Why it can't be checked right now.
    #[serde(default)]
    pub problem: Option<String>,
    /// Set when the person asked to merge it as soon as nothing is missing.
    #[serde(default)]
    pub merge: Option<MergeOrder>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeOrder {
    /// `merge`, `squash` or `rebase`.
    pub method: String,
    /// The commit the person had seen.
    pub head: String,
}

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS thread_pull_requests (
        thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        url TEXT NOT NULL,
        body TEXT NOT NULL,
        created_at TEXT NOT NULL,
        PRIMARY KEY (thread_id, url)
    );
    CREATE TABLE IF NOT EXISTS code_host_accounts (
        repository TEXT PRIMARY KEY,
        login TEXT NOT NULL
    );";

impl Store {
    /// Newest first, of one thread or of all.
    pub fn list_pull_requests(&self, thread_id: Option<&str>) -> Result<Vec<PullRequestLink>> {
        let conn = self.connection();
        let mut statement =
            conn.prepare("SELECT body FROM thread_pull_requests WHERE ?1 IS NULL OR thread_id = ?1 ORDER BY created_at DESC, rowid DESC")?;
        let bodies = statement.query_map(params![thread_id], |row| row.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        // One that a newer version wrote must not hide the others.
        Ok(bodies.iter().filter_map(|body| serde_json::from_str(body).ok()).collect())
    }

    pub fn save_pull_request(&self, link: &PullRequestLink) -> Result<()> {
        self.connection().execute(
            "INSERT INTO thread_pull_requests (thread_id, url, body, created_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(thread_id, url) DO UPDATE SET body = excluded.body",
            params![link.thread_id, link.url, serde_json::to_string(link)?, link.created_at.to_rfc3339()],
        )?;
        Ok(())
    }

    /// Changes a stored link in one step, so an answer that arrives late can't undo what someone chose
    /// meanwhile. `None` when it's gone.
    pub fn edit_pull_request(
        &self,
        thread_id: &str,
        url: &str,
        change: impl FnOnce(&mut PullRequestLink),
    ) -> Result<Option<PullRequestLink>> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let key = params![thread_id, url];
        let body: Option<String> =
            tx.query_row("SELECT body FROM thread_pull_requests WHERE thread_id = ?1 AND url = ?2", key, |row| row.get(0)).optional()?;
        let Some(body) = body else { return Ok(None) };
        let mut link: PullRequestLink = serde_json::from_str(&body)?;
        change(&mut link);
        tx.execute(
            "UPDATE thread_pull_requests SET body = ?3 WHERE thread_id = ?1 AND url = ?2",
            params![thread_id, url, serde_json::to_string(&link)?],
        )?;
        tx.commit()?;
        Ok(Some(link))
    }

    pub fn remove_pull_request(&self, thread_id: &str, url: &str) -> Result<bool> {
        let key = params![thread_id, url];
        Ok(self.connection().execute("DELETE FROM thread_pull_requests WHERE thread_id = ?1 AND url = ?2", key)? > 0)
    }

    /// The account to use for a repository such as `github.com/owner/repo`, when one was chosen.
    pub fn code_host_account(&self, repository: &str) -> Result<Option<String>> {
        let find = "SELECT login FROM code_host_accounts WHERE repository = ?1";
        Ok(self.connection().query_row(find, params![repository], |row| row.get(0)).optional()?)
    }

    pub fn set_code_host_account(&self, repository: &str, login: &str) -> Result<()> {
        self.connection().execute(
            "INSERT INTO code_host_accounts (repository, login) VALUES (?1, ?2)
             ON CONFLICT(repository) DO UPDATE SET login = excluded.login",
            params![repository, login],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(thread_id: &str, number: u64) -> PullRequestLink {
        PullRequestLink {
            thread_id: thread_id.into(),
            url: format!("https://github.com/o/r/pull/{number}"),
            number,
            title: "T".into(),
            status: "draft".into(),
            fork_by: None,
            watch: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn links_are_kept_per_thread_and_go_with_it() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        store.save_pull_request(&link(&thread.id, 1)).unwrap();
        store.save_pull_request(&link(&thread.id, 2)).unwrap();
        store.save_pull_request(&PullRequestLink { status: "ready".into(), ..link(&thread.id, 1) }).unwrap();
        let saved = store.list_pull_requests(Some(&thread.id)).unwrap();
        assert_eq!(saved.iter().map(|l| (l.number, l.status.as_str())).collect::<Vec<_>>(), [(2, "draft"), (1, "ready")]);
        assert!(store.list_pull_requests(Some("another")).unwrap().is_empty());

        assert!(store.remove_pull_request(&thread.id, &link("", 2).url).unwrap());
        store.delete_thread(&thread.id).unwrap();
        assert!(store.list_pull_requests(None).unwrap().is_empty());
    }

    #[test]
    fn an_edit_changes_what_is_stored_now_and_never_brings_a_removed_link_back() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        let first = link(&thread.id, 1);
        store.save_pull_request(&first).unwrap();
        store.edit_pull_request(&thread.id, &first.url, |l| l.status = "failed".into()).unwrap();
        let edited = store.edit_pull_request(&thread.id, &first.url, |l| l.title = "New".into()).unwrap().unwrap();
        assert_eq!((edited.title.as_str(), edited.status.as_str()), ("New", "failed"));

        store.remove_pull_request(&thread.id, &first.url).unwrap();
        assert!(store.edit_pull_request(&thread.id, &first.url, |_| {}).unwrap().is_none());
        assert!(store.list_pull_requests(None).unwrap().is_empty());
    }

    #[test]
    fn one_account_is_remembered_per_repository() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.code_host_account("github.com/o/r").unwrap(), None);
        store.set_code_host_account("github.com/o/r", "mona").unwrap();
        store.set_code_host_account("github.com/o/r", "work").unwrap();
        assert_eq!(store.code_host_account("github.com/o/r").unwrap().as_deref(), Some("work"));
    }
}
