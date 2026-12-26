//! Messages put aside: unsent drafts with their files and quotes, kept for every device of this
//! server until someone brings them back.

use crate::domain::new_id;
use crate::store::Store;
use anyhow::{Result, bail};
use chrono::Utc;
use rusqlite::params;
use serde::Serialize;
use serde_json::Value;

const MOST_DRAFTS: i64 = 100;
const MAX_DRAFT_BYTES: usize = 4_000_000;

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS stashed_drafts (
        id TEXT PRIMARY KEY,
        thread_id TEXT,
        draft TEXT NOT NULL,
        created_at TEXT NOT NULL
    );
";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StashedDraft {
    pub id: String,
    /// Where it was written. The thread can be gone by now.
    pub thread_title: Option<String>,
    /// What the message box held, as the interface saved it.
    pub draft: Value,
    pub created_at: String,
}

impl Store {
    /// Nothing is ever dropped to make room: a full list refuses the new draft, which then stays in its box.
    pub fn stash_draft(&self, thread_id: Option<&str>, draft: &Value) -> Result<String> {
        let body = draft.to_string();
        if body.len() > MAX_DRAFT_BYTES {
            bail!("This message is too long to put aside. Attach its long parts as files.");
        }
        let conn = self.connection();
        let kept: i64 = conn.query_row("SELECT COUNT(*) FROM stashed_drafts", [], |r| r.get(0))?;
        if kept >= MOST_DRAFTS {
            bail!("{MOST_DRAFTS} messages are put aside already. Bring some back or delete them first.");
        }
        let id = new_id("stash");
        conn.execute(
            "INSERT INTO stashed_drafts (id, thread_id, draft, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![id, thread_id, body, Utc::now().to_rfc3339()],
        )?;
        Ok(id)
    }

    /// Newest first.
    pub fn list_stashed_drafts(&self) -> Result<Vec<StashedDraft>> {
        let conn = self.connection();
        let mut stmt = conn.prepare(
            "SELECT s.id, t.title, s.draft, s.created_at FROM stashed_drafts s
             LEFT JOIN threads t ON t.id = s.thread_id ORDER BY s.created_at DESC, s.rowid DESC",
        )?;
        let mut rows = stmt.query([])?;
        let mut drafts = Vec::new();
        while let Some(row) = rows.next()? {
            let draft: String = row.get(2)?;
            drafts.push(StashedDraft {
                id: row.get(0)?,
                thread_title: row.get(1)?,
                draft: serde_json::from_str(&draft)?,
                created_at: row.get(3)?,
            });
        }
        Ok(drafts)
    }

    /// `false` when another window was quicker.
    pub fn delete_stashed_draft(&self, id: &str) -> Result<bool> {
        Ok(self.connection().execute("DELETE FROM stashed_drafts WHERE id = ?1", params![id])? > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn drafts_come_back_whole_and_newest_first() {
        let store = Store::open_in_memory().unwrap();
        let first = json!({ "text": "Fix the header ü", "attachments": [{ "path": "/tmp/a.png" }], "quotes": [] });
        let old = store.stash_draft(None, &first).unwrap();
        let new = store.stash_draft(Some("a thread that is gone"), &json!({ "text": "second" })).unwrap();
        let kept = store.list_stashed_drafts().unwrap();
        assert_eq!(kept.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), [new.as_str(), old.as_str()]);
        assert_eq!((&kept[1].draft, &kept[0].thread_title), (&first, &None));
        assert!(store.delete_stashed_draft(&new).unwrap());
        assert!(!store.delete_stashed_draft(&new).unwrap(), "somebody else took it");
        assert_eq!(store.list_stashed_drafts().unwrap().len(), 1);
    }

    #[test]
    fn a_full_list_refuses_instead_of_forgetting() {
        let store = Store::open_in_memory().unwrap();
        for n in 0..MOST_DRAFTS {
            store.stash_draft(None, &json!({ "text": n })).unwrap();
        }
        let refused = store.stash_draft(None, &json!({ "text": "one more" })).unwrap_err();
        assert!(refused.to_string().contains("100 messages"), "{refused}");
        assert_eq!(store.list_stashed_drafts().unwrap().len(), 100);
        let huge = store.stash_draft(None, &json!({ "text": "x".repeat(MAX_DRAFT_BYTES) })).unwrap_err();
        assert!(huge.to_string().contains("too long"), "{huge}");
    }
}
