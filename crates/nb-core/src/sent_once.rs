//! A message that arrives twice is taken once. On a bad connection the answer can get lost on its way back, and then
//! the app sends the message again under the same name.
use crate::store::Store;
use anyhow::Result;
use chrono::Utc;
use rusqlite::{OptionalExtension, params};

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS sent_once (
        name TEXT PRIMARY KEY,
        at_ms INTEGER NOT NULL,
        status INTEGER
    );
";

/// Nobody sends a message again that late.
const KEPT_FOR_MS: i64 = 14 * 24 * 60 * 60 * 1000;

#[derive(Debug, PartialEq, Eq)]
pub enum Sent {
    /// It is new, and from now on whoever asked has it.
    New,
    /// It began at this time and has no answer yet. Below zero it broke off.
    Begun(i64),
    Answered(u16),
}

impl Store {
    pub fn send_once(&self, name: &str) -> Result<Sent> {
        let conn = self.connection();
        let now = Utc::now().timestamp_millis();
        if conn.execute("INSERT OR IGNORE INTO sent_once (name, at_ms) VALUES (?1, ?2)", params![name, now])? > 0 {
            conn.execute("DELETE FROM sent_once WHERE abs(at_ms) < ?1", params![now - KEPT_FOR_MS])?;
            return Ok(Sent::New);
        }
        let known: Option<(i64, Option<u16>)> = conn
            .query_row("SELECT at_ms, status FROM sent_once WHERE name = ?1", params![name], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(match known {
            Some((_, Some(status))) => Sent::Answered(status),
            Some((at, None)) => Sent::Begun(at),
            None => Sent::Begun(now), // It was refused in this moment.
        })
    }

    /// It was taken. What it said is in the thread, and only there: deleting the thread deletes all of it.
    pub fn sent_once_answer(&self, name: &str, status: u16) -> Result<()> {
        self.connection().execute("UPDATE sent_once SET status = ?2 WHERE name = ?1", params![name, status])?;
        Ok(())
    }

    /// Whatever took it broke off, so nobody will answer.
    pub fn sent_once_broke_off(&self, name: &str) -> Result<()> {
        self.connection().execute("UPDATE sent_once SET at_ms = -abs(at_ms) WHERE name = ?1 AND status IS NULL", params![name])?;
        Ok(())
    }

    /// It was refused, so it can be sent again.
    pub fn forget_sent_once(&self, name: &str) -> Result<()> {
        self.connection().execute("DELETE FROM sent_once WHERE name = ?1", params![name])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_new_only_once() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.send_once("a").unwrap(), Sent::New);
        assert!(matches!(store.send_once("a").unwrap(), Sent::Begun(at) if at > 0));
        store.sent_once_broke_off("a").unwrap();
        assert_eq!(store.send_once("b").unwrap(), Sent::New);
        assert!(matches!(store.send_once("a").unwrap(), Sent::Begun(at) if at < 0), "others that arrive don't make it new");
        store.sent_once_answer("a", 202).unwrap();
        store.sent_once_broke_off("a").unwrap();
        assert_eq!(store.send_once("a").unwrap(), Sent::Answered(202));
        store.forget_sent_once("a").unwrap();
        assert_eq!(store.send_once("a").unwrap(), Sent::New);

        store.connection().execute("UPDATE sent_once SET at_ms = 1", []).unwrap();
        assert_eq!(store.send_once("c").unwrap(), Sent::New);
        assert_eq!(store.send_once("a").unwrap(), Sent::New, "the old ones are gone");
    }
}
