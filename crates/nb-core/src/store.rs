use crate::backup::{self, Recovery};
use crate::blobs::{Ahead, Blobs, Prepared};
use crate::domain::*;
use crate::organize::{BY_PERSON, ThreadPlace};
use crate::outside::Sandbox;
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::collections::{BTreeMap, HashMap};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Stored in the file as `user_version`. An app refuses a file with a higher number than its own, so
/// raise it only when older versions would damage what this one writes: after a failed update the
/// previous version is started again and has to open the same file.
const SCHEMA_VERSION: i64 = 1;

/// How long to wait for another program that uses the file.
pub(crate) const BUSY_TIMEOUT: Duration = Duration::from_secs(15);

/// Bounded warm pool of `SQLITE_OPEN_READ_ONLY` connections on WAL-mode file databases,
/// sized by host RAM so an 8 GB M1 stays under ~16 MiB total SQLite cache while larger hosts
/// scale up cleanly to 16 parallel readers.
fn host_ram_gb() -> u64 {
    crate::all_memory().map(|b| (b >> 30).max(4)).unwrap_or(16)
}

fn read_pool_profile() -> (usize, usize, i64, i64) {
    // (max_conns, prewarm, cache_size_kib_neg, mmap_bytes)
    let ram = host_ram_gb();
    if ram <= 12 {
        (8, 2, -1_000, 16_777_216)
    } else if ram <= 24 {
        (12, 3, -1_500, 33_554_432)
    } else {
        (16, 4, -2_000, 67_108_864)
    }
}

fn writer_cache_profile() -> (i64, i64) {
    // (cache_size_kib_neg, mmap_bytes)
    let ram = host_ram_gb();
    if ram <= 12 {
        (-8_192, 33_554_432)
    } else if ram <= 24 {
        (-16_384, 67_108_864)
    } else {
        (-32_768, 134_217_728)
    }
}

thread_local! {
    /// Optional thread-local pinned read connection scoped by `Store::with_pinned_read`,
    /// eliminating 15+ mutex checkouts on multi-query endpoints like `thread_state_api`.
    static PINNED_READ_CONN: std::cell::RefCell<Option<(PathBuf, Connection)>> = const { std::cell::RefCell::new(None) };
}

struct ReadPoolState {
    idle: Vec<Connection>,
    opened: usize,
}

pub(crate) struct ReadPool {
    path: PathBuf,
    max_conns: AtomicUsize,
    cache_size_kib_neg: i64,
    mmap_bytes: i64,
    state: Mutex<ReadPoolState>,
    available: Condvar,
}

impl ReadPool {
    fn new(path: PathBuf) -> Self {
        let (max_conns, prewarm, cache_size_kib_neg, mmap_bytes) = read_pool_profile();
        let pool = Self {
            path,
            max_conns: AtomicUsize::new(max_conns),
            cache_size_kib_neg,
            mmap_bytes,
            state: Mutex::new(ReadPoolState { idle: Vec::with_capacity(max_conns), opened: 0 }),
            available: Condvar::new(),
        };
        let mut st = pool.state.lock().unwrap_or_else(PoisonError::into_inner);
        for _ in 0..prewarm {
            if let Ok(conn) = pool.open_conn() {
                st.idle.push(conn);
                st.opened += 1;
            }
        }
        drop(st);
        pool
    }

    fn set_max_conns(&self, max: usize) {
        let max = max.max(1);
        self.max_conns.store(max, Ordering::Release);
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        while st.idle.len() > max {
            st.idle.pop();
            st.opened = st.opened.saturating_sub(1);
        }
        self.available.notify_all();
    }

    fn open_conn(&self) -> rusqlite::Result<Connection> {
        let conn = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "query_only", "ON")?;
        conn.pragma_update(None, "cache_size", self.cache_size_kib_neg)?;
        conn.pragma_update(None, "mmap_size", self.mmap_bytes)?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        Ok(conn)
    }

    fn checkout(&self) -> rusqlite::Result<Connection> {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(conn) = st.idle.pop() {
                return Ok(conn);
            }
            if st.opened < self.max_conns.load(Ordering::Acquire) {
                st.opened += 1;
                drop(st);
                match self.open_conn() {
                    Ok(conn) => return Ok(conn),
                    Err(e) => {
                        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                        st.opened = st.opened.saturating_sub(1);
                        self.available.notify_one();
                        return Err(e);
                    }
                }
            }
            st = self.available.wait(st).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn checkin(&self, conn: Connection) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if conn.is_autocommit() && st.idle.len() < self.max_conns.load(Ordering::Acquire) {
            st.idle.push(conn);
        } else {
            st.opened = st.opened.saturating_sub(1);
        }
        self.available.notify_one();
    }

    fn clear(&self) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let dropped = st.idle.len();
        st.idle.clear();
        st.opened = st.opened.saturating_sub(dropped);
        self.available.notify_all();
    }
}

/// Guard around the single SQLite writer connection that automatically bumps `data_version` on drop
/// so every read cache in `nb-daemon` invalidates with zero risk of missing a mutation path.
pub(crate) struct WriteGuard<'a> {
    guard: MutexGuard<'a, Connection>,
    data_version: &'a AtomicU64,
}

impl Deref for WriteGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.guard
    }
}

impl DerefMut for WriteGuard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.guard
    }
}

impl Drop for WriteGuard<'_> {
    fn drop(&mut self) {
        self.data_version.fetch_add(1, Ordering::Release);
    }
}

pub(crate) enum ReadGuard<'a> {
    Pinned { pool: &'a ReadPool, conn: Option<Connection> },
    Pooled { pool: &'a ReadPool, conn: Option<Connection> },
    Shared(MutexGuard<'a, Connection>),
}

impl Deref for ReadGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        match self {
            Self::Pinned { conn, .. } | Self::Pooled { conn, .. } => conn.as_ref().expect("pooled connection present"),
            Self::Shared(guard) => guard,
        }
    }
}

impl Drop for ReadGuard<'_> {
    fn drop(&mut self) {
        match self {
            Self::Pinned { pool, conn } => {
                if let Some(conn) = conn.take() {
                    let returned = PINNED_READ_CONN.try_with(|cell| {
                        let mut slot = cell.borrow_mut();
                        if slot.is_none() {
                            *slot = Some((pool.path.clone(), conn));
                            None
                        } else {
                            Some(conn)
                        }
                    });
                    match returned {
                        Ok(None) => {}
                        Ok(Some(conn)) => pool.checkin(conn),
                        Err(_) => {}
                    }
                }
            }
            Self::Pooled { pool, conn } => {
                if let Some(conn) = conn.take() {
                    pool.checkin(conn);
                }
            }
            Self::Shared(_) => {}
        }
    }
}

/// Short-TTL cache for project root filesystem mtime probes used in `list_workspace_tree`.
const ROOT_TOUCH_TTL: Duration = Duration::from_secs(10);
static ROOT_TOUCH_CACHE: LazyLock<Mutex<HashMap<String, (Instant, Option<DateTime<Utc>>)>>> = LazyLock::new(Mutex::default);

fn cached_root_mtime(workspace_root: &str) -> Option<DateTime<Utc>> {
    {
        let cache = ROOT_TOUCH_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, dt)) = cache.get(workspace_root)
            && at.elapsed() < ROOT_TOUCH_TTL
        {
            return *dt;
        }
    }
    let root_path = Path::new(workspace_root);
    let mut latest: Option<DateTime<Utc>> = None;
    for probe in [root_path.join(".git/index"), root_path.join(".git/logs/HEAD"), root_path.to_path_buf()] {
        if let Ok(meta) = std::fs::metadata(&probe)
            && let Ok(mod_t) = meta.modified()
        {
            let dt: DateTime<Utc> = mod_t.into();
            if latest.is_none_or(|prev| dt > prev) {
                latest = Some(dt);
            }
        }
    }
    let mut cache = ROOT_TOUCH_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if cache.len() >= 512 {
        cache.retain(|_, (at, _)| at.elapsed() < ROOT_TOUCH_TTL);
    }
    cache.insert(workspace_root.to_string(), (Instant::now(), latest));
    latest
}

/// Columns added after a table first shipped: table, column, definition.
const ADDED_COLUMNS: &[(&str, &str, &str)] = &[
    ("projects", "master_enabled", "INTEGER NOT NULL DEFAULT 0"),
    ("projects", "pinned", "INTEGER NOT NULL DEFAULT 0"),
    ("projects", "archived", "INTEGER NOT NULL DEFAULT 0"),
    ("projects", "group_name", "TEXT"),
    ("projects", "profile_id", "TEXT"),
    ("projects", "icon_path", "TEXT"),
    // What was there before goes on as it did. Only new projects start in the usual sandbox.
    ("projects", "sandbox_mode", "TEXT NOT NULL DEFAULT 'off'"),
    ("projects", "sandbox_ports", "TEXT NOT NULL DEFAULT '[]'"),
    ("projects", "default_execution_env", "TEXT"),
    ("threads", "target_host", "TEXT NOT NULL DEFAULT 'mac'"),
    ("threads", "provider_session_id", "TEXT"),
    ("threads", "provider_session_driver", "TEXT"),
    ("threads", "worktree_base_branch", "TEXT"),
    ("threads", "context_window_override", "INTEGER"),
    ("threads", "pinned_rank", "INTEGER"),
    ("threads", "snoozed_until", "TEXT"),
    ("threads", "woke_at", "TEXT"),
    ("threads", "named_by", "TEXT"),
    ("threads", "unread", "TEXT"),
    ("threads", "unread_detail", "TEXT"),
    ("threads", "mode", "TEXT NOT NULL DEFAULT 'build'"),
    ("threads", "speed", "TEXT NOT NULL DEFAULT ''"),
    ("threads", "agent_mode", "TEXT NOT NULL DEFAULT ''"),
    ("threads", "runs_on", "TEXT NOT NULL DEFAULT ''"),
    ("threads", "execution_env", "TEXT"),
    ("threads", "led_by", "TEXT"),
    ("threads", "leader_knows", "TEXT NOT NULL DEFAULT ''"),
    ("threads", "sandbox_mode", "TEXT"),
    ("threads", "from_outside", "INTEGER NOT NULL DEFAULT 0"),
    ("threads", "stopped_by_person", "INTEGER NOT NULL DEFAULT 0"),
    ("threads", "about_a_fork", "INTEGER NOT NULL DEFAULT 0"),
    ("timeline_items", "thread_id", "TEXT"),
    ("timeline_items", "place", "INTEGER"),
    ("subagent_lanes", "parent_thread_id", "TEXT"),
    ("subagent_lanes", "parent_lane_id", "TEXT"),
    ("subagent_lanes", "depth", "INTEGER NOT NULL DEFAULT 0"),
    ("subagent_lanes", "activity_detail", "TEXT"),
    ("subagent_lanes", "crew_id", "TEXT"),
    ("subagent_lanes", "session_id", "TEXT"),
    ("subagent_lanes", "session_driver", "TEXT"),
    ("subagent_lanes", "start_commit", "TEXT"),
    ("subagent_lanes", "start_tree", "TEXT"),
    ("subagent_lanes", "proven_tree", "TEXT"),
    ("subagent_lanes", "own_folder", "TEXT"),
    ("subagent_lanes", "own_branch", "TEXT"),
    ("subagent_lanes", "by_agent", "INTEGER NOT NULL DEFAULT 0"),
    ("subagent_lanes", "auto_route", "INTEGER"),
    ("approvals", "thread_id", "TEXT"),
    ("turn_checkpoints", "after_tree_sha", "TEXT"),
    ("swarm_subtasks", "caller", "TEXT NOT NULL DEFAULT ''"),
    ("swarm_subtasks", "expires_at", "TEXT NOT NULL DEFAULT ''"),
    ("swarm_notes", "caller", "TEXT NOT NULL DEFAULT ''"),
    ("swarm_notes", "verdict", "TEXT NOT NULL DEFAULT ''"),
    ("swarm_notes", "reviewer", "TEXT NOT NULL DEFAULT ''"),
    ("swarm_notes", "review", "TEXT NOT NULL DEFAULT ''"),
    ("swarm_landed", "caller", "TEXT NOT NULL DEFAULT ''"),
    ("swarm_landed", "verdict", "TEXT NOT NULL DEFAULT ''"),
    ("swarm_landed", "reviewer", "TEXT NOT NULL DEFAULT ''"),
    ("swarm_landed", "review", "TEXT NOT NULL DEFAULT ''"),
    ("thought_queue", "by_agent", "INTEGER NOT NULL DEFAULT 0"),
    // A pre-existing code review did not attest to the task's acceptance check.
    ("mission_reviews", "passed_check", "TEXT NOT NULL DEFAULT ''"),
    ("mission_tasks", "agent", "TEXT NOT NULL DEFAULT ''"),
    ("mission_tasks", "reviewer_agent", "TEXT NOT NULL DEFAULT ''"),
    ("project_directions", "kind", "TEXT NOT NULL DEFAULT 'general'"),
    ("project_directions", "pinned", "INTEGER NOT NULL DEFAULT 0"),
    ("project_directions", "refs_json", "TEXT NOT NULL DEFAULT '[]'"),
    ("outside_copies", "changed_at", "TEXT NOT NULL DEFAULT ''"),
    ("outside_copies", "whose", "TEXT NOT NULL DEFAULT ''"),
    ("outside_copies", "branch", "TEXT NOT NULL DEFAULT ''"),
    ("project_review_settings", "reviewer", "TEXT"),
];

/// Without a number, what led to an answer comes before it.
macro_rules! number_or_role {
    () => {
        "COALESCE(place, CASE role WHEN 'user' THEN 0 WHEN 'reasoning' THEN 1 WHEN 'assistant' THEN 3 WHEN 'summary' THEN 4 ELSE 2 END)"
    };
}

/// Where a message stands in its conversation: by its time, and among those of one moment by the number in `place`.
/// Messages of earlier versions have none until `number_earlier_messages` gets to them. Of one moment, those without
/// came later: an earlier version wrote them after an update that failed. Up to 0.10.0 `seq` is what a query calls
/// the row, so a column of that name would change the order there.
pub(crate) const PLACE: &str = concat!("created_at, place IS NULL, ", number_or_role!(), ", rowid");
pub(crate) const LAST_FIRST: &str = concat!("created_at DESC, place IS NULL DESC, ", number_or_role!(), " DESC, rowid DESC");

/// Marks threads whose latest `user`/`assistant` message was stopped, unless a leader did it.
pub(crate) fn stopped_by_person_backfill_sql() -> String {
    format!(
        "WITH last_msg AS MATERIALIZED (
             SELECT id, (
                 SELECT metadata_json FROM timeline_items
                 WHERE thread_id = threads.id AND lane_id IS NULL AND role IN ('user', 'assistant')
                 ORDER BY {LAST_FIRST} LIMIT 1
             ) AS meta
             FROM threads
         )
         UPDATE threads SET stopped_by_person = 1
         WHERE id IN (
             SELECT id FROM last_msg
             WHERE CASE WHEN json_valid(meta)
                 THEN json_type(meta, '$.stopped_by_user') = 'true'
                      AND json_extract(meta, '$.stopped_by') IS NOT 'leader'
                 ELSE 0 END = 1
         )"
    )
}

/// Keep the project in sync with its Master inside the same transaction. Check the role at write
/// time since the person may have chosen another Master in the meantime.
pub(crate) fn set_master_enabled_for_thread(conn: &Connection, thread_id: &str, enabled: bool) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE projects SET master_enabled = ?1, updated_at = ?2
         WHERE id = (SELECT project_id FROM threads WHERE id = ?3 AND kind = 'master') AND master_enabled != ?1",
        params![enabled, Utc::now().to_rfc3339(), thread_id],
    )?;
    Ok(())
}

