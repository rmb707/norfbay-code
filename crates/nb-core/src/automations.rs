//! Scheduled agent runs: the schedule arithmetic and their storage.

use crate::domain::SandboxMode;
use crate::store::Store;
use anyhow::{Result, bail};
use chrono::{DateTime, Datelike, Duration, Local, NaiveTime, TimeZone, Utc};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

pub const MIN_INTERVAL_MINUTES: i64 = 5;
const MAX_INTERVAL_MINUTES: i64 = 60 * 24 * 31;
/// No daylight saving change skips more than two hours.
const MAX_CLOCK_SKIP_MINUTES: i64 = 120;
const KEPT_RUNS: usize = 20;
const MOST_CONDITIONS: usize = 10;
const MOST_PATTERNS: usize = 20;

/// What starts an automation: the clock, or something that happens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Schedule {
    Interval {
        minutes: i64,
    },
    /// `time` is `HH:MM` in the Mac's time zone. `days` uses 0 for Sunday; empty means every day.
    Daily {
        time: String,
        #[serde(default)]
        days: Vec<u32>,
    },
    /// Something calls its secret address.
    Webhook {
        /// Refuse what isn't signed with its secret.
        #[serde(default)]
        signed: bool,
        /// All of these have to be true of what was sent.
        #[serde(default)]
        only_when: Vec<Condition>,
    },
    /// A pull request of the project's repository.
    PullRequest {
        #[serde(default)]
        opened: bool,
        #[serde(default)]
        new_commits: bool,
        /// Also those of people who can't write to the repository.
        #[serde(default)]
        everyone: bool,
    },
    Issue {
        #[serde(default)]
        opened: bool,
        /// Its title, text or labels. Comments don't count.
        #[serde(default)]
        changed: bool,
        #[serde(default)]
        everyone: bool,
    },
    /// Checks failed for a commit.
    CheckFailed {
        #[serde(default)]
        pull_requests: bool,
        #[serde(default)]
        main_branch: bool,
        #[serde(default)]
        everyone: bool,
    },
    /// A file that one of the patterns names was added, changed or removed.
    Files {
        patterns: Vec<String>,
    },
    /// Another automation ended.
    After {
        automation_id: String,
        result: Wanted,
    },
}

/// `field` is a path such as `issue.state`, or `event` for the kind of event the sender names in a header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Condition {
    pub field: String,
    pub is: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wanted {
    Ok,
    Failed,
    Any,
}

impl Schedule {
    pub fn validate(&self) -> Result<()> {
        match self {
            Schedule::Interval { minutes } => {
                if !(MIN_INTERVAL_MINUTES..=MAX_INTERVAL_MINUTES).contains(minutes) {
                    bail!("the interval must be between {MIN_INTERVAL_MINUTES} minutes and 31 days");
                }
            }
            Schedule::Daily { time, days } => {
                if NaiveTime::parse_from_str(time, "%H:%M").is_err() {
                    bail!("`{time}` is not a time like 09:30");
                }
                if days.iter().any(|d| *d > 6) {
                    bail!("days go from 0 (Sunday) to 6 (Saturday)");
                }
            }
            Schedule::Webhook { only_when, .. } => {
                if only_when.len() > MOST_CONDITIONS || only_when.iter().any(|c| c.field.trim().is_empty()) {
                    bail!("name a field for each condition, and use at most {MOST_CONDITIONS}");
                }
            }
            Schedule::PullRequest { opened: false, new_commits: false, .. } => {
                bail!("choose whether new pull requests or new commits start it")
            }
            Schedule::Issue { opened: false, changed: false, .. } => bail!("choose whether new or changed issues start it"),
            Schedule::CheckFailed { pull_requests: false, main_branch: false, .. } => {
                bail!("choose whether checks of pull requests or of the main branch start it")
            }
            Schedule::Files { patterns } => {
                if patterns.is_empty() || patterns.len() > MOST_PATTERNS {
                    bail!("name between 1 and {MOST_PATTERNS} files or patterns such as `src/**/*.ts`");
                }
            }
            Schedule::PullRequest { .. } | Schedule::Issue { .. } | Schedule::CheckFailed { .. } | Schedule::After { .. } => {}
        }
        Ok(())
    }

    /// Whether it waits for something to happen instead of the clock.
    pub fn waits_for_event(&self) -> bool {
        !matches!(self, Schedule::Interval { .. } | Schedule::Daily { .. })
    }

