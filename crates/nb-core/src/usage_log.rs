//! What agents used: tokens, time and what it costs, for each reply and hour. The numbers stay when a
//! thread is deleted, without its name, so that a month still adds up.
use crate::prices::{Price, Tokens};
use crate::store::Store;
use anyhow::Result;
use chrono::{DateTime, Days, Local, NaiveDate, NaiveDateTime, TimeDelta, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const SCHEMA: &str = "
    CREATE TABLE usage_log (
        turn_id TEXT NOT NULL,
        -- By this computer's clock, such as '2026-12-22 14'. A long reply is spread over its hours.
        hour TEXT NOT NULL,
        project_id TEXT,
        thread_id TEXT,
        lane_id TEXT,
        provider_id TEXT NOT NULL,
        model TEXT NOT NULL,
        -- 'key', 'plan' or 'local'; empty for replies from before this was kept, until it is known.
        paid_by TEXT NOT NULL,
        tokens_in INTEGER NOT NULL DEFAULT 0,
        cached INTEGER NOT NULL DEFAULT 0,
        cache_writes INTEGER NOT NULL DEFAULT 0,
        tokens_out INTEGER NOT NULL DEFAULT 0,
        worked_ms INTEGER NOT NULL DEFAULT 0,
        price_usd REAL,
        -- 'provider' when it said the price itself, 'list' or 'own'.
        price_from TEXT,
        PRIMARY KEY (turn_id, hour, provider_id, model)
    ) WITHOUT ROWID;
    CREATE INDEX idx_usage_hour ON usage_log(hour);
    CREATE INDEX idx_usage_thread ON usage_log(thread_id, hour);
    CREATE INDEX idx_usage_model ON usage_log(provider_id, model);
    CREATE TABLE plan_readings (
        window TEXT NOT NULL,
        at INTEGER NOT NULL,
        used_percent REAL NOT NULL,
        PRIMARY KEY (window, at)
    ) WITHOUT ROWID;
";

/// Replies from before this was kept, which only say how many tokens they took.
const EARLIER_REPLIES: &str = "
    INSERT OR IGNORE INTO usage_log
        (turn_id, hour, project_id, thread_id, lane_id, provider_id, model, paid_by, tokens_in, cached, tokens_out, worked_ms)
    SELECT t.id, strftime('%Y-%m-%d %H', t.created_at, 'localtime'), t.project_id,
           COALESCE(t.thread_id, l.parent_thread_id), t.lane_id, t.provider_id, COALESCE(t.model, ''), '',
           t.tokens_in, t.cached_tokens, t.tokens_out, COALESCE(t.latency_ms, 0)
    FROM timeline_items t LEFT JOIN subagent_lanes l ON l.id = t.lane_id
    WHERE t.role = 'assistant' AND t.tokens_in + t.tokens_out > 0 AND t.provider_id IS NOT NULL
      AND strftime('%Y', t.created_at) IS NOT NULL
";

/// Up to 0.10.0 the counts of some agents left out what was cached. Afterwards no row is like that any more.
const LEFT_OUT_CACHED: &str = "UPDATE usage_log SET tokens_in = tokens_in + cached + cache_writes WHERE tokens_in < cached + cache_writes";

pub(crate) fn prepare(conn: &Connection) -> rusqlite::Result<()> {
    let known: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'usage_log')", [], |r| r.get(0))?;
    if !known {
        conn.execute_batch(SCHEMA)?;
        conn.execute(EARLIER_REPLIES, [])?;
    }
    conn.execute(LEFT_OUT_CACHED, [])?;
    Ok(())
}

/// Whether a provider's count of what a model read includes what came from its cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputTokens {
    /// OpenAI, Codex and llama.cpp.
    IncludeCached,
    /// Claude, Cursor and agents that speak ACP.
    LeaveOutCached,
}

/// The counts of any provider in one form: `read` includes what was cached, so that is never more than all of it.
pub fn normalize_token_usage(input: InputTokens, counted: Tokens) -> Tokens {
    let [read, cached, cache_writes, written] =
        [counted.read, counted.cached, counted.cache_writes, counted.written].map(|count| count.max(0));
    let from_cache = cached.saturating_add(cache_writes);
    // Some services that copy OpenAI's format leave it out all the same.
    let left_out = input == InputTokens::LeaveOutCached || read < from_cache;
    let read = if left_out { read.saturating_add(from_cache) } else { read };
    Tokens { read, cached, cache_writes, written }
}

/// Dollars that may go through keys.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct SpendingLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<SpendingLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<SpendingLimit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpendingLimit {
    pub usd: f64,
    /// Whether work stops there. Otherwise there is only a warning.
    pub stop: bool,
}

