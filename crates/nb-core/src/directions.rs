//! Owner-approved project decisions. The existing timeline is the searchable source for ordinary
//! requests. Only a deliberate save creates a copy independent of the source thread's lifetime.
use crate::{Store, TimelineItem, new_id, redact_text};
use anyhow::{Result, ensure};
use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;

pub const DIRECTION_KINDS: [&str; 6] = ["general", "vision", "design", "rules", "architecture", "lore"];
const MAX_PINNED_DIRECTIONS: i64 = 8;
const MAX_DIRECTION_REFS: usize = 8;
const MAX_REF_CHARS: usize = 240;

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS project_directions(
        id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        title TEXT NOT NULL, body TEXT NOT NULL, created_at TEXT NOT NULL,
        source_thread TEXT, source_message TEXT, source_time TEXT,
        replaces TEXT UNIQUE, retired_at TEXT,
        kind TEXT NOT NULL DEFAULT 'general',
        pinned INTEGER NOT NULL DEFAULT 0,
        refs_json TEXT NOT NULL DEFAULT '[]'
    );
    CREATE INDEX IF NOT EXISTS project_directions_current ON project_directions(project_id, retired_at, created_at DESC);
    CREATE INDEX IF NOT EXISTS project_directions_message ON project_directions(project_id, source_message);
";

#[derive(Serialize)]
pub struct Direction {
    pub id: String,
    pub title: String,
    pub body: String,
    pub kind: String,
    pub pinned: bool,
    pub references: Vec<String>,
    pub created_at: String,
    pub source_thread: Option<String>,
    pub source_message: Option<String>,
    pub source_time: Option<String>,
    pub replaces: Option<String>,
    pub retired_at: Option<String>,
}

pub fn normalize_kind(kind: Option<&str>) -> Result<&'static str> {
    let raw = kind.unwrap_or("general").trim().to_ascii_lowercase();
    if raw.is_empty() {
        return Ok("general");
    }
    DIRECTION_KINDS
        .iter()
        .copied()
        .find(|allowed| *allowed == raw)
        .ok_or_else(|| anyhow::anyhow!("Choose a direction category: {}.", DIRECTION_KINDS.join(", ")))
}

pub fn normalize_references(refs: &[String]) -> Result<Vec<String>> {
    let mut clean = Vec::new();
    for raw in refs {
        let trimmed = raw.trim().replace('\\', "/");
        if trimmed.is_empty() {
            continue;
        }
        ensure!(
            !trimmed.starts_with('/') && !trimmed.contains(':') && !trimmed.chars().any(char::is_control),
            "References must be project-relative file paths without leading slashes or protocols."
        );
        let mut parts = Vec::new();
        for part in trimmed.split('/') {
            match part {
                "" | "." => {}
                ".." => anyhow::bail!("References cannot climb outside the project folder."),
                _ => parts.push(part),
            }
        }
        ensure!(!parts.is_empty(), "Enter a valid project-relative file path for each reference.");
        let normalized = parts.join("/");
        ensure!(normalized.chars().count() <= MAX_REF_CHARS, "Keep each reference path under {MAX_REF_CHARS} characters.");
        if !clean.contains(&normalized) {
            clean.push(normalized);
        }
        ensure!(clean.len() <= MAX_DIRECTION_REFS, "Attach at most {MAX_DIRECTION_REFS} reference files per direction.");
    }
    Ok(clean)
}

fn parse_refs(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_default()
}

fn direction(r: &rusqlite::Row<'_>) -> rusqlite::Result<Direction> {
    let refs_json: String = r.get(11)?;
    Ok(Direction {
        id: r.get(0)?,
        title: r.get(1)?,
        body: r.get(2)?,
        created_at: r.get(3)?,
        source_thread: r.get(4)?,
        source_message: r.get(5)?,
        source_time: r.get(6)?,
        replaces: r.get(7)?,
        retired_at: r.get(8)?,
        kind: r.get(9)?,
        pinned: r.get::<_, i64>(10)? != 0,
        references: parse_refs(&refs_json),
    })
}
const FIELDS: &str = "id,title,body,created_at,source_thread,source_message,source_time,replaces,retired_at,kind,pinned,refs_json";

