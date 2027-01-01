//! Work that a provider refused for now and that goes on by itself later: a thread, or a helper. It is kept here so
//! that closing the app doesn't end the wait.
use crate::TimelineItem;
use crate::store::Store;
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS retries (
        id TEXT PRIMARY KEY,
        thread_id TEXT REFERENCES threads(id) ON DELETE CASCADE,
        lane_id TEXT REFERENCES subagent_lanes(id) ON DELETE CASCADE,
        at_ms INTEGER,
        body TEXT NOT NULL
    );
";

/// Whose work it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Whose {
    Thread(String),
    Helper(String),
}

impl Whose {
    pub fn id(&self) -> &str {
        let (Self::Thread(id) | Self::Helper(id)) = self;
        id
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Retry {
    pub whose: Whose,
    /// `None` while the next try is under way.
    pub at: Option<DateTime<Utc>>,
    pub why: RetryReason,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetryReason {
    /// Typed failure cause from `TurnFailure.cause` (e.g. `"rate_limit"`, `"usage_limit"`, `"network"`).
    pub cause: String,
    /// Why it was refused, in words for the person.
    pub reason: String,
    /// How often it was refused since it last ended well.
    pub refused: u32,
    /// How often in a row it was refused before it got anything done.
    pub in_a_row: u32,
    /// How often in a row the agent's program ended under it.
    pub cut_off: u32,
    /// Its program ended before the agent said or did anything, so it may never have got the message.
    pub unheard: bool,
    /// What the turn is about, in the words of the person.
    pub task: String,
    pub max_output_tokens: Option<u32>,
    /// The goal that waits with it.
    pub goal: Option<String>,
}

fn retry_from_row(row: &Row) -> rusqlite::Result<Retry> {
    let whose = match row.get::<_, Option<String>>(1)? {
        Some(lane_id) => Whose::Helper(lane_id),
        None => Whose::Thread(row.get(0)?),
    };
    let why = serde_json::from_str(&row.get::<_, String>(3)?).unwrap_or_default();
    Ok(Retry { whose, at: row.get::<_, Option<i64>>(2)?.and_then(DateTime::from_timestamp_millis), why })
}

impl Store {
    pub fn retry(&self, id: &str) -> Result<Option<Retry>> {
        let found = self
            .read_conn()
            .prepare_cached("SELECT id, lane_id, at_ms, body FROM retries WHERE id = ?1")?
            .query_row(params![id], retry_from_row);
        Ok(found.optional()?)
    }

    pub fn save_retry(&self, retry: &Retry) -> Result<()> {
        let (thread_id, lane_id) = match &retry.whose {
            Whose::Thread(id) => (Some(id), None),
            Whose::Helper(id) => (None, Some(id)),
        };
        self.connection().execute(
            "INSERT INTO retries (id, thread_id, lane_id, at_ms, body) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET at_ms = excluded.at_ms, body = excluded.body",
            params![retry.whose.id(), thread_id, lane_id, retry.at.map(|at| at.timestamp_millis()), serde_json::to_string(&retry.why)?],
        )?;
        Ok(())
    }

    /// Those that wait, the next one first.
    pub fn waiting_retries(&self) -> Result<Vec<Retry>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached("SELECT id, lane_id, at_ms, body FROM retries WHERE at_ms IS NOT NULL ORDER BY at_ms, id")?;
        let waiting = stmt.query_map([], retry_from_row)?.collect::<rusqlite::Result<_>>()?;
        Ok(waiting)
    }

    /// Ends the wait because the next try starts. `false` when it no longer waited, so nobody may start it.
    pub fn begin_retry(&self, id: &str) -> Result<bool> {
        Ok(self.connection().execute("UPDATE retries SET at_ms = NULL WHERE id = ?1 AND at_ms IS NOT NULL", params![id])? > 0)
    }

    /// `false` when there was none.
    pub fn forget_retry(&self, id: &str) -> Result<bool> {
        Ok(self.connection().execute("DELETE FROM retries WHERE id = ?1", params![id])? > 0)
    }

    /// After a backup took the place of the chats, none of what waited in it goes on unasked.
    pub fn forget_all_retries(&self) -> Result<()> {
        let conn = self.connection();
        conn.execute(
            "UPDATE subagent_lanes SET status = 'failed', activity_detail = 'It stopped waiting for another try.'
             WHERE status = 'queued' AND id IN (SELECT lane_id FROM retries)",
            [],
        )?;
        conn.execute("DELETE FROM retries", [])?;
        Ok(())
    }

    /// Lets a helper wait instead of ending, and saves what it said until then in the same step: whoever sees that it
    /// waits finds that too. `false` when it was stopped meanwhile, and then nothing is saved.
    pub fn lane_waits(&self, lane_id: &str, activity: &str, said: &[TimelineItem]) -> Result<bool> {
        let mut stopped = false;
        let saved = self.append_with(said, |tx| {
            let waits = tx.execute(
                "UPDATE subagent_lanes SET status = 'queued', activity_detail = ?2, updated_at = ?3 WHERE id = ?1 AND status = 'running'",
                params![lane_id, activity, Utc::now().to_rfc3339()],
            )?;
            stopped = waits == 0;
            anyhow::ensure!(!stopped, "the helper was stopped meanwhile");
            Ok(())
        });
        if stopped { Ok(false) } else { saved.map(|()| true) }
    }

    /// Takes a message out of the conversation, with the snapshot of the files made for it. A try that was refused
    /// before the agent did anything leaves no trace.
    pub fn take_out_message(&self, id: &str) -> Result<()> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM turn_checkpoints WHERE timeline_item_id = ?1", params![id])?;
        tx.execute("DELETE FROM timeline_items WHERE id = ?1", params![id])?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_try_starts_once_and_the_next_one_first() {
        let store = Store::open_in_memory().unwrap();
        // Whose they are is not what is tested here.
        store.connection().execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        let retry = |whose, at: Option<i64>| Retry {
            whose,
            at: at.and_then(DateTime::from_timestamp_millis),
            why: RetryReason { reason: "Busy.".into(), refused: 2, ..Default::default() },
        };
        let late = retry(Whose::Thread("late".into()), Some(9_000));
        let soon = retry(Whose::Helper("soon".into()), Some(1_000));
        for one in [&late, &soon, &retry(Whose::Thread("runs".into()), None)] {
            store.save_retry(one).unwrap();
        }
        assert_eq!(store.waiting_retries().unwrap(), [soon, late]);

        assert!(store.begin_retry("soon").unwrap());
        assert!(!store.begin_retry("soon").unwrap(), "it was started already");
        assert_eq!(store.retry("soon").unwrap().unwrap().why.refused, 2, "how often it was refused stays known");
        assert!(store.forget_retry("late").unwrap());
        assert!(!store.begin_retry("late").unwrap(), "it was stopped");
        assert!(store.waiting_retries().unwrap().is_empty());
    }
}