/// Part of a reply: what one or more of its requests used.
#[derive(Debug, Clone, Default)]
pub struct Used {
    pub turn_id: String,
    pub project_id: String,
    pub thread_id: Option<String>,
    pub lane_id: Option<String>,
    pub provider_id: String,
    pub model: String,
    pub paid_by: &'static str,
    pub tokens: Tokens,
    pub worked_ms: i64,
    pub price_usd: Option<f64>,
    pub price_from: Option<&'static str>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Sum {
    pub replies: i64,
    pub tokens_in: i64,
    pub cached: i64,
    pub cache_writes: i64,
    pub tokens_out: i64,
    pub worked_ms: i64,
    pub price_usd: f64,
    /// The part of `price_usd` that went through keys, which cost money.
    pub paid_usd: f64,
    /// Tokens nobody published a price for. They are missing in `price_usd`.
    pub unpriced_tokens: i64,
}

const SUMS: &str = "COUNT(DISTINCT u.turn_id), SUM(u.tokens_in), SUM(u.cached), SUM(u.cache_writes), SUM(u.tokens_out), SUM(u.worked_ms),
    SUM(COALESCE(u.price_usd, 0)), SUM(CASE WHEN u.paid_by = 'key' THEN COALESCE(u.price_usd, 0) ELSE 0 END),
    SUM(CASE WHEN u.price_usd IS NULL THEN u.tokens_in + u.tokens_out ELSE 0 END)";

fn sum(row: &Row, at: usize) -> rusqlite::Result<Sum> {
    let count = |at: usize| Ok::<_, rusqlite::Error>(row.get::<_, Option<i64>>(at)?.unwrap_or(0));
    Ok(Sum {
        replies: count(at)?,
        tokens_in: count(at + 1)?,
        cached: count(at + 2)?,
        cache_writes: count(at + 3)?,
        tokens_out: count(at + 4)?,
        worked_ms: count(at + 5)?,
        price_usd: row.get::<_, Option<f64>>(at + 6)?.unwrap_or(0.0),
        paid_usd: row.get::<_, Option<f64>>(at + 7)?.unwrap_or(0.0),
        unpriced_tokens: count(at + 8)?,
    })
}

/// Which days, both included, and whose.
#[derive(Debug, Clone, Default)]
pub struct Which {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub project_id: Option<String>,
    pub thread_id: Option<String>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
}

impl Which {
    fn condition(&self) -> (String, Vec<String>) {
        // Hours sort as text, and a day comes before its hours.
        let mut values = vec![self.from.to_string(), (self.to + Days::new(1)).to_string()];
        let mut text = "u.hour >= ?1 AND u.hour < ?2".to_string();
        for (column, value) in
            [("project_id", &self.project_id), ("thread_id", &self.thread_id), ("provider_id", &self.provider_id), ("model", &self.model)]
        {
            if let Some(value) = value {
                values.push(value.clone());
                text += &format!(" AND u.{column} = ?{}", values.len());
            }
        }
        (text, values)
    }
}

/// One line of a ranking.
#[derive(Debug, Clone, Serialize)]
pub struct Ranked {
    /// Empty for side work that belongs to no thread or project.
    pub id: String,
    /// `None` when it was deleted since.
    pub title: Option<String>,
    /// The project of a thread, or the agent of a model.
    pub within: Option<String>,
    #[serde(flatten)]
    pub sum: Sum,
}

#[derive(Debug, Clone, Serialize)]
pub struct Bucket {
    /// A day, or an hour when only one day was asked for.
    pub at: String,
    pub provider_id: String,
    #[serde(flatten)]
    pub sum: Sum,
}

#[derive(Debug, Serialize)]
pub struct UsageReport {
    /// What went through keys today, whichever days and threads were asked for.
    pub spent_today_usd: f64,
    pub total: Sum,
    /// The same number of days just before.
    pub before: Sum,
    pub buckets: Vec<Bucket>,
    pub threads: Vec<Ranked>,
    pub projects: Vec<Ranked>,
    pub agents: Vec<Ranked>,
    pub models: Vec<Ranked>,
}

/// One line of the export.
#[derive(Debug, Serialize)]
pub struct UsageLine {
    pub day: String,
    pub project: String,
    pub thread: String,
    pub provider_id: String,
    pub model: String,
    pub paid_by: String,
    pub sum: Sum,
}

const LONGEST_RANKING: usize = 50;

const UNPRICED: &str = "price_usd IS NULL";

pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

fn hour_of(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local).format("%Y-%m-%d %H").to_string()
}

/// When a noted hour was: its first and its last second, because an hour here can begin in the middle of one elsewhere, and
/// each of them twice where the clock was set back.
fn times_of(hour: &str) -> Vec<DateTime<Utc>> {
    let Ok(begin) = NaiveDateTime::parse_from_str(&format!("{hour}:00"), "%Y-%m-%d %H:%M") else { return vec![] };
    let local = [begin, begin + TimeDelta::seconds(3599)].map(|at| at.and_local_timezone(Local));
    local.iter().flat_map(|at| [at.earliest(), at.latest()]).flatten().map(|at| at.to_utc()).collect()
}

