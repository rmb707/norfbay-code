//! What happened that automations wait for. Each event is written down once under its own key and marked as
//! started before the run is, so no crash, restart or repeated message makes it start twice.

use crate::store::Store;
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::HashSet;

/// While this many wait, no more are written down. Whoever looks finds them again later.
pub const MOST_WAITING: usize = 20;
/// Kept per automation, to know what came before. A pull request can stay open while thousands of others change.
const KEPT_KEYS: i64 = 20_000;
/// Kept with what they say, to do their run again.
const KEPT_BODIES: i64 = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationEvent {
    /// The same for the same happening, however often NB Code hears of it.
    pub key: String,
    pub at: DateTime<Utc>,
    /// Why the run starts, for people.
    pub why: String,
    /// What the agent reads about it.
    pub text: String,
    /// The address of the pull request it is about.
    pub pull_request: Option<String>,
}

/// What one look found.
#[derive(Debug, Default)]
pub struct News {
    pub events: Vec<AutomationEvent>,
    /// Keys of what doesn't start anything, because it was there before.
    pub known: Vec<String>,
}

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS automation_events (
        automation_id TEXT NOT NULL REFERENCES automations(id) ON DELETE CASCADE,
        key TEXT NOT NULL,
        status TEXT NOT NULL,
        body TEXT,
        started_at TEXT,
        PRIMARY KEY (automation_id, key)
    );
    CREATE TABLE IF NOT EXISTS automation_watches (
        automation_id TEXT PRIMARY KEY REFERENCES automations(id) ON DELETE CASCADE,
        body TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS automation_addresses (
        automation_id TEXT PRIMARY KEY REFERENCES automations(id) ON DELETE CASCADE,
        token TEXT NOT NULL UNIQUE,
        secret TEXT NOT NULL
    );";

impl Store {
    /// Writes down what a look found, together with what the next look compares with. Returns how many events weren't,
    /// because too many wait already. The next look then compares with the same as this one.
    pub fn hear(&self, automation_id: &str, news: &News, watch: Option<&impl Serialize>) -> Result<usize> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let add = "INSERT OR IGNORE INTO automation_events (automation_id, key, status, body) VALUES (?1, ?2, ?3, ?4)";
        for key in &news.known {
            tx.execute(add, params![automation_id, key, "known", None::<String>])?;
        }
        let mut left_out = 0;
        for event in &news.events {
            let count = "SELECT COUNT(*) FILTER (WHERE status = 'waiting'), COUNT(*) FILTER (WHERE key = ?2)
                         FROM automation_events WHERE automation_id = ?1";
            let (waiting, written): (i64, i64) =
                tx.query_row(count, params![automation_id, event.key], |row| Ok((row.get(0)?, row.get(1)?)))?;
            if written > 0 {
                continue;
            }
            if waiting as usize >= MOST_WAITING {
                left_out += 1;
                continue;
            }
            tx.execute(add, params![automation_id, event.key, "waiting", serde_json::to_string(event)?])?;
        }
        if let Some(watch) = watch.filter(|_| left_out == 0) {
            tx.execute(
                "INSERT INTO automation_watches (automation_id, body) VALUES (?1, ?2) ON CONFLICT(automation_id) DO UPDATE SET body = excluded.body",
                params![automation_id, serde_json::to_string(watch)?],
            )?;
        }
        for (forget, kept) in [("DELETE FROM automation_events", KEPT_KEYS), ("UPDATE automation_events SET body = NULL", KEPT_BODIES)] {
            let older = "WHERE automation_id = ?1 AND status != 'waiting' AND rowid NOT IN
                 (SELECT rowid FROM automation_events WHERE automation_id = ?1 ORDER BY rowid DESC LIMIT ?2)";
            tx.execute(&format!("{forget} {older}"), params![automation_id, kept])?;
        }
        tx.commit()?;
        Ok(left_out)
    }

    /// Takes the event that waits longest. From here on it has started, whatever happens next.
    pub fn take_event(&self, automation_id: &str) -> Result<Option<AutomationEvent>> {
        let taken = self
            .connection()
            .query_row(
                "UPDATE automation_events SET status = 'started', started_at = ?2 WHERE rowid =
                 (SELECT rowid FROM automation_events WHERE automation_id = ?1 AND status = 'waiting' ORDER BY rowid LIMIT 1)
                 RETURNING body",
                params![automation_id, Utc::now().to_rfc3339()],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(taken.map(|body| serde_json::from_str(&body)).transpose()?)
    }

    pub fn automation_event(&self, automation_id: &str, key: &str) -> Result<Option<AutomationEvent>> {
        let find = "SELECT body FROM automation_events WHERE automation_id = ?1 AND key = ?2";
        let body: Option<Option<String>> = self.connection().query_row(find, params![automation_id, key], |row| row.get(0)).optional()?;
        Ok(body.flatten().map(|body| serde_json::from_str(&body)).transpose()?)
    }

    pub fn known_events(&self, automation_id: &str) -> Result<HashSet<String>> {
        let conn = self.connection();
        let mut statement = conn.prepare("SELECT key FROM automation_events WHERE automation_id = ?1")?;
        Ok(statement.query_map(params![automation_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn waiting_events(&self, automation_id: &str) -> Result<usize> {
        let count = "SELECT COUNT(*) FROM automation_events WHERE automation_id = ?1 AND status = 'waiting'";
        Ok(self.connection().query_row(count, params![automation_id], |row| row.get::<_, i64>(0))? as usize)
    }

    pub fn events_started_since(&self, automation_id: &str, since: DateTime<Utc>) -> Result<usize> {
        let count = "SELECT COUNT(*) FROM automation_events WHERE automation_id = ?1 AND started_at > ?2";
        Ok(self.connection().query_row(count, params![automation_id, since.to_rfc3339()], |row| row.get::<_, i64>(0))? as usize)
    }

    /// What the last look saw. None before the first, and when it was of another kind.
    pub fn automation_watch<T: DeserializeOwned>(&self, automation_id: &str) -> Result<Option<T>> {
        let find = "SELECT body FROM automation_watches WHERE automation_id = ?1";
        let body: Option<String> = self.connection().query_row(find, params![automation_id], |row| row.get(0)).optional()?;
        Ok(body.and_then(|body| serde_json::from_str(&body).ok()))
    }

    /// It was turned off or waits for something else now: what happens until it looks again doesn't count.
    pub fn forget_watch(&self, automation_id: &str) -> Result<()> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM automation_watches WHERE automation_id = ?1", params![automation_id])?;
        tx.execute(
            "UPDATE automation_events SET status = 'left_out' WHERE automation_id = ?1 AND status = 'waiting'",
            params![automation_id],
        )?;
        Ok(tx.commit()?)
    }

    /// The secret end of its address and what senders sign with.
    pub fn automation_address(&self, automation_id: &str) -> Result<Option<(String, String)>> {
        let find = "SELECT token, secret FROM automation_addresses WHERE automation_id = ?1";
        Ok(self.connection().query_row(find, params![automation_id], |row| Ok((row.get(0)?, row.get(1)?))).optional()?)
    }

    pub fn set_automation_address(&self, automation_id: &str, token: &str, secret: &str) -> Result<()> {
        self.connection().execute(
            "INSERT INTO automation_addresses (automation_id, token, secret) VALUES (?1, ?2, ?3)
             ON CONFLICT(automation_id) DO UPDATE SET token = excluded.token, secret = excluded.secret",
            params![automation_id, token, secret],
        )?;
        Ok(())
    }

    /// The automation at an address, and its secret.
    pub fn automation_at(&self, token: &str) -> Result<Option<(String, String)>> {
        let find = "SELECT automation_id, secret FROM automation_addresses WHERE token = ?1";
        Ok(self.connection().query_row(find, params![token], |row| Ok((row.get(0)?, row.get(1)?))).optional()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(key: &str) -> AutomationEvent {
        AutomationEvent { key: key.into(), at: Utc::now(), why: format!("because of {key}"), text: String::new(), pull_request: None }
    }

    fn store() -> Store {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        let add = "INSERT INTO automations (id, project_id, body, created_at) VALUES ('a', ?1, '{}', '2026')";
        store.connection().execute(add, params![thread.project_id]).unwrap();
        store
    }

    #[test]
    fn an_event_starts_once_however_often_it_is_heard_of() {
        let store = store();
        let hear = |keys: &[&str], known: &[&str]| {
            let news =
                News { events: keys.iter().map(|key| event(key)).collect(), known: known.iter().map(|key| key.to_string()).collect() };
            store.hear("a", &news, None::<&()>).unwrap()
        };
        hear(&["one", "two", "old"], &["old"]);
        hear(&["one"], &[]);
        let took = || store.take_event("a").unwrap().map(|event| event.key);
        assert_eq!(took().as_deref(), Some("one"));
        hear(&["one"], &[]);
        assert_eq!((took().as_deref(), took()), (Some("two"), None));
        assert_eq!(store.events_started_since("a", Utc::now() - chrono::Duration::hours(1)).unwrap(), 2);
        assert_eq!(store.automation_event("a", "one").unwrap().unwrap().why, "because of one");
    }

    #[test]
    fn too_many_at_once_come_again_and_turning_it_off_forgets_what_waits() {
        let store = store();
        let hear = |watch: i32| {
            let events = (0..25).map(|n| event(&n.to_string())).collect();
            store.hear("a", &News { events, known: vec![] }, Some(&watch)).unwrap()
        };
        assert_eq!(hear(7), 5);
        assert_eq!(
            (store.waiting_events("a").unwrap(), store.automation_watch::<i32>("a").unwrap()),
            (20, None),
            "the next look finds the same again"
        );
        for _ in 0..5 {
            store.take_event("a").unwrap().unwrap();
        }
        assert_eq!((hear(8), store.waiting_events("a").unwrap()), (0, 20));
        let keys: Vec<String> = std::iter::from_fn(|| store.take_event("a").unwrap()).map(|event| event.key).collect();
        assert_eq!(keys, (5..25).map(|n| n.to_string()).collect::<Vec<_>>());
        assert_eq!(store.automation_watch("a").unwrap(), Some(8));
        store.hear("a", &News { events: vec![event("last")], known: vec![] }, None::<&()>).unwrap();
        store.forget_watch("a").unwrap();
        assert_eq!((store.take_event("a").unwrap(), store.automation_watch::<i32>("a").unwrap()), (None, None));
    }

    #[test]
    fn what_is_written_down_already_isnt_left_out_when_many_wait() {
        let store = store();
        let hear = |keys: std::ops::Range<i32>, watch: i32| {
            let events = keys.map(|n| event(&n.to_string())).collect();
            store.hear("a", &News { events, known: vec![] }, Some(&watch)).unwrap()
        };
        assert_eq!(hear(0..20, 1), 0);
        // All of them wait, or one of them started already: either way there is nothing new in this look.
        assert_eq!((hear(0..20, 2), store.automation_watch("a").unwrap()), (0, Some(2)));
        store.take_event("a").unwrap().unwrap();
        assert_eq!(hear(0..21, 3), 0);
        assert_eq!((hear(0..21, 4), store.automation_watch("a").unwrap()), (0, Some(4)));
        assert_eq!((hear(0..22, 5), store.automation_watch("a").unwrap()), (1, Some(4)), "only the new one is left out");
    }

    #[test]
    fn what_came_before_is_known_for_long_and_its_text_isnt_kept() {
        let store = store();
        store.hear("a", &News { events: vec![event("opened")], known: vec![] }, None::<&()>).unwrap();
        store.take_event("a").unwrap();
        let known = (0..3_000).map(|n| format!("commit {n}")).collect();
        store.hear("a", &News { events: vec![], known }, None::<&()>).unwrap();
        assert_eq!(store.automation_event("a", "opened").unwrap(), None);
        store.hear("a", &News { events: vec![event("opened")], known: vec![] }, None::<&()>).unwrap();
        assert_eq!(store.take_event("a").unwrap(), None, "it doesn't start again");
    }

    #[test]
    fn an_address_belongs_to_one_automation_until_it_is_renewed() {
        let store = store();
        store.set_automation_address("a", "old", "s1").unwrap();
        store.set_automation_address("a", "new", "s2").unwrap();
        assert_eq!(store.automation_at("old").unwrap(), None);
        assert_eq!(store.automation_at("new").unwrap(), Some(("a".into(), "s2".into())));
        store.delete_automation("a").unwrap();
        assert_eq!(store.automation_at("new").unwrap(), None);
    }
}
