//! Persistent Multi-Bot Project Fleet configuration, Terry-style self-awareness/memory,
//! and autonomous heartbeat schedules per project.
//! Any project can run as many named bots as needed (Project Manager, Terry, Visual Director,
//! QA Sentinel, Build Steward, Research Scout, or custom bots) on any provider/model while
//! remaining 100% native and independent inside NB Code.
use crate::{Store, ThreadKind, new_id};
use anyhow::{Result, ensure};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_BOTS_PER_PROJECT: usize = 24;
const KEEP_BOT_FACTS: i64 = 20;
const KEEP_BOT_DIARY: i64 = 12;

pub const BOT_ROLES: &[&str] = &["manager", "terry", "director", "qa", "builder", "scout", "ops", "custom"];
pub const BOT_AVATARS: &[&str] = &["bot", "terry", "director", "sentinel", "spark", "ops"];
pub const BOT_MOODS: &[&str] = &["focused", "working", "satisfied", "alert", "paused"];

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS project_managers(
        project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
        thread_id TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        model TEXT NOT NULL,
        effort TEXT NOT NULL DEFAULT 'medium',
        auto_adopt INTEGER NOT NULL DEFAULT 1,
        enabled INTEGER NOT NULL DEFAULT 1,
        updated_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS project_managers_thread ON project_managers(thread_id);

    CREATE TABLE IF NOT EXISTS project_bots(
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        thread_id TEXT NOT NULL UNIQUE,
        name TEXT NOT NULL,
        role TEXT NOT NULL DEFAULT 'manager',
        avatar TEXT NOT NULL DEFAULT 'bot',
        mandate TEXT NOT NULL DEFAULT '',
        provider_id TEXT NOT NULL,
        model TEXT NOT NULL,
        effort TEXT NOT NULL DEFAULT 'medium',
        cadence_minutes INTEGER NOT NULL DEFAULT 0,
        auto_adopt INTEGER NOT NULL DEFAULT 0,
        enabled INTEGER NOT NULL DEFAULT 1,
        mood TEXT NOT NULL DEFAULT 'focused',
        last_checkin_at TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS project_bots_project ON project_bots(project_id, created_at);
    CREATE INDEX IF NOT EXISTS project_bots_thread ON project_bots(thread_id);

    CREATE TABLE IF NOT EXISTS bot_memory(
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        bot_id TEXT NOT NULL REFERENCES project_bots(id) ON DELETE CASCADE,
        kind TEXT NOT NULL,
        key TEXT NOT NULL DEFAULT '',
        content TEXT NOT NULL,
        mood TEXT NOT NULL DEFAULT 'focused',
        updated_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS bot_memory_bot ON bot_memory(bot_id, kind, updated_at DESC);

    CREATE TABLE IF NOT EXISTS bot_settings(
        bot_id TEXT PRIMARY KEY REFERENCES project_bots(id) ON DELETE CASCADE,
        fallback_provider_id TEXT NOT NULL DEFAULT '',
        fallback_model TEXT NOT NULL DEFAULT '',
        auto_rollover_percent INTEGER NOT NULL DEFAULT 65,
        react_on_error INTEGER NOT NULL DEFAULT 1,
        react_on_review INTEGER NOT NULL DEFAULT 1,
        last_event_at TEXT,
        updated_at TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS bot_routines(
        id TEXT PRIMARY KEY,
        bot_id TEXT NOT NULL REFERENCES project_bots(id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        prompt TEXT NOT NULL,
        interval_minutes INTEGER NOT NULL DEFAULT 60,
        enabled INTEGER NOT NULL DEFAULT 1,
        last_run_at TEXT,
        created_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS bot_routines_bot ON bot_routines(bot_id, created_at);

    CREATE TABLE IF NOT EXISTS bot_reminders(
        id TEXT PRIMARY KEY,
        bot_id TEXT NOT NULL REFERENCES project_bots(id) ON DELETE CASCADE,
        note TEXT NOT NULL,
        due_at TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'pending',
        created_at TEXT NOT NULL,
        fired_at TEXT
    );
    CREATE INDEX IF NOT EXISTS bot_reminders_due ON bot_reminders(status, due_at);
";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectManager {
    pub project_id: String,
    pub thread_id: String,
    pub provider_id: String,
    pub model: String,
    pub effort: String,
    pub auto_adopt: bool,
    pub enabled: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectBot {
    pub id: String,
    pub project_id: String,
    pub thread_id: String,
    pub name: String,
    pub role: String,
    pub avatar: String,
    pub mandate: String,
    pub provider_id: String,
    pub model: String,
    pub effort: String,
    pub cadence_minutes: i64,
    pub auto_adopt: bool,
    pub enabled: bool,
    pub mood: String,
    pub last_checkin_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotMemoryEntry {
    pub id: i64,
    pub bot_id: String,
    pub kind: String,
    pub key: String,
    pub content: String,
    pub mood: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotSettings {
    pub bot_id: String,
    pub fallback_provider_id: String,
    pub fallback_model: String,
    pub auto_rollover_percent: i64,
    pub react_on_error: bool,
    pub react_on_review: bool,
    pub last_event_at: Option<String>,
    pub updated_at: String,
}

impl BotSettings {
    pub fn default_for(bot_id: &str) -> Self {
        Self {
            bot_id: bot_id.to_string(),
            fallback_provider_id: String::new(),
            fallback_model: String::new(),
            auto_rollover_percent: 65,
            react_on_error: true,
            react_on_review: true,
            last_event_at: None,
            updated_at: Utc::now().to_rfc3339(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotRoutine {
    pub id: String,
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    pub interval_minutes: i64,
    pub enabled: bool,
    pub last_run_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotReminder {
    pub id: String,
    pub bot_id: String,
    pub note: String,
    pub due_at: String,
    pub status: String,
    pub created_at: String,
    pub fired_at: Option<String>,
}

impl From<&ProjectBot> for ProjectManager {
    fn from(b: &ProjectBot) -> Self {
        Self {
            project_id: b.project_id.clone(),
            thread_id: b.thread_id.clone(),
            provider_id: b.provider_id.clone(),
            model: b.model.clone(),
            effort: b.effort.clone(),
            auto_adopt: b.auto_adopt,
            enabled: b.enabled,
            updated_at: b.updated_at.clone(),
        }
    }
}

pub fn normalize_bot_role(raw: &str) -> String {
    let clean = raw.trim().to_ascii_lowercase();
    if BOT_ROLES.contains(&clean.as_str()) { clean } else { "custom".into() }
}

pub fn normalize_bot_avatar(raw: &str, role: &str) -> String {
    let clean = raw.trim().to_ascii_lowercase();
    if BOT_AVATARS.contains(&clean.as_str()) {
        return clean;
    }
    match role {
        "terry" => "terry".into(),
        "director" => "director".into(),
        "qa" => "sentinel".into(),
        "scout" => "spark".into(),
        "ops" | "builder" => "ops".into(),
        _ => "bot".into(),
    }
}

pub fn normalize_bot_mood(raw: &str) -> String {
    let clean = raw.trim().to_ascii_lowercase();
    if BOT_MOODS.contains(&clean.as_str()) { clean } else { "focused".into() }
}

fn map_manager(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectManager> {
    Ok(ProjectManager {
        project_id: r.get(0)?,
        thread_id: r.get(1)?,
        provider_id: r.get(2)?,
        model: r.get(3)?,
        effort: r.get(4)?,
        auto_adopt: r.get::<_, i64>(5)? != 0,
        enabled: r.get::<_, i64>(6)? != 0,
        updated_at: r.get(7)?,
    })
}

fn map_bot(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectBot> {
    Ok(ProjectBot {
        id: r.get(0)?,
        project_id: r.get(1)?,
        thread_id: r.get(2)?,
        name: r.get(3)?,
        role: r.get(4)?,
        avatar: r.get(5)?,
        mandate: r.get(6)?,
        provider_id: r.get(7)?,
        model: r.get(8)?,
        effort: r.get(9)?,
        cadence_minutes: r.get(10)?,
        auto_adopt: r.get::<_, i64>(11)? != 0,
        enabled: r.get::<_, i64>(12)? != 0,
        mood: r.get(13)?,
        last_checkin_at: r.get(14)?,
        created_at: r.get(15)?,
        updated_at: r.get(16)?,
    })
}

fn map_memory(r: &rusqlite::Row<'_>) -> rusqlite::Result<BotMemoryEntry> {
    Ok(BotMemoryEntry {
        id: r.get(0)?,
        bot_id: r.get(1)?,
        kind: r.get(2)?,
        key: r.get(3)?,
        content: r.get(4)?,
        mood: r.get(5)?,
        updated_at: r.get(6)?,
    })
}

fn map_settings(r: &rusqlite::Row<'_>) -> rusqlite::Result<BotSettings> {
    Ok(BotSettings {
        bot_id: r.get(0)?,
        fallback_provider_id: r.get(1)?,
        fallback_model: r.get(2)?,
        auto_rollover_percent: r.get(3)?,
        react_on_error: r.get::<_, i64>(4)? != 0,
        react_on_review: r.get::<_, i64>(5)? != 0,
        last_event_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

fn map_routine(r: &rusqlite::Row<'_>) -> rusqlite::Result<BotRoutine> {
    Ok(BotRoutine {
        id: r.get(0)?,
        bot_id: r.get(1)?,
        name: r.get(2)?,
        prompt: r.get(3)?,
        interval_minutes: r.get(4)?,
        enabled: r.get::<_, i64>(5)? != 0,
        last_run_at: r.get(6)?,
        created_at: r.get(7)?,
    })
}

fn map_reminder(r: &rusqlite::Row<'_>) -> rusqlite::Result<BotReminder> {
    Ok(BotReminder {
        id: r.get(0)?,
        bot_id: r.get(1)?,
        note: r.get(2)?,
        due_at: r.get(3)?,
        status: r.get(4)?,
        created_at: r.get(5)?,
        fired_at: r.get(6)?,
    })
}

const FIELDS: &str = "project_id,thread_id,provider_id,model,effort,auto_adopt,enabled,updated_at";
const BOT_FIELDS: &str = "id,project_id,thread_id,name,role,avatar,mandate,provider_id,model,effort,cadence_minutes,auto_adopt,enabled,mood,last_checkin_at,created_at,updated_at";

fn legacy_to_bot(m: &ProjectManager) -> ProjectBot {
    ProjectBot {
        id: format!("bot_mgr_{}", m.project_id),
        project_id: m.project_id.clone(),
        thread_id: m.thread_id.clone(),
        name: "Project Manager".into(),
        role: "manager".into(),
        avatar: "bot".into(),
        mandate: "Track every project thread against Vision & Tracker and Current Project Direction, unblock stalled work, and escalate only real owner decisions.".into(),
        provider_id: m.provider_id.clone(),
        model: m.model.clone(),
        effort: m.effort.clone(),
        cadence_minutes: 0,
        auto_adopt: m.auto_adopt,
        enabled: m.enabled,
        mood: if m.enabled { "focused".into() } else { "paused".into() },
        last_checkin_at: None,
        created_at: m.updated_at.clone(),
        updated_at: m.updated_at.clone(),
    }
}

impl Store {
    fn ensure_legacy_manager_migrated(&self, project_id: &str) -> Result<()> {
        let has_bot: bool =
            self.read_conn()
                .query_row("SELECT EXISTS(SELECT 1 FROM project_bots WHERE project_id=?1)", params![project_id], |r| r.get(0))?;
        if has_bot {
            return Ok(());
        }
        let legacy = self
            .read_conn()
            .query_row(&format!("SELECT {FIELDS} FROM project_managers WHERE project_id=?1"), params![project_id], map_manager)
            .optional()?;
        if let Some(m) = legacy {
            let bot = legacy_to_bot(&m);
            let _ = self.connection().execute(
                "INSERT OR IGNORE INTO project_bots
                 (id,project_id,thread_id,name,role,avatar,mandate,provider_id,model,effort,cadence_minutes,auto_adopt,enabled,mood,last_checkin_at,created_at,updated_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
                params![
                    bot.id,
                    bot.project_id,
                    bot.thread_id,
                    bot.name,
                    bot.role,
                    bot.avatar,
                    bot.mandate,
                    bot.provider_id,
                    bot.model,
                    bot.effort,
                    bot.cadence_minutes,
                    i64::from(bot.auto_adopt),
                    i64::from(bot.enabled),
                    bot.mood,
                    bot.last_checkin_at,
                    bot.created_at,
                    bot.updated_at,
                ],
            );
        }
        Ok(())
    }

    pub fn list_project_bots(&self, project_id: &str) -> Result<Vec<ProjectBot>> {
        self.ensure_legacy_manager_migrated(project_id)?;
        let db = self.read_conn();
        let mut stmt = db.prepare(&format!(
            "SELECT {BOT_FIELDS} FROM project_bots WHERE project_id=?1 ORDER BY (role != 'manager'), (auto_adopt = 0), created_at ASC, id ASC"
        ))?;
        let rows = stmt.query_map(params![project_id], map_bot)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Lists every bot across all non-archived projects (migrating any legacy project_managers first).
    pub fn list_all_bots(&self) -> Result<Vec<ProjectBot>> {
        let project_ids: Vec<String> = {
            let db = self.read_conn();
            let mut stmt = db.prepare("SELECT DISTINCT project_id FROM project_managers")?;
            stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for pid in project_ids {
            let _ = self.ensure_legacy_manager_migrated(&pid);
        }
        let db = self.read_conn();
        let mut stmt = db.prepare(&format!(
            "SELECT {BOT_FIELDS} FROM project_bots ORDER BY (role != 'terry'), (role != 'manager'), updated_at DESC, id ASC"
        ))?;
        let rows = stmt.query_map([], map_bot)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn project_bot(&self, bot_id: &str) -> Result<Option<ProjectBot>> {
        Ok(self
            .read_conn()
            .query_row(&format!("SELECT {BOT_FIELDS} FROM project_bots WHERE id=?1"), params![bot_id], map_bot)
            .optional()?)
    }

    pub fn project_bot_by_thread(&self, thread_id: &str) -> Result<Option<ProjectBot>> {
        if let Some(bot) = self
            .read_conn()
            .query_row(&format!("SELECT {BOT_FIELDS} FROM project_bots WHERE thread_id=?1"), params![thread_id], map_bot)
            .optional()?
        {
            return Ok(Some(bot));
        }
        if let Some(legacy) = self.project_manager_by_thread(thread_id)? {
            self.ensure_legacy_manager_migrated(&legacy.project_id)?;
            return Ok(self
                .read_conn()
                .query_row(&format!("SELECT {BOT_FIELDS} FROM project_bots WHERE thread_id=?1"), params![thread_id], map_bot)
                .optional()?
                .or_else(|| Some(legacy_to_bot(&legacy))));
        }
        Ok(None)
    }

    pub fn auto_adopt_bot(&self, project_id: &str) -> Result<Option<ProjectBot>> {
        let bots = self.list_project_bots(project_id)?;
        Ok(bots.into_iter().find(|b| b.enabled && b.auto_adopt))
    }

    pub fn save_project_bot(&self, bot: &ProjectBot) -> Result<ProjectBot> {
        ensure!(!bot.project_id.trim().is_empty(), "Missing project ID.");
        ensure!(!bot.thread_id.trim().is_empty(), "Missing bot thread ID.");
        let name = bot.name.trim();
        ensure!(!name.is_empty() && name.chars().count() <= 60, "Give this bot a name (1–60 characters).");
        ensure!(!bot.provider_id.trim().is_empty() && !bot.model.trim().is_empty(), "Choose a provider and model for this bot.");
        let mandate = bot.mandate.trim();
        ensure!(mandate.chars().count() <= 1200, "Keep the bot mandate under 1,200 characters.");
        ensure!(
            bot.cadence_minutes == 0 || (5..=1440).contains(&bot.cadence_minutes),
            "Heartbeat cadence must be Off (0) or between 5 and 1,440 minutes."
        );
        let role = normalize_bot_role(&bot.role);
        let avatar = normalize_bot_avatar(&bot.avatar, &role);
        let mood = if bot.enabled { normalize_bot_mood(&bot.mood) } else { "paused".into() };
        let effort = if bot.effort.trim().is_empty() { "medium".to_string() } else { bot.effort.trim().to_string() };
        let now = Utc::now().to_rfc3339();
        let id = if bot.id.trim().is_empty() { new_id("bot") } else { bot.id.trim().to_string() };
        let created_at = if bot.created_at.trim().is_empty() { now.clone() } else { bot.created_at.clone() };

        self.ensure_legacy_manager_migrated(&bot.project_id)?;
        let db = self.connection();
        let exists: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM project_bots WHERE id=?1)", params![id], |r| r.get(0))?;
        if !exists {
            let count: i64 =
                db.query_row("SELECT COUNT(*) FROM project_bots WHERE project_id=?1", params![bot.project_id], |r| r.get(0))?;
            ensure!((count as usize) < MAX_BOTS_PER_PROJECT, "This project already has {MAX_BOTS_PER_PROJECT} bots.");
        }
        db.execute(
            "INSERT INTO project_bots
             (id,project_id,thread_id,name,role,avatar,mandate,provider_id,model,effort,cadence_minutes,auto_adopt,enabled,mood,last_checkin_at,created_at,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)
             ON CONFLICT(id) DO UPDATE SET
               thread_id=excluded.thread_id,
               name=excluded.name,
               role=excluded.role,
               avatar=excluded.avatar,
               mandate=excluded.mandate,
               provider_id=excluded.provider_id,
               model=excluded.model,
               effort=excluded.effort,
               cadence_minutes=excluded.cadence_minutes,
               auto_adopt=excluded.auto_adopt,
               enabled=excluded.enabled,
               mood=excluded.mood,
               last_checkin_at=COALESCE(excluded.last_checkin_at, project_bots.last_checkin_at),
               updated_at=excluded.updated_at",
            params![
                id,
                bot.project_id,
                bot.thread_id,
                name,
                role,
                avatar,
                mandate,
                bot.provider_id.trim(),
                bot.model.trim(),
                effort,
                bot.cadence_minutes,
                i64::from(bot.auto_adopt),
                i64::from(bot.enabled),
                mood,
                bot.last_checkin_at,
                created_at,
                now,
            ],
        )?;

        // Keep legacy project_managers table synced for the primary manager bot or first bot.
        let legacy_tid: Option<String> =
            db.query_row("SELECT thread_id FROM project_managers WHERE project_id=?1", params![bot.project_id], |r| r.get(0)).optional()?;
        if legacy_tid.is_none() || legacy_tid.as_deref() == Some(bot.thread_id.as_str()) || role == "manager" {
            db.execute(
                "INSERT INTO project_managers(project_id,thread_id,provider_id,model,effort,auto_adopt,enabled,updated_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
                 ON CONFLICT(project_id) DO UPDATE SET
                   thread_id=excluded.thread_id,
                   provider_id=excluded.provider_id,
                   model=excluded.model,
                   effort=excluded.effort,
                   auto_adopt=excluded.auto_adopt,
                   enabled=excluded.enabled,
                   updated_at=excluded.updated_at",
                params![
                    bot.project_id,
                    bot.thread_id,
                    bot.provider_id.trim(),
                    bot.model.trim(),
                    effort,
                    i64::from(bot.auto_adopt),
                    i64::from(bot.enabled),
                    now,
                ],
            )?;
        }

        let saved = db.query_row(&format!("SELECT {BOT_FIELDS} FROM project_bots WHERE id=?1"), params![id], map_bot)?;
        Ok(saved)
    }

    /// Removes a bot registration and unlinks any threads it led without deleting user threads.
    pub fn delete_project_bot(&self, project_id: &str, bot_id: &str) -> Result<Option<ProjectBot>> {
        self.ensure_legacy_manager_migrated(project_id)?;
        let db = self.connection();
        let existing = db
            .query_row(
                &format!("SELECT {BOT_FIELDS} FROM project_bots WHERE id=?1 AND project_id=?2"),
                params![bot_id, project_id],
                map_bot,
            )
            .optional()?;
        let Some(bot) = existing else { return Ok(None) };
        db.execute("UPDATE threads SET led_by=NULL WHERE project_id=?1 AND led_by=?2", params![project_id, bot.thread_id])?;
        db.execute(
            "UPDATE threads SET status='archived' WHERE id=?1 AND project_id=?2 AND kind!='master'",
            params![bot.thread_id, project_id],
        )?;
        db.execute("DELETE FROM project_bots WHERE id=?1", params![bot.id])?;

        // Re-sync legacy project_managers pointer if the deleted bot was the legacy manager.
        let legacy_matches: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM project_managers WHERE project_id=?1 AND thread_id=?2)",
                params![project_id, bot.thread_id],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if legacy_matches {
            let next = db
                .query_row(
                    &format!(
                        "SELECT {BOT_FIELDS} FROM project_bots WHERE project_id=?1 ORDER BY (role != 'manager'), (auto_adopt = 0), created_at ASC LIMIT 1"
                    ),
                    params![project_id],
                    map_bot,
                )
                .optional()?;
            match next {
                Some(replacement) => {
                    db.execute(
                        "UPDATE project_managers SET thread_id=?2,provider_id=?3,model=?4,effort=?5,auto_adopt=?6,enabled=?7,updated_at=?8 WHERE project_id=?1",
                        params![
                            project_id,
                            replacement.thread_id,
                            replacement.provider_id,
                            replacement.model,
                            replacement.effort,
                            i64::from(replacement.auto_adopt),
                            i64::from(replacement.enabled),
                            Utc::now().to_rfc3339(),
                        ],
                    )?;
                }
                None => {
                    db.execute("DELETE FROM project_managers WHERE project_id=?1", params![project_id])?;
                }
            }
        }
        Ok(Some(bot))
    }

    pub fn remember_bot_fact(&self, bot_id: &str, key: &str, value: &str) -> Result<()> {
        let key = key.trim();
        let value = value.trim();
        ensure!(!key.is_empty() && key.chars().count() <= 80, "Fact key must be 1–80 characters.");
        ensure!(!value.is_empty() && value.chars().count() <= 500, "Fact value must be 1–500 characters.");
        let db = self.connection();
        let now = Utc::now().to_rfc3339();
        db.execute("DELETE FROM bot_memory WHERE bot_id=?1 AND kind='fact' AND key=?2", params![bot_id, key])?;
        db.execute(
            "INSERT INTO bot_memory(bot_id,kind,key,content,mood,updated_at) VALUES (?1,'fact',?2,?3,'focused',?4)",
            params![bot_id, key, value, now],
        )?;
        db.execute(
            "DELETE FROM bot_memory WHERE bot_id=?1 AND kind='fact' AND id NOT IN (SELECT id FROM bot_memory WHERE bot_id=?1 AND kind='fact' ORDER BY updated_at DESC, id DESC LIMIT ?2)",
            params![bot_id, KEEP_BOT_FACTS],
        )?;
        Ok(())
    }

    pub fn record_bot_reflection(&self, bot_id: &str, mood: &str, note: &str, mark_checkin: bool) -> Result<()> {
        let mood = normalize_bot_mood(mood);
        let note = note.trim();
        let now = Utc::now().to_rfc3339();
        let db = self.connection();
        if mark_checkin {
            db.execute("UPDATE project_bots SET mood=?2, last_checkin_at=?3, updated_at=?3 WHERE id=?1", params![bot_id, mood, now])?;
        } else {
            db.execute("UPDATE project_bots SET mood=?2, updated_at=?3 WHERE id=?1", params![bot_id, mood, now])?;
        }
        if !note.is_empty() {
            let clipped: String = note.chars().take(300).collect();
            db.execute(
                "INSERT INTO bot_memory(bot_id,kind,key,content,mood,updated_at) VALUES (?1,'diary','',?2,?3,?4)",
                params![bot_id, clipped, mood, now],
            )?;
            db.execute(
                "DELETE FROM bot_memory WHERE bot_id=?1 AND kind='diary' AND id NOT IN (SELECT id FROM bot_memory WHERE bot_id=?1 AND kind='diary' ORDER BY id DESC LIMIT ?2)",
                params![bot_id, KEEP_BOT_DIARY],
            )?;
        }
        Ok(())
    }

    pub fn bot_facts(&self, bot_id: &str) -> Result<Vec<BotMemoryEntry>> {
        let db = self.read_conn();
        let mut stmt = db.prepare(
            "SELECT id,bot_id,kind,key,content,mood,updated_at FROM bot_memory WHERE bot_id=?1 AND kind='fact' ORDER BY updated_at DESC, id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![bot_id, KEEP_BOT_FACTS], map_memory)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn bot_diary(&self, bot_id: &str, limit: i64) -> Result<Vec<BotMemoryEntry>> {
        let db = self.read_conn();
        let mut stmt = db.prepare(
            "SELECT id,bot_id,kind,key,content,mood,updated_at FROM bot_memory WHERE bot_id=?1 AND kind='diary' ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![bot_id, limit.clamp(1, KEEP_BOT_DIARY)], map_memory)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Returns all enabled bots with `cadence_minutes > 0` whose autonomous heartbeat is due at `now`.
    pub fn due_scheduled_bots(&self, now: DateTime<Utc>) -> Result<Vec<ProjectBot>> {
        let db = self.read_conn();
        let mut stmt = db.prepare(&format!("SELECT {BOT_FIELDS} FROM project_bots WHERE enabled=1 AND cadence_minutes > 0"))?;
        let bots = stmt.query_map([], map_bot)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(bots
            .into_iter()
            .filter(|b| {
                let reference = b
                    .last_checkin_at
                    .as_deref()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .or_else(|| DateTime::parse_from_rfc3339(&b.created_at).ok())
                    .map(|dt| dt.with_timezone(&Utc));
                match reference {
                    Some(prev) => now.signed_duration_since(prev) >= Duration::minutes(b.cadence_minutes),
                    None => true,
                }
            })
            .collect())
    }

    pub fn project_manager(&self, project_id: &str) -> Result<Option<ProjectManager>> {
        if let Some(bot) = self.list_project_bots(project_id)?.into_iter().next() {
            return Ok(Some(ProjectManager::from(&bot)));
        }
        Ok(self
            .read_conn()
            .query_row(&format!("SELECT {FIELDS} FROM project_managers WHERE project_id=?1"), params![project_id], map_manager)
            .optional()?)
    }

    pub fn project_manager_by_thread(&self, thread_id: &str) -> Result<Option<ProjectManager>> {
        if let Some(bot) = self
            .read_conn()
            .query_row(&format!("SELECT {BOT_FIELDS} FROM project_bots WHERE thread_id=?1"), params![thread_id], map_bot)
            .optional()?
        {
            return Ok(Some(ProjectManager::from(&bot)));
        }
        Ok(self
            .read_conn()
            .query_row(&format!("SELECT {FIELDS} FROM project_managers WHERE thread_id=?1"), params![thread_id], map_manager)
            .optional()?)
    }

    pub fn save_project_manager(&self, manager: &ProjectManager) -> Result<()> {
        ensure!(!manager.project_id.trim().is_empty(), "Missing project ID.");
        ensure!(!manager.thread_id.trim().is_empty(), "Missing manager thread ID.");
        ensure!(!manager.provider_id.trim().is_empty() && !manager.model.trim().is_empty(), "Choose a provider and model for the manager.");
        self.ensure_legacy_manager_migrated(&manager.project_id)?;
        let existing =
            self.list_project_bots(&manager.project_id)?.into_iter().find(|b| b.thread_id == manager.thread_id || b.role == "manager");
        let bot = match existing {
            Some(mut b) => {
                b.thread_id = manager.thread_id.clone();
                b.provider_id = manager.provider_id.clone();
                b.model = manager.model.clone();
                b.effort = manager.effort.clone();
                b.auto_adopt = manager.auto_adopt;
                b.enabled = manager.enabled;
                if b.enabled && b.mood == "paused" {
                    b.mood = "focused".into();
                } else if !b.enabled {
                    b.mood = "paused".into();
                }
                b
            }
            None => legacy_to_bot(manager),
        };
        let _ = self.save_project_bot(&bot)?;
        Ok(())
    }

    /// Adopts all active, unled, non-master, non-bot, non-stranger threads in `project_id` under `manager_thread_id`.
    /// Never steals threads already led by another leader, never touches Master, peer bot threads, or archived/outside threads.
    pub fn adopt_unled_project_threads(&self, project_id: &str, manager_thread_id: &str) -> Result<Vec<String>> {
        let Some(manager_thread) = self.get_thread(manager_thread_id)? else {
            anyhow::bail!("The bot thread no longer exists.");
        };
        ensure!(
            manager_thread.project_id == project_id && manager_thread.status != "archived",
            "The bot thread must belong to this project and stay active."
        );
        let bot_threads: HashSet<String> = self.list_project_bots(project_id)?.into_iter().map(|b| b.thread_id).collect();
        let candidates: Vec<String> = self
            .list_threads(project_id, false)?
            .into_iter()
            .filter(|t| {
                t.id != manager_thread_id
                    && !bot_threads.contains(&t.id)
                    && t.kind != ThreadKind::Master
                    && t.status != "archived"
                    && t.led_by.is_none()
                    && !self.quotes_strangers(&t.id)
            })
            .map(|t| t.id)
            .collect();
        let mut adopted = Vec::new();
        for tid in candidates {
            if self.set_leader(&tid, Some(manager_thread_id)).is_ok_and(|t| t.is_some()) {
                adopted.push(tid);
            }
        }
        Ok(adopted)
    }

    /// Assigns a single non-master, non-bot, non-stranger thread in `project_id` to a specific bot.
    pub fn assign_thread_to_bot(&self, project_id: &str, thread_id: &str, bot_id: &str) -> Result<ProjectBot> {
        let Some(bot) = self.project_bot(bot_id)? else {
            anyhow::bail!("That project bot no longer exists.");
        };
        ensure!(bot.project_id == project_id, "That bot belongs to another project.");
        let Some(thread) = self.get_thread(thread_id)? else {
            anyhow::bail!("That thread no longer exists.");
        };
        ensure!(thread.project_id == project_id && thread.status != "archived", "That thread is not active in this project.");
        ensure!(thread.kind != ThreadKind::Master, "A project Master cannot be placed under a bot.");
        ensure!(thread.id != bot.thread_id, "A bot cannot lead itself.");
        ensure!(self.project_bot_by_thread(&thread.id)?.is_none(), "Another bot cannot be nested under a peer bot.");
        ensure!(!self.quotes_strangers(&thread.id), "Threads with outside content cannot be assigned to a bot.");
        self.set_leader(&thread.id, Some(&bot.thread_id))?;
        Ok(bot)
    }

    pub fn bot_settings(&self, bot_id: &str) -> Result<BotSettings> {
        let found = self
            .read_conn()
            .query_row(
                "SELECT bot_id,fallback_provider_id,fallback_model,auto_rollover_percent,react_on_error,react_on_review,last_event_at,updated_at FROM bot_settings WHERE bot_id=?1",
                params![bot_id],
                map_settings,
            )
            .optional()?;
        Ok(found.unwrap_or_else(|| BotSettings::default_for(bot_id)))
    }

    pub fn save_bot_settings(&self, settings: &BotSettings) -> Result<BotSettings> {
        ensure!(!settings.bot_id.trim().is_empty(), "Missing bot ID.");
        let pct = if settings.auto_rollover_percent <= 0 { 0 } else { settings.auto_rollover_percent.clamp(40, 90) };
        let now = Utc::now().to_rfc3339();
        let db = self.connection();
        db.execute(
            "INSERT INTO bot_settings(bot_id,fallback_provider_id,fallback_model,auto_rollover_percent,react_on_error,react_on_review,last_event_at,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(bot_id) DO UPDATE SET
               fallback_provider_id=excluded.fallback_provider_id,
               fallback_model=excluded.fallback_model,
               auto_rollover_percent=excluded.auto_rollover_percent,
               react_on_error=excluded.react_on_error,
               react_on_review=excluded.react_on_review,
               last_event_at=COALESCE(excluded.last_event_at, bot_settings.last_event_at),
               updated_at=excluded.updated_at",
            params![
                settings.bot_id,
                settings.fallback_provider_id.trim(),
                settings.fallback_model.trim(),
                pct,
                i64::from(settings.react_on_error),
                i64::from(settings.react_on_review),
                settings.last_event_at,
                now,
            ],
        )?;
        drop(db);
        self.bot_settings(&settings.bot_id)
    }

    /// Atomically claims the reactive-event wakeup slot for `bot_id` if no event fired within
    /// `cooldown_mins`. Updates ONLY `last_event_at` so concurrent user settings edits are never clobbered.
    pub fn claim_bot_event_slot(&self, bot_id: &str, now: DateTime<Utc>, cooldown_mins: i64) -> Result<bool> {
        let db = self.connection();
        let now_str = now.to_rfc3339();
        let _ = db.execute(
            "INSERT OR IGNORE INTO bot_settings(bot_id,fallback_provider_id,fallback_model,auto_rollover_percent,react_on_error,react_on_review,last_event_at,updated_at)
             VALUES (?1,'','',65,1,1,NULL,?2)",
            params![bot_id, now_str],
        );
        let prev: Option<String> =
            db.query_row("SELECT last_event_at FROM bot_settings WHERE bot_id=?1", params![bot_id], |r| r.get(0)).optional()?.flatten();
        if let Some(prev_dt) = prev.as_deref().and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            && now.signed_duration_since(prev_dt.with_timezone(&Utc)) < Duration::minutes(cooldown_mins)
        {
            return Ok(false);
        }
        db.execute("UPDATE bot_settings SET last_event_at=?2 WHERE bot_id=?1", params![bot_id, now_str])?;
        Ok(true)
    }

    pub fn list_bot_routines(&self, bot_id: &str) -> Result<Vec<BotRoutine>> {
        let db = self.read_conn();
        let mut stmt = db.prepare(
            "SELECT id,bot_id,name,prompt,interval_minutes,enabled,last_run_at,created_at FROM bot_routines WHERE bot_id=?1 ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![bot_id], map_routine)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn add_bot_routine(&self, bot_id: &str, name: &str, prompt: &str, interval_minutes: i64) -> Result<BotRoutine> {
        let name = name.trim();
        let prompt = prompt.trim();
        ensure!(!name.is_empty() && name.chars().count() <= 80, "Routine name must be 1–80 characters.");
        ensure!(!prompt.is_empty() && prompt.chars().count() <= 1500, "Routine instructions must be 1–1,500 characters.");
        ensure!((5..=10080).contains(&interval_minutes), "Routine interval must be between 5 minutes and 7 days.");
        let db = self.connection();
        let count: i64 = db.query_row("SELECT COUNT(*) FROM bot_routines WHERE bot_id=?1", params![bot_id], |r| r.get(0))?;
        ensure!(count < 16, "Each bot can have up to 16 named routines.");
        let id = new_id("rtn");
        let now = Utc::now().to_rfc3339();
        db.execute(
            "INSERT INTO bot_routines(id,bot_id,name,prompt,interval_minutes,enabled,last_run_at,created_at) VALUES (?1,?2,?3,?4,?5,1,NULL,?6)",
            params![id, bot_id, name, prompt, interval_minutes, now],
        )?;
        let row = db.query_row(
            "SELECT id,bot_id,name,prompt,interval_minutes,enabled,last_run_at,created_at FROM bot_routines WHERE id=?1",
            params![id],
            map_routine,
        )?;
        Ok(row)
    }

    pub fn toggle_bot_routine(&self, bot_id: &str, routine_id: &str, enabled: bool) -> Result<bool> {
        let n = self
            .connection()
            .execute("UPDATE bot_routines SET enabled=?3 WHERE id=?1 AND bot_id=?2", params![routine_id, bot_id, i64::from(enabled)])?;
        Ok(n > 0)
    }

    pub fn delete_bot_routine(&self, bot_id: &str, routine_id: &str) -> Result<bool> {
        let n = self.connection().execute("DELETE FROM bot_routines WHERE id=?1 AND bot_id=?2", params![routine_id, bot_id])?;
        Ok(n > 0)
    }

    pub fn mark_bot_routine_ran(&self, routine_id: &str, now: DateTime<Utc>) -> Result<()> {
        self.connection().execute("UPDATE bot_routines SET last_run_at=?2 WHERE id=?1", params![routine_id, now.to_rfc3339()])?;
        Ok(())
    }

    pub fn due_bot_routines(&self, now: DateTime<Utc>) -> Result<Vec<(ProjectBot, BotRoutine)>> {
        let db = self.read_conn();
        let mut stmt = db.prepare(
            "SELECT r.id,r.bot_id,r.name,r.prompt,r.interval_minutes,r.enabled,r.last_run_at,r.created_at
             FROM bot_routines r JOIN project_bots b ON b.id = r.bot_id
             WHERE r.enabled=1 AND b.enabled=1",
        )?;
        let routines = stmt.query_map([], map_routine)?.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        drop(db);
        let mut out = Vec::new();
        for r in routines {
            let reference = r
                .last_run_at
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .or_else(|| DateTime::parse_from_rfc3339(&r.created_at).ok())
                .map(|dt| dt.with_timezone(&Utc));
            let is_due = match reference {
                Some(prev) => now.signed_duration_since(prev) >= Duration::minutes(r.interval_minutes),
                None => true,
            };
            if is_due && let Some(bot) = self.project_bot(&r.bot_id)? {
                out.push((bot, r));
            }
        }
        Ok(out)
    }

    pub fn list_bot_reminders(&self, bot_id: &str) -> Result<Vec<BotReminder>> {
        let db = self.read_conn();
        let mut stmt = db.prepare(
            "SELECT id,bot_id,note,due_at,status,created_at,fired_at FROM bot_reminders WHERE bot_id=?1 AND status='pending' ORDER BY due_at ASC LIMIT 24",
        )?;
        let rows = stmt.query_map(params![bot_id], map_reminder)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn add_bot_reminder(&self, bot_id: &str, note: &str, due_at: DateTime<Utc>) -> Result<BotReminder> {
        let note = note.trim();
        ensure!(!note.is_empty() && note.chars().count() <= 500, "Reminder note must be 1–500 characters.");
        let db = self.connection();
        let count: i64 =
            db.query_row("SELECT COUNT(*) FROM bot_reminders WHERE bot_id=?1 AND status='pending'", params![bot_id], |r| r.get(0))?;
        ensure!(count < 24, "Each bot can have up to 24 pending reminders.");
        let id = new_id("rem");
        let now = Utc::now().to_rfc3339();
        db.execute(
            "INSERT INTO bot_reminders(id,bot_id,note,due_at,status,created_at,fired_at) VALUES (?1,?2,?3,?4,'pending',?5,NULL)",
            params![id, bot_id, note, due_at.to_rfc3339(), now],
        )?;
        let row = db.query_row(
            "SELECT id,bot_id,note,due_at,status,created_at,fired_at FROM bot_reminders WHERE id=?1",
            params![id],
            map_reminder,
        )?;
        Ok(row)
    }

    pub fn cancel_bot_reminder(&self, bot_id: &str, reminder_id: &str) -> Result<bool> {
        let n = self.connection().execute(
            "UPDATE bot_reminders SET status='cancelled' WHERE id=?1 AND bot_id=?2 AND status='pending'",
            params![reminder_id, bot_id],
        )?;
        Ok(n > 0)
    }

    pub fn mark_bot_reminder_fired(&self, reminder_id: &str, now: DateTime<Utc>) -> Result<()> {
        self.connection()
            .execute("UPDATE bot_reminders SET status='fired', fired_at=?2 WHERE id=?1", params![reminder_id, now.to_rfc3339()])?;
        Ok(())
    }

    pub fn due_bot_reminders(&self, now: DateTime<Utc>) -> Result<Vec<(ProjectBot, BotReminder)>> {
        let db = self.read_conn();
        let mut stmt = db.prepare(
            "SELECT r.id,r.bot_id,r.note,r.due_at,r.status,r.created_at,r.fired_at
             FROM bot_reminders r JOIN project_bots b ON b.id = r.bot_id
             WHERE r.status='pending' AND b.enabled=1",
        )?;
        let reminders = stmt.query_map([], map_reminder)?.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        drop(db);
        let mut out = Vec::new();
        for rem in reminders {
            let is_due = DateTime::parse_from_rfc3339(&rem.due_at).map(|dt| dt.with_timezone(&Utc) <= now).unwrap_or(true);
            if is_due && let Some(bot) = self.project_bot(&rem.bot_id)? {
                out.push((bot, rem));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::{thread_in, thread_with};

    #[test]
    fn project_manager_saves_and_adopts_only_unled_same_project_threads() {
        let (store, master, _) = thread_with(&[("user", "Start")]);
        let p = master.project_id.clone();
        store.set_project_master(&p, Some(&master.id)).unwrap();
        let (mgr_thread, _) = thread_in(&store, &[]);
        let (loose_a, _) = thread_in(&store, &[]);
        let (loose_b, _) = thread_in(&store, &[]);
        let (already_led, _) = thread_in(&store, &[]);
        store.set_leader(&already_led.id, Some(&master.id)).unwrap();

        // Another project's thread must never be adopted.
        let mut other = store.get_project(&p).unwrap().unwrap();
        other.id = "proj_other".into();
        other.title = "Other".into();
        other.workspace_root = "/tmp/other-manager-test".into();
        let other = store.upsert_project(&other).unwrap();
        let other_thread = store.create_thread(&other.id, ThreadKind::Task, "Foreign".into(), None, None, None, None).unwrap();

        let mgr = ProjectManager {
            project_id: p.clone(),
            thread_id: mgr_thread.id.clone(),
            provider_id: "grok-cli".into(),
            model: "grok-4.7".into(),
            effort: "medium".into(),
            auto_adopt: true,
            enabled: true,
            updated_at: Utc::now().to_rfc3339(),
        };
        store.save_project_manager(&mgr).unwrap();
        assert_eq!(store.project_manager(&p).unwrap().unwrap().model, "grok-4.7");
        assert_eq!(store.project_manager_by_thread(&mgr_thread.id).unwrap().unwrap().project_id, p);

        let adopted = store.adopt_unled_project_threads(&p, &mgr_thread.id).unwrap();
        assert_eq!(adopted.len(), 2);
        assert!(adopted.contains(&loose_a.id) && adopted.contains(&loose_b.id));
        assert_eq!(store.get_thread(&already_led.id).unwrap().unwrap().led_by.as_deref(), Some(master.id.as_str()));
        assert_eq!(store.get_thread(&other_thread.id).unwrap().unwrap().led_by, None);
    }

    #[test]
    fn multiple_bots_per_project_do_not_adopt_each_other_and_keep_terry_memory_and_cadence() {
        let (store, master, _) = thread_with(&[("user", "Start")]);
        let p = master.project_id.clone();
        store.set_project_master(&p, Some(&master.id)).unwrap();
        let (mgr_t, _) = thread_in(&store, &[]);
        let (terry_t, _) = thread_in(&store, &[]);
        let (director_t, _) = thread_in(&store, &[]);
        let (worker_t, _) = thread_in(&store, &[]);

        let now = Utc::now();
        let old = (now - Duration::minutes(45)).to_rfc3339();

        let mgr = store
            .save_project_bot(&ProjectBot {
                id: String::new(),
                project_id: p.clone(),
                thread_id: mgr_t.id.clone(),
                name: "Project Manager".into(),
                role: "manager".into(),
                avatar: "bot".into(),
                mandate: "Coordinate all threads.".into(),
                provider_id: "antigravity".into(),
                model: "gemini-4-neon".into(),
                effort: "medium".into(),
                cadence_minutes: 30,
                auto_adopt: true,
                enabled: true,
                mood: "focused".into(),
                last_checkin_at: Some(old.clone()),
                created_at: old.clone(),
                updated_at: old.clone(),
            })
            .unwrap();

        let terry = store
            .save_project_bot(&ProjectBot {
                id: String::new(),
                project_id: p.clone(),
                thread_id: terry_t.id.clone(),
                name: "Terry".into(),
                role: "terry".into(),
                avatar: "terry".into(),
                mandate: "Watch cluster hosts, disk space, and quick local fixes.".into(),
                provider_id: "custom-terry".into(),
                model: "terry".into(),
                effort: "medium".into(),
                cadence_minutes: 60,
                auto_adopt: false,
                enabled: true,
                mood: "focused".into(),
                last_checkin_at: Some(old.clone()),
                created_at: old.clone(),
                updated_at: old.clone(),
            })
            .unwrap();

        let _director = store
            .save_project_bot(&ProjectBot {
                id: String::new(),
                project_id: p.clone(),
                thread_id: director_t.id.clone(),
                name: "Visual Director".into(),
                role: "director".into(),
                avatar: "director".into(),
                mandate: "Guard lighting, materials, and visual fidelity.".into(),
                provider_id: "muse".into(),
                model: "muse-wonder-1.0".into(),
                effort: "high".into(),
                cadence_minutes: 0,
                auto_adopt: false,
                enabled: true,
                mood: "focused".into(),
                last_checkin_at: None,
                created_at: old.clone(),
                updated_at: old.clone(),
            })
            .unwrap();

        let bots = store.list_project_bots(&p).unwrap();
        assert_eq!(bots.len(), 3);
        assert_eq!(bots[0].id, mgr.id);

        // Manager adopts only worker_t, NEVER peer bots Terry or Visual Director!
        let adopted = store.adopt_unled_project_threads(&p, &mgr_t.id).unwrap();
        assert_eq!(adopted, vec![worker_t.id.clone()]);
        assert_eq!(store.get_thread(&terry_t.id).unwrap().unwrap().led_by, None);
        assert_eq!(store.get_thread(&director_t.id).unwrap().unwrap().led_by, None);

        // Reassign worker_t to Terry cleanly; cannot nest Director under Terry.
        store.assign_thread_to_bot(&p, &worker_t.id, &terry.id).unwrap();
        assert_eq!(store.get_thread(&worker_t.id).unwrap().unwrap().led_by.as_deref(), Some(terry_t.id.as_str()));
        assert!(store.assign_thread_to_bot(&p, &director_t.id, &terry.id).is_err());

        // Terry-style memory facts & diary reflections persist and trim.
        store.remember_bot_fact(&terry.id, "gpu_host", "BLD RTX 3080 Ti").unwrap();
        store.record_bot_reflection(&terry.id, "satisfied", "Verified disk > 100GB across hosts", true).unwrap();
        assert_eq!(store.bot_facts(&terry.id).unwrap().len(), 1);
        assert_eq!(store.bot_diary(&terry.id, 5).unwrap()[0].mood, "satisfied");

        // Heartbeat schedule: mgr (30m cadence, 45m old) is due; terry (just checked in) and director (cadence=0) are not.
        let due = store.due_scheduled_bots(now).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, mgr.id);

        // Deleting Terry unlinks worker_t cleanly without deleting the thread or remaining bots.
        assert!(store.delete_project_bot(&p, &terry.id).unwrap().is_some());
        assert_eq!(store.get_thread(&worker_t.id).unwrap().unwrap().led_by, None);
        assert_eq!(store.list_project_bots(&p).unwrap().len(), 2);
    }
}