/// Works out what those of a model's replies cost that `which` is about, all or only from one hour.
fn set_price(
    conn: &Connection,
    (provider_id, model): (&str, &str),
    price: Price,
    from: &str,
    which: &str,
    hour: Option<&str>,
) -> rusqlite::Result<usize> {
    conn.prepare_cached(&format!(
        "UPDATE usage_log SET price_from = ?7,
            price_usd = (MAX(0, tokens_in - cached - cache_writes) * ?3 + cached * ?4 + cache_writes * ?5 + tokens_out * ?6) / 1000000.0
         WHERE provider_id = ?1 AND model = ?2 AND {which} AND (?8 IS NULL OR hour = ?8)"
    ))?
    .execute(params![
        provider_id,
        model,
        price.input,
        price.read.unwrap_or(price.input),
        price.write.unwrap_or(price.input),
        price.out,
        from,
        hour,
    ])
}

fn paid(conn: &Connection, condition: &str, value: &str) -> rusqlite::Result<f64> {
    let sql = format!("SELECT COALESCE(SUM(price_usd), 0.0) FROM usage_log WHERE paid_by = 'key' AND {condition}");
    conn.query_row(&sql, [value], |r| r.get(0))
}

fn paid_today(conn: &Connection) -> rusqlite::Result<f64> {
    // Hours to come were noted while the clock was wrong.
    paid(conn, "hour BETWEEN ?1 AND ?1 || ' 23'", &today().to_string())
}

impl Store {
    /// Queues a non-spending-capped usage record in RAM for batched single-transaction commit,
    /// eliminating thousands of serialized per-LLM-call WAL commits on async worker threads.
    /// Returns the number of queued entries awaiting flush.
    pub fn queue_usage(&self, used: Used, at: DateTime<Utc>) -> usize {
        let mut q = self.pending_usage.lock().unwrap_or_else(|e| e.into_inner());
        q.push((used, at));
        q.len()
    }

    /// Flushes all queued usage records into SQLite in ONE single transaction.
    /// What can't be saved stays for the next time, and whoever asks meanwhile waits for what another one saves.
    pub fn flush_usage(&self) -> Result<usize> {
        let _alone = self.flushing_usage.lock().unwrap_or_else(|e| e.into_inner());
        let queue = || self.pending_usage.lock().unwrap_or_else(|e| e.into_inner());
        let batch = std::mem::take(&mut *queue());
        if batch.is_empty() {
            return Ok(0);
        }
        let saved = self.save_usage(&batch);
        if saved.is_err() {
            queue().splice(..0, batch);
        }
        saved
    }