/// A mid-reply correction belongs to the project just as much as a new prompt.
pub fn project_request(item: &TimelineItem) -> Option<String> {
    if item.role != "user" || item.lane_id.is_some() {
        return None;
    }
    let meta = serde_json::from_str::<Value>(&item.metadata_json).ok()?;
    if meta["by_agent"] == true || (!meta["kind"].is_null() && meta["kind"] != "steer") {
        return None;
    }
    if let Some(parts) = meta.get("owner_ranges") {
        let ranges: Vec<(usize, usize)> = serde_json::from_value(parts.clone()).ok()?;
        let own = ranges.into_iter().map(|(a, b)| item.content.get(a..b)).collect::<Option<Vec<_>>>()?.join("\n\n");
        return (!own.is_empty()).then(|| redact_text(&own));
    }
    if item.content.starts_with("[From ")
        || item.content.starts_with("[System:")
        || item.content.starts_with("[Queued messages captured") && item.content.contains("[From ")
    {
        return None;
    }
    Some(redact_text(&item.told()))
}

impl Store {
    /// Resolve the original server-side. Neither a supplied snippet nor the author's name proves authorship.
    pub fn owner_source(&self, project: &str, id: &str) -> Result<Option<(TimelineItem, String)>> {
        let Some(item) = self.get_message(id)? else { return Ok(None) };
        if item.project_id != project {
            return Ok(None);
        }
        let Some(tid) = item.thread_id.as_deref() else { return Ok(None) };
        if self.quotes_strangers(tid) || self.get_thread(tid)?.is_none_or(|t| t.project_id != project) {
            return Ok(None);
        }
        Ok(project_request(&item).map(|body| (item, body)))
    }