/// Whether a chat is about a pull request from a fork: it is so in a copy whose files a stranger wrote (using Gap 4's note
/// of whose files a copy holds), and stays so without the copy. Copies from before that note still fall back to the linked
/// pull request, because work that came back from Boat shares the table without a name.
pub(crate) fn is_about_a_fork(conn: &Connection, thread_id: &str) -> rusqlite::Result<bool> {
    let sql = "SELECT t.about_a_fork, t.worktree_path, c.whose,
                      EXISTS (SELECT 1 FROM thread_pull_requests AS pull
                              WHERE pull.thread_id = t.id AND json_extract(pull.body, '$.fork_by') IS NOT NULL)
               FROM threads AS t
               LEFT JOIN outside_copies AS c ON c.root = t.worktree_path
               WHERE t.id = ?1";
    let Some((marked, copy, whose, has_fork_pr)): Option<(bool, Option<String>, Option<String>, bool)> =
        conn.query_row(sql, params![thread_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional()?
    else {
        return Ok(false);
    };
    if marked {
        return Ok(true);
    }
    let Some(copy) = copy else { return Ok(false) };
    let path = Path::new(&copy);
    if crate::outside::whose(path).is_some() {
        return Ok(crate::outside::is_strangers(path));
    }
    Ok(whose.as_deref() == Some("") && has_fork_pr)
}

/// Remembers the branch of a copy from outside, so a new chat started from it later still knows whose files it holds.
pub(crate) fn note_copy_branch(conn: &Connection, root: Option<&str>, branch: Option<&str>) -> rusqlite::Result<()> {
    if let (Some(root), Some(branch)) = (root, branch.filter(|b| !b.is_empty())) {
        conn.execute("UPDATE outside_copies SET branch = ?2 WHERE root = ?1", params![root, branch])?;
    }
    Ok(())
}

/// Bounded group-commit writer for high-frequency async SQLite mutations (`CreateLane`,
/// `FinishLane`, `AppendTimeline`, `SendQueuedThoughts`).
/// Drains up to 64 concurrently waiting writes into ONE `BEGIN IMMEDIATE ... COMMIT` WAL
/// transaction with zero artificial delay, falling back to per-op replay only on error so
/// every caller receives exact individual semantics and full crash durability.
const BATCH_MAX_OPS: usize = 64;
const BLOB_INLINE_THRESHOLD: usize = 16 * 1024;

enum BatchWriteOp {
    CreateLane {
        lane: Box<SubagentLane>,
        prompt_item: Box<TimelineItem>,
        saved: Prepared,
        gates_json: String,
        receipt_json: Option<String>,
        is_auto: bool,
        reply: tokio::sync::oneshot::Sender<Result<()>>,
    },
    FinishLane {
        lane_id: String,
        status: String,
        activity_detail: Option<String>,
        gates_json: String,
        receipt_json: String,
        now: String,
        items: Vec<(TimelineItem, Prepared)>,
        reply: tokio::sync::oneshot::Sender<Result<bool>>,
    },
    AppendTimeline {
        items: Vec<(TimelineItem, Prepared)>,
        reply: tokio::sync::oneshot::Sender<Result<()>>,
    },
    SendQueuedThoughts {
        ids: Vec<String>,
        message: Box<TimelineItem>,
        saved: Prepared,
        running_turn: Option<(String, String)>,
        clear_retry_id: Option<String>,
        reply: tokio::sync::oneshot::Sender<Result<bool>>,
    },
}

enum BatchOutcome {
    Unit,
    Bool(bool),
}

struct BatchWriterInner {
    tx: Option<std::sync::mpsc::Sender<BatchWriteOp>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

struct BatchWriter {
    conn: Arc<Mutex<Connection>>,
    data_version: Arc<AtomicU64>,
    inner: Mutex<Option<BatchWriterInner>>,
}

impl BatchWriter {
    fn new(conn: Arc<Mutex<Connection>>, data_version: Arc<AtomicU64>) -> Self {
        Self { conn, data_version, inner: Mutex::new(None) }
    }

    fn submit(&self, op: BatchWriteOp) -> Result<()> {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        // One that failed must not take everything after it along.
        if guard.as_ref().and_then(|writer| writer.handle.as_ref()).is_none_or(std::thread::JoinHandle::is_finished) {
            let (tx, rx) = std::sync::mpsc::channel();
            let conn = self.conn.clone();
            let data_version = self.data_version.clone();
            let handle = std::thread::Builder::new()
                .name("nb-sqlite-commit".into())
                .spawn(move || run_batch_writer(rx, conn, data_version))
                .context("failed to spawn sqlite group-commit thread")?;
            *guard = Some(BatchWriterInner { tx: Some(tx), handle: Some(handle) });
        }
        let tx =
            guard.as_ref().and_then(|inner| inner.tx.as_ref()).ok_or_else(|| anyhow::anyhow!("sqlite group-commit writer is shut down"))?;
        tx.send(op).map_err(|_| anyhow::anyhow!("sqlite group-commit writer channel closed"))
    }
}

impl Drop for BatchWriter {
    fn drop(&mut self) {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(mut inner) = inner {
            drop(inner.tx.take());
            if let Some(handle) = inner.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

fn lock_writer_conn(conn: &Mutex<Connection>) -> MutexGuard<'_, Connection> {
    conn.lock().unwrap_or_else(|poisoned| {
        let guard = poisoned.into_inner();
        if !guard.is_autocommit() {
            let _ = guard.execute_batch("ROLLBACK");
        }
        conn.clear_poison();
        guard
    })
}

fn run_batch_writer(rx: std::sync::mpsc::Receiver<BatchWriteOp>, conn: Arc<Mutex<Connection>>, data_version: Arc<AtomicU64>) {
    let mut batch: Vec<BatchWriteOp> = Vec::with_capacity(BATCH_MAX_OPS);
    while let Ok(first) = rx.recv() {
        batch.clear();
        batch.push(first);
        while batch.len() < BATCH_MAX_OPS {
            match rx.try_recv() {
                Ok(op) => batch.push(op),
                Err(_) => break,
            }
        }
        execute_batch(&conn, &data_version, &mut batch);
    }
}

fn apply_create_lane_in_tx(
    tx: &rusqlite::Transaction<'_>,
    lane: &SubagentLane,
    prompt_item: &TimelineItem,
    saved: &Prepared,
    gates_json: &str,
    receipt_json: Option<&str>,
    is_auto: bool,
) -> Result<()> {
    let [folder, branch, own_folder, own_branch] = lane.copy_columns();
    insert_timeline_prepared(tx, prompt_item, saved)?;
    tx.prepare_cached(
        "INSERT INTO subagent_lanes
         (id, project_id, parent_epoch_id, parent_thread_id, parent_lane_id, depth,
          agent_role, title, prompt, provider_id, model, effort, worktree_path, branch,
          status, activity_detail, gates_json, receipt_json, created_at, updated_at, crew_id, start_commit, start_tree,
          own_folder, own_branch, by_agent, auto_route)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25,
          ?26, ?27)",
    )?
    .execute(params![
        lane.id,
        lane.project_id,
        lane.parent_epoch_id,
        lane.parent_thread_id,
        lane.parent_lane_id,
        lane.depth as i64,
        lane.agent_role.as_str(),
        lane.title,
        lane.prompt,
        lane.provider_id,
        lane.model,
        lane.effort,
        folder,
        branch,
        lane.status,
        lane.activity_detail,
        gates_json,
        receipt_json,
        lane.created_at.to_rfc3339(),
        lane.updated_at.to_rfc3339(),
        lane.crew_id,
        lane.start_commit,
        lane.start_tree,
        own_folder,
        own_branch,
        lane.by_agent,
        is_auto,
    ])?;
    Ok(())
}

fn apply_finish_lane_in_tx(
    tx: &rusqlite::Transaction<'_>,
    lane_id: &str,
    status: &str,
    activity_detail: Option<&str>,
    gates_json: &str,
    receipt_json: &str,
    now: &str,
    items: &[(TimelineItem, Prepared)],
) -> Result<bool> {
    let changed = tx
        .prepare_cached(
            "UPDATE subagent_lanes
             SET status = ?1,
                 activity_detail = ?2,
                 gates_json = ?3,
                 receipt_json = ?4,
                 updated_at = ?5
             WHERE id = ?6 AND status != 'cancelled'",
        )?
        .execute(params![status, activity_detail, gates_json, receipt_json, now, lane_id])?;
    if changed == 0 {
        return Ok(false);
    }
    let _ = tx.prepare_cached("DELETE FROM retries WHERE id = ?1")?.execute(params![lane_id]);
    let _ = tx.prepare_cached("DELETE FROM team_leases WHERE lane_id = ?1 AND is_local = 1")?.execute(params![lane_id]);
    if !matches!(status, "running" | "queued" | "awaiting_approval") {
        crate::swarm::free_caller(tx, lane_id)?;
    }
    for (item, saved) in items {
        insert_timeline_prepared(tx, item, saved)?;
    }
    Ok(true)
}

fn apply_batch_op(tx: &mut rusqlite::Transaction<'_>, op: &BatchWriteOp) -> Result<BatchOutcome> {
    match op {
        BatchWriteOp::CreateLane { lane, prompt_item, saved, gates_json, receipt_json, is_auto, .. } => {
            apply_create_lane_in_tx(tx, lane, prompt_item, saved, gates_json, receipt_json.as_deref(), *is_auto)?;
            Ok(BatchOutcome::Unit)
        }
        BatchWriteOp::FinishLane { lane_id, status, activity_detail, gates_json, receipt_json, now, items, .. } => {
            let ok = apply_finish_lane_in_tx(tx, lane_id, status, activity_detail.as_deref(), gates_json, receipt_json, now, items)?;
            Ok(BatchOutcome::Bool(ok))
        }
        BatchWriteOp::AppendTimeline { items, .. } => {
            for (item, saved) in items {
                insert_timeline_prepared(tx, item, saved)?;
            }
            Ok(BatchOutcome::Unit)
        }
        BatchWriteOp::SendQueuedThoughts { ids, message, saved, running_turn, clear_retry_id, .. } => {
            if !ids.is_empty() {
                let sp = tx.savepoint()?;
                for id in ids {
                    let taken = sp
                        .prepare_cached("UPDATE thought_queue SET status = 'absorbed' WHERE id = ?1 AND status = 'queued'")?
                        .execute(params![id])?;
                    if taken == 0 {
                        // Dropping `sp` rolls back any earlier absorbed rows cleanly without aborting the batch.
                        return Ok(BatchOutcome::Bool(false));
                    }
                }
                if let Some((tid, snap)) = running_turn {
                    sp.prepare_cached(
                        "INSERT INTO running_turns (thread_id, snapshot_json) VALUES (?1, ?2)
                         ON CONFLICT(thread_id) DO UPDATE SET snapshot_json = excluded.snapshot_json",
                    )?
                    .execute(params![tid, snap])?;
                }
                insert_timeline_prepared(&sp, message, saved)?;
                if let Some(retry_tid) = clear_retry_id {
                    let _ = sp.prepare_cached("DELETE FROM retries WHERE id = ?1")?.execute(params![retry_tid]);
                }
                sp.commit()?;
            } else {
                if let Some((tid, snap)) = running_turn {
                    tx.prepare_cached(
                        "INSERT INTO running_turns (thread_id, snapshot_json) VALUES (?1, ?2)
                         ON CONFLICT(thread_id) DO UPDATE SET snapshot_json = excluded.snapshot_json",
                    )?
                    .execute(params![tid, snap])?;
                }
                insert_timeline_prepared(tx, message, saved)?;
                if let Some(retry_tid) = clear_retry_id {
                    let _ = tx.prepare_cached("DELETE FROM retries WHERE id = ?1")?.execute(params![retry_tid]);
                }
            }
            Ok(BatchOutcome::Bool(true))
        }
    }
}

fn deliver_outcome(op: BatchWriteOp, outcome: Result<BatchOutcome>) {
    match op {
        BatchWriteOp::CreateLane { reply, .. } | BatchWriteOp::AppendTimeline { reply, .. } => {
            let _ = reply.send(outcome.map(|_| ()));
        }
        BatchWriteOp::FinishLane { reply, .. } | BatchWriteOp::SendQueuedThoughts { reply, .. } => {
            let _ = reply.send(outcome.map(|o| matches!(o, BatchOutcome::Bool(true))));
        }
    }
}

fn execute_batch(conn: &Mutex<Connection>, data_version: &AtomicU64, batch: &mut Vec<BatchWriteOp>) {
    let mut guard = lock_writer_conn(conn);
    let fast_result: Result<Vec<BatchOutcome>> = (|| {
        let mut tx = guard.transaction()?;
        let mut outcomes = Vec::with_capacity(batch.len());
        for op in batch.iter() {
            outcomes.push(apply_batch_op(&mut tx, op)?);
        }
        tx.commit()?;
        Ok(outcomes)
    })();

    if let Ok(outcomes) = fast_result {
        drop(guard);
        data_version.fetch_add(1, Ordering::Release);
        for (op, outcome) in batch.drain(..).zip(outcomes) {
            deliver_outcome(op, Ok(outcome));
        }
        return;
    }

    // Rare error path: replay each op in its own transaction so healthy ops still commit cleanly
    // and only the failing op receives its exact error.
    let mut results = Vec::with_capacity(batch.len());
    for op in batch.iter() {
        let res = (|| -> Result<BatchOutcome> {
            let mut tx = guard.transaction()?;
            let out = apply_batch_op(&mut tx, op)?;
            tx.commit()?;
            Ok(out)
        })();
        results.push(res);
    }
    drop(guard);
    data_version.fetch_add(1, Ordering::Release);
    for (op, res) in batch.drain(..).zip(results) {
        deliver_outcome(op, res);
    }
}

/// Deep persistence module backed by SQLite WAL + FTS5 with a warm read-only connection pool.
/// All queries are indexed and bounded; concurrent readers never block on the writer mutex.
/// NOTE: Drop order is critical: `batch_writer` MUST be declared first (joins its writer thread),
/// then `read_pool` (closes all read-only WAL handles), then `conn` last (allows SQLite to
/// cleanly checkpoint and remove `-wal`/`-shm`).
#[derive(Clone)]
pub struct Store {
    batch_writer: Arc<BatchWriter>,
    read_pool: Option<Arc<ReadPool>>,
    conn: Arc<Mutex<Connection>>,
    data_version: Arc<AtomicU64>,
    activity_version: Arc<AtomicU64>,
    /// The version of the data it was counted in, and the count.
    running_lanes_cache: Arc<Mutex<(u64, usize)>>,
    swarm_presence_cache: Arc<Mutex<(u64, HashMap<String, bool>)>>,
    live_lane_activity: Arc<std::sync::RwLock<HashMap<String, String>>>,
    pub(crate) pending_usage: Arc<Mutex<Vec<(crate::usage_log::Used, DateTime<Utc>)>>>,
    /// Held by whoever saves what waits there.
    pub(crate) flushing_usage: Arc<Mutex<()>>,
    pub(crate) indexing: Arc<AtomicBool>,
    /// How often a rewrite of the search index was asked for.
    pub(crate) rewrites: Arc<AtomicU64>,
    pub(crate) rewriting: Arc<Mutex<()>>,
    recovery: Option<Recovery>,
    pub(crate) backup_problem: Arc<Mutex<Option<String>>>,
    pub(crate) blobs: Blobs,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // The rest of a restore that was cut off, as large as the database.
        let _ = std::fs::remove_file(backup::draft_for(path));
        if !backup::lost_its_content(path) {
            match Self::open_file(path) {
                Err(e) if backup::is_damaged(&e) => {}
                opened => return opened,
            }
        }
        let recovery = backup::recover(path)?;
        Ok(Self { recovery: Some(recovery), ..Self::open_file(path)? })
    }

    /// Set when this start found the database damaged.
    pub fn recovery(&self) -> Option<&Recovery> {
        self.recovery.as_ref()
    }

    pub(crate) fn open_file(path: &Path) -> Result<Self> {
        #[cfg(unix)]
        keep_private(path).with_context(|| format!("could not protect {}", path.display()))?;
        let conn = Connection::open(path).with_context(|| format!("failed to open NB Code database at {}", path.display()))?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // On macOS a plain fsync stays in the drive's cache, so a power cut could damage the file.
        conn.pragma_update(None, "checkpoint_fullfsync", "ON")?;
        // Writer page cache & mmap sized to host RAM; 64 MiB WAL auto-checkpoint prevents mid-burst stalls
        // while preserving fullfsync durability.
        let (writer_cache, writer_mmap) = writer_cache_profile();
        conn.pragma_update(None, "cache_size", writer_cache)?;
        conn.pragma_update(None, "mmap_size", writer_mmap)?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "wal_autocheckpoint", 16_384)?;
        // A large import would otherwise leave its write-ahead log at full size for good.
        conn.pragma_update(None, "journal_size_limit", 64 * 1024 * 1024)?;
        let store = Self::with(conn).with_context(|| format!("could not prepare the database at {}", path.display()))?;
        let store = Self { blobs: Blobs::next_to(path), read_pool: Some(Arc::new(ReadPool::new(path.to_path_buf()))), ..store };
        store.remember_outside_copies(Some(path))?;
        crate::outside::allowed_before(&store.connection())?;
        store.tell_who_is_sandboxed()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::with(Connection::open_in_memory()?)
    }

    /// Caps the read-only WAL connection pool to `max_conns` (at least 1). Used in tests to prove
    /// `with_pinned_read` and multi-query routes never deadlock by checking out a second connection.
    pub fn set_read_pool_cap(&self, max_conns: usize) {
        if let Some(pool) = &self.read_pool {
            pool.set_max_conns(max_conns);
        }
    }

    pub(crate) fn with(mut conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // Text that is deleted or changed otherwise stays readable in the file until something else needs its place.
        conn.pragma_update(None, "secure_delete", "ON")?;
        // Otherwise one that reads before it writes fails when another program wrote in between.
        conn.set_transaction_behavior(TransactionBehavior::Immediate);
        Self::migrate(&mut conn)?;
        let indexing = crate::search::is_unfinished(&conn)?;
        let conn = Arc::new(Mutex::new(conn));
        let data_version = Arc::new(AtomicU64::new(1));
        let batch_writer = Arc::new(BatchWriter::new(conn.clone(), data_version.clone()));
        Ok(Self {
            batch_writer,
            read_pool: None,
            conn,
            data_version,
            activity_version: Arc::new(AtomicU64::new(1)),
            running_lanes_cache: Arc::default(),
            swarm_presence_cache: Arc::default(),
            live_lane_activity: Arc::default(),
            pending_usage: Arc::default(),
            flushing_usage: Arc::default(),
            indexing: Arc::new(AtomicBool::new(indexing)),
            rewrites: Arc::default(),
            rewriting: Arc::default(),
            recovery: None,
            backup_problem: Arc::default(),
            blobs: Blobs::none(),
        })
    }

    /// Monotonic version counter bumped automatically after every SQLite write.
    pub fn data_version(&self) -> u64 {
        self.data_version.load(Ordering::Acquire)
    }

    /// Monotonic version counter bumped on transient in-memory lane activity updates (separate from
    /// `data_version` so streaming subagent labels never falsely invalidate SQLite read caches).
    pub fn activity_version(&self) -> u64 {
        self.activity_version.load(Ordering::Acquire)
    }

    /// Updates a running lane's transient activity text in RAM without issuing a SQLite WAL write
    /// or invalidating SQLite read caches.
    pub fn set_live_lane_activity(&self, lane_id: &str, detail: impl Into<String>) {
        self.live_lane_activity.write().unwrap_or_else(|e| e.into_inner()).insert(lane_id.to_string(), detail.into());
        self.activity_version.fetch_add(1, Ordering::Release);
    }

    /// Clears a lane's transient RAM activity text once it finishes or pauses.
    pub fn clear_live_lane_activity(&self, lane_id: &str) {
        if self.live_lane_activity.write().unwrap_or_else(|e| e.into_inner()).remove(lane_id).is_some() {
            self.activity_version.fetch_add(1, Ordering::Release);
        }
    }

    /// Fast cached check for whether a project has any active swarm notes, claims, tasks, or landed items.
    /// Lets 2,000 subagents on quiet projects skip FTS5 `swarm_brief` queries completely.
    pub fn has_swarm_entries(&self, project_id: &str) -> bool {
        let ver = self.data_version();
        {
            let guard = self.swarm_presence_cache.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.0 == ver
                && let Some(&present) = guard.1.get(project_id)
            {
                return present;
            }
        }
        let present = {
            let conn = self.read_conn();
            let exists = |sql: &str| -> bool {
                conn.prepare_cached(sql).and_then(|mut s| s.query_row(params![project_id], |r| r.get::<_, bool>(0))).unwrap_or(true)
            };
            exists("SELECT EXISTS(SELECT 1 FROM swarm_announce WHERE project_id = ?1 LIMIT 1)")
                || exists("SELECT EXISTS(SELECT 1 FROM swarm_claims WHERE project_id = ?1 LIMIT 1)")
                || exists("SELECT EXISTS(SELECT 1 FROM swarm_notes WHERE project_id = ?1 LIMIT 1)")
                || exists("SELECT EXISTS(SELECT 1 FROM swarm_subtasks WHERE project_id = ?1 LIMIT 1)")
                || exists("SELECT EXISTS(SELECT 1 FROM swarm_landed WHERE project_id = ?1 LIMIT 1)")
        };
        let mut guard = self.swarm_presence_cache.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.0 != ver {
            guard.0 = ver;
            guard.1.clear();
        }
        guard.1.insert(project_id.to_string(), present);
        present
    }

    /// Executes `f` while pinning ONE pooled read-only connection on the current thread so multi-query
    /// handlers (`thread_state_api`, lane startup) perform 1 pool checkout instead of 16.
    pub fn with_pinned_read<T>(&self, f: impl FnOnce() -> T) -> T {
        let Some(pool) = &self.read_pool else {
            return f();
        };
        let already_pinned =
            PINNED_READ_CONN.try_with(|cell| cell.borrow().as_ref().is_some_and(|(p, _)| *p == pool.path)).unwrap_or(false);
        if already_pinned {
            return f();
        }
        let Ok(conn) = pool.checkout() else {
            return f();
        };
        let prev = PINNED_READ_CONN.with(|cell| cell.borrow_mut().replace((pool.path.clone(), conn)));
        struct PinRelease<'a> {
            pool: &'a ReadPool,
            prev: Option<(PathBuf, Connection)>,
        }
        impl Drop for PinRelease<'_> {
            fn drop(&mut self) {
                let _ = PINNED_READ_CONN.try_with(|cell| {
                    let cur = std::mem::replace(&mut *cell.borrow_mut(), self.prev.take());
                    if let Some((_, conn)) = cur {
                        self.pool.checkin(conn);
                    }
                });
            }
        }
        let _guard = PinRelease { pool, prev };
        f()
    }

    fn overlay_lane(&self, lane: &mut SubagentLane) {
        if lane.status == "running"
            && let Some(detail) = self.live_lane_activity.read().unwrap_or_else(|e| e.into_inner()).get(&lane.id)
        {
            lane.activity_detail = Some(detail.clone());
        }
    }

    fn overlay_lanes(&self, lanes: &mut [SubagentLane]) {
        let live = self.live_lane_activity.read().unwrap_or_else(|e| e.into_inner());
        if live.is_empty() {
            return;
        }
        for lane in lanes {
            if lane.status == "running"
                && let Some(detail) = live.get(&lane.id)
            {
                lane.activity_detail = Some(detail.clone());
            }
        }
    }

    fn raw_connection(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|poisoned| {
            // One request that crashed must not keep every later one from the chats. What it had only half
            // written is taken back.
            let conn = poisoned.into_inner();
            if !conn.is_autocommit() {
                let _ = conn.execute_batch("ROLLBACK");
            }
            self.conn.clear_poison();
            conn
        })
    }

    pub(crate) fn connection(&self) -> WriteGuard<'_> {
        WriteGuard { guard: self.raw_connection(), data_version: &self.data_version }
    }

    /// Borrows a warm read-only WAL connection (no writer mutex contention); reuses a thread-local
    /// pinned connection inside `with_pinned_read`, and falls back to the primary connection for `:memory:`.
    pub(crate) fn read_conn(&self) -> ReadGuard<'_> {
        if let Some(pool) = &self.read_pool {
            let pinned = PINNED_READ_CONN
                .try_with(|cell| {
                    let mut slot = cell.borrow_mut();
                    if slot.as_ref().is_some_and(|(p, _)| *p == pool.path) { slot.take().map(|(_, conn)| conn) } else { None }
                })
                .ok()
                .flatten();
            if let Some(conn) = pinned {
                return ReadGuard::Pinned { pool, conn: Some(conn) };
            }
            if let Ok(conn) = pool.checkout() {
                return ReadGuard::Pooled { pool, conn: Some(conn) };
            }
        }
        ReadGuard::Shared(self.raw_connection())
    }

    #[allow(dead_code)]
    pub(crate) fn clear_read_pool(&self) {
        if let Some(pool) = &self.read_pool {
            pool.clear();
        }
    }

    /// Brings a file of any earlier version up to date, completely or not at all.
    fn migrate(conn: &mut Connection) -> Result<()> {
        let conn = conn.transaction()?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            bail!("it was written by a newer version of NB Code. Update NB Code to open it");
        }
        conn.execute_batch(crate::automations::SCHEMA)?;
        conn.execute_batch(crate::automation_events::SCHEMA)?;
        conn.execute_batch(crate::turns::SCHEMA)?;
        conn.execute_batch(crate::goals::SCHEMA)?;
        conn.execute_batch(crate::loops::SCHEMA)?;
        conn.execute_batch(crate::retries::SCHEMA)?;
        conn.execute_batch(crate::plans::SCHEMA)?;
        conn.execute_batch(crate::arenas::SCHEMA)?;
        conn.execute_batch(crate::sent_once::SCHEMA)?;
        conn.execute_batch(crate::stash::SCHEMA)?;
        conn.execute_batch(crate::pull_requests::SCHEMA)?;
        conn.execute_batch(crate::reviews::SCHEMA)?;
        conn.execute_batch(crate::actions::SCHEMA)?;
        conn.execute_batch(crate::crew::SCHEMA)?;
        conn.execute_batch(crate::lessons::SCHEMA)?;
        conn.execute_batch(crate::memory::SCHEMA)?;
        conn.execute_batch(crate::directions::SCHEMA)?;
        conn.execute_batch(crate::manager::SCHEMA)?;
        conn.execute_batch(crate::swarm::SCHEMA)?;
        conn.execute_batch(crate::undone_parts::SCHEMA)?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS projects (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                workspace_root TEXT NOT NULL UNIQUE,
                default_provider TEXT NOT NULL,
                default_model TEXT NOT NULL,
                default_effort TEXT NOT NULL,
                autonomy_policy TEXT NOT NULL,
                master_enabled INTEGER NOT NULL DEFAULT 0,
                pinned INTEGER NOT NULL DEFAULT 0,
                group_name TEXT,
                obsidian_note TEXT,
                sweep_interval_secs INTEGER NOT NULL DEFAULT 1800,
                imported_from_t3 INTEGER NOT NULL DEFAULT 0,
                active_epoch_id TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS threads (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                kind TEXT NOT NULL DEFAULT 'task',
                title TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'active',
                provider_id TEXT NOT NULL,
                model TEXT NOT NULL,
                effort TEXT NOT NULL,
                active_epoch_id TEXT,
                worktree_path TEXT,
                branch TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_threads_project ON threads(project_id, kind, updated_at);

            CREATE TABLE IF NOT EXISTS epochs (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                epoch_number INTEGER NOT NULL,
                status TEXT NOT NULL,
                token_estimate INTEGER NOT NULL DEFAULT 0,
                prefix_hash TEXT NOT NULL DEFAULT '',
                summary_card TEXT,
                created_at TEXT NOT NULL,
                compacted_at TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_epochs_project ON epochs(project_id, epoch_number);

            CREATE TABLE IF NOT EXISTS timeline_items (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                epoch_id TEXT NOT NULL REFERENCES epochs(id) ON DELETE CASCADE,
                thread_id TEXT,
                lane_id TEXT,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                metadata_json TEXT NOT NULL DEFAULT '{}',
                tokens_in INTEGER NOT NULL DEFAULT 0,
                tokens_out INTEGER NOT NULL DEFAULT 0,
                cached_tokens INTEGER NOT NULL DEFAULT 0,
                provider_id TEXT,
                model TEXT,
                node TEXT,
                latency_ms INTEGER,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_timeline_project ON timeline_items(project_id, created_at);
            CREATE INDEX IF NOT EXISTS idx_timeline_epoch ON timeline_items(epoch_id, created_at);
            CREATE INDEX IF NOT EXISTS idx_timeline_lane ON timeline_items(lane_id, created_at);

            CREATE TABLE IF NOT EXISTS findings (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                source TEXT NOT NULL,
                severity TEXT NOT NULL,
                title TEXT NOT NULL,
                detail TEXT NOT NULL,
                suggested_role TEXT NOT NULL,
                suggested_prompt TEXT NOT NULL,
                status TEXT NOT NULL,
                lane_id TEXT,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_findings_project ON findings(project_id, status, created_at);

            CREATE TABLE IF NOT EXISTS subagent_lanes (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                parent_epoch_id TEXT NOT NULL,
                parent_thread_id TEXT,
                parent_lane_id TEXT,
                depth INTEGER NOT NULL DEFAULT 0,
                agent_role TEXT NOT NULL,
                title TEXT NOT NULL,
                prompt TEXT NOT NULL,
                provider_id TEXT NOT NULL,
                model TEXT NOT NULL,
                effort TEXT NOT NULL,
                worktree_path TEXT,
                branch TEXT,
                status TEXT NOT NULL,
                activity_detail TEXT,
                gates_json TEXT NOT NULL DEFAULT '[]',
                receipt_json TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_lanes_project ON subagent_lanes(project_id, created_at);

            CREATE TABLE IF NOT EXISTS action_journal (
                action_id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                lane_id TEXT,
                tool_name TEXT NOT NULL,
                canonical_args_json TEXT NOT NULL,
                observation_digest TEXT,
                call_digest TEXT NOT NULL,
                state TEXT NOT NULL,
                result_summary TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS master_boards (
                project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
                focus TEXT NOT NULL DEFAULT '',
                thoughts_json TEXT NOT NULL DEFAULT '[]',
                next_up_json TEXT NOT NULL DEFAULT '[]',
                learned_json TEXT NOT NULL DEFAULT '[]',
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS thought_queue (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                thread_id TEXT NOT NULL,
                content TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'queued',
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_thought_queue ON thought_queue(project_id, thread_id, status, created_at);
            CREATE INDEX IF NOT EXISTS idx_journal_digest ON action_journal(call_digest, state);

            CREATE TABLE IF NOT EXISTS approvals (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                thread_id TEXT,
                lane_id TEXT,
                tool_name TEXT NOT NULL,
                canonical_args_json TEXT NOT NULL,
                observation_digest TEXT,
                call_digest TEXT NOT NULL,
                reason TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL,
                decided_at TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_approvals_status ON approvals(status, created_at);

            CREATE TABLE IF NOT EXISTS training_records (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                epoch_id TEXT NOT NULL,
                lane_id TEXT,
                provenance TEXT NOT NULL,
                provider_id TEXT NOT NULL,
                model TEXT NOT NULL,
                outcome TEXT,
                shard_path TEXT,
                synced_to_drive INTEGER NOT NULL DEFAULT 0,
                payload_json TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_training_sync ON training_records(synced_to_drive, created_at);

            CREATE TABLE IF NOT EXISTS project_checkouts (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                host TEXT NOT NULL,
                workspace_root TEXT NOT NULL,
                role TEXT NOT NULL DEFAULT 'mirror',
                git_remote TEXT,
                branch TEXT,
                dirty_files INTEGER NOT NULL DEFAULT 0,
                last_commit_ago TEXT,
                last_seen_at TEXT NOT NULL,
                UNIQUE(project_id, host, workspace_root)
            );
            CREATE INDEX IF NOT EXISTS idx_checkouts_project ON project_checkouts(project_id, host);

            CREATE TABLE IF NOT EXISTS team_presence (
                peer_id TEXT NOT NULL,
                repo_slug TEXT NOT NULL,
                member_name TEXT NOT NULL,
                member_color TEXT NOT NULL,
                branch TEXT NOT NULL,
                base_sha TEXT NOT NULL,
                behind_count INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'idle',
                active_intent TEXT NOT NULL DEFAULT '',
                engine_label TEXT NOT NULL DEFAULT 'Own Frontier Seat',
                is_local INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (peer_id, repo_slug)
            );
            CREATE INDEX IF NOT EXISTS idx_team_presence_repo ON team_presence(repo_slug, updated_at);

            CREATE TABLE IF NOT EXISTS team_leases (
                id TEXT PRIMARY KEY,
                peer_id TEXT NOT NULL,
                member_name TEXT NOT NULL,
                member_color TEXT NOT NULL,
                repo_slug TEXT NOT NULL,
                branch TEXT NOT NULL,
                file_paths_json TEXT NOT NULL DEFAULT '[]',
                symbols_json TEXT NOT NULL DEFAULT '[]',
                intent TEXT NOT NULL DEFAULT '',
                lane_id TEXT,
                is_local INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                expires_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_team_leases_repo ON team_leases(repo_slug, expires_at);
            CREATE INDEX IF NOT EXISTS idx_team_leases_lane ON team_leases(lane_id);

            CREATE TABLE IF NOT EXISTS team_events (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                peer_id TEXT NOT NULL,
                member_name TEXT NOT NULL,
                member_color TEXT NOT NULL,
                repo_slug TEXT NOT NULL,
                branch TEXT NOT NULL,
                commit_sha TEXT,
                engine_label TEXT NOT NULL,
                summary TEXT NOT NULL,
                files_changed_json TEXT NOT NULL DEFAULT '[]',
                lines_added INTEGER NOT NULL DEFAULT 0,
                lines_deleted INTEGER NOT NULL DEFAULT 0,
                verify_passed INTEGER,
                target_member TEXT,
                acknowledged INTEGER NOT NULL DEFAULT 0,
                is_local INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_team_events_repo ON team_events(repo_slug, created_at);

            -- What a rule did with threads by itself: `threads` is a list of [id, title].
            CREATE TABLE IF NOT EXISTS rule_runs (
                id TEXT PRIMARY KEY,
                rule TEXT NOT NULL,
                threads TEXT NOT NULL,
                at TEXT NOT NULL,
                told INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS turn_checkpoints (
                id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                timeline_item_id TEXT,
                workspace_path TEXT NOT NULL,
                tree_sha TEXT NOT NULL,
                head_sha TEXT NOT NULL DEFAULT '',
                branch TEXT NOT NULL DEFAULT 'HEAD',
                dirty_files INTEGER NOT NULL DEFAULT 0,
                label TEXT NOT NULL DEFAULT 'Turn snapshot',
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_turn_checkpoints_thread ON turn_checkpoints(thread_id, created_at DESC);
            "#,
        )?;
        let mut added = Vec::new();
        for (table, column, definition) in ADDED_COLUMNS {
            let known: bool =
                conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)", params![table, column], |r| r.get(0))?;
            if !known {
                conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"), [])?;
                added.push((*table, *column));
            }
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_lanes_parent_lane ON subagent_lanes(parent_lane_id, created_at);
             CREATE INDEX IF NOT EXISTS idx_lanes_parent_thread ON subagent_lanes(parent_thread_id, created_at DESC);
             CREATE INDEX IF NOT EXISTS idx_lanes_crew ON subagent_lanes(crew_id, created_at) WHERE crew_id IS NOT NULL;
             CREATE INDEX IF NOT EXISTS idx_lanes_running ON subagent_lanes(status) WHERE status IN ('running', 'queued');
             CREATE INDEX IF NOT EXISTS idx_lanes_active_thread ON subagent_lanes(status, parent_thread_id, project_id) WHERE status IN ('running', 'queued', 'awaiting_approval');
             CREATE INDEX IF NOT EXISTS idx_threads_led_by ON threads(led_by) WHERE led_by IS NOT NULL;
             CREATE INDEX IF NOT EXISTS idx_threads_updated ON threads(updated_at DESC);
             CREATE INDEX IF NOT EXISTS idx_approvals_digest ON approvals(call_digest, status);
             CREATE INDEX IF NOT EXISTS idx_approvals_thread ON approvals(thread_id, created_at DESC);
             CREATE INDEX IF NOT EXISTS idx_checkpoints_msg ON turn_checkpoints(timeline_item_id);
             CREATE INDEX IF NOT EXISTS idx_swarm_claims_caller ON swarm_claims(caller);
             CREATE INDEX IF NOT EXISTS idx_swarm_subtasks_caller ON swarm_subtasks(status, caller);
             CREATE INDEX IF NOT EXISTS idx_team_leases_expires ON team_leases(expires_at);
             CREATE INDEX IF NOT EXISTS idx_timeline_thread ON timeline_items(thread_id, created_at);
             CREATE INDEX IF NOT EXISTS idx_timeline_thread_order ON timeline_items(thread_id, lane_id, created_at DESC);",
        )?;
        conn.execute_batch(&crate::search::schema())?;
        crate::usage_log::prepare(&conn)?;
        // Sorts projects only when the column is new: later, having no group or profile is the user's choice.
        let (new_group, new_profile) = (added.contains(&("projects", "group_name")), added.contains(&("projects", "profile_id")));
        if new_group || new_profile {
            let projects: Vec<(String, String, String)> = conn
                .prepare("SELECT id, title, workspace_root FROM projects")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (id, title, root) in projects {
                conn.execute(
                    "UPDATE projects SET group_name = COALESCE(group_name, ?1), profile_id = COALESCE(profile_id, ?2)
                     WHERE id = ?3",
                    params![derive_project_group(&root).filter(|_| new_group), infer_profile_id(&title, &root).filter(|_| new_profile), id],
                )?;
            }
        }
        // The masters of projects are from before there was a mode for them.
        if added.contains(&("threads", "led_by")) {
            conn.execute("UPDATE threads SET mode = 'lead' WHERE kind = 'master' AND mode = 'build'", [])?;
        }
        // A chat the person stopped before stopped_by_person existed only marks its last reply.
        if added.contains(&("threads", "stopped_by_person")) {
            conn.execute(&stopped_by_person_backfill_sql(), [])?;
        }
        // Copies from before their branch was noted, as long as something still says which one it is.
        if added.contains(&("outside_copies", "branch")) {
            conn.execute(
                "UPDATE outside_copies SET branch = COALESCE(
                     (SELECT branch FROM threads WHERE worktree_path = root AND branch IS NOT NULL LIMIT 1),
                     (SELECT branch FROM subagent_lanes WHERE worktree_path = root AND branch IS NOT NULL LIMIT 1), '')",
                [],
            )?;
        }
        // Setting it writes to the file even when it is the same, and that must work on a full disk.
        if version != SCHEMA_VERSION {
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        conn.commit()?;
        Ok(())
    }

    pub fn upsert_project(&self, project: &Project) -> Result<Project> {
        let mut db = self.connection();
        let conn = db.transaction()?;
        let existing_id: Option<String> = conn
            .query_row("SELECT id FROM projects WHERE workspace_root = ?1", params![project.workspace_root], |r| r.get(0))
            .optional()?;

        if let Some(id) = existing_id {
            conn.execute(
                "UPDATE projects SET title = ?1, default_provider = ?2, default_model = ?3,
                 default_effort = ?4, autonomy_policy = ?5, sandbox_mode = ?6, group_name = COALESCE(?7, group_name),
                 profile_id = COALESCE(?8, profile_id),
                 obsidian_note = ?9, sweep_interval_secs = ?10, updated_at = ?11 WHERE id = ?12",
                params![
                    project.title,
                    project.default_provider,
                    project.default_model,
                    project.default_effort,
                    project.autonomy_policy.as_str(),
                    project.sandbox_mode.as_str(),
                    project.group_name,
                    project.profile_id,
                    project.obsidian_note,
                    project.sweep_interval_secs as i64,
                    Utc::now().to_rfc3339(),
                    id
                ],
            )?;
            conn.commit()?;
            drop(db);
            self.tell_who_is_sandboxed()?;
            return self.get_project(&id)?.context("project disappeared after update");
        }

        let epoch_id = new_id("epoch");
        let now = Utc::now().to_rfc3339();
        let group = project.group_name.clone().or_else(|| derive_project_group(&project.workspace_root));
        let prof = project.profile_id.clone().or_else(|| infer_profile_id(&project.title, &project.workspace_root));
        conn.execute(
            "INSERT INTO projects (id, title, workspace_root, default_provider, default_model,
             default_effort, autonomy_policy, sandbox_mode, master_enabled, pinned, group_name, profile_id, obsidian_note,
             sweep_interval_secs, imported_from_t3, active_epoch_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                project.id,
                project.title,
                project.workspace_root,
                project.default_provider,
                project.default_model,
                project.default_effort,
                project.autonomy_policy.as_str(),
                project.sandbox_mode.as_str(),
                project.master_enabled as i64,
                project.pinned as i64,
                group,
                prof,
                project.obsidian_note,
                project.sweep_interval_secs as i64,
                project.imported_from_t3 as i64,
                epoch_id,
                project.created_at.to_rfc3339(),
                now
            ],
        )?;
        conn.execute(
            "INSERT INTO epochs (id, project_id, epoch_number, status, token_estimate, prefix_hash, created_at)
             VALUES (?1, ?2, 1, 'active', 0, '', ?3)",
            params![epoch_id, project.id, now],
        )?;
        if project.master_enabled {
            let tid = new_id("thr");
            conn.execute(
                "INSERT INTO threads (id, project_id, kind, title, status, provider_id, model, effort, active_epoch_id, created_at, updated_at, mode)
                 VALUES (?1, ?2, 'master', 'Master Steward', 'active', ?3, ?4, ?5, ?6, ?7, ?8, 'lead')",
                params![
                    tid,
                    project.id,
                    project.default_provider,
                    project.default_model,
                    project.default_effort,
                    epoch_id,
                    now,
                    now
                ],
            )?;
        }
        conn.commit()?;
        drop(db);
        self.tell_who_is_sandboxed()?;
        self.get_project(&project.id)?.context("project disappeared after insert")
    }

    pub fn list_projects(&self) -> Result<Vec<Project>> {
        self.projects_where(false)
    }

    /// Lightweight list of active projects plus their checkout paths (2 KB instead of 350 KB `workspace_tree`).
    pub fn list_projects_with_checkouts(&self) -> Result<Vec<(Project, Vec<String>)>> {
        let conn = self.read_conn();
        let mut p_stmt = conn.prepare_cached(
            "SELECT id, title, workspace_root, default_provider, default_model, default_effort,
                    autonomy_policy, master_enabled, pinned, group_name, obsidian_note,
                    sweep_interval_secs, imported_from_t3, active_epoch_id, created_at, updated_at, profile_id, icon_path,
                    sandbox_mode, sandbox_ports
             FROM projects WHERE COALESCE(archived, 0) = 0
             ORDER BY pinned DESC, master_enabled DESC, updated_at DESC",
        )?;
        let projects: Vec<Project> = p_stmt.query_map([], map_project)?.collect::<rusqlite::Result<_>>()?;
        let mut chk_stmt = conn.prepare_cached("SELECT project_id, workspace_root FROM project_checkouts")?;
        let mut roots_by_project: HashMap<String, Vec<String>> = HashMap::new();
        for row in chk_stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (pid, root) = row?;
            roots_by_project.entry(pid).or_default().push(root);
        }
        Ok(projects
            .into_iter()
            .map(|p| {
                let roots = roots_by_project.remove(&p.id).unwrap_or_default();
                (p, roots)
            })
            .collect())
    }

    pub fn list_hidden_projects(&self) -> Result<Vec<Project>> {
        self.projects_where(true)
    }

    fn projects_where(&self, archived: bool) -> Result<Vec<Project>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(
            "SELECT id, title, workspace_root, default_provider, default_model, default_effort,
                    autonomy_policy, master_enabled, pinned, group_name, obsidian_note,
                    sweep_interval_secs, imported_from_t3, active_epoch_id, created_at, updated_at, profile_id, icon_path,
                    sandbox_mode, sandbox_ports
             FROM projects WHERE COALESCE(archived, 0) = ?1
             ORDER BY pinned DESC, master_enabled DESC, updated_at DESC",
        )?;
        let rows = stmt.query_map([archived], map_project)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn set_project_profile(&self, id: &str, profile_id: Option<&str>) -> Result<()> {
        let conn = self.connection();
        conn.execute("UPDATE projects SET profile_id = ?1 WHERE id = ?2", params![profile_id, id])?;
        Ok(())
    }

    pub fn set_project_icon(&self, id: &str, icon_path: Option<&str>) -> Result<()> {
        let conn = self.connection();
        conn.execute("UPDATE projects SET icon_path = ?1 WHERE id = ?2", params![icon_path, id])?;
        Ok(())
    }

    pub fn clear_profile_from_projects(&self, profile_id: &str) -> Result<usize> {
        let conn = self.connection();
        let changed = conn.execute("UPDATE projects SET profile_id = NULL WHERE profile_id = ?1", params![profile_id])?;
        Ok(changed)
    }

    pub fn auto_assign_unassigned_profiles(&self, valid_profile_ids: &[String]) -> Result<usize> {
        let conn = self.connection();
        let mut stmt = conn.prepare(
            "SELECT id, title, workspace_root FROM projects WHERE COALESCE(archived, 0) = 0 AND (profile_id IS NULL OR TRIM(profile_id) = '')",
        )?;
        let rows: Vec<(String, String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.flatten().collect();
        drop(stmt);
        let mut assigned = 0usize;
        for (id, title, root) in rows {
            if let Some(pid) = infer_profile_id(&title, &root)
                && valid_profile_ids.iter().any(|v| v == &pid)
            {
                conn.execute("UPDATE projects SET profile_id = ?1 WHERE id = ?2", params![pid, id])?;
                assigned += 1;
            }
        }
        Ok(assigned)
    }

    pub fn set_project_archived(&self, id: &str, archived: bool) -> Result<()> {
        let conn = self.connection();
        conn.execute(
            "UPDATE projects SET archived = ?1, updated_at = ?2 WHERE id = ?3",
            params![if archived { 1 } else { 0 }, Utc::now().to_rfc3339(), id],
        )?;
        Ok(())
    }

    pub fn set_project_title(&self, id: &str, title: &str) -> Result<()> {
        let conn = self.connection();
        conn.execute("UPDATE projects SET title = ?1 WHERE id = ?2", params![title, id])?;
        Ok(())
    }

    /// The project for this folder, hidden ones included. Links and letter case are compared the way the disk does.
    pub fn find_project_by_root(&self, root: &str) -> Result<Option<Project>> {
        let known: Vec<(String, String)> = {
            let conn = self.connection();
            let mut stmt = conn.prepare("SELECT id, workspace_root FROM projects")?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
        };
        let same_text = known.iter().find(|(_, stored)| stored == root);
        let same_folder = || {
            let real = std::fs::canonicalize(root).ok()?;
            known.iter().find(|(_, stored)| std::fs::canonicalize(stored).is_ok_and(|path| path == real))
        };
        match same_text.or_else(same_folder) {
            Some((id, _)) => self.get_project(id),
            None => Ok(None),
        }
    }

    pub fn upsert_project_checkout(&self, chk: &crate::organizer::ProjectCheckout) -> Result<crate::organizer::ProjectCheckout> {
        let conn = self.connection();
        conn.execute(
            "INSERT INTO project_checkouts
             (id, project_id, host, workspace_root, role, git_remote, branch, dirty_files, last_commit_ago, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(project_id, host, workspace_root) DO UPDATE SET
               role = excluded.role,
               git_remote = COALESCE(excluded.git_remote, project_checkouts.git_remote),
               branch = COALESCE(excluded.branch, project_checkouts.branch),
               dirty_files = excluded.dirty_files,
               last_commit_ago = COALESCE(excluded.last_commit_ago, project_checkouts.last_commit_ago),
               last_seen_at = excluded.last_seen_at",
            params![
                chk.id,
                chk.project_id,
                chk.host,
                chk.workspace_root,
                chk.role,
                chk.git_remote,
                chk.branch,
                chk.dirty_files as i64,
                chk.last_commit_ago,
                chk.last_seen_at,
            ],
        )?;
        Ok(chk.clone())
    }

    pub fn list_project_checkouts(&self, project_id: &str) -> Result<Vec<crate::organizer::ProjectCheckout>> {
        let conn = self.connection();
        let mut stmt = conn.prepare(
            "SELECT id, project_id, host, workspace_root, role, git_remote, branch, dirty_files, last_commit_ago, last_seen_at
             FROM project_checkouts WHERE project_id = ?1 ORDER BY CASE WHEN role = 'primary' THEN 0 ELSE 1 END, host ASC",
        )?;
        let rows = stmt.query_map(params![project_id], |r| {
            Ok(crate::organizer::ProjectCheckout {
                id: r.get(0)?,
                project_id: r.get(1)?,
                host: r.get(2)?,
                workspace_root: r.get(3)?,
                role: r.get(4)?,
                git_remote: r.get(5)?,
                branch: r.get(6)?,
                dirty_files: r.get::<_, i64>(7).unwrap_or(0) as usize,
                last_commit_ago: r.get(8)?,
                last_seen_at: r.get(9)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_all_project_checkouts(&self) -> Result<Vec<crate::organizer::ProjectCheckout>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(
            "SELECT id, project_id, host, workspace_root, role, git_remote, branch, dirty_files, last_commit_ago, last_seen_at
             FROM project_checkouts ORDER BY project_id, host",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(crate::organizer::ProjectCheckout {
                id: r.get(0)?,
                project_id: r.get(1)?,
                host: r.get(2)?,
                workspace_root: r.get(3)?,
                role: r.get(4)?,
                git_remote: r.get(5)?,
                branch: r.get(6)?,
                dirty_files: r.get::<_, i64>(7).unwrap_or(0) as usize,
                last_commit_ago: r.get(8)?,
                last_seen_at: r.get(9)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Finds an existing canonical project that already owns `workspace_root` directly or via `project_checkouts`.
    pub fn find_project_by_any_checkout(&self, workspace_root: &str) -> Result<Option<Project>> {
        let conn = self.connection();
        let direct: Option<String> = conn
            .query_row("SELECT id FROM projects WHERE workspace_root = ?1 AND COALESCE(archived, 0) = 0", params![workspace_root], |r| {
                r.get(0)
            })
            .optional()?;
        let pid = match direct {
            Some(id) => Some(id),
            None => conn
                .query_row(
                    "SELECT c.project_id FROM project_checkouts c
                     JOIN projects p ON p.id = c.project_id
                     WHERE c.workspace_root = ?1 AND COALESCE(p.archived, 0) = 0
                     LIMIT 1",
                    params![workspace_root],
                    |r| r.get(0),
                )
                .optional()?,
        };
        drop(conn);
        match pid {
            Some(id) => self.get_project(&id),
            None => Ok(None),
        }
    }

    /// Merges duplicate projects into one and records their folders in `project_checkouts`. Deleting a
    /// project deletes every row that names it, so all of them move to the primary first.
    pub fn consolidate_projects(
        &self,
        primary_id: &str,
        duplicate_ids: &[String],
        clean_title: Option<&str>,
    ) -> Result<crate::organizer::ConsolidateResult> {
        let primary = self.get_project(primary_id)?.context("primary project not found")?;
        let primary_epoch = self.get_active_epoch(primary_id)?;
        let now = Utc::now().to_rfc3339();

        let mut threads_moved = 0usize;
        let mut messages_moved = 0usize;
        let mut checkouts_linked = 0usize;
        let mut merged_ids = Vec::new();

        // Ensure primary checkout is recorded
        let _ = self.upsert_project_checkout(&crate::organizer::ProjectCheckout {
            id: new_id("chk"),
            project_id: primary.id.clone(),
            host: crate::organizer::extract_host_tag(&primary.title, &primary.workspace_root),
            workspace_root: primary.workspace_root.clone(),
            role: "primary".into(),
            git_remote: None,
            branch: None,
            dirty_files: 0,
            last_commit_ago: None,
            last_seen_at: now.clone(),
        });

        let mut board = self.get_master_board(primary_id)?;
        for dup_id in duplicate_ids.iter().filter(|id| *id != primary_id) {
            let other = self.get_master_board(dup_id)?;
            if board.focus.is_empty() {
                board.focus = other.focus;
            } else if !other.focus.is_empty() && other.focus != board.focus {
                board.thoughts.push(other.focus);
            }
            for (into, from) in
                [(&mut board.thoughts, other.thoughts), (&mut board.next_up, other.next_up), (&mut board.learned, other.learned)]
            {
                for entry in from {
                    if !into.contains(&entry) {
                        into.push(entry);
                    }
                }
            }
        }
        self.upsert_master_board(&board)?;

        let mut conn = self.connection();
        let tx = conn.transaction()?;

        if let Some(ct) = clean_title.map(|s| s.trim()).filter(|s| !s.is_empty()) {
            tx.execute("UPDATE projects SET title = ?1, updated_at = ?2 WHERE id = ?3", params![ct, now, primary_id])?;
        }

        for dup_id in duplicate_ids {
            if dup_id == primary_id {
                continue;
            }
            let dup_info: Option<(String, String)> = tx
                .query_row("SELECT title, workspace_root FROM projects WHERE id = ?1", params![dup_id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let Some((dup_title, dup_root)) = dup_info else {
                continue;
            };

            // Asked every time: the project merged before this one may have brought a master thread.
            let primary_has_master: bool =
                tx.query_row("SELECT EXISTS(SELECT 1 FROM threads WHERE project_id = ?1 AND kind = 'master')", params![primary_id], |r| {
                    r.get(0)
                })?;
            // Preserve any duplicate's master thread as a normal task thread if primary already has a master
            if primary_has_master {
                tx.execute(
                    "UPDATE threads SET kind = 'task', title = CASE WHEN title = 'Master' THEN ?1 ELSE title END
                     WHERE project_id = ?2 AND kind = 'master'",
                    params![format!("Merged Master ({dup_title})"), dup_id],
                )?;
            }

            let tm = tx.execute(
                "UPDATE threads SET project_id = ?1, active_epoch_id = ?2 WHERE project_id = ?3",
                params![primary_id, primary_epoch.id, dup_id],
            )?;
            threads_moved += tm;

            let mm = tx.execute(
                "UPDATE timeline_items SET project_id = ?1, epoch_id = ?2 WHERE project_id = ?3",
                params![primary_id, primary_epoch.id, dup_id],
            )?;
            messages_moved += mm;

            // What stays behind is deleted with the duplicate. OR IGNORE: the primary's own board, checkout
            // or claim wins where both have one.
            for table in [
                "subagent_lanes",
                "findings",
                "action_journal",
                "thought_queue",
                "approvals",
                "training_records",
                "turn_checkpoints",
                "project_checkouts",
                "master_boards",
                "swarm_announce",
                "swarm_claims",
                "swarm_notes",
                "swarm_subtasks",
                "swarm_landed",
                "lessons",
                "memories",
                "project_directions",
                "project_managers",
                "project_bots",
            ] {
                tx.execute(&format!("UPDATE OR IGNORE {table} SET project_id = ?1 WHERE project_id = ?2"), params![primary_id, dup_id])?;
            }
            tx.execute(
                "UPDATE automations SET project_id = ?1, body = json_set(body, '$.project_id', ?1) WHERE project_id = ?2",
                params![primary_id, dup_id],
            )?;

            tx.execute(
                "UPDATE project_loops SET project_id = ?1, revision = revision + 1, body = json_set(body, '$.project_id', ?1) WHERE project_id = ?2",
                params![primary_id, dup_id],
            )?;
            // Record dup_root as a linked checkout on primary so future T3 imports auto-dedup it!
            let dup_host = crate::organizer::extract_host_tag(&dup_title, &dup_root);
            let (is_sprawl, _) = crate::organizer::is_sprawl_or_worktree_path(&dup_root);
            let role = if is_sprawl { "worktree" } else { "mirror" };
            tx.execute(
                "INSERT INTO project_checkouts
                 (id, project_id, host, workspace_root, role, dirty_files, last_seen_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)
                 ON CONFLICT(project_id, host, workspace_root) DO UPDATE SET last_seen_at = excluded.last_seen_at",
                params![new_id("chk"), primary_id, dup_host, dup_root, role, now],
            )?;
            checkouts_linked += 1;

            // Remove the redundant duplicate project row (cascade cleans its now-empty epochs/board)
            tx.execute("DELETE FROM projects WHERE id = ?1", params![dup_id])?;
            merged_ids.push(dup_id.clone());
        }

        tx.commit()?;
        drop(conn);
        // Search keeps the project with each message.
        self.index_missing_messages()?;
        Ok(crate::organizer::ConsolidateResult {
            primary_project_id: primary_id.to_string(),
            merged_project_ids: merged_ids,
            threads_moved,
            messages_moved,
            checkouts_linked,
        })
    }

    /// Promotes a different local checkout path to become the project's primary `workspace_root`.
    pub fn promote_project_root(&self, project_id: &str, new_root: &str) -> Result<Project> {
        let cur = self.get_project(project_id)?.context("project not found")?;
        let now = Utc::now().to_rfc3339();
        let old_root = cur.workspace_root.clone();
        let mut db = self.connection();
        let conn = db.transaction()?;
        conn.execute(
            "UPDATE projects SET workspace_root = ?1, group_name = COALESCE(?2, group_name), updated_at = ?3 WHERE id = ?4",
            params![new_root, derive_project_group(new_root), now, project_id],
        )?;
        conn.execute("UPDATE project_checkouts SET role = 'mirror' WHERE project_id = ?1 AND role = 'primary'", params![project_id])?;
        conn.execute(
            "INSERT INTO project_checkouts (id, project_id, host, workspace_root, role, dirty_files, last_seen_at)
             VALUES (?1, ?2, 'mac', ?3, 'mirror', 0, ?4)
             ON CONFLICT(project_id, host, workspace_root) DO UPDATE SET role = 'mirror', last_seen_at = excluded.last_seen_at",
            params![new_id("chk"), project_id, old_root, now],
        )?;
        conn.execute(
            "INSERT INTO project_checkouts (id, project_id, host, workspace_root, role, dirty_files, last_seen_at)
             VALUES (?1, ?2, 'mac', ?3, 'primary', 0, ?4)
             ON CONFLICT(project_id, host, workspace_root) DO UPDATE SET role = 'primary', last_seen_at = excluded.last_seen_at",
            params![new_id("chk"), project_id, new_root, now],
        )?;
        conn.commit()?;
        drop(db);
        self.tell_who_is_sandboxed()?;
        self.get_project(project_id)?.context("project missing after promote")
    }

    pub fn get_project(&self, id: &str) -> Result<Option<Project>> {
        let conn = self.read_conn();
        conn.prepare_cached(
            "SELECT id, title, workspace_root, default_provider, default_model, default_effort,
                    autonomy_policy, master_enabled, pinned, group_name, obsidian_note,
                    sweep_interval_secs, imported_from_t3, active_epoch_id, created_at, updated_at, profile_id, icon_path,
                    sandbox_mode, sandbox_ports
             FROM projects WHERE id = ?1",
        )?
        .query_row(params![id], map_project)
        .optional()
        .map_err(Into::into)
    }

    pub fn set_project_pinned(&self, id: &str, pinned: bool) -> Result<()> {
        let conn = self.connection();
        conn.execute("UPDATE projects SET pinned = ?1 WHERE id = ?2", params![pinned as i64, id])?;
        Ok(())
    }

    /// Opt-in Persistent Project Master: enables `master_enabled = 1` and creates/unarchives the project's single Master thread,
    /// which always leads.
    pub fn enable_project_master(&self, project_id: &str) -> Result<Thread> {
        let project = self.get_project(project_id)?.context("project not found")?;
        let epoch = self.get_active_epoch(project_id)?;
        let now = Utc::now().to_rfc3339();
        let mut db = self.connection();
        let conn = db.transaction()?;
        conn.execute("UPDATE projects SET master_enabled = 1, updated_at = ?1 WHERE id = ?2", params![now, project_id])?;
        let existing_id: Option<String> = conn
            .query_row("SELECT id FROM threads WHERE project_id = ?1 AND kind = 'master' LIMIT 1", params![project_id], |r| r.get(0))
            .optional()?;
        let tid = if let Some(eid) = existing_id {
            conn.execute(
                "UPDATE threads SET status = 'active', active_epoch_id = ?1, updated_at = ?2, mode = 'lead',
                        agent_mode = CASE WHEN mode = 'lead' THEN agent_mode ELSE '' END WHERE id = ?3",
                params![epoch.id, now, eid],
            )?;
            eid
        } else {
            let tid = new_id("thr");
            conn.execute(
                "INSERT INTO threads (id, project_id, kind, title, status, provider_id, model, effort, active_epoch_id, created_at, updated_at, mode)
                 VALUES (?1, ?2, 'master', 'Master Steward', 'active', ?3, ?4, ?5, ?6, ?7, ?8, 'lead')",
                params![
                    tid,
                    project_id,
                    project.default_provider,
                    project.default_model,
                    project.default_effort,
                    epoch.id,
                    now,
                    now
                ],
            )?;
            tid
        };
        conn.commit()?;
        drop(db);
        self.get_thread(&tid)?.context("master thread missing")
    }

    /// Makes a thread of the project its Master, or opens one without a `thread_id`. The one before it becomes an ordinary
    /// thread and keeps its messages, its mode and the threads it leads. Nobody leads the new one any more.
    pub fn set_project_master(&self, project_id: &str, thread_id: Option<&str>) -> Result<Thread> {
        let Some(thread_id) = thread_id else { return self.enable_project_master(project_id) };
        let thread = self.get_thread(thread_id)?.context("thread not found")?;
        if thread.project_id != project_id {
            anyhow::bail!("This thread belongs to another project, so it can't be the Master of this one.");
        }
        let now = Utc::now().to_rfc3339();
        let mut db = self.connection();
        let tx = db.transaction()?;
        tx.execute("UPDATE projects SET master_enabled = 1, updated_at = ?1 WHERE id = ?2", params![now, project_id])?;
        tx.execute(
            "UPDATE threads SET kind = 'task' WHERE project_id = ?1 AND kind = 'master' AND id != ?2",
            params![project_id, thread_id],
        )?;
        tx.execute(
            "UPDATE threads SET kind = 'master', status = 'active', snoozed_until = NULL, updated_at = ?1, mode = 'lead', led_by = NULL,
                    agent_mode = CASE WHEN mode = 'lead' THEN agent_mode ELSE '' END WHERE id = ?2",
            params![now, thread_id],
        )?;
        tx.commit()?;
        drop(db);
        self.get_thread(thread_id)?.context("master thread missing")
    }

    pub fn disable_project_master(&self, project_id: &str) -> Result<()> {
        let mut conn = self.connection();
        let conn = conn.transaction()?;
        let now = Utc::now().to_rfc3339();
        conn.execute("UPDATE projects SET master_enabled = 0, updated_at = ?1 WHERE id = ?2", params![now, project_id])?;
        conn.execute(
            "UPDATE threads SET status = 'archived', updated_at = ?1 WHERE project_id = ?2 AND kind = 'master'",
            params![now, project_id],
        )?;
        conn.commit()?;
        Ok(())
    }

    pub fn create_thread(
        &self,
        project_id: &str,
        kind: ThreadKind,
        title: String,
        provider_id: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        target_host: Option<String>,
    ) -> Result<Thread> {
        self.create_thread_in(project_id, kind, title, provider_id, model, effort, target_host, WorksIn::default())
    }

    /// The same for one that works in a copy of its own, or somewhere else. It is saved with that or not at all: without it,
    /// it would work in the project folder.
    #[allow(clippy::too_many_arguments)]
    pub fn create_thread_in(
        &self,
        project_id: &str,
        kind: ThreadKind,
        title: String,
        provider_id: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        target_host: Option<String>,
        works_in: WorksIn,
    ) -> Result<Thread> {
        if kind == ThreadKind::Master {
            return self.enable_project_master(project_id);
        }
        let project = self.get_project(project_id)?.context("project not found")?;
        let now = Utc::now();
        // Not weaker than the sandbox of the agent that asked for it.
        let sandbox_mode = works_in.at_least.filter(|mode| *mode > project.sandbox_mode);
        let thread = Thread {
            id: new_id("thr"),
            project_id: project.id,
            kind: ThreadKind::Task,
            title,
            status: "active".into(),
            provider_id: provider_id.unwrap_or(project.default_provider),
            model: model.unwrap_or(project.default_model),
            effort: effort.unwrap_or(project.default_effort),
            active_epoch_id: None,
            worktree_path: works_in.worktree_path,
            branch: works_in.branch,
            worktree_base_branch: works_in.worktree_base_branch,
            context_window_override: None,
            mode: Default::default(),
            sandbox_mode,
            speed: String::new(),
            agent_mode: String::new(),
            runs_on: works_in.runs_on,
            execution_env: works_in.execution_env,
            led_by: None,
            stopped_by_person: false,
            target_host: target_host.map(|h| h.trim().to_lowercase()).filter(|h| !h.is_empty()).unwrap_or_else(|| "mac".into()),
            provider_session_id: None,
            provider_session_driver: None,
            place: Default::default(),
            created_at: now,
            updated_at: now,
        };
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        add_thread(&tx, &thread)?;
        tx.execute("UPDATE threads SET from_outside = ?1 WHERE id = ?2", params![works_in.asked_from_outside, thread.id])?;
        note_copy_branch(&tx, thread.worktree_path.as_deref(), thread.branch.as_deref())?;
        tx.commit()?;
        drop(conn);
        self.tell_who_is_sandboxed()?;
        Ok(thread)
    }

    /// Real DB-backed Fork-From-Any-Turn: creates a new Task thread inheriting the source thread's
    /// provider/model/effort/host and clones timeline items chronologically up to `up_to_item_id`
    /// (inclusive), or the full thread history when omitted.
    pub fn fork_thread(
        &self,
        source_thread_id: &str,
        up_to_item_id: Option<&str>,
        title_override: Option<String>,
    ) -> Result<(Thread, usize)> {
        let src = self.get_thread(source_thread_id)?.context("source thread not found")?;
        let new_title =
            title_override.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| format!("Fork · {}", src.title));
        let epoch = self.get_active_epoch(&src.project_id)?;
        let mut db = self.connection();
        let tx = db.transaction()?;
        if let Some(target) = up_to_item_id {
            tx.query_row("SELECT 1 FROM timeline_items WHERE id = ?1 AND thread_id = ?2", params![target, src.id], |_| Ok(()))
                .optional()?
                .context("that message is not in this thread")?;
        }
        let forked = Thread {
            id: new_id("thr"),
            kind: ThreadKind::Task,
            title: new_title,
            status: "active".into(),
            active_epoch_id: None,
            worktree_path: None,
            branch: None,
            worktree_base_branch: None,
            context_window_override: None,
            provider_session_id: None,
            provider_session_driver: None,
            stopped_by_person: false,
            // A copy of a name the app gave is still the app's, so the next topic can replace it.
            place: ThreadPlace { named_by: src.place.named_by.clone().filter(|by| by != BY_PERSON), ..Default::default() },
            created_at: Utc::now(),
            updated_at: Utc::now(),
            ..src.clone()
        };
        add_thread(&tx, &forked)?;
        let about = is_about_a_fork(&tx, &src.id)?;
        tx.execute(
            "UPDATE threads SET from_outside = (SELECT from_outside FROM threads WHERE id = ?1), about_a_fork = ?2 WHERE id = ?3",
            params![src.id, about, forked.id],
        )?;
        let cloned = tx.execute(
            &format!(
                "INSERT INTO timeline_items
             (id, project_id, epoch_id, thread_id, lane_id, role, content, metadata_json,
              tokens_in, tokens_out, cached_tokens, provider_id, model, node, latency_ms, created_at, place)
             SELECT 'msg_' || lower(hex(randomblob(16))), project_id, ?1, ?2, NULL, role, content, metadata_json,
                    tokens_in, tokens_out, cached_tokens, provider_id, model, node, latency_ms, created_at, place
             FROM timeline_items
             WHERE thread_id = ?3 AND lane_id IS NULL
               AND (?4 IS NULL OR ({PLACE}) <= (SELECT {PLACE} FROM timeline_items WHERE id = ?4))
             ORDER BY {PLACE}"
            ),
            params![epoch.id, forked.id, src.id, up_to_item_id],
        )?;
        let copies: Vec<(i64, String, String, String)> = tx
            .prepare("SELECT rowid, role, content, metadata_json FROM timeline_items WHERE thread_id = ?1")?
            .query_map(params![forked.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (rowid, role, content, metadata) in copies {
            let (content, metadata) = self.blobs.message(content, metadata);
            crate::search::index_message(&tx, rowid, &src.project_id, &role, (&content, &metadata))?;
        }
        continue_from_last_reply(&tx, &forked.id)?;
        tx.commit()?;
        drop(db);
        self.tell_who_is_sandboxed()?;
        Ok((forked, cloned))
    }

    /// Idempotent insert/update for an imported T3 thread (uses stable `t3_<id>` key).
    /// Returns `true` if newly inserted, `false` if already existed.
    pub fn upsert_imported_thread(&self, thread: &Thread) -> Result<bool> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        // The thread lives here now: its title, model, state and session may have changed since. An import
        // only brings what is still missing.
        let known = tx.execute(
            "UPDATE threads SET
                    updated_at = MAX(updated_at, ?1),
                    branch = COALESCE(branch, ?2),
                    worktree_path = COALESCE(worktree_path, ?3)
             WHERE id = ?4",
            params![thread.updated_at.to_rfc3339(), thread.branch, thread.worktree_path, thread.id],
        )?;
        if known == 0 {
            add_thread(&tx, thread)?;
        }
        tx.commit()?;
        drop(conn);
        self.tell_who_is_sandboxed()?;
        Ok(known == 0)
    }

    pub fn set_thread_provider_session(&self, thread_id: &str, session_id: &str, driver: Option<&str>) -> Result<()> {
        let conn = self.connection();
        conn.execute(
            "UPDATE threads
             SET provider_session_id = ?1,
                 provider_session_driver = COALESCE(?2, provider_session_driver),
                 updated_at = ?3
             WHERE id = ?4",
            params![session_id, driver, Utc::now().to_rfc3339(), thread_id],
        )?;
        Ok(())
    }

    /// Keeps the agent's own conversation about a helper's task, and which kind of agent it belongs to.
    pub fn set_lane_session(&self, lane_id: &str, session_id: &str, driver: &str) -> Result<()> {
        self.connection().execute(
            "UPDATE subagent_lanes SET session_id = ?1, session_driver = ?2 WHERE id = ?3",
            params![session_id, driver, lane_id],
        )?;
        Ok(())
    }

    /// The conversation a helper can go on with, when this kind of agent started it.
    pub fn lane_session(&self, lane_id: &str, driver: &str) -> Result<Option<String>> {
        let session = self.connection().query_row(
            "SELECT session_id FROM subagent_lanes WHERE id = ?1 AND session_driver = ?2",
            params![lane_id, driver],
            |r| r.get(0),
        );
        Ok(session.optional()?)
    }

    /// High-throughput transactional batch insert for lossless T3 chat imports (100x faster than per-row commits).
    pub fn append_timeline_batch_if_missing(&self, items: &[TimelineItem]) -> Result<usize> {
        if items.is_empty() {
            return Ok(0);
        }
        let prepared: Vec<Prepared> = items.iter().map(|item| self.blobs.prepare(item)).collect();
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let mut inserted = 0usize;
        for (item, saved) in items.iter().zip(&prepared) {
            inserted += usize::from(add_message_prepared(&tx, item, saved)?);
        }
        tx.commit()?;
        Ok(inserted)
    }

    pub fn get_thread(&self, thread_id: &str) -> Result<Option<Thread>> {
        let conn = self.read_conn();
        conn.prepare_cached(&format!("{} WHERE id = ?1", select_threads()))?
            .query_row(params![thread_id], map_thread)
            .optional()
            .map_err(Into::into)
    }

    /// Bulk-fetches threads by ID on a single pooled read connection (eliminates N+1 loops in live activity).
    pub fn get_threads_by_ids(&self, ids: &[String]) -> Result<Vec<Thread>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.read_conn();
        let mut out = Vec::with_capacity(ids.len());
        // Chunk by 500 to stay safely below SQLite's variable limit.
        for chunk in ids.chunks(500) {
            let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
            let sql = format!("{} WHERE id IN ({placeholders})", select_threads());
            let mut stmt = conn.prepare(&sql)?;
            let params: Vec<&dyn rusqlite::ToSql> = chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
            for row in stmt.query_map(params.as_slice(), map_thread)? {
                out.push(row?);
            }
        }
        Ok(out)
    }

    /// The provider and model of the thread that was used last.
    pub fn latest_thread_route(&self) -> Result<Option<(String, String)>> {
        let conn = self.read_conn();
        Ok(conn
            .prepare_cached("SELECT provider_id, model FROM threads ORDER BY updated_at DESC LIMIT 1")?
            .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?)
    }

    pub fn list_threads(&self, project_id: &str, include_archived: bool) -> Result<Vec<Thread>> {
        let conn = self.read_conn();
        let shown = if include_archived { "" } else { "AND status != 'archived'" };
        let mut stmt = conn.prepare_cached(&format!(
            "{} WHERE project_id = ?1 {shown}
             ORDER BY CASE WHEN kind = 'master' THEN 0 ELSE 1 END,
                      CASE WHEN status = 'active' THEN 0 ELSE 1 END,
                      updated_at DESC",
            select_threads()
        ))?;
        let rows = stmt.query_map(params![project_id], map_thread)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// The threads of all projects that are still in the list, the one that changed last first, each with the name of
    /// its project.
    pub fn list_recent_threads(&self, limit: usize) -> Result<Vec<(Thread, String)>> {
        let conn = self.connection();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT recent.*, projects.title AS project_title
             FROM ({}) AS recent JOIN projects ON projects.id = recent.project_id
             WHERE recent.status != 'archived' AND COALESCE(projects.archived, 0) = 0
             ORDER BY recent.updated_at DESC LIMIT ?1",
            select_threads()
        ))?;
        let threads =
            stmt.query_map([limit as i64], |r| Ok((map_thread(r)?, r.get("project_title")?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(threads)
    }

    pub fn update_thread(
        &self,
        thread_id: &str,
        title: Option<&str>,
        status: Option<&str>,
        provider_id: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
        target_host: Option<&str>,
    ) -> Result<Option<Thread>> {
        let mut db = self.connection();
        let conn = db.transaction()?;
        conn.execute(
            "UPDATE threads
             SET title = COALESCE(?1, title),
                 named_by = CASE WHEN ?1 IS NULL THEN named_by ELSE 'person' END,
                 status = COALESCE(?2, status),
                 provider_id = COALESCE(?3, provider_id),
                 model = COALESCE(?4, model),
                 effort = COALESCE(?5, effort),
                 target_host = COALESCE(?6, target_host),
                 snoozed_until = CASE WHEN ?2 IN ('completed', 'archived') THEN NULL ELSE snoozed_until END,
                 -- Another model may not have this speed, or may charge for it.
                 speed = CASE WHEN COALESCE(?3, provider_id) = provider_id AND COALESCE(?4, model) = model THEN speed ELSE '' END,
                 agent_mode = CASE WHEN COALESCE(?3, provider_id) = provider_id THEN agent_mode ELSE '' END,
                 -- A new name is no activity: the row stays where it is.
                 updated_at = CASE WHEN COALESCE(?2, ?3, ?4, ?5, ?6) IS NULL THEN updated_at ELSE ?7 END
             WHERE id = ?8",
            params![title, status, provider_id, model, effort, target_host, Utc::now().to_rfc3339(), thread_id],
        )?;
        if let Some(status) = status {
            set_master_enabled_for_thread(&conn, thread_id, status == "active")?;
        }
        if status == Some("archived") {
            crate::swarm::free_caller(&conn, thread_id)?;
        }
        conn.commit()?;
        drop(db);
        self.get_thread(thread_id)
    }

    /// Returns the full `Projects > Threads > Subagent Lanes` sidebar tree with live status hooks.
    /// Executes 5 bulk queries on one pooled read connection (zero writer contention, zero N+1).
    pub fn list_workspace_tree(&self) -> Result<Vec<ProjectTreeNode>> {
        let (projects, all_checkouts, mut threads_by_project, findings_by_project, mut lanes_by_chat, mut unasked_lanes) = {
            let conn = self.read_conn();

            let mut p_stmt = conn.prepare_cached(
                "SELECT id, title, workspace_root, default_provider, default_model, default_effort,
                        autonomy_policy, master_enabled, pinned, group_name, obsidian_note,
                        sweep_interval_secs, imported_from_t3, active_epoch_id, created_at, updated_at, profile_id, icon_path,
                        sandbox_mode, sandbox_ports
                 FROM projects WHERE COALESCE(archived, 0) = 0
                 ORDER BY pinned DESC, master_enabled DESC, updated_at DESC",
            )?;
            let projects: Vec<Project> = p_stmt.query_map([], map_project)?.collect::<rusqlite::Result<_>>()?;

            let mut chk_stmt = conn.prepare_cached(
                "SELECT id, project_id, host, workspace_root, role, git_remote, branch, dirty_files, last_commit_ago, last_seen_at
                 FROM project_checkouts ORDER BY project_id, host",
            )?;
            let mut checkouts_by_project: HashMap<String, Vec<crate::organizer::ProjectCheckout>> = HashMap::new();
            for row in chk_stmt.query_map([], |r| {
                Ok(crate::organizer::ProjectCheckout {
                    id: r.get(0)?,
                    project_id: r.get(1)?,
                    host: r.get(2)?,
                    workspace_root: r.get(3)?,
                    role: r.get(4)?,
                    git_remote: r.get(5)?,
                    branch: r.get(6)?,
                    dirty_files: r.get::<_, i64>(7).unwrap_or(0) as usize,
                    last_commit_ago: r.get(8)?,
                    last_seen_at: r.get(9)?,
                })
            })? {
                let checkout = row?;
                checkouts_by_project.entry(checkout.project_id.clone()).or_default().push(checkout);
            }

            let mut t_stmt = conn.prepare_cached(&format!(
                "{} WHERE status != 'archived'
                 ORDER BY CASE WHEN kind = 'master' THEN 0 ELSE 1 END,
                          CASE WHEN status = 'active' THEN 0 ELSE 1 END,
                          updated_at DESC",
                select_threads()
            ))?;
            let mut threads_by_project: HashMap<String, Vec<Thread>> = HashMap::with_capacity(projects.len());
            for row in t_stmt.query_map([], map_thread)? {
                let thread = row?;
                threads_by_project.entry(thread.project_id.clone()).or_default().push(thread);
            }

            let mut f_stmt = conn.prepare_cached("SELECT project_id, COUNT(*) FROM findings WHERE status = 'open' GROUP BY project_id")?;
            let mut findings_by_project: HashMap<String, usize> = HashMap::new();
            for row in f_stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
                let (pid, cnt) = row?;
                findings_by_project.insert(pid, cnt.max(0) as usize);
            }

            // Fetch ALL active lanes (no silent 120-row truncation at 2,000 subagents!) plus up to 60 recent
            // completed lanes per project, skipping heavy prompt & receipt_json payloads that tree clears anyway.
            let mut l_stmt = conn.prepare_cached(
                "SELECT id, project_id, parent_epoch_id, parent_thread_id, agent_role, title, '', provider_id, model,
                        effort, COALESCE(own_folder, worktree_path), COALESCE(own_branch, branch), status, activity_detail,
                        gates_json, NULL, created_at, updated_at, parent_lane_id, COALESCE(depth, 0), crew_id, start_commit,
                        start_tree, by_agent
                 FROM (
                     SELECT *, ROW_NUMBER() OVER (
                         PARTITION BY project_id
                         ORDER BY CASE WHEN status IN ('running', 'queued', 'awaiting_approval') THEN 0 ELSE 1 END, created_at DESC
                     ) AS rn
                     FROM subagent_lanes
                 )
                 WHERE status IN ('running', 'queued', 'awaiting_approval') OR rn <= 60
                 ORDER BY created_at DESC",
            )?;
            let mut lanes_by_chat: HashMap<String, Vec<SubagentLane>> = HashMap::new();
            let mut unasked_lanes: HashMap<String, Vec<SubagentLane>> = HashMap::new();
            let live_activity = self.live_lane_activity.read().unwrap_or_else(|e| e.into_inner());
            for row in l_stmt.query_map([], lane_from_row)? {
                let mut lane = row?;
                if lane.status == "running"
                    && let Some(detail) = live_activity.get(&lane.id)
                {
                    lane.activity_detail = Some(detail.clone());
                }
                match &lane.parent_thread_id {
                    Some(chat) => lanes_by_chat.entry(chat.clone()).or_default().push(lane),
                    None => unasked_lanes.entry(lane.project_id.clone()).or_default().push(lane),
                }
            }
            (projects, checkouts_by_project, threads_by_project, findings_by_project, lanes_by_chat, unasked_lanes)
        };

        let mut slug_counts: HashMap<String, usize> = HashMap::with_capacity(projects.len());
        for p in &projects {
            let slug = crate::organizer::clean_project_title(&p.title).to_lowercase();
            *slug_counts.entry(slug).or_insert(0) += 1;
        }

        let mut nodes = Vec::with_capacity(projects.len());
        for project in projects {
            let checkouts = all_checkouts.get(&project.id).cloned().unwrap_or_default();
            let slug = crate::organizer::clean_project_title(&project.title).to_lowercase();
            let dup_count = slug_counts.get(&slug).copied().unwrap_or(1).saturating_sub(1);
            let (is_sprawl, _) = crate::organizer::is_sprawl_or_worktree_path(&project.workspace_root);
            let raw_threads = threads_by_project.remove(&project.id).unwrap_or_default();
            let open_findings = findings_by_project.get(&project.id).copied().unwrap_or(0);

            let master_id = raw_threads.iter().find(|t| t.kind == ThreadKind::Master).map(|t| t.id.clone());

            let threads: Vec<ThreadTreeNode> = raw_threads
                .into_iter()
                .map(|thread| {
                    let is_master = Some(&thread.id) == master_id.as_ref();
                    let mut child_lanes = lanes_by_chat.remove(&thread.id).unwrap_or_default();
                    if is_master {
                        child_lanes.extend(unasked_lanes.remove(&project.id).unwrap_or_default());
                    }
                    child_lanes.sort_by_key(|lane| std::cmp::Reverse(lane.created_at));
                    let child_running = child_lanes.iter().find(|l| l.status == "running" || l.status == "queued");
                    let child_approval = child_lanes.iter().any(|l| l.status == "awaiting_approval");
                    let (live_status, live_detail): (String, _) = if child_approval {
                        ("approval".into(), Some("Approval required".into()))
                    } else if let Some(rl) = child_running {
                        ("working".into(), rl.activity_detail.clone().or_else(|| Some(format!("{} running", rl.agent_role.as_str()))))
                    } else {
                        ("idle".into(), None)
                    };
                    ThreadTreeNode {
                        thread,
                        live_from_helpers: live_status != "idle",
                        live_status,
                        live_detail,
                        left_running: Vec::new(),
                        goes_on: false,
                        asks: None,
                        lanes: child_lanes,
                        lines_added: 0,
                        lines_deleted: 0,
                        changed_files: 0,
                    }
                })
                .collect();

            let lanes = || threads.iter().flat_map(|t| &t.lanes);
            let running_lanes = lanes().filter(|l| l.status == "running" || l.status == "queued").count();
            let mut last_touched =
                threads.iter().map(|t| t.thread.updated_at).chain(lanes().map(|l| l.updated_at)).fold(project.updated_at, Ord::max);
            if let Some(dt) = cached_root_mtime(&project.workspace_root)
                && dt > last_touched
            {
                last_touched = dt;
            }

            nodes.push(ProjectTreeNode {
                project,
                threads,
                open_findings,
                running_lanes,
                active_threads: 0,
                checkouts,
                duplicate_count: dup_count,
                is_sprawl,
                last_touched_at: last_touched,
            });
        }
        Ok(nodes)
    }

    pub fn update_project_routing(&self, id: &str, provider: &str, model: &str, effort: &str, policy: AutonomyPolicy) -> Result<()> {
        let conn = self.connection();
        conn.execute(
            "UPDATE projects SET default_provider = ?1, default_model = ?2, default_effort = ?3,
             autonomy_policy = ?4 WHERE id = ?5",
            params![provider, model, effort, policy.as_str(), id],
        )?;
        Ok(())
    }

    pub fn set_all_projects_autonomy_policy(&self, policy: AutonomyPolicy) -> Result<usize> {
        let conn = self.connection();
        let updated = conn.execute("UPDATE projects SET autonomy_policy = ?1", params![policy.as_str()])?;
        Ok(updated)
    }

    pub fn set_project_sandbox_mode(&self, id: &str, mode: SandboxMode) -> Result<()> {
        let conn = self.connection();
        conn.execute("UPDATE projects SET sandbox_mode = ?1 WHERE id = ?2", params![mode.as_str(), id])?;
        drop(conn);
        self.tell_who_is_sandboxed()
    }

    pub fn set_project_sandbox_ports(&self, id: &str, ports: &[u16]) -> Result<()> {
        let conn = self.connection();
        conn.execute("UPDATE projects SET sandbox_ports = ?1 WHERE id = ?2", params![serde_json::to_string(ports)?, id])?;
        drop(conn);
        self.tell_who_is_sandboxed()
    }

    pub fn set_all_projects_sandbox_mode(&self, mode: SandboxMode) -> Result<usize> {
        let conn = self.connection();
        let updated = conn.execute("UPDATE projects SET sandbox_mode = ?1", params![mode.as_str()])?;
        drop(conn);
        self.tell_who_is_sandboxed()?;
        Ok(updated)
    }

    pub fn set_thread_sandbox_mode(&self, thread_id: &str, mode: Option<SandboxMode>) -> Result<Option<Thread>> {
        let conn = self.connection();
        conn.execute("UPDATE threads SET sandbox_mode = ?1 WHERE id = ?2", params![mode.map(|m| m.as_str()), thread_id])?;
        drop(conn);
        self.tell_who_is_sandboxed()?;
        self.get_thread(thread_id)
    }

    /// Every sandbox that agents have in a project, by its id and folder: its own, those of its chats, and those of chats
    /// elsewhere that have a helper in it.
    fn sandboxes(&self) -> Result<Vec<(String, String, SandboxMode)>> {
        let conn = self.connection();
        let mut asked = conn.prepare(
            "SELECT id, workspace_root, sandbox_mode FROM projects
             UNION SELECT projects.id, workspace_root, threads.sandbox_mode FROM projects
                 JOIN threads ON project_id = projects.id WHERE threads.sandbox_mode IS NOT NULL
             UNION SELECT projects.id, workspace_root, threads.sandbox_mode FROM projects
                 JOIN subagent_lanes ON subagent_lanes.project_id = projects.id
                 JOIN threads ON threads.id = parent_thread_id WHERE threads.sandbox_mode IS NOT NULL",
        )?;
        let found = asked.query_map([], |r| Ok((r.get(0)?, r.get(1)?, SandboxMode::from_str_lossy(&r.get::<_, String>(2)?))))?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    /// Of all that agents have in a project.
    pub fn strictest_sandbox(&self, project_id: &str) -> Result<SandboxMode> {
        let modes = self.sandboxes()?.into_iter().filter(|(id, ..)| id == project_id).map(|(_, _, mode)| mode);
        Ok(modes.max().unwrap_or(SandboxMode::Off))
    }

    /// Git asks for it before it starts a program that a project names.
    fn tell_who_is_sandboxed(&self) -> Result<()> {
        // Fast path: when nothing is currently registered as sandboxed and no project or thread uses
        // an active sandbox mode, avoid the full 3-way UNION + 2N queries + disk canonicalize sweep.
        if !crate::outside::has_active_sandboxes() {
            let conn = self.read_conn();
            let any_active: bool = conn
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM projects WHERE sandbox_mode IS NOT NULL AND sandbox_mode <> 'off' LIMIT 1)
                 OR EXISTS(SELECT 1 FROM threads WHERE sandbox_mode IS NOT NULL AND sandbox_mode <> 'off' LIMIT 1)",
                )?
                .query_row([], |r| r.get(0))?;
            if !any_active {
                return Ok(());
            }
        }
        let mut folders = BTreeMap::new();
        for (id, folder, mode) in self.sandboxes()? {
            let (_, strictest) = folders.entry(folder).or_insert((id, mode));
            *strictest = mode.max(*strictest);
        }
        let mut all = Vec::new();
        {
            let conn = self.read_conn();
            let mut ports = conn.prepare_cached("SELECT sandbox_ports FROM projects WHERE id = ?1")?;
            let mut copies = conn.prepare_cached(
                "SELECT worktree_path FROM threads WHERE project_id = ?1 AND worktree_path IS NOT NULL
                 UNION SELECT worktree_path FROM subagent_lanes WHERE project_id = ?1 AND worktree_path IS NOT NULL",
            )?;
            for (folder, (id, mode)) in folders {
                let ports: String = ports.query_row([&id], |r| r.get(0))?;
                let copies = copies.query_map([&id], |r| r.get::<_, String>(0).map(PathBuf::from))?.collect::<rusqlite::Result<_>>()?;
                let sandbox = Sandbox { folder: folder.into(), mode, ports: serde_json::from_str(&ports).unwrap_or_default() };
                all.push((sandbox, copies));
            }
        }
        // This asks Git, and nobody has to wait for that.
        crate::outside::sandboxed(all)
    }

    pub fn get_active_epoch(&self, project_id: &str) -> Result<Epoch> {
        // Read-first fast path on pooled read connection so reads never acquire the writer lock or bump data_version.
        {
            let rconn = self.read_conn();
            let existing: Option<Epoch> = rconn
                .prepare_cached(
                    "SELECT id, project_id, epoch_number, status, token_estimate, prefix_hash,
                            summary_card, created_at, compacted_at
                     FROM epochs WHERE project_id = ?1 AND status = 'active'
                     ORDER BY epoch_number DESC LIMIT 1",
                )?
                .query_row(params![project_id], map_epoch)
                .optional()?;
            if let Some(ep) = existing {
                return Ok(ep);
            }
        }
        let conn = self.connection();
        let existing: Option<Epoch> = conn
            .query_row(
                "SELECT id, project_id, epoch_number, status, token_estimate, prefix_hash,
                        summary_card, created_at, compacted_at
                 FROM epochs WHERE project_id = ?1 AND status = 'active'
                 ORDER BY epoch_number DESC LIMIT 1",
                params![project_id],
                map_epoch,
            )
            .optional()?;
        if let Some(ep) = existing {
            return Ok(ep);
        }
        let next_num: i64 =
            conn.query_row("SELECT COALESCE(MAX(epoch_number), 0) + 1 FROM epochs WHERE project_id = ?1", params![project_id], |r| {
                r.get(0)
            })?;
        let ep = Epoch {
            id: new_id("epoch"),
            project_id: project_id.to_string(),
            epoch_number: next_num,
            status: "active".into(),
            token_estimate: 0,
            prefix_hash: String::new(),
            summary_card: None,
            created_at: Utc::now(),
            compacted_at: None,
        };
        conn.execute(
            "INSERT INTO epochs (id, project_id, epoch_number, status, token_estimate, prefix_hash, created_at)
             VALUES (?1, ?2, ?3, 'active', 0, '', ?4)",
            params![ep.id, ep.project_id, ep.epoch_number, ep.created_at.to_rfc3339()],
        )?;
        conn.execute(
            "UPDATE projects SET active_epoch_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![ep.id, ep.created_at.to_rfc3339(), project_id],
        )?;
        Ok(ep)
    }

    pub fn list_epochs(&self, project_id: &str) -> Result<Vec<Epoch>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(
            "SELECT id, project_id, epoch_number, status, token_estimate, prefix_hash,
                    summary_card, created_at, compacted_at
             FROM epochs WHERE project_id = ?1 ORDER BY epoch_number DESC",
        )?;
        let rows = stmt.query_map(params![project_id], map_epoch)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Compacts the active epoch into a summary card and opens Epoch N+1 transparently
    /// inside the same unbroken Project Master timeline.
    pub fn rollover_epoch(&self, project_id: &str, summary_card: &str) -> Result<Epoch> {
        let active = self.get_active_epoch(project_id)?;
        let now = Utc::now();
        let next_id = new_id("epoch");
        let next_num = active.epoch_number + 1;
        let mut db = self.connection();
        let conn = db.transaction()?;
        {
            conn.execute(
                "UPDATE epochs SET status = 'compacted', summary_card = ?1, compacted_at = ?2 WHERE id = ?3",
                params![summary_card, now.to_rfc3339(), active.id],
            )?;
            conn.execute(
                "INSERT INTO epochs (id, project_id, epoch_number, status, token_estimate, prefix_hash, created_at)
                 VALUES (?1, ?2, ?3, 'active', 0, '', ?4)",
                params![next_id, project_id, next_num, now.to_rfc3339()],
            )?;
            conn.execute(
                "UPDATE projects SET active_epoch_id = ?1, updated_at = ?2 WHERE id = ?3",
                params![next_id, now.to_rfc3339(), project_id],
            )?;
        }
        insert_timeline(
            &conn,
            &TimelineItem {
                id: new_id("msg"),
                project_id: project_id.to_string(),
                epoch_id: next_id.clone(),
                thread_id: None,
                lane_id: None,
                role: "epoch_divider".into(),
                content: format!(
                    "Epoch {} compacted -> Epoch {} started (fresh KV context, Obsidian card synced).",
                    active.epoch_number, next_num
                ),
                metadata_json: serde_json::json!({
                    "previous_epoch": active.epoch_number,
                    "new_epoch": next_num,
                    "summary_chars": summary_card.len(),
                })
                .to_string(),
                tokens_in: 0,
                tokens_out: 0,
                cached_tokens: 0,
                provider_id: None,
                model: None,
                node: None,
                latency_ms: None,
                created_at: now,
            },
            &self.blobs,
        )?;
        conn.commit()?;
        drop(db);
        self.get_active_epoch(project_id)
    }

    pub fn append_timeline(&self, item: &TimelineItem) -> Result<()> {
        self.append_together(std::slice::from_ref(item))
    }

    /// Saves messages that belong together, all of them or none.
    /// Pre-writes any >=16 KB blobs to disk BEFORE acquiring the SQLite writer lock so `fsync`
    /// never blocks other writers or transactions.
    pub fn append_together(&self, items: &[TimelineItem]) -> Result<()> {
        self.append_with(items, |_| Ok(()))
    }

    /// Saves the first part of a running turn together with a copy of what is left of it, so a crash finds each word once.
    pub fn append_part(&self, items: &[TimelineItem], thread_id: &str, rest_json: &str) -> Result<()> {
        self.append_with(items, |tx| crate::turns::copy_running_turn(tx, thread_id, rest_json))
    }

    pub(crate) fn append_with(&self, items: &[TimelineItem], also: impl FnOnce(&Connection) -> Result<()>) -> Result<()> {
        let prepared: Vec<Prepared> = items.iter().map(|item| self.blobs.prepare(item)).collect();
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        for (item, saved) in items.iter().zip(&prepared) {
            insert_timeline_prepared(&tx, item, saved)?;
        }
        also(&tx)?;
        tx.commit()?;
        Ok(())
    }

    async fn prepare_items_async(&self, items: Vec<TimelineItem>) -> Result<Vec<(TimelineItem, Prepared)>> {
        let needs_io = items.iter().any(|i| i.content.len() >= BLOB_INLINE_THRESHOLD || i.metadata_json.len() >= BLOB_INLINE_THRESHOLD);
        let blobs = self.blobs.clone();
        let prepare = move || {
            let with_saved = |item| {
                let saved = blobs.prepare(&item);
                (item, saved)
            };
            items.into_iter().map(with_saved).collect()
        };
        if !needs_io {
            return Ok(prepare());
        }
        tokio::task::spawn_blocking(prepare).await.context("blob preparation task cancelled")
    }

    /// Async group-committed version of `append_together`: coalesces concurrent replies into a
    /// single WAL transaction without spawning a blocking thread per call.
    pub async fn append_together_async(&self, items: Vec<TimelineItem>) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let prepared = self.prepare_items_async(items).await?;
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.batch_writer.submit(BatchWriteOp::AppendTimeline { items: prepared, reply })?;
        rx.await.context("sqlite group-commit writer dropped reply")?
    }

    /// Async group-committed turn start: absorbs queued thoughts, writes the initial `running_turns`
    /// snapshot, appends the user message, and optionally clears a pending retry in ONE atomic WAL commit.
    pub async fn send_queued_thoughts_async(
        &self,
        ids: Vec<String>,
        message: TimelineItem,
        running_turn: Option<(String, String)>,
        clear_retry_id: Option<String>,
    ) -> Result<bool> {
        let mut prepared = self.prepare_items_async(vec![message]).await?;
        let (message, saved) = prepared.pop().expect("single prepared item");
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.batch_writer.submit(BatchWriteOp::SendQueuedThoughts {
            ids,
            message: Box::new(message),
            saved,
            running_turn,
            clear_retry_id,
            reply,
        })?;
        rx.await.context("sqlite group-commit writer dropped reply")?
    }

    pub fn list_thread_timeline(&self, thread_id: &str, limit: usize) -> Result<Vec<TimelineItem>> {
        self.newest("thread_id = ?1 AND lane_id IS NULL", params![thread_id, limit as i64])
    }

    /// The threads that end with a line NB Code wrote itself since `since`, each with that line.
    pub fn threads_that_end_with_a_note(&self, since: DateTime<Utc>) -> Result<Vec<TimelineItem>> {
        let notes = self.query_timeline(
            "role = 'epoch_divider' AND lane_id IS NULL AND thread_id IS NOT NULL AND created_at >= ?1",
            [since.to_rfc3339()],
        )?;
        let mut last = Vec::new();
        for note in notes {
            let newest = self.list_thread_timeline(note.thread_id.as_deref().unwrap_or_default(), 1)?.pop();
            if newest.is_some_and(|newest| newest.id == note.id) {
                last.push(note);
            }
        }
        Ok(last)
    }

    /// Numbers the messages of earlier versions, a few at a time so that others get their turn in between.
    pub(crate) fn number_earlier_messages(&self) -> Result<()> {
        let unnumbered: Vec<i64> = self.read_aside(|conn| {
            conn.prepare("SELECT rowid FROM timeline_items WHERE place IS NULL ORDER BY rowid")?.query_map([], |r| r.get(0))?.collect()
        })?;
        for some in unnumbered.chunks(50) {
            let mut conn = self.connection();
            let tx = conn.transaction()?;
            for rowid in some {
                let moment: Option<(Option<String>, Option<String>, String)> = tx
                    .prepare_cached("SELECT thread_id, lane_id, created_at FROM timeline_items WHERE rowid = ?1 AND place IS NULL")?
                    .query_row([rowid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .optional()?;
                if let Some((thread_id, lane_id, created_at)) = moment {
                    number_moment(&tx, thread_id.as_deref(), lane_id.as_deref(), &created_at)?;
                }
            }
            tx.commit()?;
            drop(conn);
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    /// Reads a file on a pooled read-only connection, so nobody waits for something that goes through all messages.
    /// Everything `read` finds is from one moment, whatever is saved meanwhile.
    pub(crate) fn read_aside<T>(&self, read: impl Fn(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let conn = self.read_conn();
        let moment = conn.unchecked_transaction()?;
        Ok(read(&moment)?)
    }

    pub fn get_message(&self, id: &str) -> Result<Option<TimelineItem>> {
        Ok(self.query_timeline("id = ?1", params![id])?.pop())
    }

    /// The newest messages that `filter` lets through, oldest first. The last of `args` says how many.
    fn newest(&self, filter: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<TimelineItem>> {
        let mut found = self.query_timeline(&format!("{filter} ORDER BY {LAST_FIRST} LIMIT ?{}", args.len()), args)?;
        found.reverse();
        Ok(found)
    }

    pub(crate) fn query_timeline(&self, filter: &str, args: impl rusqlite::Params) -> Result<Vec<TimelineItem>> {
        let mut items = {
            let conn = self.read_conn();
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT id, project_id, epoch_id, thread_id, lane_id, role, content, metadata_json,
                        tokens_in, tokens_out, cached_tokens, provider_id, model, node, latency_ms, created_at
                 FROM timeline_items WHERE {filter}"
            ))?;
            let rows = stmt.query_map(args, map_timeline_raw)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        // Resolve external blob files AFTER releasing the SQLite read connection.
        for item in &mut items {
            let (content, metadata_json) = self.blobs.message(std::mem::take(&mut item.content), std::mem::take(&mut item.metadata_json));
            item.content = content;
            item.metadata_json = metadata_json;
        }
        Ok(items)
    }

    /// Up to `limit` rows older than `before_id`, oldest first.
    pub fn list_thread_timeline_before(&self, thread_id: &str, before_id: &str, limit: usize) -> Result<Vec<TimelineItem>> {
        self.newest(
            &format!("thread_id = ?1 AND lane_id IS NULL AND ({PLACE}) < (SELECT {PLACE} FROM timeline_items WHERE id = ?2)"),
            params![thread_id, before_id, limit as i64],
        )
    }

    /// The messages sent in a thread, newest first, from before `before_id` when it is given.
    pub fn list_sent_messages(&self, thread_id: &str, before_id: Option<&str>, limit: usize) -> Result<Vec<TimelineItem>> {
        self.query_timeline(
            &format!(
                "thread_id = ?1 AND lane_id IS NULL AND role = 'user' AND (?2 IS NULL
                    OR ({PLACE}) < (SELECT {PLACE} FROM timeline_items WHERE id = ?2))
                 ORDER BY {LAST_FIRST} LIMIT ?3"
            ),
            params![thread_id, before_id, limit as i64],
        )
    }

    /// How many rows of a thread come after a message.
    pub fn count_after_message(&self, thread_id: &str, message_id: &str) -> Result<i64> {
        Ok(self.read_conn().query_row(
            &format!(
                "SELECT COUNT(*) FROM timeline_items WHERE thread_id = ?1 AND role IN ('user', 'assistant')
                 AND ({PLACE}) > (SELECT {PLACE} FROM timeline_items WHERE id = ?2)"
            ),
            params![thread_id, message_id],
            |r| r.get(0),
        )?)
    }

    /// What the model needs to read: the latest summary, if any, and up to `limit` rows after it.
    pub fn list_thread_context(&self, thread_id: &str, limit: usize) -> Result<Vec<TimelineItem>> {
        let mut items = self.list_thread_timeline(thread_id, limit)?;
        if let Some(at) = items.iter().rposition(|i| i.role == "summary") {
            items.drain(..at);
            return Ok(items);
        }
        let summary = self.newest("thread_id = ?1 AND lane_id IS NULL AND role = 'summary'", params![thread_id, 1])?;
        items.splice(0..0, summary);
        Ok(items)
    }

    /// What a message that NB Code wrote is called, such as `update_resume`.
    pub fn message_kind(&self, item_id: &str) -> Result<Option<String>> {
        let sql = "SELECT json_extract(metadata_json, '$.kind') FROM timeline_items WHERE id = ?1 AND json_valid(metadata_json)";
        Ok(self.read_conn().prepare_cached(sql)?.query_row([item_id], |r| r.get(0)).optional()?.flatten())
    }

    /// Replaces the given fields in what is saved about a message.
    pub fn update_message_details(&self, item_id: &str, changes: &serde_json::Value) -> Result<()> {
        let conn = self.connection();
        let details: Option<String> =
            conn.query_row("SELECT metadata_json FROM timeline_items WHERE id = ?1", params![item_id], |r| r.get(0)).optional()?;
        let Some(details) = details.map(|details| self.blobs.details(details)) else { return Ok(()) };
        let changed: Option<String> = conn
            .query_row("SELECT json_patch(?1, ?2) WHERE json_valid(?1)", params![details, changes.to_string()], |r| r.get(0))
            .optional()?;
        if let Some(changed) = changed {
            let mut files = Ahead::default();
            let changed = self.blobs.put_details(&changed, &mut files);
            conn.execute("UPDATE timeline_items SET metadata_json = ?1 WHERE id = ?2", params![changed, item_id])?;
        }
        Ok(())
    }

    /// `(turns, tokens_in, tokens_out, cached_tokens)` over the whole thread.
    pub fn thread_usage(&self, thread_id: &str) -> Result<(i64, i64, i64, i64)> {
        self.thread_usage_since(thread_id, DateTime::UNIX_EPOCH)
    }

    /// The same without what was there before, such as the messages that a branch took along.
    pub fn thread_usage_since(&self, thread_id: &str, since: DateTime<Utc>) -> Result<(i64, i64, i64, i64)> {
        Ok(self
            .read_conn()
            .prepare_cached(
                "SELECT COALESCE(SUM(role = 'assistant'), 0), COALESCE(SUM(tokens_in), 0),
                    COALESCE(SUM(tokens_out), 0), COALESCE(SUM(cached_tokens), 0)
             FROM timeline_items WHERE thread_id = ?1 AND lane_id IS NULL AND created_at >= ?2",
            )?
            .query_row(params![thread_id, since.to_rfc3339()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?)
    }

    /// Forgets the provider's own session so the next turn starts from NB Code's history.
    pub fn clear_thread_provider_session(&self, thread_id: &str) -> Result<()> {
        self.connection()
            .execute("UPDATE threads SET provider_session_id = NULL, provider_session_driver = NULL WHERE id = ?1", params![thread_id])?;
        Ok(())
    }

    /// The newest project messages that belong to no thread: written before threads existed, or by the project itself.
    pub fn list_unthreaded_timeline(&self, project_id: &str, limit: usize) -> Result<Vec<TimelineItem>> {
        self.newest("project_id = ?1 AND thread_id IS NULL AND lane_id IS NULL", params![project_id, limit as i64])
    }

    pub fn list_timeline(
        &self,
        project_id: &str,
        epoch_id: Option<&str>,
        lane_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<TimelineItem>> {
        let limit = limit as i64;
        match (lane_id, epoch_id) {
            (Some(lane), _) => self.newest("project_id = ?1 AND lane_id = ?2", params![project_id, lane, limit]),
            (None, Some(epoch)) => self.newest("project_id = ?1 AND epoch_id = ?2 AND lane_id IS NULL", params![project_id, epoch, limit]),
            (None, None) => self.newest("project_id = ?1 AND lane_id IS NULL", params![project_id, limit]),
        }
    }

    pub fn upsert_finding(&self, finding: &Finding) -> Result<()> {
        let conn = self.connection();
        // Avoid duplicating identical open or already-dispatched findings for the same project.
        let exists: Option<String> = conn
            .query_row(
                "SELECT id FROM findings WHERE project_id = ?1 AND source = ?2 AND title = ?3 AND status IN ('open', 'dispatched')",
                params![finding.project_id, finding.source, finding.title],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Ok(());
        }
        conn.execute(
            "INSERT INTO findings
             (id, project_id, source, severity, title, detail, suggested_role, suggested_prompt, status, lane_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                finding.id,
                finding.project_id,
                finding.source,
                finding.severity,
                finding.title,
                finding.detail,
                finding.suggested_role.as_str(),
                finding.suggested_prompt,
                finding.status,
                finding.lane_id,
                finding.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_findings(&self, project_id: &str) -> Result<Vec<Finding>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(
            "SELECT id, project_id, source, severity, title, detail, suggested_role, suggested_prompt, status, lane_id, created_at
             FROM findings WHERE project_id = ?1 ORDER BY created_at DESC LIMIT 100",
        )?;
        let rows = stmt.query_map(params![project_id], |r| {
            let role_s: String = r.get(6)?;
            let ts: String = r.get(10)?;
            Ok(Finding {
                id: r.get(0)?,
                project_id: r.get(1)?,
                source: r.get(2)?,
                severity: r.get(3)?,
                title: r.get(4)?,
                detail: r.get(5)?,
                suggested_role: AgentRole::from_str_lossy(&role_s),
                suggested_prompt: r.get(7)?,
                status: r.get(8)?,
                lane_id: r.get(9)?,
                created_at: parse_dt(&ts),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn update_finding_status(&self, finding_id: &str, status: &str, lane_id: Option<&str>) -> Result<()> {
        let conn = self.connection();
        conn.execute(
            "UPDATE findings SET status = ?1, lane_id = COALESCE(?2, lane_id) WHERE id = ?3",
            params![status, lane_id, finding_id],
        )?;
        Ok(())
    }

    pub fn create_lane(&self, lane: &SubagentLane) -> Result<()> {
        let conn = self.connection();
        let gates_json = serde_json::to_string(&lane.gates)?;
        let receipt_json = lane.receipt.as_ref().map(serde_json::to_string).transpose()?;
        let [folder, branch, own_folder, own_branch] = lane.copy_columns();
        conn.execute(
            "INSERT INTO subagent_lanes
             (id, project_id, parent_epoch_id, parent_thread_id, parent_lane_id, depth,
              agent_role, title, prompt, provider_id, model, effort, worktree_path, branch,
              status, activity_detail, gates_json, receipt_json, created_at, updated_at, crew_id, start_commit, start_tree,
              own_folder, own_branch, by_agent)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25,
              ?26)",
            params![
                lane.id,
                lane.project_id,
                lane.parent_epoch_id,
                lane.parent_thread_id,
                lane.parent_lane_id,
                lane.depth as i64,
                lane.agent_role.as_str(),
                lane.title,
                lane.prompt,
                lane.provider_id,
                lane.model,
                lane.effort,
                folder,
                branch,
                lane.status,
                lane.activity_detail,
                gates_json,
                receipt_json,
                lane.created_at.to_rfc3339(),
                lane.updated_at.to_rfc3339(),
                lane.crew_id,
                lane.start_commit,
                lane.start_tree,
                own_folder,
                own_branch,
                lane.by_agent,
            ],
        )?;
        drop(conn);
        if lane.worktree_path.is_some() || crate::outside::has_active_sandboxes() {
            self.tell_who_is_sandboxed()?;
        }
        Ok(())
    }

    /// Atomic single-transaction lane spawn: persists initial prompt timeline item, lane row, and
    /// `auto_route` flag in ONE WAL commit instead of 3 separate commits (3x fewer write locks at 2,000 lanes).
    pub fn create_lane_with_prompt_and_route(&self, lane: &SubagentLane, prompt_item: &TimelineItem, is_auto: bool) -> Result<()> {
        let saved = self.blobs.prepare(prompt_item);
        let gates_json = serde_json::to_string(&lane.gates)?;
        let receipt_json = lane.receipt.as_ref().map(serde_json::to_string).transpose()?;
        {
            let mut conn = self.connection();
            let tx = conn.transaction()?;
            apply_create_lane_in_tx(&tx, lane, prompt_item, &saved, &gates_json, receipt_json.as_deref(), is_auto)?;
            tx.commit()?;
        }
        if lane.worktree_path.is_some() || crate::outside::has_active_sandboxes() {
            self.tell_who_is_sandboxed()?;
        }
        Ok(())
    }

    /// Async group-committed lane spawn: coalesces bursts of up to 64 concurrent subagent spawns
    /// into a single SQLite WAL commit without spawning a blocking thread per lane.
    pub async fn create_lane_with_prompt_and_route_async(
        &self,
        lane: SubagentLane,
        prompt_item: TimelineItem,
        is_auto: bool,
    ) -> Result<()> {
        let has_worktree = lane.worktree_path.is_some();
        let gates_json = serde_json::to_string(&lane.gates)?;
        let receipt_json = lane.receipt.as_ref().map(serde_json::to_string).transpose()?;
        let mut prepared = self.prepare_items_async(vec![prompt_item]).await?;
        let (prompt_item, saved) = prepared.pop().expect("single prompt item");
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.batch_writer.submit(BatchWriteOp::CreateLane {
            lane: Box::new(lane),
            prompt_item: Box::new(prompt_item),
            saved,
            gates_json,
            receipt_json,
            is_auto,
            reply,
        })?;
        rx.await.context("sqlite group-commit writer dropped reply")??;
        if has_worktree || crate::outside::has_active_sandboxes() {
            let store = self.clone();
            tokio::task::spawn_blocking(move || store.tell_who_is_sandboxed()).await.context("sandbox refresh cancelled")??;
        }
        Ok(())
    }

    /// Atomic single-transaction lane completion: updates lane status/activity/gates/receipt, clears retry
    /// and local team leases, releases swarm claims, and appends all completion timeline items (reasoning,
    /// assistant, parent receipt) in ONE WAL commit instead of 7 separate commits.
    /// Returns `false` if the lane had already been cancelled before finishing.
    pub fn finish_lane_atomic(
        &self,
        lane_id: &str,
        status: &str,
        activity_detail: Option<&str>,
        gates: &[AcceptanceGate],
        receipt: &LaneReceipt,
        items: &[TimelineItem],
    ) -> Result<bool> {
        let prepared: Vec<(TimelineItem, Prepared)> = items.iter().map(|item| (item.clone(), self.blobs.prepare(item))).collect();
        let now = Utc::now().to_rfc3339();
        let gates_json = serde_json::to_string(gates)?;
        let receipt_json = serde_json::to_string(receipt)?;
        let ok = {
            let mut conn = self.connection();
            let tx = conn.transaction()?;
            let ok = apply_finish_lane_in_tx(&tx, lane_id, status, activity_detail, &gates_json, &receipt_json, &now, &prepared)?;
            tx.commit()?;
            ok
        };
        if status != "running" {
            self.clear_live_lane_activity(lane_id);
        }
        Ok(ok)
    }

    /// Async group-committed lane completion: coalesces up to 64 concurrent subagent completions
    /// into ONE WAL commit without spawning a blocking thread per lane.
    pub async fn finish_lane_atomic_async(
        &self,
        lane_id: String,
        status: String,
        activity_detail: Option<String>,
        gates: Vec<AcceptanceGate>,
        receipt: LaneReceipt,
        items: Vec<TimelineItem>,
    ) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        let gates_json = serde_json::to_string(&gates)?;
        let receipt_json = serde_json::to_string(&receipt)?;
        let prepared = self.prepare_items_async(items).await?;
        let clear_after = status != "running";
        let lane_id_clear = lane_id.clone();
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.batch_writer.submit(BatchWriteOp::FinishLane {
            lane_id,
            status,
            activity_detail,
            gates_json,
            receipt_json,
            now,
            items: prepared,
            reply,
        })?;
        let ok = rx.await.context("sqlite group-commit writer dropped reply")??;
        if clear_after {
            self.clear_live_lane_activity(&lane_id_clear);
        }
        Ok(ok)
    }

    pub fn update_lane_activity(&self, lane_id: &str, detail: Option<&str>) -> Result<()> {
        match detail {
            Some(d) => self.set_live_lane_activity(lane_id, d),
            None => self.clear_live_lane_activity(lane_id),
        }
        let conn = self.connection();
        conn.execute(
            "UPDATE subagent_lanes SET activity_detail = ?1, updated_at = ?2 WHERE id = ?3",
            params![detail, Utc::now().to_rfc3339(), lane_id],
        )?;
        Ok(())
    }

    pub fn update_lane_state(
        &self,
        lane_id: &str,
        status: &str,
        gates: Option<&[AcceptanceGate]>,
        receipt: Option<&LaneReceipt>,
    ) -> Result<()> {
        self.change_lane_state(lane_id, status, gates, receipt, false).map(drop)
    }

    /// The same at the end of a reply. False when somebody stopped the helper while that was saved: it stays stopped.
    pub fn end_lane(&self, lane_id: &str, status: &str, gates: Option<&[AcceptanceGate]>, receipt: &LaneReceipt) -> Result<bool> {
        self.change_lane_state(lane_id, status, gates, Some(receipt), true)
    }

    fn change_lane_state(
        &self,
        lane_id: &str,
        status: &str,
        gates: Option<&[AcceptanceGate]>,
        receipt: Option<&LaneReceipt>,
        unless_stopped: bool,
    ) -> Result<bool> {
        if status != "running" {
            self.clear_live_lane_activity(lane_id);
        }
        let conn = self.connection();
        let now = Utc::now().to_rfc3339();
        let gates_json = gates.map(serde_json::to_string).transpose()?;
        let receipt_json = receipt.map(serde_json::to_string).transpose()?;
        let changed = conn.execute(
            "UPDATE subagent_lanes
             SET status = ?1,
                 activity_detail = NULL,
                 gates_json = COALESCE(?2, gates_json),
                 receipt_json = COALESCE(?3, receipt_json),
                 updated_at = ?4
             WHERE id = ?5 AND NOT (?6 AND status = 'cancelled')",
            params![status, gates_json, receipt_json, now, lane_id, unless_stopped],
        )?;
        if !matches!(status, "running" | "queued" | "awaiting_approval") {
            crate::swarm::free_caller(&conn, lane_id)?;
        }
        Ok(changed > 0)
    }

    /// Without those that wait for another try: they do so while NB Code is closed too.
    /// Cached by `data_version` so `/api/health` polls perform 0 SQLite queries when state is unchanged.
    pub fn count_running_lanes(&self) -> usize {
        let ver = self.data_version();
        let kept = || self.running_lanes_cache.lock().unwrap_or_else(PoisonError::into_inner);
        let (counted_at, count) = *kept();
        if counted_at == ver {
            return count;
        }
        let conn = self.read_conn();
        let sql = "SELECT COUNT(*) FROM subagent_lanes
                   WHERE status IN ('running', 'queued') AND id NOT IN (SELECT id FROM retries WHERE at_ms IS NOT NULL)";
        let cnt = conn.prepare_cached(sql).and_then(|mut s| s.query_row([], |r| r.get::<_, i64>(0))).unwrap_or(0).max(0) as usize;
        let mut kept = kept();
        if kept.0 < ver {
            *kept = (ver, cnt);
        }
        cnt
    }

    /// Single indexed query returning all active/queued/awaiting_approval lanes across ALL projects (replaces N-project loops).
    pub fn list_active_lanes_all(&self) -> Result<Vec<SubagentLane>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {LANE_COLUMNS}
             FROM subagent_lanes
             WHERE status IN ('running', 'queued', 'awaiting_approval')
             ORDER BY created_at DESC"
        ))?;
        let mut lanes: Vec<SubagentLane> = stmt.query_map([], lane_from_row)?.collect::<rusqlite::Result<_>>()?;
        self.overlay_lanes(&mut lanes);
        Ok(lanes)
    }

    /// Lightweight snapshot of every active (`running`/`queued`) lane in a project for atomic
    /// admission & duplicate enforcement inside `spawn_lane`.
    pub fn active_lanes_for_admission(
        &self,
        project_id: &str,
    ) -> Result<Vec<(String, Option<String>, Option<String>, Option<String>, String)>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(
            "SELECT id, parent_thread_id, parent_lane_id, crew_id, title
             FROM subagent_lanes
             WHERE project_id = ?1 AND status IN ('running', 'queued')",
        )?;
        let rows = stmt.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Bulk-loads specific subagent lanes by ID on a pooled read connection (for event-driven `wait_subagents`).
    pub fn get_lanes_by_ids(&self, ids: &[String]) -> Result<Vec<SubagentLane>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.read_conn();
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(200) {
            let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
            let sql = format!("SELECT {LANE_COLUMNS} FROM subagent_lanes WHERE id IN ({placeholders})");
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), lane_from_row)?;
            while let Some(lane) = rows.next().transpose()? {
                out.push(lane);
            }
        }
        self.overlay_lanes(&mut out);
        Ok(out)
    }

    /// The threads with a helper at work.
    pub fn threads_with_live_lanes(&self) -> Result<Vec<String>> {
        let conn = self.read_conn();
        let mut found = conn.prepare_cached(
            "SELECT DISTINCT parent_thread_id FROM subagent_lanes WHERE status IN ('running', 'queued') AND parent_thread_id IS NOT NULL",
        )?;
        let ids = found.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    pub fn list_lanes(&self, project_id: &str) -> Result<Vec<SubagentLane>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {LANE_COLUMNS}
             FROM subagent_lanes WHERE project_id = ?1
             ORDER BY CASE WHEN status IN ('running', 'queued', 'awaiting_approval') THEN 0 ELSE 1 END, created_at DESC LIMIT 200"
        ))?;
        let rows = stmt.query_map(params![project_id], lane_from_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        self.overlay_lanes(&mut out);
        Ok(out)
    }

    /// The project's helpers, plus any this chat started in other projects.
    /// Uses two indexed queries merged in Rust instead of an unindexed `UNION` sort.
    pub fn list_lanes_for_thread(&self, project_id: &str, thread_id: &str) -> Result<Vec<SubagentLane>> {
        let conn = self.read_conn();
        let mut by_proj = conn.prepare_cached(&format!(
            "SELECT {LANE_COLUMNS}
             FROM subagent_lanes WHERE project_id = ?1
             ORDER BY CASE WHEN status IN ('running', 'queued', 'awaiting_approval') THEN 0 ELSE 1 END, created_at DESC LIMIT 200"
        ))?;
        let mut lanes: Vec<SubagentLane> = by_proj.query_map(params![project_id], lane_from_row)?.collect::<rusqlite::Result<_>>()?;
        let mut by_thr = conn.prepare_cached(&format!(
            "SELECT {LANE_COLUMNS}
             FROM subagent_lanes WHERE parent_thread_id = ?1 AND project_id != ?2
             ORDER BY CASE WHEN status IN ('running', 'queued', 'awaiting_approval') THEN 0 ELSE 1 END, created_at DESC LIMIT 200"
        ))?;
        let extra: Vec<SubagentLane> = by_thr.query_map(params![thread_id, project_id], lane_from_row)?.collect::<rusqlite::Result<_>>()?;
        if !extra.is_empty() {
            lanes.extend(extra);
            lanes.sort_by(|a, b| {
                let a_live = matches!(a.status.as_str(), "running" | "queued" | "awaiting_approval");
                let b_live = matches!(b.status.as_str(), "running" | "queued" | "awaiting_approval");
                b_live.cmp(&a_live).then_with(|| b.created_at.cmp(&a.created_at))
            });
            lanes.truncate(200);
        }
        self.overlay_lanes(&mut lanes);
        Ok(lanes)
    }

    pub fn list_child_lanes(&self, parent_lane_id: &str) -> Result<Vec<SubagentLane>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {LANE_COLUMNS}
             FROM subagent_lanes WHERE parent_lane_id = ?1 ORDER BY created_at ASC LIMIT 200"
        ))?;
        let rows = stmt.query_map(params![parent_lane_id], lane_from_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        self.overlay_lanes(&mut out);
        Ok(out)
    }

    pub fn list_lanes_by_parent_thread(&self, project_id: &str, parent_thread_id: &str) -> Result<Vec<SubagentLane>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {LANE_COLUMNS}
             FROM subagent_lanes
             WHERE parent_thread_id = ?2 AND project_id = ?1 AND parent_lane_id IS NULL
             ORDER BY CASE WHEN status IN ('running', 'queued', 'awaiting_approval') THEN 0 ELSE 1 END, created_at DESC LIMIT 200"
        ))?;
        let rows = stmt.query_map(params![project_id, parent_thread_id], lane_from_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        self.overlay_lanes(&mut out);
        Ok(out)
    }

    /// Every helper that works for this thread, in whatever project and however deep. Newest first.
    pub fn lanes_of_thread(&self, thread_id: &str) -> Result<Vec<SubagentLane>> {
        let conn = self.read_conn();
        let mut found = conn
            .prepare_cached(&format!("SELECT {LANE_COLUMNS} FROM subagent_lanes WHERE parent_thread_id = ?1 ORDER BY created_at DESC"))?;
        let mut lanes: Vec<SubagentLane> = found.query_map([thread_id], lane_from_row)?.collect::<rusqlite::Result<_>>()?;
        self.overlay_lanes(&mut lanes);
        Ok(lanes)
    }

    /// What a thread and each of its helpers used: tokens in, tokens out and the price. The thread's own part has no lane.
    pub fn usage_by_lane(&self, thread_id: &str) -> Result<Vec<(Option<String>, i64, i64, f64)>> {
        let _ = self.flush_usage();
        let conn = self.read_conn();
        let mut found = conn.prepare_cached(
            "SELECT lane_id, SUM(tokens_in), SUM(tokens_out), COALESCE(SUM(price_usd), 0.0)
             FROM usage_log WHERE thread_id = ?1 GROUP BY lane_id",
        )?;
        let used = found.query_map([thread_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(used)
    }

    pub fn get_lane(&self, lane_id: &str) -> Result<Option<SubagentLane>> {
        let conn = self.read_conn();
        let mut lane = conn
            .prepare_cached(&format!(
                "SELECT {LANE_COLUMNS}
                 FROM subagent_lanes WHERE id = ?1"
            ))?
            .query_row(params![lane_id], lane_from_row)
            .optional()?;
        if let Some(ref mut l) = lane {
            self.overlay_lane(l);
        }
        Ok(lane)
    }

    /// Notes an action and its state, so that it isn't done twice after a restart.
    pub fn record_action(&self, entry: &ActionJournalEntry) -> Result<()> {
        let conn = self.connection();
        conn.execute(
            "INSERT OR REPLACE INTO action_journal
             (action_id, project_id, lane_id, tool_name, canonical_args_json, observation_digest,
              call_digest, state, result_summary, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                entry.action_id,
                entry.project_id,
                entry.lane_id,
                entry.tool_name,
                entry.canonical_args_json,
                entry.observation_digest,
                entry.call_digest,
                entry.state,
                entry.result_summary,
                entry.created_at.to_rfc3339(),
                entry.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn find_action_by_digest(&self, call_digest: &str) -> Result<Option<ActionJournalEntry>> {
        let conn = self.connection();
        conn.query_row(
            "SELECT action_id, project_id, lane_id, tool_name, canonical_args_json, observation_digest,
                    call_digest, state, result_summary, created_at, updated_at
             FROM action_journal WHERE call_digest = ?1 ORDER BY updated_at DESC LIMIT 1",
            params![call_digest],
            |r| {
                let c: String = r.get(9)?;
                let u: String = r.get(10)?;
                Ok(ActionJournalEntry {
                    action_id: r.get(0)?,
                    project_id: r.get(1)?,
                    lane_id: r.get(2)?,
                    tool_name: r.get(3)?,
                    canonical_args_json: r.get(4)?,
                    observation_digest: r.get(5)?,
                    call_digest: r.get(6)?,
                    state: r.get(7)?,
                    result_summary: r.get(8)?,
                    created_at: parse_dt(&c),
                    updated_at: parse_dt(&u),
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    /// Asks for a yes to one exact call.
    pub fn create_approval(&self, req: &ApprovalRequest) -> Result<()> {
        let conn = self.connection();
        conn.execute(
            "INSERT INTO approvals
             (id, project_id, lane_id, tool_name, canonical_args_json, observation_digest,
              call_digest, reason, status, created_at, decided_at, thread_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                req.id,
                req.project_id,
                req.lane_id,
                req.tool_name,
                req.canonical_args_json,
                req.observation_digest,
                req.call_digest,
                req.reason,
                req.status,
                req.created_at.to_rfc3339(),
                req.decided_at.map(|d| d.to_rfc3339()),
                req.thread_id,
            ],
        )?;
        Ok(())
    }

    /// `None` when the request is unknown or was already answered: an answer counts once.
    pub fn decide_approval(&self, id: &str, approved: bool) -> Result<Option<ApprovalRequest>> {
        let status = if approved { "approved" } else { "denied" };
        let now = Utc::now().to_rfc3339();
        let conn = self.connection();
        let decided = conn
            .execute("UPDATE approvals SET status = ?1, decided_at = ?2 WHERE id = ?3 AND status = 'pending'", params![status, now, id])?;
        if decided == 0 {
            return Ok(None);
        }
        conn.query_row(
            "SELECT id, project_id, lane_id, tool_name, canonical_args_json, observation_digest,
                    call_digest, reason, status, created_at, decided_at, thread_id
             FROM approvals WHERE id = ?1",
            params![id],
            map_approval,
        )
        .optional()
        .map_err(Into::into)
    }

    /// Uses up the owner's approval of one exact call. It counts once, for the thread and lane that asked,
    /// within a day.
    pub fn take_approval(&self, project_id: &str, thread_id: Option<&str>, lane_id: Option<&str>, call_digest: &str) -> Result<bool> {
        let conn = self.connection();
        let used = conn.execute(
            "UPDATE approvals SET status = 'used' WHERE id = (
                SELECT id FROM approvals
                WHERE call_digest = ?1 AND project_id = ?2 AND (thread_id IS NULL OR thread_id IS ?3) AND lane_id IS ?4
                  AND status = 'approved' AND decided_at > ?5
                LIMIT 1)",
            params![call_digest, project_id, thread_id, lane_id, (Utc::now() - chrono::Duration::days(1)).to_rfc3339()],
        )?;
        Ok(used > 0)
    }

    /// What became of the last request the agent of this thread made itself: whether the person said yes. `None` while it is open.
    pub fn last_answer(&self, thread_id: &str) -> Result<Option<bool>> {
        let conn = self.read_conn();
        let status: Option<String> = conn
            .prepare_cached(
                "SELECT status FROM approvals WHERE thread_id = ?1 AND lane_id IS NULL ORDER BY created_at DESC, rowid DESC LIMIT 1",
            )?
            .query_row(params![thread_id], |row| row.get(0))
            .optional()?;
        Ok(status.filter(|status| status != "pending").map(|status| status != "denied"))
    }

    pub fn list_pending_approvals(&self) -> Result<Vec<ApprovalRequest>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(
            "SELECT id, project_id, lane_id, tool_name, canonical_args_json, observation_digest,
                    call_digest, reason, status, created_at, decided_at, thread_id
             FROM approvals WHERE status = 'pending' ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], map_approval)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn insert_training_record(
        &self,
        id: &str,
        project_id: &str,
        epoch_id: &str,
        lane_id: Option<&str>,
        provenance: &str,
        provider_id: &str,
        model: &str,
        outcome: Option<&str>,
        shard_path: Option<&str>,
    ) -> Result<()> {
        let conn = self.connection();
        conn.execute(
            "INSERT INTO training_records
             (id, project_id, epoch_id, lane_id, provenance, provider_id, model, outcome, shard_path, synced_to_drive, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, '', ?10)",
            params![
                id,
                project_id,
                epoch_id,
                lane_id,
                provenance,
                provider_id,
                model,
                outcome,
                shard_path,
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn training_counts(&self) -> Result<(i64, i64, i64, i64)> {
        self.read_aside(|conn| {
            let count = |which: &str| conn.query_row(&format!("SELECT COUNT(*) FROM training_records {which}"), [], |r| r.get(0));
            Ok((
                count("")?,
                count("WHERE synced_to_drive = 1")?,
                count("WHERE provenance = 'open_weight_trainable'")?,
                count("WHERE provenance = 'frontier_eval_only'")?,
            ))
        })
    }

    /// Marks the records made up to `until` as copied.
    /// After another place for the copies was chosen, which has none of them yet.
    pub fn forget_training_copies(&self) -> Result<usize> {
        Ok(self.connection().execute("UPDATE training_records SET synced_to_drive = 0 WHERE synced_to_drive = 1", [])?)
    }

    pub fn mark_training_synced(&self, until: &str) -> Result<usize> {
        let conn = self.connection();
        Ok(conn.execute("UPDATE training_records SET synced_to_drive = 1 WHERE synced_to_drive = 0 AND created_at <= ?1", params![until])?)
    }

    pub fn get_master_board(&self, project_id: &str) -> Result<MasterBoard> {
        let conn = self.read_conn();
        let row = conn
            .prepare_cached(
                "SELECT project_id, focus, thoughts_json, next_up_json, learned_json, updated_at
                 FROM master_boards WHERE project_id = ?1",
            )?
            .query_row(params![project_id], |r| {
                let t_s: String = r.get(2)?;
                let n_s: String = r.get(3)?;
                let l_s: String = r.get(4)?;
                let u_s: String = r.get(5)?;
                Ok(MasterBoard {
                    project_id: r.get(0)?,
                    focus: r.get(1)?,
                    thoughts: serde_json::from_str(&t_s).unwrap_or_default(),
                    next_up: serde_json::from_str(&n_s).unwrap_or_default(),
                    learned: serde_json::from_str(&l_s).unwrap_or_default(),
                    updated_at: parse_dt(&u_s),
                })
            })
            .optional()?;
        Ok(row.unwrap_or_else(|| MasterBoard {
            project_id: project_id.to_string(),
            focus: String::new(),
            thoughts: vec![],
            next_up: vec![],
            learned: vec![],
            // Never saved. The current time would make every read look like a change.
            updated_at: DateTime::UNIX_EPOCH,
        }))
    }

    pub fn upsert_master_board(&self, board: &MasterBoard) -> Result<()> {
        let conn = self.connection();
        conn.execute(
            "INSERT INTO master_boards (project_id, focus, thoughts_json, next_up_json, learned_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(project_id) DO UPDATE SET
               focus = excluded.focus,
               thoughts_json = excluded.thoughts_json,
               next_up_json = excluded.next_up_json,
               learned_json = excluded.learned_json,
               updated_at = excluded.updated_at",
            params![
                board.project_id,
                board.focus,
                serde_json::to_string(&board.thoughts)?,
                serde_json::to_string(&board.next_up)?,
                serde_json::to_string(&board.learned)?,
                board.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn enqueue_thought(&self, project_id: &str, thread_id: &str, content: &str) -> Result<QueuedThought> {
        self.enqueue_from(project_id, thread_id, content, false)
    }

    pub fn enqueue_from(&self, project_id: &str, thread_id: &str, content: &str, by_agent: bool) -> Result<QueuedThought> {
        let t = QueuedThought {
            by_agent,
            id: new_id("tht"),
            project_id: project_id.to_string(),
            thread_id: thread_id.to_string(),
            content: content.trim().to_string(),
            status: "queued".into(),
            created_at: Utc::now(),
        };
        let conn = self.connection();
        conn.execute(
            "INSERT INTO thought_queue (id, project_id, thread_id, content, status, created_at, by_agent)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![t.id, t.project_id, t.thread_id, t.content, t.status, t.created_at.to_rfc3339(), by_agent],
        )?;
        Ok(t)
    }

    pub fn list_queued_thoughts(&self, project_id: &str) -> Result<Vec<QueuedThought>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(
            "SELECT id, project_id, thread_id, content, status, created_at, by_agent
             FROM thought_queue WHERE project_id = ?1 AND status = 'queued'
             ORDER BY created_at ASC LIMIT 40",
        )?;
        let rows = stmt.query_map(params![project_id], |r| {
            let c: String = r.get(5)?;
            Ok(QueuedThought {
                by_agent: r.get(6)?,
                id: r.get(0)?,
                project_id: r.get(1)?,
                thread_id: r.get(2)?,
                content: r.get(3)?,
                status: r.get(4)?,
                created_at: parse_dt(&c),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_queued_thoughts_for_thread(&self, project_id: &str, thread_id: &str) -> Result<Vec<QueuedThought>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(
            "SELECT id, project_id, thread_id, content, status, created_at, by_agent
             FROM thought_queue
             WHERE project_id = ?1 AND thread_id = ?2 AND status = 'queued'
             ORDER BY created_at ASC LIMIT 40",
        )?;
        let rows = stmt.query_map(params![project_id, thread_id], |r| {
            let c: String = r.get(5)?;
            Ok(QueuedThought {
                by_agent: r.get(6)?,
                id: r.get(0)?,
                project_id: r.get(1)?,
                thread_id: r.get(2)?,
                content: r.get(3)?,
                status: r.get(4)?,
                created_at: parse_dt(&c),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Reconciles orphaned `running`/`queued` subagent lanes left behind by a prior daemon exit/crash
    /// so they never permanently consume concurrency slots or block safe swaps.
    /// Returns their ids.
    pub fn reconcile_stale_lanes(&self) -> Result<Vec<String>> {
        let now = Utc::now().to_rfc3339();
        let conn = self.connection();
        let mut ended = conn.prepare(
            "UPDATE subagent_lanes
             SET status = 'failed',
                 activity_detail = 'NB Code closed while this was running. Retry to run it again.',
                 updated_at = ?1
             WHERE status IN ('running', 'queued')
               AND id NOT IN (SELECT id FROM retries WHERE at_ms IS NOT NULL)
             RETURNING id",
        )?;
        let ended = ended.query_map(params![now], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        crate::swarm::free_what_nobody_uses(&conn)?;
        Ok(ended)
    }

    /// `false` when the message was no longer waiting, because it was sent or taken out elsewhere.
    pub fn delete_queued_thought(&self, thought_id: &str) -> Result<bool> {
        let conn = self.connection();
        Ok(conn.execute("DELETE FROM thought_queue WHERE id = ?1", params![thought_id])? > 0)
    }
}

/// Chats are private: only the user's own account may read the file and its write-ahead log.
#[cfg(unix)]
fn keep_private(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(path)?;
    for suffix in ["", "-wal", "-shm"] {
        let file = format!("{}{suffix}", path.display());
        match std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// Points a thread at the place in its agent's session where the last reply ended, if that reply says so. A
/// session that also holds later turns is no use, so without such a place the thread has none.
fn continue_from_last_reply(conn: &Connection, thread_id: &str) -> Result<()> {
    let last: Option<(String, String)> = conn
        .query_row(
            &format!(
                "SELECT role, metadata_json FROM timeline_items
                 WHERE thread_id = ?1 AND lane_id IS NULL AND role IN ('user', 'assistant', 'summary')
                 ORDER BY {LAST_FIRST} LIMIT 1"
            ),
            params![thread_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let details = last.filter(|(role, _)| role == "assistant").map(|(_, details)| details).unwrap_or_default();
    let session = serde_json::from_str::<serde_json::Value>(&details).unwrap_or_default()["session"].take();
    conn.execute(
        "UPDATE threads SET provider_session_id = ?1, provider_session_driver = ?2 WHERE id = ?3",
        params![session["at"].as_str(), session["driver"].as_str(), thread_id],
    )?;
    Ok(())
}

/// The fields of a `Thread` that say where it works.
#[derive(Default)]
pub struct WorksIn {
    pub worktree_path: Option<String>,
    pub branch: Option<String>,
    pub worktree_base_branch: Option<String>,
    pub runs_on: String,
    pub execution_env: Option<String>,
    /// `Store::mark_from_outside`
    pub asked_from_outside: bool,
    /// The sandbox of the agent that asked for the thread.
    pub at_least: Option<SandboxMode>,
}

fn add_thread(conn: &Connection, thread: &Thread) -> Result<()> {
    conn.execute(
        "INSERT INTO threads
         (id, project_id, kind, title, status, provider_id, model, effort, active_epoch_id, worktree_path, branch,
          target_host, provider_session_id, provider_session_driver, created_at, updated_at, named_by, mode, speed, agent_mode, runs_on, execution_env, led_by,
          worktree_base_branch, sandbox_mode)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
        params![
            thread.id,
            thread.project_id,
            thread.kind.as_str(),
            thread.title,
            thread.status,
            thread.provider_id,
            thread.model,
            thread.effort,
            thread.active_epoch_id,
            thread.worktree_path,
            thread.branch,
            thread.target_host,
            thread.provider_session_id,
            thread.provider_session_driver,
            thread.created_at.to_rfc3339(),
            thread.updated_at.to_rfc3339(),
            thread.place.named_by,
            thread.mode.as_str(),
            thread.speed,
            thread.agent_mode,
            thread.runs_on,
            thread.execution_env,
            thread.led_by,
            thread.worktree_base_branch,
            thread.sandbox_mode.map(|m| m.as_str()),
        ],
    )?;
    conn.execute(
        "UPDATE projects SET updated_at = MAX(updated_at, ?1) WHERE id = ?2",
        params![thread.updated_at.to_rfc3339(), thread.project_id],
    )?;
    Ok(())
}

/// Numbers the messages a conversation has from one moment, in the order they stand in. Those of earlier versions get
/// what was cached added to their count of what was read: some agents left it out up to 0.10.0.
fn number_moment(conn: &Connection, thread_id: Option<&str>, lane_id: Option<&str>, created_at: &str) -> rusqlite::Result<()> {
    let index = conversation_index(lane_id);
    conn.prepare_cached(&format!(
        "UPDATE timeline_items SET place = placed.number,
                tokens_in = tokens_in + iif(place IS NULL AND tokens_in < cached_tokens, cached_tokens, 0)
         FROM (
             SELECT rowid AS message, ROW_NUMBER() OVER (ORDER BY {PLACE}) AS number
             FROM timeline_items INDEXED BY {index} WHERE thread_id IS ?1 AND lane_id IS ?2 AND created_at = ?3
         ) placed
         WHERE timeline_items.rowid = placed.message AND timeline_items.place IS NOT placed.number"
    ))?
    .execute(params![thread_id, lane_id, created_at])?;
    Ok(())
}

/// SQLite can't know which of the two finds fewer rows.
fn conversation_index(lane_id: Option<&str>) -> &'static str {
    if lane_id.is_some() { "idx_timeline_lane" } else { "idx_timeline_thread" }
}

pub(crate) fn insert_timeline(conn: &Connection, item: &TimelineItem, blobs: &Blobs) -> Result<()> {
    insert_timeline_prepared(conn, item, &blobs.prepare(item))
}

fn insert_timeline_prepared(conn: &Connection, item: &TimelineItem, saved: &Prepared) -> Result<()> {
    if !add_message_prepared(conn, item, saved)? {
        bail!("message {} is already saved", item.id);
    }
    let approx_delta = ((item.content.len() as i64) / 4).max(1) + item.tokens_out;
    conn.prepare_cached("UPDATE epochs SET token_estimate = token_estimate + ?1 WHERE id = ?2")?
        .execute(params![approx_delta, item.epoch_id])?;
    conn.prepare_cached("UPDATE projects SET updated_at = ?1 WHERE id = ?2")?
        .execute(params![item.created_at.to_rfc3339(), item.project_id])?;
    if let Some(tid) = &item.thread_id {
        conn.prepare_cached("UPDATE threads SET updated_at = ?1 WHERE id = ?2")?.execute(params![item.created_at.to_rfc3339(), tid])?;
    }
    Ok(())
}

/// Saves a message together with its words for search using pre-encoded blob placeholders.
/// `false` when it was saved before.
fn add_message_prepared(conn: &Connection, item: &TimelineItem, saved: &Prepared) -> Result<bool> {
    let index = conversation_index(item.lane_id.as_deref());
    let created_at = item.created_at.to_rfc3339();
    let last_of_this_moment = || -> rusqlite::Result<Option<Option<i64>>> {
        conn.prepare_cached(&format!(
            "SELECT place FROM timeline_items INDEXED BY {index} WHERE thread_id IS ?1 AND lane_id IS ?2 AND created_at = ?3
             ORDER BY {LAST_FIRST} LIMIT 1"
        ))?
        .query_row(params![item.thread_id, item.lane_id, created_at], |r| r.get(0))
        .optional()
    };
    let mut before = last_of_this_moment()?;
    if before == Some(None) {
        number_moment(conn, item.thread_id.as_deref(), item.lane_id.as_deref(), &created_at)?;
        before = last_of_this_moment()?;
    }
    let added = conn
        .prepare_cached(
            "INSERT INTO timeline_items
             (id, project_id, epoch_id, thread_id, lane_id, role, content, metadata_json,
              tokens_in, tokens_out, cached_tokens, provider_id, model, node, latency_ms, created_at, place)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
             ON CONFLICT(id) DO NOTHING",
        )?
        .execute(params![
            item.id,
            item.project_id,
            item.epoch_id,
            item.thread_id,
            item.lane_id,
            item.role,
            saved.content,
            saved.details,
            item.tokens_in,
            item.tokens_out,
            item.cached_tokens,
            item.provider_id,
            item.model,
            item.node,
            item.latency_ms,
            created_at,
            1 + before.flatten().unwrap_or(0),
        ])?;
    if added == 0 {
        return Ok(false);
    }
    let rowid = conn.last_insert_rowid();
    crate::search::index_message(conn, rowid, &item.project_id, &item.role, (&item.content, &item.metadata_json))?;
    Ok(true)
}

pub(crate) fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).map(|d| d.with_timezone(&Utc)).unwrap_or_else(|_| Utc::now())
}

fn map_project(r: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    let policy_s: String = r.get(6)?;
    let c: String = r.get(14)?;
    let u: String = r.get(15)?;
    let profile_id: Option<String> = r.get(16).ok().flatten();
    let icon_path: Option<String> = r.get(17).ok().flatten();
    Ok(Project {
        id: r.get(0)?,
        title: r.get(1)?,
        workspace_root: r.get(2)?,
        default_provider: r.get(3)?,
        default_model: r.get(4)?,
        default_effort: r.get(5)?,
        autonomy_policy: AutonomyPolicy::from_str_lossy(&policy_s),
        sandbox_mode: SandboxMode::from_str_lossy(&r.get::<_, String>(18)?),
        sandbox_ports: serde_json::from_str(&r.get::<_, String>(19)?).unwrap_or_default(),
        master_enabled: r.get::<_, i64>(7)? != 0,
        pinned: r.get::<_, i64>(8)? != 0,
        group_name: r.get(9)?,
        profile_id,
        icon_path,
        obsidian_note: r.get(10)?,
        sweep_interval_secs: r.get::<_, i64>(11)?.max(60) as u64,
        imported_from_t3: r.get::<_, i64>(12)? != 0,
        active_epoch_id: r.get(13)?,
        created_at: parse_dt(&c),
        updated_at: parse_dt(&u),
    })
}

/// Every column `map_thread` reads, in its order.
fn select_threads() -> String {
    format!(
        "SELECT id, project_id, kind, title, status, provider_id, model, effort,
                active_epoch_id, worktree_path, branch, created_at, updated_at,
                COALESCE(target_host, 'mac'), provider_session_id, provider_session_driver,
                worktree_base_branch, context_window_override, mode, speed, agent_mode, runs_on, led_by, execution_env, sandbox_mode, stopped_by_person, {}
         FROM threads",
        ThreadPlace::COLUMNS
    )
}

fn map_thread(r: &rusqlite::Row<'_>) -> rusqlite::Result<Thread> {
    let kind_s: String = r.get(2)?;
    let c: String = r.get(11)?;
    let u: String = r.get(12)?;
    let target_host: String = r.get(13).unwrap_or_else(|_| "mac".into());
    let provider_session_id: Option<String> = r.get(14).ok().flatten();
    let provider_session_driver: Option<String> = r.get(15).ok().flatten();
    let worktree_base_branch: Option<String> = r.get(16).ok().flatten();
    let context_window_override: Option<usize> = r.get::<_, Option<i64>>(17).ok().flatten().filter(|v| *v > 0).map(|v| v as usize);
    let execution_env: Option<String> = r.get(23).ok().flatten();
    let sandbox_mode: Option<SandboxMode> = r.get::<_, Option<String>>(24).ok().flatten().and_then(|s| SandboxMode::from_str_strict(&s));
    Ok(Thread {
        id: r.get(0)?,
        project_id: r.get(1)?,
        kind: ThreadKind::from_str_lossy(&kind_s),
        title: r.get(3)?,
        status: r.get(4)?,
        provider_id: r.get(5)?,
        model: r.get(6)?,
        effort: r.get(7)?,
        active_epoch_id: r.get(8)?,
        worktree_path: r.get(9)?,
        branch: r.get(10)?,
        worktree_base_branch,
        context_window_override,
        mode: crate::TurnMode::from_str_lossy(&r.get::<_, String>(18)?),
        sandbox_mode,
        speed: r.get(19)?,
        agent_mode: r.get(20)?,
        runs_on: r.get(21)?,
        execution_env,
        led_by: r.get(22)?,
        stopped_by_person: r.get(25)?,
        target_host,
        provider_session_id,
        provider_session_driver,
        place: ThreadPlace::from_row(r, 26)?,
        created_at: parse_dt(&c),
        updated_at: parse_dt(&u),
    })
}

fn map_epoch(r: &rusqlite::Row<'_>) -> rusqlite::Result<Epoch> {
    let c: String = r.get(7)?;
    let comp: Option<String> = r.get(8)?;
    Ok(Epoch {
        id: r.get(0)?,
        project_id: r.get(1)?,
        epoch_number: r.get(2)?,
        status: r.get(3)?,
        token_estimate: r.get(4)?,
        prefix_hash: r.get(5)?,
        summary_card: r.get(6)?,
        created_at: parse_dt(&c),
        compacted_at: comp.map(|s| parse_dt(&s)),
    })
}

fn map_timeline_raw(r: &rusqlite::Row<'_>) -> rusqlite::Result<TimelineItem> {
    let c: String = r.get(15)?;
    Ok(TimelineItem {
        id: r.get(0)?,
        project_id: r.get(1)?,
        epoch_id: r.get(2)?,
        thread_id: r.get(3)?,
        lane_id: r.get(4)?,
        role: r.get(5)?,
        content: r.get(6)?,
        metadata_json: r.get(7)?,
        tokens_in: r.get(8)?,
        tokens_out: r.get(9)?,
        cached_tokens: r.get(10)?,
        provider_id: r.get(11)?,
        model: r.get(12)?,
        node: r.get(13)?,
        latency_ms: r.get(14)?,
        created_at: parse_dt(&c),
    })
}

/// What `lane_from_row` reads, in its order.
pub(crate) const LANE_COLUMNS: &str = "id, project_id, parent_epoch_id, parent_thread_id, agent_role, title, prompt, provider_id, model, \
     effort, COALESCE(own_folder, worktree_path), COALESCE(own_branch, branch), status, activity_detail, gates_json, receipt_json, \
     created_at, updated_at, parent_lane_id, COALESCE(depth, 0), crew_id, start_commit, start_tree, by_agent";

pub(crate) fn lane_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SubagentLane> {
    let role_s: String = r.get(4)?;
    let gates_s: String = r.get(14)?;
    let receipt_s: Option<String> = r.get(15)?;
    let c: String = r.get(16)?;
    let u: String = r.get(17)?;
    let parent_lane_id: Option<String> = r.get(18).ok().flatten();
    let depth_i: i64 = r.get(19).unwrap_or(0);
    Ok(SubagentLane {
        id: r.get(0)?,
        project_id: r.get(1)?,
        parent_epoch_id: r.get(2)?,
        parent_thread_id: r.get(3)?,
        parent_lane_id,
        depth: depth_i.clamp(0, 255) as u8,
        crew_id: r.get(20)?,
        by_agent: r.get(23)?,
        agent_role: AgentRole::from_str_lossy(&role_s),
        title: r.get(5)?,
        prompt: r.get(6)?,
        provider_id: r.get(7)?,
        model: r.get(8)?,
        effort: r.get(9)?,
        worktree_path: r.get(10)?,
        branch: r.get(11)?,
        start_commit: r.get(21)?,
        start_tree: r.get(22)?,
        status: r.get(12)?,
        activity_detail: r.get(13)?,
        gates: serde_json::from_str(&gates_s).unwrap_or_default(),
        receipt: receipt_s.and_then(|s| serde_json::from_str(&s).ok()),
        created_at: parse_dt(&c),
        updated_at: parse_dt(&u),
    })
}

fn map_approval(r: &rusqlite::Row<'_>) -> rusqlite::Result<ApprovalRequest> {
    let c: String = r.get(9)?;
    let d: Option<String> = r.get(10)?;
    let thread_id: Option<String> = r.get(11).unwrap_or(None);
    Ok(ApprovalRequest {
        id: r.get(0)?,
        project_id: r.get(1)?,
        thread_id,
        lane_id: r.get(2)?,
        tool_name: r.get(3)?,
        canonical_args_json: r.get(4)?,
        observation_digest: r.get(5)?,
        call_digest: r.get(6)?,
        reason: r.get(7)?,
        status: r.get(8)?,
        created_at: parse_dt(&c),
        decided_at: d.map(|s| parse_dt(&s)),
    })
}

impl Store {
    // =========================================================================
    // Tailscale Team Mesh (Presence, Intent Leases, Redacted Receipts/Handoffs)
    // =========================================================================

    pub fn upsert_team_presence(&self, p: &TeamPresence) -> Result<()> {
        let conn = self.connection();
        let clean_intent = crate::redact::redact_text(&p.active_intent);
        conn.execute(
            "INSERT INTO team_presence
                (peer_id, repo_slug, member_name, member_color, branch, base_sha, behind_count,
                 status, active_intent, engine_label, is_local, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(peer_id, repo_slug) DO UPDATE SET
                member_name = excluded.member_name,
                member_color = excluded.member_color,
                branch = excluded.branch,
                base_sha = excluded.base_sha,
                behind_count = excluded.behind_count,
                status = excluded.status,
                active_intent = excluded.active_intent,
                engine_label = excluded.engine_label,
                is_local = excluded.is_local,
                updated_at = excluded.updated_at",
            params![
                p.peer_id,
                p.repo_slug.to_lowercase(),
                p.member_name,
                p.member_color,
                p.branch,
                p.base_sha,
                p.behind_count as i64,
                p.status,
                clean_intent,
                p.engine_label,
                if p.is_local { 1 } else { 0 },
                p.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_team_presence(&self, repo_slug: Option<&str>, max_age_secs: i64) -> Result<Vec<TeamPresence>> {
        let conn = self.connection();
        let cutoff = (Utc::now() - chrono::Duration::seconds(max_age_secs.max(60))).to_rfc3339();
        let mut out = Vec::new();
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<TeamPresence> {
            Ok(TeamPresence {
                peer_id: r.get(0)?,
                repo_slug: r.get(1)?,
                member_name: r.get(2)?,
                member_color: r.get(3)?,
                branch: r.get(4)?,
                base_sha: r.get(5)?,
                behind_count: r.get::<_, i64>(6)?.max(0) as usize,
                status: r.get(7)?,
                active_intent: r.get(8)?,
                engine_label: r.get(9)?,
                is_local: r.get::<_, i64>(10)? != 0,
                updated_at: DateTime::parse_from_rfc3339(&r.get::<_, String>(11)?)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            })
        };
        if let Some(slug) = repo_slug {
            let mut stmt = conn.prepare(
                "SELECT peer_id, repo_slug, member_name, member_color, branch, base_sha, behind_count,
                        status, active_intent, engine_label, is_local, updated_at
                 FROM team_presence
                 WHERE repo_slug = ?1 AND updated_at >= ?2
                 ORDER BY is_local ASC, updated_at DESC",
            )?;
            for row in stmt.query_map(params![slug.to_lowercase(), cutoff], map_row)? {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT peer_id, repo_slug, member_name, member_color, branch, base_sha, behind_count,
                        status, active_intent, engine_label, is_local, updated_at
                 FROM team_presence
                 WHERE updated_at >= ?1
                 ORDER BY is_local ASC, updated_at DESC",
            )?;
            for row in stmt.query_map(params![cutoff], map_row)? {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn upsert_team_lease(&self, lease: &TeamIntentLease) -> Result<()> {
        let conn = self.connection();
        let clean_intent = crate::redact::redact_text(&lease.intent);
        let norm_paths: Vec<String> = lease.file_paths.iter().map(|p| normalize_team_rel_path(p)).filter(|p| !p.is_empty()).collect();
        let norm_syms: Vec<String> = lease.symbols.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        conn.execute(
            "INSERT INTO team_leases
                (id, peer_id, member_name, member_color, repo_slug, branch,
                 file_paths_json, symbols_json, intent, lane_id, is_local, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET
                branch = excluded.branch,
                file_paths_json = excluded.file_paths_json,
                symbols_json = excluded.symbols_json,
                intent = excluded.intent,
                expires_at = excluded.expires_at
             WHERE team_leases.peer_id = excluded.peer_id",
            params![
                lease.id,
                lease.peer_id,
                lease.member_name,
                lease.member_color,
                lease.repo_slug.to_lowercase(),
                lease.branch,
                serde_json::to_string(&norm_paths).unwrap_or_else(|_| "[]".into()),
                serde_json::to_string(&norm_syms).unwrap_or_else(|_| "[]".into()),
                clean_intent,
                lease.lane_id,
                if lease.is_local { 1 } else { 0 },
                lease.created_at.to_rfc3339(),
                lease.expires_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn release_team_lease(&self, lease_id: &str) -> Result<bool> {
        let conn = self.connection();
        let n = conn.execute("DELETE FROM team_leases WHERE id = ?1", params![lease_id])?;
        Ok(n > 0)
    }

    pub fn release_lane_team_leases(&self, lane_id: &str) -> Result<usize> {
        let conn = self.connection();
        let n = conn.execute("DELETE FROM team_leases WHERE lane_id = ?1 AND is_local = 1", params![lane_id])?;
        Ok(n)
    }

    pub fn list_active_team_leases(&self, repo_slug: Option<&str>) -> Result<Vec<TeamIntentLease>> {
        let conn = self.connection();
        let now = Utc::now().to_rfc3339();
        let _ = conn.execute("DELETE FROM team_leases WHERE expires_at <= ?1", params![&now]);
        let mut out = Vec::new();
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<TeamIntentLease> {
            let paths_raw: String = r.get(6)?;
            let syms_raw: String = r.get(7)?;
            Ok(TeamIntentLease {
                id: r.get(0)?,
                peer_id: r.get(1)?,
                member_name: r.get(2)?,
                member_color: r.get(3)?,
                repo_slug: r.get(4)?,
                branch: r.get(5)?,
                file_paths: serde_json::from_str(&paths_raw).unwrap_or_default(),
                symbols: serde_json::from_str(&syms_raw).unwrap_or_default(),
                intent: r.get(8)?,
                lane_id: r.get(9)?,
                is_local: r.get::<_, i64>(10)? != 0,
                created_at: DateTime::parse_from_rfc3339(&r.get::<_, String>(11)?)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
                expires_at: DateTime::parse_from_rfc3339(&r.get::<_, String>(12)?)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            })
        };
        if let Some(slug) = repo_slug {
            let mut stmt = conn.prepare(
                "SELECT id, peer_id, member_name, member_color, repo_slug, branch,
                        file_paths_json, symbols_json, intent, lane_id, is_local, created_at, expires_at
                 FROM team_leases
                 WHERE repo_slug = ?1 AND expires_at > ?2
                 ORDER BY is_local ASC, created_at DESC",
            )?;
            for row in stmt.query_map(params![slug.to_lowercase(), &now], map_row)? {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, peer_id, member_name, member_color, repo_slug, branch,
                        file_paths_json, symbols_json, intent, lane_id, is_local, created_at, expires_at
                 FROM team_leases
                 WHERE expires_at > ?1
                 ORDER BY is_local ASC, created_at DESC",
            )?;
            for row in stmt.query_map(params![&now], map_row)? {
                out.push(row?);
            }
        }
        Ok(out)
    }

    /// Checks whether any REMOTE teammate holds an active lease colliding with `rel_path`, `symbols`,
    /// or 1-hop `blast_paths`. Never collides with local leases.
    pub fn find_remote_lease_conflicts(
        &self,
        repo_slug: &str,
        rel_path: &str,
        symbols: &[String],
        blast_paths: &[String],
    ) -> Result<Vec<TeamCollisionHit>> {
        let leases = self.list_active_team_leases(Some(repo_slug))?;
        let target_path = normalize_team_rel_path(rel_path).to_lowercase();
        let target_syms: Vec<String> = symbols.iter().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
        let target_blast: Vec<String> =
            blast_paths.iter().map(|p| normalize_team_rel_path(p).to_lowercase()).filter(|p| !p.is_empty() && p != &target_path).collect();

        let mut hits = Vec::new();
        for lease in leases.into_iter().filter(|l| !l.is_local) {
            let mut matched: Option<(&'static str, String)> = None;
            if !target_path.is_empty() && lease.file_paths.iter().any(|p| normalize_team_rel_path(p).to_lowercase() == target_path) {
                matched = Some(("direct_file", normalize_team_rel_path(rel_path)));
            }
            if matched.is_none() && !target_syms.is_empty() {
                for ls in &lease.symbols {
                    let lsl = ls.trim().to_lowercase();
                    if target_syms.iter().any(|ts| ts == &lsl) {
                        matched = Some(("symbol_overlap", ls.clone()));
                        break;
                    }
                }
            }
            if matched.is_none() && !target_blast.is_empty() {
                for lp in &lease.file_paths {
                    let lpl = normalize_team_rel_path(lp).to_lowercase();
                    if target_blast.iter().any(|bp| bp == &lpl) {
                        matched = Some(("blast_radius_1hop", normalize_team_rel_path(lp)));
                        break;
                    }
                }
            }
            if let Some((kind, on)) = matched {
                hits.push(TeamCollisionHit {
                    lease_id: lease.id,
                    peer_id: lease.peer_id,
                    member_name: lease.member_name,
                    branch: lease.branch,
                    intent: lease.intent,
                    overlap_kind: kind.into(),
                    matched_on: on,
                    expires_at: lease.expires_at,
                });
            }
        }
        Ok(hits)
    }

    pub fn upsert_team_event(&self, ev: &TeamEvent) -> Result<()> {
        let conn = self.connection();
        let clean_summary = crate::redact::redact_text(&ev.summary);
        let norm_files: Vec<String> = ev.files_changed.iter().map(|p| normalize_team_rel_path(p)).filter(|p| !p.is_empty()).collect();
        conn.execute(
            "INSERT INTO team_events
                (id, kind, peer_id, member_name, member_color, repo_slug, branch, commit_sha,
                 engine_label, summary, files_changed_json, lines_added, lines_deleted,
                 verify_passed, target_member, acknowledged, is_local, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
             ON CONFLICT(id) DO UPDATE SET
                summary = excluded.summary,
                files_changed_json = excluded.files_changed_json,
                lines_added = excluded.lines_added,
                lines_deleted = excluded.lines_deleted,
                verify_passed = excluded.verify_passed
             WHERE team_events.peer_id = excluded.peer_id",
            params![
                ev.id,
                ev.kind,
                ev.peer_id,
                ev.member_name,
                ev.member_color,
                ev.repo_slug.to_lowercase(),
                ev.branch,
                ev.commit_sha,
                ev.engine_label,
                clean_summary,
                serde_json::to_string(&norm_files).unwrap_or_else(|_| "[]".into()),
                ev.lines_added as i64,
                ev.lines_deleted as i64,
                ev.verify_passed.map(|b| if b { 1i64 } else { 0i64 }),
                ev.target_member,
                if ev.acknowledged { 1 } else { 0 },
                if ev.is_local { 1 } else { 0 },
                ev.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_team_events(&self, repo_slug: Option<&str>, limit: usize) -> Result<Vec<TeamEvent>> {
        let conn = self.connection();
        let lim = limit.clamp(1, 200) as i64;
        let mut out = Vec::new();
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<TeamEvent> {
            let files_raw: String = r.get(10)?;
            Ok(TeamEvent {
                id: r.get(0)?,
                kind: r.get(1)?,
                peer_id: r.get(2)?,
                member_name: r.get(3)?,
                member_color: r.get(4)?,
                repo_slug: r.get(5)?,
                branch: r.get(6)?,
                commit_sha: r.get(7)?,
                engine_label: r.get(8)?,
                summary: r.get(9)?,
                files_changed: serde_json::from_str(&files_raw).unwrap_or_default(),
                lines_added: r.get::<_, i64>(11)?.max(0) as usize,
                lines_deleted: r.get::<_, i64>(12)?.max(0) as usize,
                verify_passed: r.get::<_, Option<i64>>(13)?.map(|v| v != 0),
                target_member: r.get(14)?,
                acknowledged: r.get::<_, i64>(15)? != 0,
                is_local: r.get::<_, i64>(16)? != 0,
                created_at: DateTime::parse_from_rfc3339(&r.get::<_, String>(17)?)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            })
        };
        if let Some(slug) = repo_slug {
            let mut stmt = conn.prepare(
                "SELECT id, kind, peer_id, member_name, member_color, repo_slug, branch, commit_sha,
                        engine_label, summary, files_changed_json, lines_added, lines_deleted,
                        verify_passed, target_member, acknowledged, is_local, created_at
                 FROM team_events
                 WHERE repo_slug = ?1
                 ORDER BY created_at DESC
                 LIMIT ?2",
            )?;
            for row in stmt.query_map(params![slug.to_lowercase(), lim], map_row)? {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, kind, peer_id, member_name, member_color, repo_slug, branch, commit_sha,
                        engine_label, summary, files_changed_json, lines_added, lines_deleted,
                        verify_passed, target_member, acknowledged, is_local, created_at
                 FROM team_events
                 ORDER BY created_at DESC
                 LIMIT ?1",
            )?;
            for row in stmt.query_map(params![lim], map_row)? {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn acknowledge_team_event(&self, event_id: &str) -> Result<bool> {
        let conn = self.connection();
        let n = conn.execute("UPDATE team_events SET acknowledged = 1 WHERE id = ?1", params![event_id])?;
        Ok(n > 0)
    }

    /// Peers decide how much they send, so only the newest of it is kept.
    pub fn prune_remote_team_state(&self) -> Result<()> {
        let conn = self.connection();
        for (table, newest) in [("team_presence", "updated_at"), ("team_leases", "created_at"), ("team_events", "created_at")] {
            conn.execute(
                &format!(
                    "DELETE FROM {table} WHERE is_local = 0 AND rowid NOT IN
                        (SELECT rowid FROM {table} WHERE is_local = 0 ORDER BY {newest} DESC LIMIT 1000)"
                ),
                [],
            )?;
        }
        Ok(())
    }

    pub fn purge_remote_peer_state(&self, peer_id: &str) -> Result<()> {
        let conn = self.connection();
        conn.execute("DELETE FROM team_presence WHERE peer_id = ?1 AND is_local = 0", params![peer_id])?;
        conn.execute("DELETE FROM team_leases WHERE peer_id = ?1 AND is_local = 0", params![peer_id])?;
        conn.execute("DELETE FROM team_events WHERE peer_id = ?1 AND is_local = 0", params![peer_id])?;
        Ok(())
    }

    /// Sets where the thread's agent runs from its next reply on.
    pub fn set_thread_place(&self, thread_id: &str, runs_on: &str) -> Result<Option<Thread>> {
        self.connection().execute("UPDATE threads SET runs_on = ?1, execution_env = NULL WHERE id = ?2", params![runs_on, thread_id])?;
        self.get_thread(thread_id)
    }

    /// Where the agent of a thread works, with the details of that place as JSON.
    pub fn set_thread_execution_env(&self, thread_id: &str, runs_on: &str, execution_env: Option<&str>) -> Result<Option<Thread>> {
        self.connection().execute(
            "UPDATE threads SET runs_on = ?1, execution_env = ?2, updated_at = ?3 WHERE id = ?4",
            params![runs_on, execution_env, Utc::now().to_rfc3339(), thread_id],
        )?;
        self.get_thread(thread_id)
    }

    /// Where new threads of a project work, as JSON, when that was chosen.
    pub fn get_project_default_execution_env(&self, project_id: &str) -> Result<Option<String>> {
        let conn = self.connection();
        let val = conn
            .query_row("SELECT default_execution_env FROM projects WHERE id = ?1", params![project_id], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten();
        Ok(val)
    }

    pub fn set_project_default_execution_env(&self, project_id: &str, execution_env: Option<&str>) -> Result<()> {
        self.connection().execute(
            "UPDATE projects SET default_execution_env = ?1, updated_at = ?2 WHERE id = ?3",
            params![execution_env, Utc::now().to_rfc3339(), project_id],
        )?;
        Ok(())
    }

    /// Puts threads under another one, or on their own again. What they did so far is no news for it. A thread that leads
    /// the new leader stays where it is, or they would lead each other.
    pub fn set_leader(&self, thread_id: &str, leader: Option<&str>) -> Result<Option<Thread>> {
        let mut above = leader.map(String::from);
        while let Some(id) = above {
            if id == thread_id {
                anyhow::bail!("A thread can't lead itself, or a thread that leads it.");
            }
            above = self.get_thread(&id)?.context("the thread that should lead is gone")?.led_by;
        }
        self.connection().execute("UPDATE threads SET led_by = ?1 WHERE id = ?2", params![leader, thread_id])?;
        self.get_thread(thread_id)
    }

    pub fn led_threads(&self, leader: &str) -> Result<Vec<Thread>> {
        let conn = self.read_conn();
        let mut found =
            conn.prepare_cached(&format!("{} WHERE led_by = ?1 AND status != 'archived' ORDER BY created_at", select_threads()))?;
        let threads = found.query_map([leader], map_thread)?.collect::<rusqlite::Result<_>>()?;
        Ok(threads)
    }

    /// Every thread that has a leader which is still there.
    pub fn threads_with_a_leader(&self) -> Result<Vec<Thread>> {
        let conn = self.read_conn();
        let one = "WHERE status != 'archived' AND led_by IS NOT NULL AND led_by IN (SELECT id FROM threads WHERE status != 'archived')";
        let mut found = conn.prepare_cached(&format!("{} {one}", select_threads()))?;
        let threads = found.query_map([], map_thread)?.collect::<rusqlite::Result<_>>()?;
        Ok(threads)
    }

    /// Remembers which news of a thread its leader has. False when it had them already.
    pub fn leader_knows(&self, thread_id: &str, news: &str) -> Result<bool> {
        let new = self
            .connection()
            .execute("UPDATE threads SET leader_knows = ?1 WHERE id = ?2 AND leader_knows != ?1", params![news, thread_id])?;
        Ok(new > 0)
    }

    /// Sets how the thread's next replies are made. What is left out stays as it is, but another mode ends
    /// one of the agent's own.
    pub fn set_thread_mode(
        &self,
        thread_id: &str,
        mode: Option<crate::TurnMode>,
        agent_mode: Option<&str>,
        speed: Option<&str>,
    ) -> Result<Option<Thread>> {
        self.connection().execute(
            "UPDATE threads
             SET mode = COALESCE(?1, mode),
                 agent_mode = COALESCE(?2, CASE WHEN ?1 IS NULL THEN agent_mode ELSE '' END),
                 speed = COALESCE(?3, speed),
                 -- A new thread that gets the usual ones is as new as before.
                 updated_at = CASE WHEN COALESCE(?1, mode) = mode AND COALESCE(?2, agent_mode) = agent_mode AND COALESCE(?3, speed) = speed
                                   THEN updated_at ELSE ?4 END
             WHERE id = ?5",
            params![mode.map(crate::TurnMode::as_str), agent_mode, speed, Utc::now().to_rfc3339(), thread_id],
        )?;
        self.get_thread(thread_id)
    }

    pub fn set_thread_context_window(&self, thread_id: &str, context_window: Option<usize>) -> Result<Option<Thread>> {
        let conn = self.connection();
        let val = context_window.filter(|&w| w >= 8_192).map(|w| w as i64);
        conn.execute(
            "UPDATE threads SET context_window_override = ?1, updated_at = ?2 WHERE id = ?3",
            params![val, Utc::now().to_rfc3339(), thread_id],
        )?;
        drop(conn);
        self.get_thread(thread_id)
    }

    /// Without a copy it still works where it did, and gets a new one there with its next message.
    pub fn set_thread_worktree(
        &self,
        thread_id: &str,
        worktree_path: Option<&str>,
        branch: Option<&str>,
        base_branch: Option<&str>,
    ) -> Result<Option<Thread>> {
        if let Some(copy) = worktree_path
            && self.is_from_outside(thread_id)
            && let Some(thread) = self.get_thread(thread_id)?
        {
            self.mark_outside_copy(&thread.project_id, copy)?;
        }
        let conn = self.connection();
        let about = is_about_a_fork(&conn, thread_id)?;
        conn.execute(
            "UPDATE threads
             SET about_a_fork = ?1,
                 worktree_path = ?2,
                 branch = ?3,
                 worktree_base_branch = ?4,
                 updated_at = ?5
             WHERE id = ?6",
            params![about, worktree_path, branch, base_branch, Utc::now().to_rfc3339(), thread_id],
        )?;
        note_copy_branch(&conn, worktree_path, branch)?;
        drop(conn);
        self.tell_who_is_sandboxed()?;
        self.get_thread(thread_id)
    }

    pub fn create_checkpoint(&self, cp: &TurnCheckpoint) -> Result<()> {
        let conn = self.connection();
        conn.execute(
            "INSERT INTO turn_checkpoints (
                id, thread_id, project_id, timeline_item_id, workspace_path,
                tree_sha, head_sha, branch, dirty_files, label, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                cp.id,
                cp.thread_id,
                cp.project_id,
                cp.timeline_item_id,
                cp.workspace_path,
                cp.tree_sha,
                cp.head_sha,
                cp.branch,
                cp.dirty_files as i64,
                cp.label,
                cp.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_checkpoints(&self, thread_id: &str, limit: usize) -> Result<Vec<TurnCheckpoint>> {
        let conn = self.read_conn();
        let lim = limit.clamp(1, 200) as i64;
        let mut stmt = conn.prepare_cached(
            "SELECT id, thread_id, project_id, timeline_item_id, workspace_path,
                    tree_sha, head_sha, branch, dirty_files, label, created_at
             FROM turn_checkpoints
             WHERE thread_id = ?1
             ORDER BY created_at DESC
             LIMIT ?2",
        )?;
        let mut out = Vec::new();
        for row in stmt.query_map(params![thread_id, lim], |r| {
            let created: String = r.get(10)?;
            Ok(TurnCheckpoint {
                id: r.get(0)?,
                thread_id: r.get(1)?,
                project_id: r.get(2)?,
                timeline_item_id: r.get(3)?,
                workspace_path: r.get(4)?,
                tree_sha: r.get(5)?,
                head_sha: r.get(6)?,
                branch: r.get(7)?,
                dirty_files: r.get::<_, i64>(8)?.max(0) as usize,
                label: r.get(9)?,
                created_at: parse_dt(&created),
            })
        })? {
            out.push(row?);
        }
        Ok(out)
    }

    /// The files as they were right before a message went out.
    pub fn checkpoint_of_message(&self, message_id: &str) -> Result<Option<TurnCheckpoint>> {
        let id: Option<String> = self
            .read_conn()
            .prepare_cached("SELECT id FROM turn_checkpoints WHERE timeline_item_id = ?1")?
            .query_row(params![message_id], |r| r.get(0))
            .optional()?;
        id.map_or(Ok(None), |id| self.get_checkpoint(&id))
    }

    pub fn get_checkpoint(&self, checkpoint_id: &str) -> Result<Option<TurnCheckpoint>> {
        let conn = self.read_conn();
        conn.prepare_cached(
            "SELECT id, thread_id, project_id, timeline_item_id, workspace_path,
                    tree_sha, head_sha, branch, dirty_files, label, created_at
             FROM turn_checkpoints
             WHERE id = ?1",
        )?
        .query_row(params![checkpoint_id], |r| {
            let created: String = r.get(10)?;
            Ok(TurnCheckpoint {
                id: r.get(0)?,
                thread_id: r.get(1)?,
                project_id: r.get(2)?,
                timeline_item_id: r.get(3)?,
                workspace_path: r.get(4)?,
                tree_sha: r.get(5)?,
                head_sha: r.get(6)?,
                branch: r.get(7)?,
                dirty_files: r.get::<_, i64>(8)?.max(0) as usize,
                label: r.get(9)?,
                created_at: parse_dt(&created),
            })
        })
        .optional()
        .map_err(Into::into)
    }

    /// Rewinds a thread's chat timeline cleanly back before `target_item_id` (removing `target_item_id`
    /// and everything created after it, returning the removed user prompt if `target_item_id` was a user turn
    /// so the UI can pre-fill Composer for instant edit & retry).
    pub fn rewind_thread_timeline(
        &self,
        thread_id: &str,
        target_item_id: Option<&str>,
        created_at_cutoff: DateTime<Utc>,
    ) -> Result<(usize, Option<String>)> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let target: Option<(String, String)> = tx
            .query_row(
                "SELECT role, content FROM timeline_items WHERE id = ?1 AND thread_id = ?2",
                params![target_item_id, thread_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (deleted, restored_prompt) = match target {
            Some((role, content)) => (
                tx.execute(
                    &format!(
                        "DELETE FROM timeline_items WHERE thread_id = ?1
                         AND ({PLACE}) >= (SELECT {PLACE} FROM timeline_items WHERE id = ?2)"
                    ),
                    params![thread_id, target_item_id],
                )?,
                (role == "user").then(|| self.blobs.text(content)),
            ),
            None => (
                tx.execute(
                    "DELETE FROM timeline_items WHERE thread_id = ?1 AND created_at >= ?2",
                    params![thread_id, created_at_cutoff.to_rfc3339()],
                )?,
                None,
            ),
        };
        tx.execute("UPDATE threads SET updated_at = ?1 WHERE id = ?2", params![Utc::now().to_rfc3339(), thread_id])?;
        continue_from_last_reply(&tx, thread_id)?;
        tx.commit()?;
        Ok((deleted, restored_prompt))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_crash_in_one_request_leaves_the_chats_open_for_the_next() {
        let (store, thread, _) = thread_with(&[]);
        let crashing = store.clone();
        let crashed = std::thread::spawn(move || {
            let conn = crashing.connection();
            conn.execute_batch("BEGIN; UPDATE threads SET title = 'half written'").unwrap();
            panic!("a bug");
        });
        assert!(crashed.join().is_err());
        assert_eq!(store.get_thread(&thread.id).unwrap().unwrap().title, thread.title);
        store.update_thread(&thread.id, Some("later"), None, None, None, None, None).unwrap();
        assert_eq!(store.get_thread(&thread.id).unwrap().unwrap().title, "later");
    }

    #[test]
    fn recent_threads_come_from_all_projects_and_name_theirs() {
        let (store, thread, _) = thread_with(&[]);
        let project = store.get_project(&thread.project_id).unwrap().unwrap();
        let other = Project { id: "proj_other".into(), title: "Other".into(), workspace_root: "/tmp/other".into(), ..project.clone() };
        store.upsert_project(&other).unwrap();
        let newest = store.create_thread(&other.id, ThreadKind::Task, "Newest".into(), None, None, None, None).unwrap();
        let titles = |limit: usize| -> Vec<(String, String)> {
            store.list_recent_threads(limit).unwrap().into_iter().map(|(thread, project)| (thread.title, project)).collect()
        };
        assert_eq!(titles(1), [("Newest".to_string(), "Other".to_string())]);
        assert!(titles(50).contains(&(thread.title.clone(), project.title.clone())));
        store.update_thread(&newest.id, None, Some("archived"), None, None, None, None).unwrap();
        assert!(titles(50).iter().all(|(title, _)| title != "Newest"));
        store.set_project_archived(&project.id, true).unwrap();
        assert!(titles(50).iter().all(|(_, name)| *name != project.title), "nothing from a project that was put away");
    }

    #[test]
    fn the_master_of_a_project_always_leads() {
        let (store, thread, _) = thread_with(&[]);
        let made = store.enable_project_master(&thread.project_id).unwrap();
        assert_eq!((made.kind.clone(), made.mode), (ThreadKind::Master, crate::TurnMode::Lead));
        store.set_thread_mode(&made.id, Some(crate::TurnMode::Build), None, None).unwrap();
        store.disable_project_master(&thread.project_id).unwrap();
        let again = store.enable_project_master(&thread.project_id).unwrap();
        assert_eq!((again.id, again.status.as_str(), again.mode), (made.id, "active", crate::TurnMode::Lead));
    }

    #[test]
    fn a_thread_becomes_the_master_and_the_one_before_it_keeps_everything() {
        let (store, thread, ids) = thread_with(&[("user", "one"), ("assistant", "two")]);
        let project = thread.project_id.clone();
        let before = store.set_project_master(&project, None).unwrap();
        assert_eq!((before.kind.clone(), before.mode), (ThreadKind::Master, crate::TurnMode::Lead));
        let task = |title: &str| store.create_thread(&project, ThreadKind::Task, title.into(), None, None, None, None).unwrap();
        let led = task("Led");
        store.set_leader(&led.id, Some(&before.id)).unwrap();

        store.update_thread(&thread.id, None, Some("archived"), None, None, None, None).unwrap();
        let now = store.set_project_master(&project, Some(&thread.id)).unwrap();
        assert_eq!((now.kind, now.mode, now.status.as_str()), (ThreadKind::Master, crate::TurnMode::Lead, "active"));
        assert_eq!(store.list_thread_timeline(&thread.id, 10).unwrap().len(), ids.len());
        assert_eq!(store.get_thread(&before.id).unwrap().unwrap().kind, ThreadKind::Task);
        assert_eq!(store.led_threads(&before.id).unwrap().len(), 1);
        let masters = store.list_threads(&project, true).unwrap().into_iter().filter(|t| t.kind == ThreadKind::Master).count();
        assert_eq!(masters, 1);
        // The project knows its Master without being asked for one again.
        assert_eq!(store.set_project_master(&project, None).unwrap().id, thread.id);
    }

    #[test]
    fn a_thread_that_was_led_leads_by_itself_once_it_is_the_master() {
        let (store, thread, _) = thread_with(&[]);
        let old = store.set_project_master(&thread.project_id, None).unwrap();
        store.set_leader(&thread.id, Some(&old.id)).unwrap();
        let now = store.set_project_master(&thread.project_id, Some(&thread.id)).unwrap();
        assert_eq!((now.kind, now.mode, now.led_by), (ThreadKind::Master, crate::TurnMode::Lead, None));
        assert!(store.led_threads(&old.id).unwrap().is_empty());
        store.set_leader(&old.id, Some(&thread.id)).unwrap();
    }

    #[test]
    fn a_thread_of_another_project_never_becomes_the_master() {
        let (store, thread, _) = thread_with(&[]);
        let other = store.get_project(&thread.project_id).unwrap().unwrap();
        let other = store
            .upsert_project(&Project { id: new_id("proj"), title: "Other".into(), workspace_root: "/tmp/nb-code-other".into(), ..other })
            .unwrap();
        let master = store.enable_project_master(&other.id).unwrap();
        let refused = store.set_project_master(&other.id, Some(&thread.id)).unwrap_err().to_string();
        assert!(refused.contains("another project"), "{refused}");
        assert!(store.set_project_master(&other.id, Some("nobody")).is_err());
        assert_eq!(store.get_thread(&thread.id).unwrap().unwrap().kind, ThreadKind::Task);
        assert_eq!(store.get_thread(&master.id).unwrap().unwrap().kind, ThreadKind::Master);
    }

    #[test]
    fn a_board_that_was_never_saved_reads_the_same_every_time() {
        let store = Store::open_in_memory().unwrap();
        let read = || serde_json::to_string(&store.get_master_board("proj").unwrap()).unwrap();
        assert_eq!(read(), read());
    }

    #[test]
    fn a_thread_keeps_its_mode_and_loses_a_speed_its_new_model_may_not_have() {
        let (store, thread, _) = thread_with(&[]);
        let now = || store.get_thread(&thread.id).unwrap().map(|t| (t.mode, t.speed)).unwrap();
        assert_eq!(now(), (crate::TurnMode::Build, String::new()));
        store.set_thread_mode(&thread.id, Some(crate::TurnMode::Plan), None, Some("fast")).unwrap();
        store.update_thread(&thread.id, None, None, Some(&thread.provider_id), Some(&thread.model), Some("low"), None).unwrap();
        assert_eq!(now(), (crate::TurnMode::Plan, "fast".into()));
        store.update_thread(&thread.id, None, None, None, Some("another"), None, None).unwrap();
        assert_eq!(now(), (crate::TurnMode::Plan, String::new()));
    }

    #[test]
    fn a_mode_of_the_agent_ends_with_another_mode_or_another_agent() {
        let (store, thread, _) = thread_with(&[]);
        let now = || store.get_thread(&thread.id).unwrap().unwrap().agent_mode;
        let choose = |mode: Option<crate::TurnMode>, own: Option<&str>| store.set_thread_mode(&thread.id, mode, own, None).unwrap();
        choose(Some(crate::TurnMode::Build), Some("reviewer"));
        choose(None, None);
        store.update_thread(&thread.id, None, None, Some(&thread.provider_id), Some("another"), None, None).unwrap();
        assert_eq!(now(), "reviewer");
        choose(Some(crate::TurnMode::Plan), None);
        assert_eq!(now(), "");
        choose(Some(crate::TurnMode::Build), Some("reviewer"));
        store.update_thread(&thread.id, None, None, Some("someone-else"), None, None, None).unwrap();
        assert_eq!(now(), "");
    }

    pub(crate) fn thread_with(rows: &[(&str, &str)]) -> (Store, Thread, Vec<String>) {
        let store = Store::open_in_memory().unwrap();
        let (thread, ids) = thread_in(&store, rows);
        (store, thread, ids)
    }

    pub(crate) fn thread_in(store: &Store, rows: &[(&str, &str)]) -> (Thread, Vec<String>) {
        let now = Utc::now();
        let project = store
            .upsert_project(&Project {
                id: new_id("proj"),
                title: "Paging".into(),
                workspace_root: "/tmp/nb-code-paging".into(),
                default_provider: "fleet-local".into(),
                default_model: "local-coder".into(),
                default_effort: "high".into(),
                autonomy_policy: AutonomyPolicy::Propose,
                sandbox_mode: SandboxMode::WorkspaceWrite,
                sandbox_ports: Vec::new(),
                master_enabled: false,
                pinned: false,
                group_name: None,
                profile_id: None,
                icon_path: None,
                obsidian_note: None,
                sweep_interval_secs: 900,
                imported_from_t3: false,
                active_epoch_id: None,
                created_at: now,
                updated_at: now,
            })
            .unwrap();
        let thread = store.create_thread(&project.id, ThreadKind::Task, "T".into(), None, None, None, None).unwrap();
        let epoch = store.get_active_epoch(&project.id).unwrap();
        let ids = rows
            .iter()
            .map(|(role, content)| {
                let id = new_id("msg");
                store
                    .append_timeline(&TimelineItem {
                        id: id.clone(),
                        project_id: project.id.clone(),
                        epoch_id: epoch.id.clone(),
                        thread_id: Some(thread.id.clone()),
                        lane_id: None,
                        role: role.to_string(),
                        content: content.to_string(),
                        metadata_json: "{}".into(),
                        tokens_in: 10,
                        tokens_out: 2,
                        cached_tokens: 5,
                        provider_id: None,
                        model: None,
                        node: None,
                        latency_ms: None,
                        // Identical timestamps: order must fall back to insertion.
                        created_at: now,
                    })
                    .unwrap();
                id
            })
            .collect();
        (thread, ids)
    }

    fn contents(items: &[TimelineItem]) -> Vec<&str> {
        items.iter().map(|i| i.content.as_str()).collect()
    }

    #[test]
    fn only_the_newest_of_what_teammates_send_is_kept() {
        let store = Store::open_in_memory().unwrap();
        let count = |local: i64| -> i64 {
            let conn = store.conn.lock().unwrap();
            conn.query_row("SELECT COUNT(*) FROM team_presence WHERE is_local = ?1", params![local], |r| r.get(0)).unwrap()
        };
        let start = Utc::now() - chrono::Duration::hours(1);
        for n in 0..1010 {
            let presence = TeamPresence {
                peer_id: format!("peer{n}"),
                member_name: String::new(),
                member_color: String::new(),
                repo_slug: "o/r".into(),
                branch: String::new(),
                base_sha: String::new(),
                behind_count: 0,
                status: "idle".into(),
                active_intent: String::new(),
                engine_label: String::new(),
                is_local: n == 0,
                updated_at: start + chrono::Duration::seconds(n),
            };
            store.upsert_team_presence(&presence).unwrap();
        }
        store.prune_remote_team_state().unwrap();
        assert_eq!((count(1), count(0)), (1, 1000));
        let newest = store.list_team_presence(Some("o/r"), 7200).unwrap();
        assert!(newest.iter().any(|p| p.peer_id == "peer1009") && !newest.iter().any(|p| p.peer_id == "peer1"));
    }

    #[test]
    fn older_pages_join_without_gaps_or_repeats() {
        let (store, thread, ids) = thread_with(&[("user", "1"), ("assistant", "2"), ("user", "3"), ("assistant", "4"), ("user", "5")]);
        let latest = store.list_thread_timeline(&thread.id, 2).unwrap();
        assert_eq!(contents(&latest), ["4", "5"]);
        let older = store.list_thread_timeline_before(&thread.id, &latest[0].id, 2).unwrap();
        assert_eq!(contents(&older), ["2", "3"]);
        let first = store.list_thread_timeline_before(&thread.id, &older[0].id, 2).unwrap();
        assert_eq!(contents(&first), ["1"]);
        assert!(store.list_thread_timeline_before(&thread.id, &ids[0], 2).unwrap().is_empty());
        assert_eq!(store.thread_usage(&thread.id).unwrap(), (2, 50, 10, 25));
    }

    #[test]
    fn model_context_starts_at_the_latest_summary() {
        let (store, thread, _) =
            thread_with(&[("user", "old"), ("summary", "s1"), ("user", "mid"), ("summary", "s2"), ("user", "a"), ("assistant", "b")]);
        assert_eq!(contents(&store.list_thread_context(&thread.id, 60).unwrap()), ["s2", "a", "b"]);
        // The summary is kept even when it is older than the window.
        assert_eq!(contents(&store.list_thread_context(&thread.id, 1).unwrap()), ["s2", "b"]);
    }

    #[test]
    fn fork_copies_up_to_the_chosen_message_only() {
        let (store, thread, ids) = thread_with(&[("user", "1"), ("assistant", "2"), ("user", "3")]);
        let (fork, copied) = store.fork_thread(&thread.id, Some(&ids[1]), None).unwrap();
        assert_eq!(copied, 2);
        assert_eq!(contents(&store.list_thread_timeline(&fork.id, 60).unwrap()), ["1", "2"]);
        assert!(store.fork_thread(&thread.id, Some("msg_missing"), None).is_err());
    }

    #[test]
    fn a_fork_and_a_rewind_go_on_from_the_last_kept_reply() {
        let (store, thread, ids) =
            thread_with(&[("user", "1"), ("assistant", "2"), ("user", "3"), ("assistant", "4"), ("user", "5"), ("assistant", "6")]);
        for (id, at) in [(&ids[1], "s#a"), (&ids[3], "s#b")] {
            let details = serde_json::json!({ "session": { "driver": "codex", "at": at } }).to_string();
            store.connection().execute("UPDATE timeline_items SET metadata_json = ?1 WHERE id = ?2", params![details, id]).unwrap();
        }
        store.set_thread_provider_session(&thread.id, "s", Some("codex")).unwrap();
        let session = |id: &str| {
            let thread = store.get_thread(id).unwrap().unwrap();
            (thread.provider_session_id, thread.provider_session_driver)
        };
        let at = |at: &str| (Some(at.to_string()), Some("codex".to_string()));
        let fork = |up_to: Option<&str>| session(&store.fork_thread(&thread.id, up_to, None).unwrap().0.id);
        assert_eq!(fork(Some(&ids[1])), at("s#a"));
        assert_eq!(fork(Some(&ids[3])), at("s#b"));
        assert_eq!(fork(Some(&ids[2])), (None, None), "the session has no place for an unanswered message");
        assert_eq!(fork(None), (None, None), "the last reply came from an agent that doesn't say");
        assert_eq!(session(&thread.id), at("s"), "a fork leaves the original alone");
        store.rewind_thread_timeline(&thread.id, Some(&ids[4]), Utc::now()).unwrap();
        assert_eq!(session(&thread.id), at("s#b"));
        store.rewind_thread_timeline(&thread.id, Some(&ids[0]), Utc::now()).unwrap();
        assert_eq!(session(&thread.id), (None, None));
    }

    #[test]
    fn a_fork_of_a_long_thread_is_complete_and_searchable() {
        let long: Vec<String> = (0..450).map(|n| format!("message{n}")).collect();
        let rows: Vec<(&str, &str)> = long.iter().map(|text| ("user", text.as_str())).collect();
        let (store, thread, _) = thread_with(&rows);
        let (fork, copied) = store.fork_thread(&thread.id, None, None).unwrap();
        assert_eq!(copied, 450);
        assert_eq!(contents(&store.list_thread_timeline(&fork.id, 500).unwrap()), long);
        assert_eq!(store.search_messages("message0", None, None, 5).unwrap().len(), 2);
        assert_eq!(fork.title, "Fork · T");
    }

    fn rows(store: &Store, table: &str) -> i64 {
        store.connection().query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap()
    }

    /// Fills every table that points at a thread or its agents.
    fn with_everything(store: &Store, thread: &Thread) {
        let now = "2099-01-01T00:00:00+00:00";
        let (project, thread) = (&thread.project_id, &thread.id);
        store
            .connection()
            .execute_batch(&format!(
                "INSERT INTO subagent_lanes (id, project_id, parent_epoch_id, parent_thread_id, parent_lane_id, agent_role, title,
                                             prompt, provider_id, model, effort, status, created_at, updated_at)
                     VALUES ('lead', '{project}', 'e', '{thread}', NULL, 'lead', 'L', 'p', 'x', 'x', 'x', 'completed', '{now}', '{now}'),
                            ('leaf', '{project}', 'e', NULL, 'lead', 'scout', 'L', 'p', 'x', 'x', 'x', 'completed', '{now}', '{now}');
                 INSERT INTO timeline_items (id, project_id, epoch_id, lane_id, role, content, created_at)
                     SELECT 'of the leaf', project_id, id, 'leaf', 'user', 'okapi', '{now}' FROM epochs LIMIT 1;
                 INSERT INTO approvals (id, project_id, thread_id, lane_id, tool_name, canonical_args_json, call_digest, reason, status, created_at)
                     VALUES ('a1', '{project}', '{thread}', NULL, 't', '{{}}', 'd', 'r', 'pending', '{now}'),
                            ('a2', '{project}', NULL, 'leaf', 't', '{{}}', 'd', 'r', 'pending', '{now}');
                 INSERT INTO action_journal (action_id, project_id, lane_id, tool_name, canonical_args_json, call_digest, state, created_at, updated_at)
                     VALUES ('j', '{project}', 'leaf', 't', '{{}}', 'd', 's', '{now}', '{now}');
                 INSERT INTO turn_checkpoints (id, thread_id, project_id, workspace_path, tree_sha, created_at)
                     VALUES ('c', '{thread}', '{project}', '/tmp', 't', '{now}');
                 INSERT INTO master_boards (project_id, focus, updated_at) VALUES ('{project}', 'Ship it', '{now}');
                 INSERT INTO swarm_claims (id, project_id, scope, owner, note, updated_at, caller, expires_at) VALUES ('s', '{project}', 'src', 'me', '', '{now}', '', '{now}');"
            ))
            .unwrap();
        store.enqueue_thought(project, thread, "later").unwrap();
        store.index_missing_messages().unwrap();
    }

    const PER_THREAD: [&str; 7] =
        ["timeline_items", "message_search", "subagent_lanes", "approvals", "action_journal", "turn_checkpoints", "thought_queue"];

    #[test]
    fn deleting_a_thread_leaves_nothing_of_it_and_everything_else() {
        let (store, thread, _) = thread_with(&[("user", "gone"), ("assistant", "gone too")]);
        let (other, _) = store.fork_thread(&thread.id, None, None).unwrap();
        with_everything(&store, &thread);
        assert!(store.delete_thread(&thread.id).unwrap());
        assert!(!store.delete_thread(&thread.id).unwrap());
        assert!(store.get_thread(&thread.id).unwrap().is_none());
        assert_eq!(PER_THREAD.map(|table| rows(&store, table)), [2, 2, 0, 0, 0, 0, 0]);
        assert_eq!(store.list_thread_timeline(&other.id, 5).unwrap().len(), 2);
        assert_eq!(rows(&store, "master_boards"), 1);
    }

    #[test]
    fn deleting_a_project_leaves_nothing_of_it() {
        let (store, thread, _) = thread_with(&[("user", "gone")]);
        with_everything(&store, &thread);
        assert!(store.delete_project(&thread.project_id).unwrap());
        assert_eq!(PER_THREAD.map(|table| rows(&store, table)), [0; 7]);
        assert_eq!(["threads", "epochs", "master_boards", "swarm_claims"].map(|table| rows(&store, table)), [0; 4]);
    }

    #[test]
    fn merging_projects_keeps_everything_of_both() {
        use crate::automations::Automation;
        let (store, thread, _) = thread_with(&[("user", "zebra")]);
        with_everything(&store, &thread);
        let copy = store.get_project(&thread.project_id).unwrap().unwrap();
        let project = |id: &str| Project { id: id.into(), workspace_root: format!("/tmp/{id}"), master_enabled: true, ..copy.clone() };
        let primary = store.upsert_project(&Project { master_enabled: false, ..project("primary") }).unwrap();
        let second = store.upsert_project(&project("second")).unwrap();
        let third = store.upsert_project(&project("third")).unwrap();
        let automation: Automation = serde_json::from_value(serde_json::json!({
            "id": "nightly", "project_id": copy.id, "title": "Nightly", "prompt": "Check", "thread_mode": "new",
            "schedule": { "kind": "interval", "minutes": 60 }, "enabled": true, "created_at": Utc::now(),
        }))
        .unwrap();
        store.save_automation(&automation).unwrap();
        let memory = serde_json::json!({
            "scope": "project", "project_id": copy.id, "kind": "convention", "title": "Tests", "content": "Run them", "pinned": false,
            "status": "active",
        });
        store.save_memory(serde_json::from_value(memory).unwrap()).unwrap();
        let before = PER_THREAD.map(|table| rows(&store, table));

        store.consolidate_projects(&primary.id, &[copy.id.clone(), second.id, third.id], None).unwrap();

        assert_eq!(PER_THREAD.map(|table| rows(&store, table)), before);
        assert_eq!(store.list_automations().unwrap()[0].project_id, primary.id);
        assert_eq!(store.list_memories(Some(&primary.id), false, None).unwrap().len(), 1);
        assert_eq!(store.get_master_board(&primary.id).unwrap().focus, "Ship it");
        assert_eq!(rows(&store, "swarm_claims"), 1);
        assert_eq!(store.search_messages("zebra", Some(&primary.id), None, 5).unwrap().len(), 1);
        let masters = store.list_threads(&primary.id, true).unwrap().iter().filter(|t| t.kind == ThreadKind::Master).count();
        assert_eq!(masters, 1);
    }

    #[test]
    fn importing_again_does_not_undo_what_changed_here() {
        let (store, mut thread, _) = thread_with(&[]);
        thread.id = "t3_1".into();
        thread.provider_session_id = Some("theirs".into());
        assert!(store.upsert_imported_thread(&thread).unwrap());
        store.update_thread("t3_1", Some("My title"), Some("archived"), None, Some("my-model"), None, None).unwrap();
        store.set_thread_provider_session("t3_1", "ours", None).unwrap();
        thread.branch = Some("feature".into());
        assert!(!store.upsert_imported_thread(&thread).unwrap());
        let kept = store.get_thread("t3_1").unwrap().unwrap();
        assert_eq!((kept.title.as_str(), kept.status.as_str(), kept.model.as_str()), ("My title", "archived", "my-model"));
        assert_eq!((kept.provider_session_id.as_deref(), kept.branch.as_deref()), (Some("ours"), Some("feature")));
    }

    #[test]
    fn empty_fields_are_left_out_and_read_back() {
        let (store, thread, _) = thread_with(&[("user", "hi")]);
        let tree = serde_json::to_string(&store.list_workspace_tree().unwrap()).unwrap();
        assert!(!tree.contains(":null"), "{tree}");
        let message = serde_json::to_string(&store.list_thread_timeline(&thread.id, 1).unwrap()[0]).unwrap();
        assert!(serde_json::from_str::<TimelineItem>(&message).unwrap().lane_id.is_none());
        let sent = serde_json::to_string(&thread).unwrap();
        assert!(serde_json::from_str::<Thread>(&sent).unwrap().branch.is_none());
    }

    #[test]
    fn automations_round_trip_and_go_with_their_project() {
        use crate::automations::{Automation, AutomationThreadMode, Schedule};
        let (store, thread, _) = thread_with(&[]);
        let mut automation = Automation {
            id: new_id("auto"),
            project_id: thread.project_id.clone(),
            title: "Nightly".into(),
            prompt: "Check the build".into(),
            schedule: Schedule::Daily { time: "02:00".into(), days: vec![1] },
            thread_mode: AutomationThreadMode::New,
            provider_id: None,
            model: None,
            effort: None,
            enabled: true,
            sandbox_mode: None,
            next_run_at: None,
            last_run_at: None,
            last_status: None,
            last_error: None,
            last_thread_id: None,
            steps: vec![],
            problem: None,
            runs: Vec::new(),
            created_at: Utc::now(),
        };
        store.save_automation(&automation).unwrap();
        automation.enabled = false;
        store.save_automation(&automation).unwrap();
        assert_eq!(store.list_automations().unwrap(), vec![automation.clone()]);
        assert!(store.delete_automation(&automation.id).unwrap());
        assert!(store.get_automation(&automation.id).unwrap().is_none());
    }

    #[test]
    fn arranging_projects_is_not_activity() {
        let (store, thread, _) = thread_with(&[]);
        let id = &thread.project_id;
        let before = store.get_project(id).unwrap().unwrap().updated_at;
        store.set_project_pinned(id, true).unwrap();
        store.set_project_icon(id, Some("logo.png")).unwrap();
        store.set_project_profile(id, Some("work")).unwrap();
        let project = store.get_project(id).unwrap().unwrap();
        assert_eq!((project.pinned, project.profile_id.as_deref()), (true, Some("work")));
        assert_eq!(project.updated_at, before);
    }

    #[test]
    fn project_epoch_rollover_and_fts_work() {
        let store = Store::open_in_memory().unwrap();
        let proj = store
            .upsert_project(&Project {
                id: new_id("proj"),
                title: "NB Code".into(),
                workspace_root: "/tmp/nb-code-test".into(),
                default_provider: "fleet-local".into(),
                default_model: "local-coder".into(),
                default_effort: "xhigh".into(),
                autonomy_policy: AutonomyPolicy::Propose,
                sandbox_mode: SandboxMode::WorkspaceWrite,
                sandbox_ports: Vec::new(),
                master_enabled: false,
                pinned: false,
                group_name: Some("Tests".into()),
                profile_id: Some("work".into()),
                icon_path: None,
                obsidian_note: None,
                sweep_interval_secs: 900,
                imported_from_t3: false,
                active_epoch_id: None,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            })
            .unwrap();
        let ep1 = store.get_active_epoch(&proj.id).unwrap();
        assert_eq!(ep1.epoch_number, 1);

        store
            .append_timeline(&TimelineItem {
                id: new_id("msg"),
                project_id: proj.id.clone(),
                epoch_id: ep1.id.clone(),
                thread_id: None,
                lane_id: None,
                role: "user".into(),
                content: "Check repowise hotspots and fix the gate".into(),
                metadata_json: "{}".into(),
                tokens_in: 12,
                tokens_out: 0,
                cached_tokens: 0,
                provider_id: None,
                model: None,
                node: None,
                latency_ms: None,
                created_at: Utc::now(),
            })
            .unwrap();

        let hits = store.recall_messages(&proj.id, "repowise", 5).unwrap();
        assert_eq!(hits.len(), 1);

        let ep2 = store.rollover_epoch(&proj.id, "## Now\nClean rollover").unwrap();
        assert_eq!(ep2.epoch_number, 2);
        let timeline = store.list_timeline(&proj.id, None, None, 20).unwrap();
        assert_eq!(timeline.len(), 2);
        assert_eq!(timeline[1].role, "epoch_divider");
    }

    /// A folder of its own, removed at the end.
    pub(crate) struct Folder(pub(crate) std::path::PathBuf);

    impl Folder {
        pub(crate) fn new() -> Self {
            let folder = std::env::temp_dir().join(new_id("nb-store"));
            std::fs::create_dir(&folder).unwrap();
            // The temporary folder of a Mac is behind a link, and SQLite answers with real paths.
            Self(folder.canonicalize().unwrap())
        }

        pub(crate) fn database(&self, sql: &str) -> std::path::PathBuf {
            let path = self.0.join("nb-code.sqlite");
            Connection::open(&path).unwrap().execute_batch(sql).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) const OLD_VERSIONS: [&str; 2] = [include_str!("testdata/0.1.0.sql"), include_str!("testdata/0.8.0.sql")];

    #[test]
    fn databases_of_older_versions_open_with_everything_in_them() {
        for old in OLD_VERSIONS {
            let folder = Folder::new();
            let path = folder.database(old);
            for _ in 0..2 {
                let store = Store::open(&path).unwrap();
                store.finish_update().unwrap();
                assert_eq!(store.list_projects().unwrap()[0].title, "Old");
                assert_eq!(store.list_lanes("p1").unwrap().len(), 1);
                for thread in store.list_threads("p1", true).unwrap() {
                    assert_eq!((thread.mode, thread.agent_mode.as_str(), thread.speed.as_str()), (crate::TurnMode::Build, "", ""));
                }
                let hits = store.search_messages("zebra", None, None, 5).unwrap();
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].item_id, "m1");
                store.connection().execute_batch("PRAGMA foreign_key_check; SELECT archived FROM projects").unwrap();
            }
        }
    }

    #[test]
    fn the_previous_version_can_still_write_after_a_failed_update() {
        let folder = Folder::new();
        let path = folder.database(OLD_VERSIONS[1]);
        drop(Store::open(&path).unwrap());
        // What 0.8.0 runs for every message.
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "INSERT INTO timeline_items (id, project_id, epoch_id, thread_id, role, content, created_at)
                 VALUES ('m2', 'p1', 'e1', 't1', 'user', 'okapi', '2026-12-02T00:00:00+00:00');
                 INSERT INTO timeline_fts (item_id, project_id, role, content) VALUES ('m2', 'p1', 'user', 'okapi');
                 DELETE FROM timeline_items WHERE id = 'm1';",
            )
            .unwrap();
        let store = Store::open(&path).unwrap();
        store.finish_update().unwrap();
        assert_eq!(store.search_messages("okapi", None, None, 5).unwrap().len(), 1);
        assert!(store.search_messages("zebra", None, None, 5).unwrap().is_empty());
    }

    #[test]
    fn two_programs_can_write_at_the_same_time() {
        let folder = Folder::new();
        let path = folder.database(OLD_VERSIONS[1]);
        let stores = [Store::open(&path).unwrap(), Store::open(&path).unwrap()];
        std::thread::scope(|scope| {
            for (n, store) in stores.iter().enumerate() {
                scope.spawn(move || {
                    let project = store.get_project("p1").unwrap().unwrap();
                    for i in 0..150 {
                        // Both read before they write.
                        store.upsert_project(&project).unwrap();
                        store.enqueue_thought("p1", "t1", &format!("{n}-{i}")).unwrap();
                    }
                });
            }
        });
        assert_eq!(rows(&stores[0], "thought_queue"), 300);
    }

    #[test]
    fn opening_a_current_database_writes_nothing() {
        let folder = Folder::new();
        let path = folder.database(OLD_VERSIONS[1]);
        let _open = Store::open(&path).unwrap();
        let log = path.with_file_name("nb-code.sqlite-wal");
        let before = std::fs::read(&log).unwrap();
        Store::open(&path).unwrap();
        assert!(std::fs::read(&log).unwrap() == before, "on a full disk this would fail");
    }

    #[test]
    fn a_database_of_a_newer_version_is_refused_and_left_alone() {
        let folder = Folder::new();
        let path = folder.database(&format!("CREATE TABLE later(x); PRAGMA user_version = {}", SCHEMA_VERSION + 1));
        let error = format!("{:#}", Store::open(&path).err().unwrap());
        assert!(error.contains("newer version of NB Code"), "{error}");
        let tables: i64 = Connection::open(&path).unwrap().query_row("SELECT COUNT(*) FROM sqlite_schema", [], |r| r.get(0)).unwrap();
        assert_eq!(tables, 1);
    }

    #[test]
    fn a_migration_that_fails_changes_nothing() {
        let folder = Folder::new();
        // The last step of the migration cannot create its index on a view.
        let path = folder.database("CREATE VIEW timeline_items AS SELECT 1 AS thread_id, 2 AS created_at");
        assert!(Store::open(&path).is_err());
        let tables: i64 = Connection::open(&path).unwrap().query_row("SELECT COUNT(*) FROM sqlite_schema", [], |r| r.get(0)).unwrap();
        assert_eq!(tables, 1);
    }

    #[test]
    fn projects_without_a_profile_stay_that_way() {
        let folder = Folder::new();
        let path = folder.0.join("nb-code.sqlite");
        let store = Store::open(&path).unwrap();
        store
            .connection()
            .execute_batch(
                "INSERT INTO projects (id, title, workspace_root, default_provider, default_model, default_effort,
                                       autonomy_policy, created_at, updated_at)
                 VALUES ('p', 'Unreal game', '/tmp/unreal-game', 'x', 'x', 'x', 'propose', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            )
            .unwrap();
        drop(store);
        assert_eq!(Store::open(&path).unwrap().list_projects().unwrap()[0].profile_id, None);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_the_database() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new();
        let path = folder.database(OLD_VERSIONS[1]);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let _store = Store::open(&path).unwrap();
        for file in std::fs::read_dir(&folder.0).unwrap().flatten() {
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600, "{:?}", file.path());
        }
    }

    #[test]
    fn team_mesh_leases_detect_direct_symbol_blast_and_redact_secrets() {
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now();

        // Remote teammate lease with an embedded token in intent (must be redacted!)
        store
            .upsert_team_lease(&TeamIntentLease {
                id: "lease_remote_1".into(),
                peer_id: "alex-mac".into(),
                member_name: "Alex".into(),
                member_color: "#a78bfa".into(),
                repo_slug: "acme/shop".into(),
                branch: "feat/auth-refresh".into(),
                file_paths: vec![r"crates\nb-daemon\src\api.rs".into()],
                symbols: vec!["verify_session".into()],
                intent: "Refactor auth using sk-ant-api03-abcdefghijklmnopqrstuvwxyz1234".into(),
                lane_id: None,
                is_local: false,
                created_at: now,
                expires_at: now + chrono::Duration::minutes(15),
            })
            .unwrap();

        // Local lease on same file must NOT self-collide
        store
            .upsert_team_lease(&TeamIntentLease {
                id: "lease_local_1".into(),
                peer_id: "ann-mac".into(),
                member_name: "Sam".into(),
                member_color: "#60a5fa".into(),
                repo_slug: "acme/shop".into(),
                branch: "main".into(),
                file_paths: vec!["crates/nb-core/src/domain.rs".into()],
                symbols: vec!["Project".into()],
                intent: "Local edit".into(),
                lane_id: Some("lane_1".into()),
                is_local: true,
                created_at: now,
                expires_at: now + chrono::Duration::minutes(15),
            })
            .unwrap();

        // Expired remote lease must be auto-pruned
        store
            .upsert_team_lease(&TeamIntentLease {
                id: "lease_expired".into(),
                peer_id: "old-peer".into(),
                member_name: "Old".into(),
                member_color: "#f59e0b".into(),
                repo_slug: "acme/shop".into(),
                branch: "old".into(),
                file_paths: vec!["crates/nb-core/src/store.rs".into()],
                symbols: vec![],
                intent: "Expired".into(),
                lane_id: None,
                is_local: false,
                created_at: now - chrono::Duration::minutes(30),
                expires_at: now - chrono::Duration::minutes(5),
            })
            .unwrap();

        let active = store.list_active_team_leases(Some("acme/shop")).unwrap();
        assert_eq!(active.len(), 2);
        let remote = active.iter().find(|l| l.id == "lease_remote_1").unwrap();
        assert!(!remote.intent.contains("sk-ant-api03"));
        assert!(remote.intent.contains("[TOKEN]"));
        assert_eq!(remote.file_paths[0], "crates/nb-daemon/src/api.rs");

        // Direct file collision
        let direct = store.find_remote_lease_conflicts("acme/shop", "./crates/nb-daemon/src/api.rs", &[], &[]).unwrap();
        assert_eq!(direct.len(), 1);
        assert_eq!(direct[0].overlap_kind, "direct_file");

        // Symbol collision across a different file
        let sym = store.find_remote_lease_conflicts("acme/shop", "crates/nb-core/src/other.rs", &["verify_session".into()], &[]).unwrap();
        assert_eq!(sym.len(), 1);
        assert_eq!(sym[0].overlap_kind, "symbol_overlap");

        // 1-hop blast-radius collision
        let blast = store
            .find_remote_lease_conflicts("acme/shop", "crates/nb-core/src/types.rs", &[], &["crates/nb-daemon/src/api.rs".into()])
            .unwrap();
        assert_eq!(blast.len(), 1);
        assert_eq!(blast[0].overlap_kind, "blast_radius_1hop");

        // Local lease must NOT trigger collision with ourselves
        let self_check = store.find_remote_lease_conflicts("acme/shop", "crates/nb-core/src/domain.rs", &["Project".into()], &[]).unwrap();
        assert!(self_check.is_empty());

        // Releasing lane leases clears local lease cleanly
        assert_eq!(store.release_lane_team_leases("lane_1").unwrap(), 1);
    }

    #[test]
    fn a_message_stands_where_its_time_puts_it_and_after_others_of_that_moment() {
        let (store, thread, ids) = thread_with(&[("user", "one"), ("user", "two")]);
        let two = store.get_message(&ids[1]).unwrap().unwrap();
        let at = |id: &str, role: &str, millis: i64| {
            let created_at = two.created_at + chrono::Duration::milliseconds(millis);
            TimelineItem { id: id.into(), role: role.into(), content: id.into(), created_at, ..two.clone() }
        };
        store.append_timeline(&at("sent", "user", 10)).unwrap();
        // The ids sort the other way round.
        store.append_together(&[at("z thought", "reasoning", 9), at("a reply", "assistant", 9)]).unwrap();
        store.append_timeline(&at("answer", "assistant", 20)).unwrap();
        assert!(store.append_timeline(&at("sent", "user", 0)).is_err(), "it is saved already");
        let order = ["one", "two", "z thought", "a reply", "sent", "answer"];
        assert_eq!(contents(&store.list_thread_timeline(&thread.id, 10).unwrap()), order);

        assert_eq!(contents(&store.list_thread_timeline_before(&thread.id, "sent", 2).unwrap()), ["z thought", "a reply"]);
        assert_eq!(contents(&store.list_sent_messages(&thread.id, None, 9).unwrap()), ["sent", "two", "one"]);
        assert_eq!(store.count_after_message(&thread.id, "z thought").unwrap(), 3);
        assert_eq!(store.messages_up_to(&thread.id, "sent").unwrap(), 3);
        let copy = store.fork_thread(&thread.id, Some("a reply"), None).unwrap().0;
        assert_eq!(contents(&store.list_thread_timeline(&copy.id, 10).unwrap()), order[..4]);
        assert_eq!(store.rewind_thread_timeline(&thread.id, Some("sent"), Utc::now()).unwrap(), (2, Some("sent".into())));
        assert_eq!(contents(&store.list_thread_timeline(&thread.id, 10).unwrap()), order[..4]);
    }

    #[test]
    fn project_and_thread_sandbox_modes_persist_and_resolve() {
        let (store, thread, _) = thread_with(&[]);
        let proj = store.get_project(&thread.project_id).unwrap().unwrap();
        assert_eq!(proj.sandbox_mode, SandboxMode::WorkspaceWrite);
        assert_eq!(thread.sandbox_mode, None);
        assert_eq!(proj.effective_sandbox_mode(None), SandboxMode::WorkspaceWrite);
        assert_eq!(proj.effective_sandbox_mode(Some(&thread)), SandboxMode::WorkspaceWrite);

        store.set_project_sandbox_mode(&proj.id, SandboxMode::WorkspaceWriteOffline).unwrap();
        let proj = store.get_project(&proj.id).unwrap().unwrap();
        assert_eq!(proj.sandbox_mode, SandboxMode::WorkspaceWriteOffline);
        assert_eq!(proj.effective_sandbox_mode(Some(&thread)), SandboxMode::WorkspaceWriteOffline);

        let updated = store.set_thread_sandbox_mode(&thread.id, Some(SandboxMode::Off)).unwrap().unwrap();
        assert_eq!(updated.sandbox_mode, Some(SandboxMode::Off));
        assert_eq!(proj.effective_sandbox_mode(Some(&updated)), SandboxMode::Off);

        // Fork preserves the source thread's sandbox override.
        let (forked, _) = store.fork_thread(&thread.id, None, None).unwrap();
        assert_eq!(forked.sandbox_mode, Some(SandboxMode::Off));
        assert_eq!(store.get_thread(&forked.id).unwrap().unwrap().sandbox_mode, Some(SandboxMode::Off));

        // Clearing thread override falls back to the project's sandbox mode.
        let cleared = store.set_thread_sandbox_mode(&thread.id, None).unwrap().unwrap();
        assert_eq!(cleared.sandbox_mode, None);
        assert_eq!(proj.effective_sandbox_mode(Some(&cleared)), SandboxMode::WorkspaceWriteOffline);

        // Second project to verify bulk apply updates every project.
        let other = store
            .upsert_project(&Project {
                id: new_id("proj"),
                workspace_root: "/tmp/nb-code-sandbox-other".into(),
                sandbox_mode: SandboxMode::Off,
                ..proj.clone()
            })
            .unwrap();
        let count = store.set_all_projects_sandbox_mode(SandboxMode::WorkspaceWrite).unwrap();
        assert_eq!(count, 2);
        assert_eq!(store.get_project(&proj.id).unwrap().unwrap().sandbox_mode, SandboxMode::WorkspaceWrite);
        assert_eq!(store.get_project(&other.id).unwrap().unwrap().sandbox_mode, SandboxMode::WorkspaceWrite);
    }

    #[test]
    fn strangers_copy_opened_as_project_is_sandboxed_without_worktree() {
        let (store, thread, _) = thread_with(&[]);
        assert_eq!(thread.worktree_path, None);
        let base = store.get_project(&thread.project_id).unwrap().unwrap();
        let stranger = format!("/tmp/{}", new_id("nb-stranger-project"));
        let own = format!("/tmp/{}", new_id("nb-own-project"));
        crate::outside::remember(None, [(stranger.as_str(), "pull request #42 by mona")]);
        let theirs = Project { id: new_id("proj"), workspace_root: stranger, sandbox_mode: SandboxMode::Off, ..base.clone() };
        let mine = Project { id: new_id("proj"), workspace_root: own, sandbox_mode: SandboxMode::Off, ..base };

        let was = crate::outside::has_sandbox();
        crate::outside::set_has_sandbox(true);
        let (no_thread, with_thread, own_no_thread, own_with_thread) = (
            theirs.effective_sandbox_mode(None),
            theirs.effective_sandbox_mode(Some(&thread)),
            mine.effective_sandbox_mode(None),
            mine.effective_sandbox_mode(Some(&thread)),
        );
        crate::outside::set_has_sandbox(was);

        assert_eq!(no_thread, SandboxMode::WorkspaceWrite, "stranger's project without a thread must be sandboxed");
        assert_eq!(with_thread, SandboxMode::WorkspaceWrite, "stranger's project with a thread lacking worktree_path must be sandboxed");
        assert_eq!(own_no_thread, SandboxMode::Off);
        assert_eq!(own_with_thread, SandboxMode::Off);
    }

    #[test]
    fn group_commit_writer_batches_isolates_errors_and_checkpoints_wal_on_drop() {
        let dir = std::env::temp_dir().join(format!("nb-batch-writer-{}", new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("nb.sqlite");
        {
            let store = Store::open(&db_path).unwrap();
            let now = Utc::now();
            let proj = store
                .upsert_project(&Project {
                    id: new_id("proj"),
                    title: "BatchTest".into(),
                    workspace_root: dir.to_string_lossy().into_owned(),
                    default_provider: "mock".into(),
                    default_model: "mock".into(),
                    default_effort: "medium".into(),
                    autonomy_policy: AutonomyPolicy::Propose,
                    master_enabled: false,
                    pinned: false,
                    group_name: None,
                    profile_id: None,
                    icon_path: None,
                    sandbox_mode: SandboxMode::Off,
                    sandbox_ports: vec![],
                    obsidian_note: None,
                    sweep_interval_secs: 1800,
                    imported_from_t3: false,
                    active_epoch_id: None,
                    created_at: now,
                    updated_at: now,
                })
                .unwrap();
            let epoch = store.get_active_epoch(&proj.id).unwrap();
            let thread = store
                .create_thread(
                    &proj.id,
                    ThreadKind::Task,
                    "T1".into(),
                    Some("mock".into()),
                    Some("mock".into()),
                    Some("medium".into()),
                    None,
                )
                .unwrap();

            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async {
                // 1. Seed a message id we will intentionally collide with in a concurrent batch.
                let dup_id = new_id("msg");
                let mk_msg = |id: String, text: &str| TimelineItem {
                    id,
                    project_id: proj.id.clone(),
                    epoch_id: epoch.id.clone(),
                    thread_id: Some(thread.id.clone()),
                    lane_id: None,
                    role: "user".into(),
                    content: text.into(),
                    metadata_json: "{}".into(),
                    tokens_in: 0,
                    tokens_out: 0,
                    cached_tokens: 0,
                    provider_id: None,
                    model: None,
                    node: None,
                    latency_ms: None,
                    created_at: Utc::now(),
                };
                store.append_together_async(vec![mk_msg(dup_id.clone(), "seed")]).await.unwrap();

                // 2. Fire 16 concurrent writes where one collides on `dup_id`: healthy siblings MUST succeed,
                // while the duplicate MUST fail cleanly.
                let mut futs = Vec::new();
                for i in 0..16 {
                    let s = store.clone();
                    let id = if i == 7 { dup_id.clone() } else { new_id("msg") };
                    let item = mk_msg(id, &format!("msg-{i}"));
                    futs.push(tokio::spawn(async move { (i, s.append_together_async(vec![item]).await) }));
                }
                let mut ok_count = 0;
                let mut dup_err = false;
                for f in futs {
                    let (i, res) = f.await.unwrap();
                    if i == 7 {
                        assert!(res.is_err(), "duplicate id must return Err even inside a group commit");
                        dup_err = true;
                    } else {
                        res.unwrap();
                        ok_count += 1;
                    }
                }
                assert!(dup_err);
                assert_eq!(ok_count, 15);
                assert_eq!(store.list_thread_timeline(&thread.id, 50).unwrap().len(), 16);

                // 3. Concurrent lane spawn + finish + cancelled-lane negative case.
                let lane_ok_id = new_id("lane");
                let lane_cancel_id = new_id("lane");
                let mk_lane = |id: &str, title: &str| SubagentLane {
                    id: id.into(),
                    project_id: proj.id.clone(),
                    parent_epoch_id: epoch.id.clone(),
                    parent_thread_id: Some(thread.id.clone()),
                    parent_lane_id: None,
                    depth: 0,
                    crew_id: None,
                    by_agent: false,
                    agent_role: AgentRole::Scout,
                    title: title.into(),
                    prompt: "go".into(),
                    provider_id: "mock".into(),
                    model: "mock".into(),
                    effort: "medium".into(),
                    worktree_path: None,
                    branch: None,
                    start_commit: None,
                    start_tree: None,
                    status: "running".into(),
                    activity_detail: Some("Starting".into()),
                    gates: vec![],
                    receipt: None,
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                };
                let mk_prompt = |lid: &str| TimelineItem {
                    id: new_id("msg"),
                    project_id: proj.id.clone(),
                    epoch_id: epoch.id.clone(),
                    thread_id: None,
                    lane_id: Some(lid.into()),
                    role: "user".into(),
                    content: "go".into(),
                    metadata_json: "{}".into(),
                    tokens_in: 0,
                    tokens_out: 0,
                    cached_tokens: 0,
                    provider_id: None,
                    model: None,
                    node: None,
                    latency_ms: None,
                    created_at: Utc::now(),
                };
                tokio::try_join!(
                    store.create_lane_with_prompt_and_route_async(mk_lane(&lane_ok_id, "L1"), mk_prompt(&lane_ok_id), true),
                    store.create_lane_with_prompt_and_route_async(mk_lane(&lane_cancel_id, "L2"), mk_prompt(&lane_cancel_id), false),
                )
                .unwrap();
                store.update_lane_state(&lane_cancel_id, "cancelled", None, None).unwrap();

                let receipt = LaneReceipt {
                    status: "completed".into(),
                    summary: "done".into(),
                    changed_files: vec![],
                    commits: vec![],
                    checks: vec![],
                    blocker: None,
                    next_step: None,
                    tokens_in: 1,
                    tokens_out: 1,
                    elapsed_ms: 1,
                };
                let (ok1, ok2) = tokio::try_join!(
                    store.finish_lane_atomic_async(
                        lane_ok_id.clone(),
                        "completed".into(),
                        Some("Done".into()),
                        vec![],
                        receipt.clone(),
                        vec![]
                    ),
                    store.finish_lane_atomic_async(
                        lane_cancel_id.clone(),
                        "completed".into(),
                        Some("Done".into()),
                        vec![],
                        receipt,
                        vec![]
                    ),
                )
                .unwrap();
                assert!(ok1, "active lane must finish");
                assert!(!ok2, "cancelled lane must return Ok(false) and stay cancelled");
                assert_eq!(store.get_lane(&lane_ok_id).unwrap().unwrap().status, "completed");
                assert_eq!(store.get_lane(&lane_cancel_id).unwrap().unwrap().status, "cancelled");

                // 4. send_queued_thoughts_async negative case: non-existent queued id returns Ok(false) and does not save message.
                let bad_id = new_id("msg");
                let sent = store
                    .send_queued_thoughts_async(
                        vec!["missing_thought_id".into()],
                        mk_msg(bad_id.clone(), "should not save"),
                        Some((thread.id.clone(), r#"{"a":1}"#.into())),
                        None,
                    )
                    .await
                    .unwrap();
                assert!(!sent);
                assert!(store.get_message(&bad_id).unwrap().is_none());
                assert!(store.list_running_turns().unwrap().is_empty());
            });
        }
        // After Store drops, BatchWriter must have joined and WAL must have cleanly checkpointed away.
        assert!(!dir.join("nb.sqlite-wal").exists(), "WAL file must be cleanly removed after Store drop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn with_pinned_read_reuses_single_connection_handles_nesting_and_panic() {
        let dir = std::env::temp_dir().join(format!("nb-pinned-read-{}", new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("nb.sqlite");
        {
            let store = Store::open(&db_path).unwrap();
            let now = Utc::now();
            let proj = store
                .upsert_project(&Project {
                    id: new_id("proj"),
                    title: "PinTest".into(),
                    workspace_root: dir.to_string_lossy().into_owned(),
                    default_provider: "mock".into(),
                    default_model: "mock".into(),
                    default_effort: "medium".into(),
                    autonomy_policy: AutonomyPolicy::Propose,
                    master_enabled: false,
                    pinned: false,
                    group_name: None,
                    profile_id: None,
                    icon_path: None,
                    sandbox_mode: SandboxMode::Off,
                    sandbox_ports: vec![],
                    obsidian_note: None,
                    sweep_interval_secs: 1800,
                    imported_from_t3: false,
                    active_epoch_id: None,
                    created_at: now,
                    updated_at: now,
                })
                .unwrap();
            let thread = store
                .create_thread(
                    &proj.id,
                    ThreadKind::Task,
                    "PinT1".into(),
                    Some("mock".into()),
                    Some("mock".into()),
                    Some("medium".into()),
                    None,
                )
                .unwrap();

            // Sequential + nested reads inside `with_pinned_read` all succeed cleanly.
            let (found_proj, found_thr, has_swarm) = store.with_pinned_read(|| {
                let p = store.get_project(&proj.id).unwrap().unwrap();
                let t = store.with_pinned_read(|| store.get_thread(&thread.id).unwrap().unwrap());
                let swarm = store.has_swarm_entries(&proj.id);
                (p, t, swarm)
            });
            assert_eq!(found_proj.id, proj.id);
            assert_eq!(found_thr.id, thread.id);
            assert!(!has_swarm);

            // Panic inside `with_pinned_read` must cleanly return the connection to the pool without poisoning.
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                store.with_pinned_read(|| {
                    let _ = store.get_project(&proj.id).unwrap();
                    panic!("intentional unwind inside pinned read");
                });
            }));
            assert!(panicked.is_err());
            assert_eq!(store.get_thread(&thread.id).unwrap().unwrap().id, thread.id);
        }
        assert!(!dir.join("nb.sqlite-wal").exists(), "WAL must cleanly remove after pinned reads drop");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
