//! A goal keeps a thread's agent working, turn after turn, until a check says it is met. It always
//! ends: every goal has a limit on turns and on time.

use crate::domain::new_id;
use crate::store::Store;
use anyhow::{Result, bail};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

pub const MAX_GOAL_CHARS: usize = 4_000;
const DEFAULT_TURNS: u32 = 20;
const DEFAULT_MINUTES: u32 = 120;
pub const MOST_TURNS: u32 = 200;
pub const MOST_MINUTES: u32 = 24 * 60;

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS project_runs (
        thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL, goal_id TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS goals (
        thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
        body TEXT NOT NULL
    );
";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Active,
    Paused,
    Met,
    Impossible,
}

/// What a check found, with its reason in words for the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", content = "reason", rename_all = "snake_case")]
pub enum GoalCheck {
    Met(String),
    NotMet(String),
    Impossible(String),
    /// Only the person can bring it further.
    NeedsPerson(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goal {
    pub id: String,
    pub thread_id: String,
    /// Only the project owner can start a run from the tracker. The identifier survives changes to prompt wording.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_revision: Option<i64>,
    pub text: String,
    pub status: GoalStatus,
    /// What the last check said, or why the goal is paused.
    pub note: Option<String>,
    /// The last check found that only the person can bring it further. Their next message does.
    pub waiting: bool,
    /// Turns and time count from when it was set or last resumed.
    pub turns: u32,
    pub max_turns: u32,
    pub max_minutes: u32,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

impl Goal {
    pub fn new(thread_id: &str, text: &str) -> Result<Self> {
        let text = text.trim();
        if text.is_empty() {
            bail!("Say what should be true when the agent is done, for example: /goal all tests pass");
        }
        if text.chars().count() > MAX_GOAL_CHARS {
            bail!("A goal can have up to {MAX_GOAL_CHARS} characters. Put the details in a file or a message and name it in the goal.");
        }
        let now = Utc::now();
        Ok(Self {
            id: new_id("goal"),
            thread_id: thread_id.into(),
            project_revision: None,
            text: text.into(),
            status: GoalStatus::Active,
            note: None,
            waiting: false,
            turns: 0,
            max_turns: DEFAULT_TURNS,
            max_minutes: DEFAULT_MINUTES,
            started_at: now,
            ended_at: None,
            created_at: now,
        })
    }

    pub fn limit(&mut self, turns: Option<u32>, minutes: Option<u32>) {
        self.max_turns = turns.unwrap_or(self.max_turns).clamp(1, MOST_TURNS);
        self.max_minutes = minutes.unwrap_or(self.max_minutes).clamp(1, MOST_MINUTES);
    }

    /// Why another turn may not start after `turns`, if it may not.
    pub fn limit_reached(&self, turns: u32, now: DateTime<Utc>) -> Option<String> {
        if turns >= self.max_turns {
            let s = if self.max_turns == 1 { "" } else { "s" };
            return Some(format!("It reached its limit of {} turn{s}.", self.max_turns));
        }
        (now - self.started_at >= Duration::minutes(self.max_minutes.into()))
            .then(|| format!("It reached its time limit of {}.", in_words(self.max_minutes)))
    }

    pub fn pause(&mut self, why: impl Into<String>) {
        if self.status == GoalStatus::Active {
            self.end(GoalStatus::Paused);
            self.note = Some(why.into());
        }
    }

    /// Goes on with the same limits as at the start.
    pub fn resume(&mut self) {
        self.status = GoalStatus::Active;
        self.waiting = false;
        self.turns = 0;
        self.started_at = Utc::now();
        self.ended_at = None;
    }

    fn end(&mut self, status: GoalStatus) {
        self.status = status;
        self.waiting = false;
        self.ended_at = Some(Utc::now());
    }

    /// Counts a finished turn and takes in what its check found. Afterwards the goal is active only
    /// when there is something left to do, by the agent or by the person.
    pub fn checked(&mut self, check: &GoalCheck) {
        self.turns += 1;
        let (GoalCheck::Met(reason) | GoalCheck::NotMet(reason) | GoalCheck::Impossible(reason) | GoalCheck::NeedsPerson(reason)) = check;
        self.note = Some(reason.clone()).filter(|reason| !reason.trim().is_empty());
        match check {
            GoalCheck::Met(_) => self.end(GoalStatus::Met),
            GoalCheck::Impossible(_) => self.end(GoalStatus::Impossible),
            GoalCheck::NotMet(_) => {
                if let Some(limit) = self.limit_reached(self.turns, Utc::now()) {
                    let last = self.note.take().map(|reason| format!(" Last check: {reason}")).unwrap_or_default();
                    self.pause(format!("{limit}{last}"));
                }
            }
            GoalCheck::NeedsPerson(_) => self.waiting = true,
        }
    }
}

fn in_words(minutes: u32) -> String {
    let unit = |n: u32, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    match (minutes / 60, minutes % 60) {
        (0, left) => unit(left, "minute"),
        (hours, 0) => unit(hours, "hour"),
        (hours, left) => format!("{} {}", unit(hours, "hour"), unit(left, "minute")),
    }
}

impl Store {
    pub fn goal(&self, thread_id: &str) -> Result<Option<Goal>> {
        let body: Option<String> = self
            .read_conn()
            .prepare_cached("SELECT body FROM goals WHERE thread_id = ?1")?
            .query_row(params![thread_id], |r| r.get(0))
            .optional()?;
        Ok(body.map(|body| serde_json::from_str(&body)).transpose()?)
    }

    /// Sets a thread's goal in place of the one it had.
    pub fn save_goal(&self, goal: &Goal) -> Result<()> {
        let mut db = self.connection();
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO goals (thread_id, body) VALUES (?1, ?2) ON CONFLICT(thread_id) DO UPDATE SET body = excluded.body",
            params![goal.thread_id, serde_json::to_string(goal)?],
        )?;
        if let Some(revision) = goal.project_revision {
            tx.execute(
                "INSERT OR REPLACE INTO project_runs(thread_id,revision,goal_id) VALUES(?1,?2,?3)",
                params![goal.thread_id, revision, goal.id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Even after Clear, late worker reports belong on the tracker, not in another goal.
    pub fn had_project_run(&self, thread: &str) -> Result<bool> {
        Ok(self.read_conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM project_runs r JOIN threads h ON h.id=r.thread_id
         JOIN swarm_missions m ON m.project_id=h.project_id AND m.revision=r.revision WHERE r.thread_id=?1 AND m.accepted='')",
            [thread],
            |r| r.get(0),
        )?)
    }

    /// Changes a goal in one step, so a pause and a check that finish together can't undo each other.
    /// `None` when the thread has no goal or `edit` leaves it alone by returning `false`.
    pub fn edit_goal(&self, thread_id: &str, edit: impl FnOnce(&mut Goal) -> bool) -> Result<Option<Goal>> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let body: Option<String> =
            tx.query_row("SELECT body FROM goals WHERE thread_id = ?1", params![thread_id], |r| r.get(0)).optional()?;
        let Some(mut goal) = body.map(|body| serde_json::from_str::<Goal>(&body)).transpose()? else {
            return Ok(None);
        };
        if !edit(&mut goal) {
            return Ok(None);
        }
        tx.execute("UPDATE goals SET body = ?2 WHERE thread_id = ?1", params![thread_id, serde_json::to_string(&goal)?])?;
        tx.commit()?;
        Ok(Some(goal))
    }

    /// `false` when there was none.
    pub fn clear_goal(&self, thread_id: &str) -> Result<bool> {
        Ok(self.connection().execute("DELETE FROM goals WHERE thread_id = ?1", params![thread_id])? > 0)
    }

    pub fn list_goals(&self) -> Result<Vec<Goal>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare("SELECT body FROM goals")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|body| Ok(serde_json::from_str(&body?)?)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn goal() -> Goal {
        Goal::new("t", " all tests pass ").unwrap()
    }

    #[test]
    fn a_goal_ends_when_it_is_met_or_out_of_reach() {
        let mut met = goal();
        assert_eq!(met.text, "all tests pass");
        met.checked(&GoalCheck::NotMet("2 tests fail".into()));
        assert_eq!((met.status, met.turns, met.note.as_deref()), (GoalStatus::Active, 1, Some("2 tests fail")));
        met.checked(&GoalCheck::Met("all 40 pass".into()));
        assert_eq!((met.status, met.turns), (GoalStatus::Met, 2));
        assert!(met.ended_at.is_some());

        let mut lost = goal();
        lost.checked(&GoalCheck::Impossible("the server is gone".into()));
        assert_eq!(lost.status, GoalStatus::Impossible);
        lost.pause("too late");
        assert_eq!((lost.status, lost.note.as_deref()), (GoalStatus::Impossible, Some("the server is gone")));
    }

    #[test]
    fn turns_and_time_are_both_limited() {
        let mut turns = goal();
        turns.limit(Some(2), None);
        turns.checked(&GoalCheck::NotMet("not yet".into()));
        assert_eq!(turns.status, GoalStatus::Active);
        turns.checked(&GoalCheck::NotMet("still not".into()));
        assert_eq!(turns.status, GoalStatus::Paused);
        assert_eq!(turns.note.as_deref(), Some("It reached its limit of 2 turns. Last check: still not"));
        turns.resume();
        assert_eq!((turns.status, turns.turns, turns.max_turns, turns.ended_at), (GoalStatus::Active, 0, 2, None));

        let mut time = goal();
        time.limit(None, Some(90));
        time.started_at = Utc::now() - Duration::minutes(91);
        time.checked(&GoalCheck::NotMet(String::new()));
        assert_eq!(time.note.as_deref(), Some("It reached its time limit of 1 hour 30 minutes."));
        // The person took long to answer. The agent isn't sent on after that either.
        assert!(time.limit_reached(0, Utc::now()).is_some());

        let mut wild = goal();
        wild.limit(Some(0), Some(u32::MAX));
        assert_eq!((wild.max_turns, wild.max_minutes), (1, MOST_MINUTES));
    }

    #[test]
    fn a_goal_needs_words_and_not_too_many() {
        assert!(Goal::new("t", "  ").unwrap_err().to_string().contains("/goal all tests pass"));
        assert!(Goal::new("t", &"x".repeat(MAX_GOAL_CHARS + 1)).is_err());
        assert!(Goal::new("t", &"é".repeat(MAX_GOAL_CHARS)).is_ok());
    }
}