    /// First run strictly after `now`.
    pub fn next_after<Tz: TimeZone>(&self, now: DateTime<Tz>) -> Option<DateTime<Utc>> {
        match self {
            Schedule::Interval { minutes } => Some(now.with_timezone(&Utc) + Duration::minutes(*minutes)),
            Schedule::Daily { time, days } => {
                let at = NaiveTime::parse_from_str(time, "%H:%M").ok()?;
                let today = now.date_naive();
                (0..=8).find_map(|offset| {
                    let date = today + Duration::days(offset);
                    let wanted = days.is_empty() || days.contains(&date.weekday().num_days_from_sunday());
                    // Daylight saving can skip the time. The run then starts when the clock resumes.
                    let run = (0..=MAX_CLOCK_SKIP_MINUTES).find_map(|skip| {
                        let local = date.and_time(at) + Duration::minutes(skip);
                        now.timezone().from_local_datetime(&local).earliest()
                    })?;
                    (wanted && run > now).then(|| run.with_timezone(&Utc))
                })
            }
            _ => None,
        }
    }

    pub fn next_run(&self) -> Option<DateTime<Utc>> {
        self.next_after(Local::now())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationThreadMode {
    New,
    Continue,
    /// A new thread in its own copy of the project, on the branch of the pull request when one started it.
    Copy,
}

/// What the agent does next in the same thread, once it finished what came before.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationStep {
    pub prompt: String,
    /// The person has to say so before it starts.
    #[serde(default)]
    pub ask_first: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationRun {
    pub at: DateTime<Utc>,
    /// `running`, `waiting` for the person, `ok`, `failed`, `stopped` by them or `skipped`.
    pub status: String,
    pub error: Option<String>,
    pub thread_id: Option<String>,
    /// Why it started. Missing in runs from before that was kept.
    #[serde(default)]
    pub why: Option<String>,
    /// The key of the event that started it.
    #[serde(default)]
    pub event: Option<String>,
    /// Which step it's at. The first prompt is 0.
    #[serde(default)]
    pub step: usize,
    #[serde(default)]
    pub ended_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Automation {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub prompt: String,
    pub schedule: Schedule,
    pub thread_mode: AutomationThreadMode,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(default)]
    pub steps: Vec<AutomationStep>,
    pub enabled: bool,
    /// Of the agent that made or changed it. It works in at least this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_mode: Option<SandboxMode>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub last_run_at: Option<DateTime<Utc>>,
    /// As in `AutomationRun`.
    pub last_status: Option<String>,
    pub last_error: Option<String>,
    pub last_thread_id: Option<String>,
    /// Why it can't notice what it waits for, such as a sign-in that ended.
    #[serde(default)]
    pub problem: Option<String>,
    /// Newest first.
    #[serde(default)]
    pub runs: Vec<AutomationRun>,
    pub created_at: DateTime<Utc>,
}

impl Automation {
    /// The run that is going on, or was the last.
    pub fn latest_run(&self) -> Option<&AutomationRun> {
        self.runs.first().filter(|run| Some(run.at) == self.last_run_at)
    }

    /// Adds a run, or updates the latest one when it is the same run.
    pub fn record_run(&mut self, run: AutomationRun) {
        self.last_run_at = Some(run.at);
        self.last_status = Some(run.status.clone());
        self.last_error = run.error.clone();
        if run.thread_id.is_some() {
            self.last_thread_id = run.thread_id.clone();
        }
        match self.runs.first_mut() {
            Some(latest) if latest.at == run.at => *latest = run,
            _ => {
                self.runs.insert(0, run);
                self.runs.truncate(KEPT_RUNS);
            }
        }
    }
}

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS automations (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        body TEXT NOT NULL,
        created_at TEXT NOT NULL
    );";

fn from_row(row: &Row<'_>) -> rusqlite::Result<String> {
    row.get(0)
}

impl Store {
    pub fn save_automation(&self, automation: &Automation) -> Result<()> {
        self.connection().execute(
            "INSERT INTO automations (id, project_id, body, created_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET project_id = excluded.project_id, body = excluded.body",
            params![automation.id, automation.project_id, serde_json::to_string(automation)?, automation.created_at.to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn list_automations(&self) -> Result<Vec<Automation>> {
        let conn = self.connection();
        let mut statement = conn.prepare("SELECT body FROM automations ORDER BY created_at DESC")?;
        let bodies = statement.query_map([], from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        // One that a newer version wrote must not stop all the others. It stays in the database.
        Ok(bodies.iter().filter_map(|body| serde_json::from_str(body).ok()).collect())
    }

    pub fn get_automation(&self, id: &str) -> Result<Option<Automation>> {
        let body = self.connection().query_row("SELECT body FROM automations WHERE id = ?1", params![id], from_row).optional()?;
        Ok(body.map(|b| serde_json::from_str(&b)).transpose()?)
    }

    pub fn delete_automation(&self, id: &str) -> Result<bool> {
        Ok(self.connection().execute("DELETE FROM automations WHERE id = ?1", params![id])? > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, LocalResult, NaiveDate, NaiveDateTime};

    #[test]
    fn an_automation_of_a_newer_version_does_not_hide_the_others() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        for (id, schedule) in [("a", r#"{"kind":"interval","minutes":60}"#), ("b", r#"{"kind":"on_push"}"#)] {
            let body = format!(
                r#"{{"id":"{id}","project_id":"{0}","title":"T","prompt":"P","schedule":{schedule},"thread_mode":"new","enabled":true,"created_at":"2026-01-01T00:00:00Z"}}"#,
                thread.project_id
            );
            store
                .connection()
                .execute(
                    "INSERT INTO automations (id, project_id, body, created_at) VALUES (?1, ?2, ?3, '2026')",
                    params![id, thread.project_id, body],
                )
                .unwrap();
        }
        let ids: Vec<String> = store.list_automations().unwrap().into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["a"]);
    }

    /// Pacific time around 14 March 2027, when 02:00 becomes 03:00.
    #[derive(Clone)]
    struct SpringForward;

    impl SpringForward {
        fn offset(hours: i32) -> FixedOffset {
            FixedOffset::west_opt(hours * 3600).unwrap()
        }

        fn change_day(hour: u32) -> NaiveDateTime {
            NaiveDate::from_ymd_opt(2027, 3, 14).unwrap().and_hms_opt(hour, 0, 0).unwrap()
        }
    }

    impl TimeZone for SpringForward {
        type Offset = FixedOffset;

        fn from_offset(_: &FixedOffset) -> Self {
            Self
        }

        fn offset_from_local_date(&self, date: &NaiveDate) -> LocalResult<FixedOffset> {
            self.offset_from_local_datetime(&date.and_time(NaiveTime::MIN))
        }

        fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<FixedOffset> {
            if *local < Self::change_day(2) {
                LocalResult::Single(Self::offset(8))
            } else if *local < Self::change_day(3) {
                LocalResult::None
            } else {
                LocalResult::Single(Self::offset(7))
            }
        }

        fn offset_from_utc_date(&self, date: &NaiveDate) -> FixedOffset {
            self.offset_from_utc_datetime(&date.and_time(NaiveTime::MIN))
        }

        fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
            Self::offset(if *utc < Self::change_day(10) { 8 } else { 7 })
        }
    }

    fn pacific(raw: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(raw).unwrap()
    }

    fn daily(time: &str, days: &[u32]) -> Schedule {
        Schedule::Daily { time: time.into(), days: days.to_vec() }
    }

    #[test]
    fn daily_runs_later_today_or_on_the_next_wanted_day() {
        // Monday, 21 December 2026.
        let now = pacific("2026-12-21T14:30:00-08:00");
        let next = |s: &Schedule| s.next_after(now).unwrap().to_rfc3339();
        assert_eq!(next(&daily("15:00", &[])), "2026-12-21T23:00:00+00:00");
        assert_eq!(next(&daily("09:00", &[])), "2026-12-22T17:00:00+00:00");
        assert_eq!(next(&daily("14:30", &[1])), "2026-12-28T22:30:00+00:00");
        assert_eq!(next(&daily("09:00", &[5])), "2026-12-25T17:00:00+00:00");
        assert_eq!(next(&Schedule::Interval { minutes: 30 }), "2026-12-21T23:00:00+00:00");
    }

    #[test]
    fn a_time_skipped_by_daylight_saving_runs_when_the_clock_resumes() {
        let sundays = daily("02:30", &[0]);
        let next = |now: &str| {
            let now = DateTime::parse_from_rfc3339(now).unwrap().with_timezone(&SpringForward);
            sundays.next_after(now).unwrap().to_rfc3339()
        };
        assert_eq!(next("2027-03-08T09:00:00-08:00"), "2027-03-14T10:00:00+00:00");
        assert_eq!(next("2027-03-14T03:00:05-07:00"), "2027-03-21T09:30:00+00:00");
    }

    #[test]
    fn bad_schedules_are_refused() {
        assert!(Schedule::Interval { minutes: 1 }.validate().is_err());
        assert!(daily("25:00", &[]).validate().is_err());
        assert!(daily("09:00", &[7]).validate().is_err());
        assert!(daily("09:00", &[0, 6]).validate().is_ok());
        assert!(Schedule::Files { patterns: vec![] }.validate().is_err());
        assert!(Schedule::PullRequest { opened: false, new_commits: false, everyone: true }.validate().is_err());
        assert!(Schedule::Webhook { signed: false, only_when: vec![Condition { field: " ".into(), is: "x".into() }] }.validate().is_err());
    }
}