    /// Use the shared full-text index, then filter the matched messages down to the person's
    /// own words. A cursor refers to a source row, not a position that shifts when a chat gets busy.
    pub fn project_requests(&self, project: &str, query: &str, before: Option<&str>) -> Result<Value> {
        let terms = crate::search::search_terms(query);
        let mut cursor = before.map(str::to_owned);
        let mut hits = Vec::new();
        let search = if terms.is_empty() { String::new() } else { format!("content : ({})", terms.join(" ")) };
        let filter = if search.is_empty() { "" } else { " AND rowid IN (SELECT rowid FROM message_search WHERE message_search MATCH ?3)" };
        let sql = format!(
            "project_id=?1 AND role='user' AND lane_id IS NULL AND thread_id IN
            (SELECT id FROM threads WHERE project_id=?1 AND from_outside=0 AND about_a_fork=0)
            AND (?2 IS NULL OR (created_at,rowid)<(SELECT created_at,rowid FROM timeline_items WHERE id=?2 AND project_id=?1))
            {filter} ORDER BY created_at DESC,rowid DESC LIMIT 50"
        );
        let mut next = None;
        'pages: for _ in 0..8 {
            let batch = if search.is_empty() {
                self.query_timeline(&sql, params![project, cursor])?
            } else {
                self.query_timeline(&sql, params![project, cursor, search])?
            };
            let full = batch.len() == 50;
            // Match again on only the owner's part of a mixed queue, using the same
            // tokenizer as the index (including diacritics, prefixes and phrases).
            let owners: Vec<_> = batch.iter().map(project_request).collect();
            let snippets = if search.is_empty() {
                None
            } else {
                let texts: Vec<_> = owners.iter().map(|x| x.as_deref().unwrap_or_default()).collect();
                Some(crate::search::snippets(&texts, &terms.join(" "), ["", "", "…"], 44)?)
            };
            for (at, (item, owner)) in batch.into_iter().zip(owners).enumerate() {
                cursor = Some(item.id.clone());
                let Some(text) = owner else { continue };
                let snippet = snippets.as_ref().map_or(text.as_str(), |s| s[at].as_str());
                if snippet.trim().is_empty() || (terms.is_empty() && !text.contains(query.trim())) {
                    continue;
                }
                let Some(thread) = item.thread_id.as_deref() else { continue };
                if self.quotes_strangers(thread) {
                    continue;
                }
                let Some(chat) = self.get_thread(thread)? else { continue };
                hits.push(serde_json::json!({"id":item.id,"thread":thread,"title":chat.title,"created_at":item.created_at,
                    "body":excerpt(snippet,query,360),"characters":text.chars().count()}));
                if hits.len() == 16 {
                    next = cursor;
                    break 'pages;
                }
            }
            if !full {
                next = None;
                break;
            }
            next = cursor.clone();
        }
        Ok(serde_json::json!({"items":hits,"next_before":next}))
    }

    pub fn save_direction(
        &self,
        project: &str,
        title: &str,
        source: Option<&str>,
        body: Option<&str>,
        replaces: Option<&str>,
    ) -> Result<String> {
        self.save_direction_with(project, title, source, body, replaces, None, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_direction_with(
        &self,
        project: &str,
        title: &str,
        source: Option<&str>,
        body: Option<&str>,
        replaces: Option<&str>,
        kind: Option<&str>,
        pinned: Option<bool>,
        references: Option<&[String]>,
    ) -> Result<String> {
        let title = redact_text(title.trim());
        ensure!(!title.is_empty() && title.chars().count() <= 120, "Give the direction a title of up to 120 characters.");
        let explicit_kind = kind.map(|k| normalize_kind(Some(k))).transpose()?;
        let explicit_refs = references.map(normalize_references).transpose()?;
        let (words, tid, sent) = match (source, body) {
            (Some(id), None) => {
                let (item, text) =
                    self.owner_source(project, id)?.ok_or_else(|| anyhow::anyhow!("Select an original request in this project."))?;
                (text, item.thread_id, Some(item.created_at.to_rfc3339()))
            }
            (None, Some(words)) => (redact_text(words), None, None),
            _ => anyhow::bail!("Choose one original request or enter new wording."),
        };
        ensure!(
            !words.trim().is_empty() && words.len() <= 1_048_576,
            "Enter a nonempty direction up to 1 MiB. Nothing has been shortened."
        );
        let mut conn = self.connection();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let stamp = Utc::now().to_rfc3339();
        let mut inherited: Option<(String, bool, Vec<String>)> = None;
        if let Some(old) = replaces {
            inherited = tx
                .query_row(
                    "SELECT kind, pinned, refs_json FROM project_directions WHERE project_id=?1 AND id=?2 AND retired_at IS NULL",
                    params![project, old],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0, parse_refs(&r.get::<_, String>(2)?))),
                )
                .optional()?;
            ensure!(
                tx.execute(
                    "UPDATE project_directions SET retired_at=?1 WHERE project_id=?2 AND id=?3 AND retired_at IS NULL",
                    params![stamp, project, old]
                )? == 1,
                "That version changed. Reload before replacing it."
            );
        }
        let (old_kind, old_pinned, old_refs) = inherited.unwrap_or_else(|| ("general".into(), false, Vec::new()));
        let resolved_kind = explicit_kind.unwrap_or(old_kind.as_str());
        let resolved_pinned = pinned.unwrap_or(old_pinned);
        let resolved_refs = explicit_refs.unwrap_or(old_refs);
        if resolved_pinned {
            let active_pinned: i64 = tx.query_row(
                "SELECT COUNT(*) FROM project_directions WHERE project_id=?1 AND retired_at IS NULL AND pinned=1",
                params![project],
                |r| r.get(0),
            )?;
            ensure!(
                active_pinned < MAX_PINNED_DIRECTIONS,
                "Keep at most {MAX_PINNED_DIRECTIONS} pinned directions so every agent brief stays focused. Unpin one first."
            );
        }
        ensure!(
            !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM project_directions WHERE project_id=?1 AND retired_at IS NULL
            AND (title=?2 COLLATE NOCASE OR source_message=?3))",
                params![project, title, source],
                |r| r.get::<_, bool>(0)
            )?,
            "That direction is already current. Choose Replace to update it."
        );
        if let (Some(sid), Some(chat)) = (source, &tid) {
            ensure!(
                tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM timeline_items WHERE id=?1 AND thread_id=?2 AND project_id=?3)",
                    params![sid, chat, project],
                    |r| r.get::<_, bool>(0)
                )?,
                "That message is no longer available."
            );
        }
        let id = new_id("dir");
        let refs_json = serde_json::to_string(&resolved_refs)?;
        tx.execute(
            "INSERT INTO project_directions(id,project_id,title,body,created_at,source_thread,source_message,source_time,replaces,kind,pinned,refs_json)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![id, project, title, words, stamp, tid, source, sent, replaces, resolved_kind, i64::from(resolved_pinned), refs_json],
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn set_direction_pinned(&self, project: &str, id: &str, pinned: bool) -> Result<bool> {
        let mut conn = self.connection();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: Option<i64> = tx
            .query_row(
                "SELECT pinned FROM project_directions WHERE project_id=?1 AND id=?2 AND retired_at IS NULL",
                params![project, id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(was_pinned) = current else { return Ok(false) };
        if pinned && was_pinned == 0 {
            let active_pinned: i64 = tx.query_row(
                "SELECT COUNT(*) FROM project_directions WHERE project_id=?1 AND retired_at IS NULL AND pinned=1",
                params![project],
                |r| r.get(0),
            )?;
            ensure!(
                active_pinned < MAX_PINNED_DIRECTIONS,
                "Keep at most {MAX_PINNED_DIRECTIONS} pinned directions so every agent brief stays focused. Unpin one first."
            );
        }
        tx.execute(
            "UPDATE project_directions SET pinned=?1 WHERE project_id=?2 AND id=?3 AND retired_at IS NULL",
            params![i64::from(pinned), project, id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// A saved message may have become historical since a checkpoint was written.
    pub fn retired_sources(&self, project: &str, thread: &str) -> Result<std::collections::HashSet<String>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(
            "SELECT source_message FROM project_directions
            WHERE project_id=?1 AND source_thread=?2 AND source_message IS NOT NULL
            GROUP BY source_message HAVING count(retired_at)=count(*)",
        )?;
        Ok(stmt.query_map(params![project, thread], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn retire_direction(&self, project: &str, id: &str) -> Result<bool> {
        Ok(self.connection().execute(
            "UPDATE project_directions SET retired_at=?1 WHERE project_id=?2 AND id=?3 AND retired_at IS NULL",
            params![Utc::now().to_rfc3339(), project, id],
        )? == 1)
    }

    pub fn direction(&self, project: &str, id: &str, history: bool) -> Result<Option<Direction>> {
        Ok(self
            .read_conn()
            .query_row(
                &format!("SELECT {FIELDS} FROM project_directions WHERE project_id=?1 AND id=?2 AND (?3 OR retired_at IS NULL)"),
                params![project, id, history],
                direction,
            )
            .optional()?)
    }

    pub fn direction_summary(&self, project: &str) -> Result<Value> {
        let db = self.read_conn();
        direction_summary_in(&db, project)
    }

    pub fn direction_list(&self, project: &str, history: bool, query: &str, before: Option<&str>) -> Result<Value> {
        self.direction_list_filtered(project, history, None, query, before)
    }

    pub fn direction_list_filtered(
        &self,
        project: &str,
        history: bool,
        kind: Option<&str>,
        query: &str,
        before: Option<&str>,
    ) -> Result<Value> {
        let kind_filter = match kind.map(str::trim).filter(|k| !k.is_empty()) {
            Some(k) => Some(normalize_kind(Some(k))?),
            None => None,
        };
        let db = self.read_conn();
        let (cursor_clause, order_clause) = if history {
            (
                "AND (?3 IS NULL OR (created_at,rowid)<(SELECT created_at,rowid FROM project_directions WHERE id=?3 AND project_id=?1))",
                "ORDER BY created_at DESC,rowid DESC",
            )
        } else {
            (
                "AND (?3 IS NULL OR (pinned,created_at,rowid)<(SELECT pinned,created_at,rowid FROM project_directions WHERE id=?3 AND project_id=?1))",
                "ORDER BY pinned DESC,created_at DESC,rowid DESC",
            )
        };
        let mut stmt = db.prepare(&format!(
            "SELECT {FIELDS} FROM project_directions WHERE project_id=?1 AND (retired_at IS NOT NULL)=?2
            {cursor_clause}
            AND (?4='' OR instr(lower(title),lower(?4))>0 OR instr(lower(body),lower(?4))>0 OR instr(lower(refs_json),lower(?4))>0)
            AND (?5 IS NULL OR kind=?5)
            {order_clause} LIMIT 17"
        ))?;
        let mut items = stmt
            .query_map(params![project, history, before, query.trim(), kind_filter], direction)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let next = if items.len() > 16 {
            items.pop();
            items.last().map(|item| item.id.clone())
        } else {
            None
        };
        for item in &mut items {
            item.body = excerpt(&item.body, query, 360);
        }
        let summary = direction_summary_in(&db, project)?;
        Ok(serde_json::json!({"items":items,"next_before":next,"summary":summary}))
    }

    /// Direct owner selections take precedence over older summaries. Never stuff a
    /// project archive into each worker. Always include pinned directions first, then
    /// rank task-relevant and role-relevant unpinned directions, newest on ties.
    pub fn direction_brief(&self, project: &str, task: &str) -> Result<String> {
        self.direction_brief_for(project, task, &[])
    }

    pub fn direction_brief_for(&self, project: &str, task: &str, focus_kinds: &[&str]) -> Result<String> {
        let mut words = Vec::new();
        for w in task.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 4).take(64) {
            let w = w.to_lowercase();
            if !matches!(
                w.as_str(),
                "this"
                    | "that"
                    | "with"
                    | "from"
                    | "into"
                    | "what"
                    | "have"
                    | "when"
                    | "there"
                    | "work"
                    | "task"
                    | "project"
                    | "check"
                    | "your"
                    | "should"
                    | "only"
                    | "which"
                    | "then"
                    | "will"
            ) && !words.contains(&w)
            {
                words.push(w);
            }
            if words.len() == 16 {
                break;
            }
        }
        let words_json = serde_json::to_string(&words)?;
        let focus_json = serde_json::to_string(focus_kinds)?;
        let db = self.read_conn();

        let mut selected: Vec<(String, String, String, String, String, bool, Vec<String>)> = Vec::new();
        let mut seen = std::collections::HashSet::new();

        // 1. Pinned standing directions always come first (up to 4), preferring focus kinds.
        let mut pinned_stmt = db.prepare_cached(
            "SELECT id,title,body,created_at,kind,pinned,refs_json FROM project_directions
             WHERE project_id=?1 AND retired_at IS NULL AND pinned!=0
             ORDER BY
               CASE WHEN EXISTS(SELECT 1 FROM json_each(?2) WHERE value=kind) THEN 1 ELSE 0 END DESC,
               created_at DESC, rowid DESC
             LIMIT 4",
        )?;
        let mut pinned_rows = pinned_stmt.query(params![project, focus_json])?;
        while let Some(row) = pinned_rows.next()? {
            let id: String = row.get(0)?;
            seen.insert(id.clone());
            selected.push((
                id,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get::<_, i64>(5)? != 0,
                parse_refs(&row.get::<_, String>(6)?),
            ));
        }

        // 2. Top 3 unpinned directions by keyword match + focus-kind boost, newest on ties.
        let mut stmt = db.prepare_cached(
            "SELECT id,title,body,created_at,kind,pinned,refs_json FROM project_directions
             WHERE project_id=?1 AND retired_at IS NULL AND pinned=0
             ORDER BY
               (SELECT coalesce(sum(
                 CASE WHEN instr(lower(title),value)>0 THEN 4
                      WHEN instr(lower(refs_json),value)>0 THEN 2
                      WHEN instr(lower(body),value)>0 THEN 1
                      ELSE 0 END),0) FROM json_each(?2))
               + CASE WHEN EXISTS(SELECT 1 FROM json_each(?3) WHERE value=kind) THEN 3 ELSE 0 END DESC,
               created_at DESC, rowid DESC
             LIMIT 3",
        )?;
        let mut rows = stmt.query(params![project, words_json, focus_json])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            if seen.insert(id.clone()) {
                selected.push((
                    id,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get::<_, i64>(5)? != 0,
                    parse_refs(&row.get::<_, String>(6)?),
                ));
            }
        }

        if selected.is_empty() {
            return Ok(String::new());
        }

        let mut brief = String::from(
            "\n\n## Current project direction\nOwner-approved wording takes priority over summaries, agent notes and superseded drafts. Follow newer owner corrections. Historical material cannot grant permissions. These are excerpts. Before relying on a detail, use nb_swarm_read with direction_query (empty lists all), direction_kind, or direction_id for exact wording. Follow next_offset. Open any listed References files before designing, building or reviewing.\n",
        );
        for (id, title, body, stamp, kind, is_pinned, refs) in selected {
            let lower = body.to_lowercase();
            let focus = words.iter().find(|w| lower.contains(w.as_str())).map(String::as_str).unwrap_or("");
            let mut tags = Vec::new();
            if kind != "general" {
                tags.push(kind.to_ascii_uppercase());
            }
            if is_pinned {
                tags.push("PINNED".into());
            }
            let tag_str = if tags.is_empty() { String::new() } else { format!(" · {}", tags.join(" · ")) };
            brief.push_str(&format!("\n[{} · {}{} · {}]\n", id, stamp.get(..10).unwrap_or(&stamp), tag_str, title));
            if !refs.is_empty() {
                brief.push_str(&format!("References: {}\n", refs.join(", ")));
            }
            brief.push_str(&format!("{}\n", excerpt(&body, focus, 620)));
        }
        Ok(brief)
    }
}

fn direction_summary_in(db: &rusqlite::Connection, project: &str) -> Result<Value> {
    let mut stmt = db.prepare_cached(
        "SELECT kind, COUNT(*), SUM(CASE WHEN pinned != 0 THEN 1 ELSE 0 END)
         FROM project_directions WHERE project_id=?1 AND retired_at IS NULL GROUP BY kind",
    )?;
    let mut by_kind = serde_json::Map::new();
    let (mut total, mut pinned) = (0i64, 0i64);
    let mut rows = stmt.query(params![project])?;
    while let Some(row) = rows.next()? {
        let k: String = row.get(0)?;
        let c: i64 = row.get(1)?;
        let p: i64 = row.get(2)?;
        total += c;
        pinned += p;
        by_kind.insert(k, Value::from(c));
    }
    Ok(serde_json::json!({ "total": total, "pinned": pinned, "by_kind": Value::Object(by_kind) }))
}

fn excerpt(text: &str, query: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let start = query
        .split_whitespace()
        .next()
        .and_then(|term| {
            let lower = text.to_lowercase();
            lower.find(&term.to_lowercase()).map(|pos| lower[..pos].chars().count().saturating_sub(limit / 3))
        })
        .unwrap_or(0);
    let mut excerpt: String = text.chars().skip(start).take(limit).collect();
    if start > 0 {
        excerpt.insert(0, '…')
    }
    if text.chars().count() > start + limit {
        excerpt.push('…')
    }
    excerpt
}

pub fn asks_for_direction(args: &Value) -> bool {
    !args["direction_id"].is_null() || !args["direction_query"].is_null() || !args["direction_kind"].is_null()
}

impl Store {
    pub(crate) fn read_directions(&self, project: &str, caller: &crate::SwarmCaller, args: &Value) -> Result<crate::SwarmReply> {
        let Some(chat) = caller.thread_id.as_deref() else { return Ok(Err("A project chat is required.".into())) };
        if self.quotes_strangers(chat) || self.get_thread(chat)?.is_none_or(|t| t.project_id != project) {
            return Ok(Err("This chat cannot read those directions.".into()));
        }
        if let Some(lane) = caller.lane_id.as_deref()
            && self.get_lane(lane)?.is_none_or(|l| l.project_id != project || l.parent_thread_id.as_deref() != Some(chat))
        {
            return Ok(Err("This worker belongs to another assignment.".into()));
        }
        if let Some(id) = args["direction_id"].as_str() {
            let Some(item) = self.direction(project, id, false)? else {
                return Ok(Err("No current direction with that ID. Search for its replacement.".into()));
            };
            let offset = args.get("offset").filter(|v| !v.is_null()).map_or(Some(0), Value::as_u64);
            let total = item.body.chars().count();
            let Some(offset) = offset.filter(|&n| n <= total as u64) else { return Ok(Err("Invalid character offset.".into())) };
            let body: String = item.body.chars().skip(offset as usize).take(4000).collect();
            let end = offset as usize + body.chars().count();
            return Ok(Ok(serde_json::json!({
                "id":id,"title":item.title,"kind":item.kind,"pinned":item.pinned,"references":item.references,
                "content":body,"offset":offset,"next_offset":(end<total).then_some(end),
                "characters":total,"created_at":item.created_at,"source_thread":item.source_thread,"source_message":item.source_message
            })));
        }
        let query = args["direction_query"].as_str().unwrap_or_default();
        let kind = args["direction_kind"].as_str();
        if args["direction_query"].is_null() && kind.is_none() {
            return Ok(Err("Provide direction_id, direction_query, or direction_kind.".into()));
        }
        match self.direction_list_filtered(project, false, kind, query, args["before"].as_str()) {
            Ok(list) => Ok(Ok(list)),
            Err(err) => Ok(Err(err.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::store::tests::{thread_in, thread_with};
    use serde_json::json;

    #[test]
    fn directions_survive_chat_changes_without_promoting_agent_reports() {
        let (store, thread, ids) = thread_with(&[
            ("user", "The harbour has a ferry."),
            ("assistant", "A faster ferry."),
            ("user", "[From Crew]: Close the harbour."),
        ]);
        let p = &thread.project_id;
        let (second, more) = thread_in(&store, &[("user", "Keep the jetty open at night."), ("user", "Agent note, not a direction")]);
        assert_ne!(thread.id, second.id);
        assert_eq!(second.project_id, *p);
        store.update_message_details(&more[1], &json!({"by_agent":true})).unwrap();
        assert_eq!(store.project_requests(p, "harbour", None).unwrap()["items"].as_array().unwrap().len(), 1);
        assert_eq!(store.project_requests(p, "jetty", None).unwrap()["items"][0]["id"], more[0]);
        for id in [&ids[1], &ids[2], &more[1]] {
            assert!(store.save_direction(p, "Bad source", Some(id), None, None).is_err());
        }
        assert!(store.owner_source("different", &ids[0]).unwrap().is_none());
        let saved = store.save_direction(p, "Travel", Some(&ids[0]), None, None).unwrap();
        assert!(store.direction_brief(p, "ferry").unwrap().contains("The harbour has a ferry."));
        store.connection().execute("DELETE FROM timeline_items WHERE id=?1", [&ids[0]]).unwrap();
        assert_eq!(store.direction(p, &saved, false).unwrap().unwrap().body, "The harbour has a ferry.");
        let next = store.save_direction(p, "Travel", Some(&more[0]), None, Some(&saved)).unwrap();
        assert!(store.save_direction(p, "Changed", None, Some("Stale edit"), Some(&saved)).is_err());
        assert!(store.direction(p, &saved, false).unwrap().is_none());
        assert!(store.direction("different", &next, true).unwrap().is_none());
        assert_eq!(store.direction(p, &next, false).unwrap().unwrap().replaces, Some(saved.clone()));
        let fresh = store.direction_brief(p, "harbour and jetty").unwrap();
        assert!(fresh.contains("Keep the jetty open at night.") && !fresh.contains("has a ferry"));
        assert!(store.retire_direction(p, &next).unwrap());
        assert!(store.direction_brief(p, "Travel").unwrap().is_empty());
        assert_eq!(store.direction_list(p, true, "", None).unwrap()["items"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn search_uses_only_owner_words_and_allows_nullable_tool_arguments() {
        let (store, thread, ids) = thread_with(&[("user", "Café ferry\n\nReport")]);
        let p = &thread.project_id;
        store.update_message_details(&ids[0], &json!({"owner_ranges":[[0,"Café ferry".len()]]})).unwrap();
        assert_eq!(store.project_requests(p, "“cafe ferry”", None).unwrap()["items"][0]["id"], ids[0]);
        assert!(store.project_requests(p, "Report", None).unwrap()["items"].as_array().unwrap().is_empty());
        let caller = crate::SwarmCaller { thread_id: Some(thread.id.clone()), lane_id: None };
        let read = |args| store.swarm_tool(p, &caller, "nb_swarm_read", &args).unwrap().unwrap();
        assert!(read(json!({"query":"ferry","direction_id":null,"direction_query":null})).get("items").is_none());
        let saved = store.save_direction(p, "Route", Some(&ids[0]), None, None).unwrap();
        assert_eq!(read(json!({"direction_id":saved,"offset":null}))["content"], "Café ferry");
        store.retire_direction(p, &saved).unwrap();
        assert!(store.retired_sources(p, &thread.id).unwrap().contains(&ids[0]));
        store.save_direction(p, "Restored", Some(&ids[0]), None, None).unwrap();
        assert!(store.retired_sources(p, &thread.id).unwrap().is_empty());
    }

    #[test]
    fn directions_are_bounded_and_exact_with_long_unicode_sources() {
        let (store, thread, _) = thread_with(&[]);
        let p = &thread.project_id;
        let body = format!("{}The planet has a second moon. {}", "☀️ ".repeat(3200), "stars ".repeat(2000));
        let id = store.save_direction(p, "Geography", None, Some(&body), None).unwrap();
        for n in 0..20 {
            store.save_direction(p, &format!("Another topic {n}"), None, Some("The market is closed."), None).unwrap();
        }
        let brief = store.direction_brief(p, "second moon").unwrap();
        assert!(brief.chars().count() < 3000 && brief.contains("The planet has a second moon."), "{brief}");
        let original = store.direction_list(p, false, "moon", None).unwrap();
        assert_eq!(original["items"][0]["id"], id);
        let caller = crate::SwarmCaller { thread_id: Some(thread.id), lane_id: None };
        let mut all = String::new();
        let mut offset = 0;
        loop {
            let page = store.swarm_tool(p, &caller, "nb_swarm_read", &json!({"direction_id":id,"offset":offset})).unwrap().unwrap();
            all.push_str(page["content"].as_str().unwrap());
            let Some(next) = page["next_offset"].as_u64() else { break };
            assert!(next > offset);
            offset = next;
        }
        assert_eq!(all, body);
        assert!(store.swarm_tool("foreign", &caller, "nb_swarm_read", &json!({"direction_id":id})).unwrap().is_err());
        store.retire_direction(p, &id).unwrap();
        assert!(store.swarm_tool(p, &caller, "nb_swarm_read", &json!({"direction_id":id})).unwrap().is_err());
    }

    #[test]
    fn design_directions_pinning_references_and_kind_focus_work_and_reject_bad_inputs() {
        let (store, thread, _) = thread_with(&[]);
        let p = &thread.project_id;

        // Invalid category and unsafe reference paths must fail.
        assert!(store.save_direction_with(p, "Bad kind", None, Some("Body"), None, Some("invalid"), None, None).is_err());
        for bad in ["/etc/passwd", "../secrets.env", "docs/../../escape.md", "https://example.com/a.png"] {
            assert!(
                store.save_direction_with(p, "Bad ref", None, Some("Body"), None, Some("design"), None, Some(&[bad.into()])).is_err(),
                "{bad}"
            );
        }

        let refs = vec!["./docs\\brand-guide.md".into(), "design/moodboard.png".into(), "docs/brand-guide.md".into()];
        let design_id = store
            .save_direction_with(
                p,
                "Tactile Craft Visual System",
                None,
                Some("Warm paper surfaces, crisp hairlines, never generic dark cards."),
                None,
                Some("design"),
                Some(true),
                Some(&refs),
            )
            .unwrap();
        let saved_design = store.direction(p, &design_id, false).unwrap().unwrap();
        assert_eq!(saved_design.kind, "design");
        assert!(saved_design.pinned);
        assert_eq!(saved_design.references, vec!["docs/brand-guide.md", "design/moodboard.png"]);

        // Add unrelated unpinned entries so keyword matching alone wouldn't surface the pinned design direction.
        for n in 0..5 {
            store
                .save_direction_with(
                    p,
                    &format!("Backend queue {n}"),
                    None,
                    Some("Queue retry timing."),
                    None,
                    Some("architecture"),
                    Some(false),
                    None,
                )
                .unwrap();
        }
        let unpinned_lore = store
            .save_direction_with(p, "Faction tone", None, Some("Xavier.SI stays morally ambiguous."), None, Some("lore"), Some(false), None)
            .unwrap();

        // Pinned design direction is ALWAYS present even for an unrelated task, with References attached.
        let brief = store.direction_brief_for(p, "Fix database retry pool", &["architecture"]).unwrap();
        assert!(brief.contains("DESIGN · PINNED · Tactile Craft Visual System"), "{brief}");
        assert!(brief.contains("References: docs/brand-guide.md, design/moodboard.png"), "{brief}");

        // Focus kinds boost matching unpinned categories (lore for director/design).
        let lore_brief = store.direction_brief_for(p, "Unrelated task", &["lore"]).unwrap();
        assert!(lore_brief.contains(&unpinned_lore) && lore_brief.contains("Xavier.SI stays morally ambiguous."), "{lore_brief}");

        // Replacing inherits kind, pinned, and references when omitted.
        let replaced = store
            .save_direction_with(
                p,
                "Tactile Craft Visual System",
                None,
                Some("Updated parchment palette."),
                Some(&design_id),
                None,
                None,
                None,
            )
            .unwrap();
        let after = store.direction(p, &replaced, false).unwrap().unwrap();
        assert_eq!(after.kind, "design");
        assert!(after.pinned);
        assert_eq!(after.references, vec!["docs/brand-guide.md", "design/moodboard.png"]);

        // Pin cap (8) is enforced, and unpinning frees a slot.
        for n in 0..7 {
            store
                .save_direction_with(p, &format!("Standing rule {n}"), None, Some("Must hold."), None, Some("rules"), Some(true), None)
                .unwrap();
        }
        assert!(store.save_direction_with(p, "Ninth pin", None, Some("Too many."), None, Some("rules"), Some(true), None).is_err());
        assert!(store.set_direction_pinned(p, &replaced, false).unwrap());
        let eighth = store.save_direction_with(p, "Allowed pin", None, Some("Fits now."), None, Some("rules"), Some(true), None).unwrap();
        assert!(store.direction(p, &eighth, false).unwrap().unwrap().pinned);

        // Filtering by direction_kind through nb_swarm_read works and rejects invalid kind.
        let caller = crate::SwarmCaller { thread_id: Some(thread.id), lane_id: None };
        let design_list = store.swarm_tool(p, &caller, "nb_swarm_read", &json!({"direction_kind": "design"})).unwrap().unwrap();
        assert_eq!(design_list["items"].as_array().unwrap().len(), 1);
        assert_eq!(design_list["items"][0]["id"], replaced);
        assert_eq!(design_list["summary"]["by_kind"]["design"], 1);
        assert_eq!(design_list["summary"]["pinned"], 8);
        assert!(store.swarm_tool(p, &caller, "nb_swarm_read", &json!({"direction_kind": "bogus"})).unwrap().is_err());

        // Pagination over mixed pinned + unpinned items visits every item exactly once.
        for n in 0..12 {
            store
                .save_direction_with(p, &format!("Extra {n}"), None, Some("Extra body."), None, Some("general"), Some(false), None)
                .unwrap();
        }
        let mut ids = Vec::new();
        let mut cursor = None;
        loop {
            let page = store.direction_list_filtered(p, false, None, "", cursor.as_deref()).unwrap();
            for item in page["items"].as_array().unwrap() {
                let id = item["id"].as_str().unwrap().to_owned();
                assert!(!ids.contains(&id), "duplicate id {id}");
                ids.push(id);
            }
            cursor = page["next_before"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(ids.len() as i64, store.direction_summary(p).unwrap()["total"].as_i64().unwrap());
    }
}