    fn save_usage(&self, batch: &[(Used, DateTime<Utc>)]) -> Result<usize> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO usage_log (turn_id, hour, project_id, thread_id, lane_id, provider_id, model, paid_by,
                                        tokens_in, cached, cache_writes, tokens_out, worked_ms, price_usd, price_from)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT DO UPDATE SET
                    paid_by = excluded.paid_by,
                    tokens_in = tokens_in + excluded.tokens_in, cached = cached + excluded.cached,
                    cache_writes = cache_writes + excluded.cache_writes, tokens_out = tokens_out + excluded.tokens_out,
                    worked_ms = worked_ms + excluded.worked_ms,
                    price_usd = price_usd + excluded.price_usd,
                    price_from = COALESCE(excluded.price_from, price_from)",
            )?;
            for (used, at) in batch {
                stmt.execute(params![
                    used.turn_id,
                    hour_of(*at),
                    used.project_id,
                    used.thread_id,
                    used.lane_id,
                    used.provider_id,
                    used.model,
                    used.paid_by,
                    used.tokens.read,
                    used.tokens.cached,
                    used.tokens.cache_writes,
                    used.tokens.written,
                    used.worked_ms,
                    used.price_usd,
                    used.price_from,
                ])?;
            }
        }
        tx.commit()?;
        Ok(batch.len())
    }

    /// Adds to what a reply used so far.
    pub fn add_usage(&self, used: &Used, at: DateTime<Utc>) -> Result<()> {
        self.connection().execute(
            "INSERT INTO usage_log (turn_id, hour, project_id, thread_id, lane_id, provider_id, model, paid_by,
                                    tokens_in, cached, cache_writes, tokens_out, worked_ms, price_usd, price_from)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT DO UPDATE SET
                paid_by = excluded.paid_by,
                tokens_in = tokens_in + excluded.tokens_in, cached = cached + excluded.cached,
                cache_writes = cache_writes + excluded.cache_writes, tokens_out = tokens_out + excluded.tokens_out,
                worked_ms = worked_ms + excluded.worked_ms,
                -- Unknown when a part of it is, until there is a price for the whole reply.
                price_usd = price_usd + excluded.price_usd,
                price_from = COALESCE(excluded.price_from, price_from)",
            params![
                used.turn_id,
                hour_of(at),
                used.project_id,
                used.thread_id,
                used.lane_id,
                used.provider_id,
                used.model,
                used.paid_by,
                used.tokens.read,
                used.tokens.cached,
                used.tokens.cache_writes,
                used.tokens.written,
                used.worked_ms,
                used.price_usd,
                used.price_from,
            ],
        )?;
        Ok(())
    }

    /// Dollars that went through keys: today, and by this thread since it began.
    pub fn paid(&self, thread_id: Option<&str>) -> Result<(f64, f64)> {
        let _ = self.flush_usage();
        let conn = self.read_conn();
        let thread = thread_id.map(|id| paid(&conn, "thread_id = ?1", id)).transpose()?.unwrap_or(0.0);
        Ok((paid_today(&conn)?, thread))
    }

    pub fn usage_report(&self, which: &Which) -> Result<UsageReport> {
        let _ = self.flush_usage();
        self.read_aside(|conn| {
            let (condition, values) = which.condition();
            let total = |which: &Which| {
                let (condition, values) = which.condition();
                let sql = format!("SELECT {SUMS} FROM usage_log u WHERE {condition}");
                conn.query_row(&sql, params_from_iter(values), |r| sum(r, 0))
            };
            let days = (which.to - which.from).num_days().max(0) as u64 + 1;
            let before = Which { from: which.from - Days::new(days), to: which.from - Days::new(1), ..which.clone() };
            let bucket = if days == 1 { "u.hour" } else { "substr(u.hour, 1, 10)" };
            let buckets = conn
                .prepare(&format!("SELECT {bucket}, u.provider_id, {SUMS} FROM usage_log u WHERE {condition} GROUP BY 1, 2 ORDER BY 1, 2"))?
                .query_map(params_from_iter(&values), |r| Ok(Bucket { at: r.get(0)?, provider_id: r.get(1)?, sum: sum(r, 2)? }))?
                .collect::<rusqlite::Result<_>>()?;
            // The names come after the sums, so that only those shown are looked up.
            let ranking = |id: &str, title: &str, within: &str, joins: &str| -> rusqlite::Result<Vec<Ranked>> {
                let groups = if within.starts_with("u.") { format!("{id}, {within}") } else { id.to_string() };
                conn.prepare(&format!(
                    "SELECT COALESCE({id}, ''), {title}, {within}, {SUMS} FROM usage_log u {joins} WHERE {condition} GROUP BY {groups}
                     ORDER BY SUM(COALESCE(u.price_usd, 0)) DESC, SUM(u.tokens_in + u.tokens_out) DESC LIMIT {LONGEST_RANKING}"
                ))?
                .query_map(params_from_iter(&values), |r| {
                    Ok(Ranked { id: r.get(0)?, title: r.get(1)?, within: r.get(2)?, sum: sum(r, 3)? })
                })?
                .collect()
            };
            let projects = "LEFT JOIN projects p ON p.id = u.project_id";
            Ok(UsageReport {
                spent_today_usd: paid_today(conn)?,
                total: total(which)?,
                before: total(&before)?,
                buckets,
                threads: ranking("u.thread_id", "t.title", "p.title", &format!("LEFT JOIN threads t ON t.id = u.thread_id {projects}"))?,
                projects: ranking("u.project_id", "p.title", "NULL", projects)?,
                agents: ranking("u.provider_id", "NULL", "NULL", "")?,
                models: ranking("u.model", "u.model", "u.provider_id", "")?,
            })
        })
    }

    /// Only the total of a report.
    pub fn usage_sum(&self, which: &Which) -> Result<Sum> {
        let _ = self.flush_usage();
        let (condition, values) = which.condition();
        self.read_aside(|conn| {
            conn.query_row(&format!("SELECT {SUMS} FROM usage_log u WHERE {condition}"), params_from_iter(&values), |r| sum(r, 0))
        })
    }

    pub fn usage_lines(&self, which: &Which) -> Result<Vec<UsageLine>> {
        let (condition, values) = which.condition();
        self.read_aside(|conn| {
            let mut lines = conn.prepare(&format!(
                "SELECT substr(u.hour, 1, 10), COALESCE(p.title, ''), COALESCE(t.title, ''), u.provider_id, u.model, u.paid_by, {SUMS}
                 FROM usage_log u LEFT JOIN threads t ON t.id = u.thread_id LEFT JOIN projects p ON p.id = u.project_id
                 WHERE {condition} GROUP BY 1, u.project_id, u.thread_id, u.provider_id, u.model, u.paid_by ORDER BY 1, 2, 3"
            ))?;
            lines
                .query_map(params_from_iter(&values), |r| {
                    Ok(UsageLine {
                        day: r.get(0)?,
                        project: r.get(1)?,
                        thread: r.get(2)?,
                        provider_id: r.get(3)?,
                        model: r.get(4)?,
                        paid_by: r.get(5)?,
                        sum: sum(r, 6)?,
                    })
                })?
                .collect()
        })
    }

    /// Models that ran without a price being known, by provider.
    pub fn unpriced_models(&self) -> Result<Vec<(String, String)>> {
        self.read_aside(|conn| {
            conn.prepare("SELECT DISTINCT provider_id, model FROM usage_log WHERE price_usd IS NULL ORDER BY 1, 2")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
    }

    /// Models that did not run on this computer, those without a price first.
    pub fn models_that_cost(&self) -> Result<Vec<(String, String)>> {
        self.read_aside(|conn| {
            conn.prepare(
                "SELECT provider_id, model FROM usage_log WHERE paid_by != 'local' GROUP BY 1, 2
                 ORDER BY SUM(price_usd IS NULL) = 0, SUM(COALESCE(price_usd, 0)) DESC, 1, 2",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
        })
    }

    /// Providers of earlier replies for which nobody knows yet how they were paid.
    pub fn unsettled_providers(&self) -> Result<Vec<String>> {
        let _ = self.flush_usage();
        let conn = self.read_conn();
        let mut found = conn.prepare_cached("SELECT DISTINCT provider_id FROM usage_log WHERE paid_by = ''")?;
        Ok(found.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn settle_provider(&self, provider_id: &str, paid_by: &str) -> Result<()> {
        let _ = self.flush_usage();
        self.connection().execute(
            "UPDATE usage_log SET paid_by = ?2, price_usd = CASE ?2 WHEN 'local' THEN 0.0 ELSE price_usd END WHERE provider_id = ?1 AND paid_by = ''",
            [provider_id, paid_by],
        )?;
        Ok(())
    }

    /// Works out what a model's replies cost. The user's own price goes for all of them except where the
    /// provider said the price itself; one from the list only for those that have none yet.
    pub fn price_usage(&self, provider_id: &str, model: &str, price: Price, own: bool) -> Result<usize> {
        let _ = self.flush_usage();
        let (from, which) = if own { ("own", "price_from IS NOT 'provider'") } else { ("list", UNPRICED) };
        Ok(set_price(&self.connection(), (provider_id, model), price, from, which, None)?)
    }

    /// The same for a price from the list that isn't the same at every hour. `price` gets the times an hour was at.
    pub fn price_usage_by_hour(&self, provider_id: &str, model: &str, price: impl Fn(&[DateTime<Utc>]) -> Option<Price>) -> Result<()> {
        let _ = self.flush_usage();
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let hours: Vec<String> = tx
            .prepare(&format!("SELECT DISTINCT hour FROM usage_log WHERE provider_id = ?1 AND model = ?2 AND {UNPRICED}"))?
            .query_map([provider_id, model], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for hour in &hours {
            if let Some(price) = price(&times_of(hour)) {
                set_price(&tx, (provider_id, model), price, "list", UNPRICED, Some(hour))?;
            }
        }
        Ok(tx.commit()?)
    }

    /// Takes back what `price_usage` worked out from the user's own price.
    pub fn forget_own_price(&self, provider_id: &str, model: &str) -> Result<()> {
        let _ = self.flush_usage();
        self.connection().execute(
            "UPDATE usage_log SET price_usd = NULL, price_from = NULL WHERE provider_id = ?1 AND model = ?2 AND price_from = 'own'",
            [provider_id, model],
        )?;
        Ok(())
    }

    pub fn used_a_plan_since(&self, at: DateTime<Utc>) -> Result<bool> {
        let _ = self.flush_usage();
        let sql = "SELECT EXISTS(SELECT 1 FROM usage_log WHERE hour >= ?1 AND paid_by = 'plan')";
        Ok(self.read_conn().prepare_cached(sql)?.query_row([hour_of(at)], |r| r.get(0))?)
    }

    /// How much of a plan was used, noted whenever it changed, to tell how fast it goes today.
    pub fn note_plan_reading(&self, window: &str, used_percent: f64, at: DateTime<Utc>) -> Result<()> {
        let conn = self.connection();
        let last: Option<f64> = conn
            .query_row("SELECT used_percent FROM plan_readings WHERE window = ?1 ORDER BY at DESC LIMIT 1", [window], |r| r.get(0))
            .optional()?;
        if last.is_none_or(|last| (last - used_percent).abs() >= 0.1) {
            conn.execute(
                "INSERT OR REPLACE INTO plan_readings (window, at, used_percent) VALUES (?1, ?2, ?3)",
                params![window, at.timestamp(), used_percent],
            )?;
            conn.execute("DELETE FROM plan_readings WHERE at < ?1", [at.timestamp() - 15 * 86_400])?;
        }
        Ok(())
    }

    /// The readings of every window since `since`, oldest first, each starting with the last one before it.
    pub fn plan_readings(&self, since: DateTime<Utc>) -> Result<BTreeMap<String, Vec<(i64, f64)>>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare(
            "SELECT window, at, used_percent FROM plan_readings r
             WHERE at >= COALESCE((SELECT MAX(at) FROM plan_readings WHERE window = r.window AND at <= ?1), 0) ORDER BY window, at",
        )?;
        let mut found: BTreeMap<String, Vec<(i64, f64)>> = BTreeMap::new();
        for row in stmt.query_map([since.timestamp()], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))? {
            let (window, reading): (String, _) = row?;
            found.entry(window).or_default().push(reading);
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{TimelineItem, new_id};
    use crate::store::tests::thread_with;
    use chrono::TimeDelta;

    fn used(turn: &str, thread: &str, model: &str, read: i64, price: Option<f64>) -> Used {
        Used {
            turn_id: turn.into(),
            project_id: "p1".into(),
            thread_id: Some(thread.into()),
            provider_id: "openrouter".into(),
            model: model.into(),
            paid_by: "key",
            tokens: Tokens { read, cached: read / 2, cache_writes: 0, written: 10 },
            worked_ms: 1000,
            price_usd: price,
            price_from: price.map(|_| "list"),
            ..Default::default()
        }
    }

    fn this_week() -> Which {
        Which { from: today() - Days::new(6), to: today(), ..Default::default() }
    }

    #[test]
    fn what_could_not_be_saved_is_saved_later() {
        let store = Store::open_in_memory().unwrap();
        let full = "CREATE TRIGGER full BEFORE INSERT ON usage_log BEGIN SELECT RAISE(ABORT, 'disk full'); END";
        store.connection().execute_batch(full).unwrap();
        store.queue_usage(used("a", "t1", "m1", 100, None), Utc::now());
        store.queue_usage(used("a", "t1", "m1", 20, None), Utc::now());
        store.flush_usage().unwrap_err();
        assert_eq!(store.queue_usage(used("b", "t1", "m1", 3, None), Utc::now()), 3);
        store.connection().execute_batch("DROP TRIGGER full").unwrap();
        assert_eq!(store.flush_usage().unwrap(), 3);
        assert_eq!(store.usage_report(&this_week()).unwrap().total.tokens_in, 123);
    }

    #[test]
    fn a_reply_adds_up_and_is_counted_once() {
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now();
        store.add_usage(&used("a", "t1", "m1", 100, Some(0.5)), now).unwrap();
        store.add_usage(&used("a", "t1", "m1", 300, Some(0.25)), now).unwrap();
        store.add_usage(&used("b", "t2", "m2", 50, None), now).unwrap();
        // The day before the range, and so part of what is compared with.
        store.add_usage(&used("old", "t1", "m1", 7, Some(9.0)), now - TimeDelta::days(7)).unwrap();

        let report = store.usage_report(&this_week()).unwrap();
        assert_eq!((report.total.replies, report.total.tokens_in, report.total.cached, report.total.tokens_out), (2, 450, 225, 30));
        assert_eq!((report.total.price_usd, report.total.unpriced_tokens, report.total.worked_ms), (0.75, 60, 3000));
        assert_eq!((report.before.replies, report.before.price_usd), (1, 9.0));
        assert_eq!(report.threads.iter().map(|row| (row.id.as_str(), row.sum.replies)).collect::<Vec<_>>(), [("t1", 1), ("t2", 1)]);
        assert_eq!(report.buckets.len(), 1);
        assert_eq!(report.models[0].within.as_deref(), Some("openrouter"));
        let one = store.usage_report(&Which { thread_id: Some("t2".into()), ..this_week() }).unwrap();
        assert_eq!((one.total.replies, one.models.len()), (1, 1));

        let (today, thread) = store.paid(Some("t1")).unwrap();
        assert_eq!((today, thread), (0.75, 9.75), "a day counts from midnight, a thread from its start");
        // Noted while this computer's clock was wrong.
        store.add_usage(&used("ahead", "t3", "m1", 7, Some(9.0)), now + TimeDelta::days(2)).unwrap();
        assert_eq!(store.paid(None).unwrap().0, 0.75);
        let plan = Used { paid_by: "plan", ..used("c", "t1", "m1", 100, Some(5.0)) };
        store.add_usage(&plan, now).unwrap();
        assert_eq!(store.paid(Some("t1")).unwrap(), (0.75, 9.75), "a plan is paid already");
        assert_eq!(store.usage_report(&this_week()).unwrap().total.paid_usd, 0.75);
    }

    /// Everything that goes through a whole table, as text.
    fn long_reads(store: &Store, thread: &crate::domain::Thread) -> Vec<String> {
        let month = Which { from: today() - Days::new(29), ..this_week() };
        let mut found = Vec::new();
        for which in [
            this_week(),
            month.clone(),
            Which { from: today(), ..this_week() },
            Which { thread_id: Some(thread.id.clone()), ..month.clone() },
            Which { project_id: Some("p1".into()), ..month.clone() },
            Which { provider_id: Some("codex".into()), model: Some("m1".into()), ..month },
        ] {
            found.push(serde_json::to_string(&store.usage_report(&which).unwrap()).unwrap());
            found.push(serde_json::to_string(&store.usage_lines(&which).unwrap()).unwrap());
        }
        found.push(format!("{:?} {:?}", store.unpriced_models().unwrap(), store.models_that_cost().unwrap()));
        found.push(format!("{:?}", store.training_counts().unwrap()));
        found.push(format!("{:?} {:?}", store.thread_contents(&thread.id).unwrap(), store.project_contents(&thread.project_id).unwrap()));
        found.push(serde_json::to_string(&store.search_messages("zebra", None, None, 10).unwrap()).unwrap());
        found
    }

    #[test]
    fn long_reads_keep_nobody_waiting_and_say_the_same() {
        let folder = crate::store::tests::Folder::new();
        let store = Store::open(&folder.0.join("nb-code.sqlite")).unwrap();
        let (thread, _) = crate::store::tests::thread_in(&store, &[("user", "a zebra"), ("assistant", "no zebra")]);
        for n in 0..400i64 {
            let row = Used {
                project_id: if n % 3 == 0 { "p1".into() } else { thread.project_id.clone() },
                thread_id: (n % 11 != 0).then(|| if n % 2 == 0 { thread.id.clone() } else { format!("t{}", n % 70) }),
                provider_id: ["openrouter", "codex", "local"][n as usize % 3].into(),
                paid_by: ["key", "plan", "local"][n as usize % 3],
                price_usd: (n % 7 != 0).then_some(n as f64 * 0.013),
                ..used(&format!("turn{}", n / 2), "", &format!("m{}", n % 5), n * 37 % 900, None)
            };
            store.add_usage(&row, Utc::now() - TimeDelta::hours(n * 5)).unwrap();
        }
        let epoch = store.get_active_epoch(&thread.project_id).unwrap().id;
        for (id, provenance) in [("a", "open_weight_trainable"), ("b", "frontier_eval_only"), ("c", "frontier_eval_only")] {
            store.insert_training_record(id, &thread.project_id, &epoch, None, provenance, "codex", "m", None, None).unwrap();
        }

        // The same chats in memory, where there is only the one connection everybody uses.
        let mut copy = Connection::open_in_memory().unwrap();
        rusqlite::backup::Backup::new(&store.connection(), &mut copy).unwrap().step(-1).unwrap();
        let in_memory = Store::with(copy).unwrap();
        let found = long_reads(&store, &thread);
        assert!(found.iter().all(|text| text.len() > 10), "{found:?}");
        assert_eq!(found, long_reads(&in_memory, &thread));

        // Only the connection that is changing something sees it before it is saved.
        let change = "BEGIN; DELETE FROM usage_log; DELETE FROM training_records; DELETE FROM timeline_items";
        store.connection().execute_batch(change).unwrap();
        let meanwhile = long_reads(&store, &thread);
        store.connection().execute_batch("ROLLBACK").unwrap();
        for (before, now) in found.iter().zip(&meanwhile) {
            assert_eq!(before, now, "read on the connection everybody waits for");
        }
    }

    #[test]
    fn a_report_is_of_one_moment() {
        let folder = crate::store::tests::Folder::new();
        let store = Store::open(&folder.0.join("nb-code.sqlite")).unwrap();
        store.add_usage(&used("a", "t1", "m1", 100, Some(0.5)), Utc::now()).unwrap();
        let replies = |conn: &Connection| conn.query_row("SELECT COUNT(*) FROM usage_log", [], |r| r.get::<_, i64>(0));
        let seen = store.read_aside(|conn| {
            let first = replies(conn)?;
            store.add_usage(&used("b", "t1", "m1", 100, Some(0.5)), Utc::now()).unwrap();
            Ok((first, replies(conn)?))
        });
        assert_eq!(seen.unwrap(), (1, 1), "a reply that is saved in between is in all of the numbers or in none");
        assert_eq!(store.usage_report(&this_week()).unwrap().total.replies, 2);
    }

    #[test]
    fn prices_can_come_later_and_be_changed() {
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now();
        store.add_usage(&used("a", "t1", "m", 1_000_000, None), now).unwrap();
        // The time after the last request is noted without tokens, and so without a price.
        let time = Used { tokens: Tokens::default(), price_from: None, ..used("a", "t1", "m", 0, Some(0.0)) };
        store.add_usage(&time, now).unwrap();
        assert_eq!(store.usage_report(&this_week()).unwrap().total.unpriced_tokens, 1_000_010);
        store.add_usage(&Used { price_from: Some("provider"), ..used("b", "t1", "m", 1_000_000, Some(7.0)) }, now).unwrap();
        let total = || store.usage_report(&this_week()).unwrap().total.price_usd;
        assert_eq!(store.unpriced_models().unwrap(), [("openrouter".to_string(), "m".to_string())]);
        let price = |input| Price { input, out: 0.0, read: Some(0.0), write: None };
        store.price_usage("openrouter", "m", price(2.0), false).unwrap();
        assert_eq!(total(), 8.0);
        store.price_usage("openrouter", "m", price(4.0), false).unwrap();
        assert_eq!(total(), 8.0, "a new list leaves the past alone");
        store.price_usage("openrouter", "m", price(4.0), true).unwrap();
        assert_eq!(total(), 9.0, "the user's price goes for everything but what the provider said itself");
        store.forget_own_price("openrouter", "m").unwrap();
        assert_eq!((total(), store.unpriced_models().unwrap().len()), (7.0, 1));
    }

    #[test]
    fn earlier_replies_are_taken_over_and_outlive_their_thread() {
        let (store, thread, _) = thread_with(&[]);
        let reply = TimelineItem {
            id: new_id("msg"),
            project_id: thread.project_id.clone(),
            epoch_id: store.get_active_epoch(&thread.project_id).unwrap().id,
            thread_id: Some(thread.id.clone()),
            lane_id: None,
            role: "assistant".into(),
            content: "Done".into(),
            metadata_json: "{}".into(),
            tokens_in: 900,
            tokens_out: 40,
            cached_tokens: 600,
            provider_id: Some("codex".into()),
            model: Some("gpt-6.3-astra".into()),
            node: None,
            latency_ms: Some(1500),
            created_at: Utc::now(),
        };
        store.append_timeline(&reply).unwrap();
        // What a helper hands back repeats the numbers of its own reply.
        store.append_timeline(&TimelineItem { id: new_id("msg"), role: "receipt".into(), ..reply }).unwrap();
        let before_it_was_kept = "DROP TABLE usage_log; DROP TABLE plan_readings";
        store.connection().execute_batch(before_it_was_kept).unwrap();
        prepare(&store.connection()).unwrap();

        let report = store.usage_report(&this_week()).unwrap();
        assert_eq!((report.total.replies, report.total.tokens_in, report.total.cached, report.total.worked_ms), (1, 900, 600, 1500));
        assert_eq!(report.threads[0].title.as_deref(), Some("T"));
        assert_eq!(store.unsettled_providers().unwrap(), ["codex"]);
        store.settle_provider("codex", "plan").unwrap();
        assert!(store.unsettled_providers().unwrap().is_empty());

        store.delete_thread(&thread.id).unwrap();
        prepare(&store.connection()).unwrap();
        let report = store.usage_report(&this_week()).unwrap();
        assert_eq!((report.total.replies, report.threads[0].title.clone()), (1, None), "the number stays, the name goes");
    }

    #[test]
    fn plan_readings_are_kept_when_they_change() {
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now();
        for (hours, used) in [(400, 1.0), (30, 10.0), (20, 10.0), (10, 14.0), (0, 20.0)] {
            store.note_plan_reading("codex/weekly", used, now - TimeDelta::hours(hours)).unwrap();
        }
        let since = store.plan_readings(now - TimeDelta::hours(24)).unwrap();
        assert_eq!(since["codex/weekly"].iter().map(|(_, used)| *used).collect::<Vec<_>>(), [10.0, 14.0, 20.0]);
    }

    #[test]
    fn what_was_cached_is_part_of_what_was_read() {
        let of = |input, [read, cached, cache_writes, written]: [i64; 4]| {
            let tokens = normalize_token_usage(input, Tokens { read, cached, cache_writes, written });
            assert!(tokens.cached + tokens.cache_writes <= tokens.read, "{tokens:?}");
            [tokens.read, tokens.cached, tokens.cache_writes, tokens.written]
        };
        assert_eq!(of(InputTokens::LeaveOutCached, [83_545, 1_287_920, 0, 4_200]), [1_371_465, 1_287_920, 0, 4_200]);
        assert_eq!(of(InputTokens::LeaveOutCached, [2, 18_500, 1_200, 367]), [19_702, 18_500, 1_200, 367]);
        assert_eq!(of(InputTokens::IncludeCached, [10_000, 8_000, 500, 250]), [10_000, 8_000, 500, 250]);
        assert_eq!(of(InputTokens::IncludeCached, [200, 1_000, 100, 50]), [1_300, 1_000, 100, 50]);
        assert_eq!(of(InputTokens::LeaveOutCached, [-5, -1, i64::MAX, 3]), [i64::MAX, 0, i64::MAX, 3]);
    }

    #[test]
    fn counts_of_earlier_versions_that_left_out_the_cache_are_put_right() {
        let folder = crate::store::tests::Folder::new();
        let path = folder.0.join("nb-code.sqlite");
        let store = Store::open(&path).unwrap();
        let (thread, items) = crate::store::tests::thread_in(&store, &[("assistant", "Done"), ("assistant", "Again")]);
        for (turn, read) in [("wrong", 83_545), ("right", 2_000_000)] {
            let tokens = Tokens { read, cached: 1_287_920, cache_writes: 0, written: 500 };
            store.add_usage(&Used { tokens, ..used(turn, &thread.id, "gemini", 0, None) }, Utc::now()).unwrap();
        }
        let old = format!("UPDATE timeline_items SET place = NULL, tokens_in = 10, cached_tokens = 90 WHERE id = '{}'", items[0]);
        store.connection().execute_batch(&old).unwrap();
        drop(store);
        for _ in 0..2 {
            let store = Store::open(&path).unwrap();
            store.finish_update().unwrap();
            assert_eq!(store.usage_report(&this_week()).unwrap().total.tokens_in, 83_545 + 1_287_920 + 2_000_000);
            assert_eq!(store.thread_usage(&thread.id).unwrap(), (2, 110, 4, 95));
        }
    }
}
