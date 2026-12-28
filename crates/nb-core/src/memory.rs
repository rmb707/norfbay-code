//! What agents should remember about the person and their projects, from one chat to the next.
//!
//! A suggestion never changes what agents are told before the person approves it. An approved one takes the place of an
//! older one about the same thing, so the two never contradict each other. The older one is forgotten and not deleted:
//! words only tell roughly what two memories are about, and the person can have it back.

use crate::new_id;
use crate::redact::redact_text;
use crate::store::Store;
use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const MAX_TITLE_CHARS: usize = 120;
const MAX_CONTENT_CHARS: usize = 1200;
const MAX_GLOBS_CHARS: usize = 600;
const MOST_ACTIVE_PER_SCOPE: usize = 200;
const MOST_WAITING_PER_SCOPE: usize = 50;
const MOST_FORGOTTEN_PER_SCOPE: usize = 200;
const MAX_EXTRACTED_PER_MESSAGE: usize = 3;
const DEDUP_OVERLAP_THRESHOLD: f64 = 0.75;

const COLUMNS: &str = "id, scope, project_id, kind, title, content, globs, source_thread_id, pinned, status, helped_count, created_at, updated_at, \
     by_agent";

const COMMON: &[&str] = &[
    "about", "after", "again", "all", "also", "and", "any", "are", "because", "been", "before", "but", "can", "could", "does", "doe",
    "file", "for", "from", "get", "ha", "have", "into", "it", "just", "make", "new", "not", "our", "out", "should", "that", "the", "them",
    "then", "there", "thi", "use", "wa", "what", "when", "with", "work", "you",
];

const CORRECTION_PREFIXES: &[&str] = &[
    "always ",
    "never ",
    "don't ever ",
    "do not ever ",
    "from now on",
    "remember to ",
    "please always ",
    "please never ",
    "make sure to always ",
    "make sure to never ",
    "stop using ",
];

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS memories (
        id TEXT PRIMARY KEY,
        scope TEXT NOT NULL,
        project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
        kind TEXT NOT NULL,
        title TEXT NOT NULL,
        content TEXT NOT NULL,
        globs TEXT,
        source_thread_id TEXT,
        pinned INTEGER NOT NULL DEFAULT 0,
        status TEXT NOT NULL DEFAULT 'active',
        helped_count INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        by_agent INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX IF NOT EXISTS idx_memories_scope_project ON memories(scope, project_id, status);";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    User,
    Project,
}

impl MemoryScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "user" => Some(Self::User),
            "project" => Some(Self::Project),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Preference,
    Convention,
    Architecture,
    Pitfall,
    Feedback,
}

impl MemoryKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Preference => "preference",
            Self::Convention => "convention",
            Self::Architecture => "architecture",
            Self::Pitfall => "pitfall",
            Self::Feedback => "feedback",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "preference" => Some(Self::Preference),
            "convention" => Some(Self::Convention),
            "architecture" => Some(Self::Architecture),
            "pitfall" => Some(Self::Pitfall),
            "feedback" => Some(Self::Feedback),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    Active,
    PendingReview,
    Forgotten,
}

impl MemoryStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::PendingReview => "pending_review",
            Self::Forgotten => "forgotten",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active" => Some(Self::Active),
            "pending_review" => Some(Self::PendingReview),
            "forgotten" => Some(Self::Forgotten),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    pub id: String,
    pub scope: MemoryScope,
    pub project_id: Option<String>,
    pub kind: MemoryKind,
    pub title: String,
    pub content: String,
    pub globs: Option<String>,
    pub source_thread_id: Option<String>,
    pub pinned: bool,
    pub status: MemoryStatus,
    pub helped_count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Whether an agent wrote it, and not the person.
    pub by_agent: bool,
}

impl Memory {
    /// How agents read it.
    pub fn line(&self) -> String {
        // The title of a short one is what it says.
        let title = if same_words(&self.title, &self.content) { String::new() } else { format!("{}: ", self.title) };
        format!("- {title}{}", self.content)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewMemory {
    pub scope: MemoryScope,
    pub project_id: Option<String>,
    pub kind: MemoryKind,
    pub title: String,
    pub content: String,
    pub globs: Option<String>,
    pub source_thread_id: Option<String>,
    pub pinned: bool,
    pub status: MemoryStatus,
    #[serde(default)]
    pub by_agent: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryPatch {
    pub title: Option<String>,
    pub content: Option<String>,
    pub kind: Option<MemoryKind>,
    /// Empty for no patterns.
    pub globs: Option<String>,
    pub pinned: Option<bool>,
    pub status: Option<MemoryStatus>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryCounts {
    pub active: usize,
    pub pending_review: usize,
    pub pinned: usize,
    pub forgotten: usize,
}

/// Redact before truncating so a secret straddling the char limit cannot leave a partial leak.
fn clean_text(raw: &str, max_chars: usize) -> String {
    redact_text(raw.trim()).chars().take(max_chars).collect::<String>().trim().to_string()
}

fn clean_globs(raw: Option<String>) -> Result<Option<String>> {
    let patterns = crate::globs::split(&redact_text(&raw.unwrap_or_default())).join(", ");
    if patterns.chars().count() > MAX_GLOBS_CHARS {
        bail!("These are too many file patterns. Name a folder instead, such as `src/api/**`.");
    }
    Ok(Some(patterns).filter(|patterns| !patterns.is_empty()))
}

fn words(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() > 2)
        .map(|word| word.to_lowercase().trim_end_matches('s').to_string())
        .filter(|word| !COMMON.contains(&word.as_str()))
        .collect()
}

/// By the longer one: a short memory must not take the place of a detailed one that also mentions it.
fn alike(one: &HashSet<String>, other: &HashSet<String>) -> f64 {
    let both = one.intersection(other).count();
    if both < 2 { 0.0 } else { both as f64 / one.len().max(other.len()) as f64 }
}

/// Whether two memories are about the same thing, so that the newer one takes the place of the other. What goes for
/// other files is something else.
fn same_subject(one: &Memory, other: &Memory) -> bool {
    let all = |memory: &Memory| words(&format!("{} {}", memory.title, memory.content));
    one.globs == other.globs
        && (one.title.to_lowercase() == other.title.to_lowercase() || alike(&all(one), &all(other)) > DEDUP_OVERLAP_THRESHOLD)
}

fn same_words(one: &str, other: &str) -> bool {
    let plain = |text: &str| {
        text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
    };
    plain(one) == plain(other)
}

fn map_memory(r: &rusqlite::Row<'_>) -> rusqlite::Result<Memory> {
    let scope_s: String = r.get(1)?;
    let kind_s: String = r.get(3)?;
    let status_s: String = r.get(9)?;
    let created_s: String = r.get(11)?;
    let updated_s: String = r.get(12)?;
    Ok(Memory {
        id: r.get(0)?,
        scope: MemoryScope::parse(&scope_s).unwrap_or(MemoryScope::Project),
        project_id: r.get(2)?,
        kind: MemoryKind::parse(&kind_s).unwrap_or(MemoryKind::Convention),
        title: r.get(4)?,
        content: r.get(5)?,
        globs: r.get(6)?,
        source_thread_id: r.get(7)?,
        pinned: r.get::<_, i64>(8)? != 0,
        status: MemoryStatus::parse(&status_s).unwrap_or(MemoryStatus::Active),
        helped_count: r.get(10)?,
        created_at: crate::store::parse_dt(&created_s),
        updated_at: crate::store::parse_dt(&updated_s),
        by_agent: r.get(13)?,
    })
}

fn in_scope(tx: &rusqlite::Transaction<'_>, scope: MemoryScope, project_id: Option<&str>) -> Result<Vec<Memory>> {
    let sql = format!("SELECT {COLUMNS} FROM memories WHERE scope = ?1 AND project_id IS ?2 ORDER BY updated_at DESC, rowid DESC");
    let mut stmt = tx.prepare(&sql)?;
    Ok(stmt.query_map(params![scope.as_str(), project_id], map_memory)?.collect::<rusqlite::Result<_>>()?)
}

/// Forgets the active memories about the same thing as this one, which is pinned if one of them was. Returns their titles.
fn take_the_place(tx: &rusqlite::Transaction<'_>, memory: &mut Memory) -> Result<Vec<String>> {
    let mut titles = Vec::new();
    for older in in_scope(tx, memory.scope, memory.project_id.as_deref())? {
        if older.status == MemoryStatus::Active && older.id != memory.id && same_subject(&older, memory) {
            memory.pinned |= older.pinned;
            write(tx, &Memory { status: MemoryStatus::Forgotten, pinned: false, updated_at: memory.updated_at, ..older.clone() })?;
            titles.push(older.title);
        }
    }
    Ok(titles)
}

fn write(tx: &rusqlite::Transaction<'_>, memory: &Memory) -> Result<()> {
    tx.execute(
        "INSERT INTO memories \
         (id, scope, project_id, kind, title, content, globs, source_thread_id, pinned, status, helped_count, created_at, updated_at, \
          by_agent) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) \
         ON CONFLICT(id) DO UPDATE SET kind = ?4, title = ?5, content = ?6, globs = ?7, source_thread_id = ?8, pinned = ?9, \
             status = ?10, updated_at = ?13, by_agent = ?14",
        params![
            memory.id,
            memory.scope.as_str(),
            memory.project_id,
            memory.kind.as_str(),
            memory.title,
            memory.content,
            memory.globs,
            memory.source_thread_id,
            i64::from(memory.pinned),
            memory.status.as_str(),
            memory.helped_count,
            memory.created_at.to_rfc3339(),
            memory.updated_at.to_rfc3339(),
            memory.by_agent,
        ],
    )?;
    Ok(())
}

/// Makes room in the scope of `keep`: the least useful ones go, and of those that wait first what agents suggested.
/// Pinned ones stay.
fn trim_scope(tx: &rusqlite::Transaction<'_>, keep: &Memory) -> Result<()> {
    for (status, most) in [
        (MemoryStatus::Active, MOST_ACTIVE_PER_SCOPE),
        (MemoryStatus::PendingReview, MOST_WAITING_PER_SCOPE),
        (MemoryStatus::Forgotten, MOST_FORGOTTEN_PER_SCOPE),
    ] {
        let kind = (keep.scope.as_str(), keep.project_id.as_deref(), status.as_str());
        let there: i64 = tx.query_row(
            "SELECT COUNT(*) FROM memories WHERE scope = ?1 AND project_id IS ?2 AND status = ?3",
            params![kind.0, kind.1, kind.2],
            |r| r.get(0),
        )?;
        let excess = there - most as i64;
        if excess > 0 {
            tx.execute(
                "DELETE FROM memories WHERE id IN (
                     SELECT id FROM memories
                     WHERE scope = ?1 AND project_id IS ?2 AND status = ?3 AND pinned = 0 AND id IS NOT ?4
                     ORDER BY (by_agent AND status = 'pending_review') DESC, helped_count ASC, updated_at ASC, rowid ASC
                     LIMIT ?5
                 )",
                params![kind.0, kind.1, kind.2, keep.id, excess],
            )?;
        }
    }
    Ok(())
}

fn split_sentences(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = line.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if matches!(ch, '.' | '!' | '?') && chars.peek().is_none_or(|(_, next)| next.is_whitespace()) {
            let end = idx + ch.len_utf8();
            let piece = line[start..end].trim();
            if !piece.is_empty() {
                out.push(piece);
            }
            start = end;
        }
    }
    if start < line.len() {
        let tail = line[start..].trim();
        if !tail.is_empty() {
            out.push(tail);
        }
    }
    out
}

fn is_correction_sentence(sentence: &str) -> bool {
    let lower = sentence.to_lowercase();
    CORRECTION_PREFIXES.iter().any(|prefix| lower.starts_with(prefix)) || (lower.starts_with("prefer ") && lower.contains(" over "))
}

fn title_from_content(content: &str) -> String {
    let stripped = content.trim().trim_end_matches(['.', '!']).trim();
    let count = stripped.chars().count();
    let limit = 80.min(MAX_TITLE_CHARS);
    if count <= limit {
        stripped.to_string()
    } else {
        let mut head: String = stripped.chars().take(limit.saturating_sub(1)).collect();
        head.push('…');
        head
    }
}

/// Detects correction or preference sentences outside fenced code blocks for review before activation.
pub fn extract_corrections(user_message: &str) -> Vec<NewMemory> {
    let mut found = Vec::new();
    let mut seen_titles = HashSet::new();
    let mut in_fence = false;

    for line in user_message.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || trimmed.is_empty() {
            continue;
        }
        let cleaned_line = trimmed.trim_start_matches(['-', '*', '>', ' ']).trim();
        for sentence in split_sentences(cleaned_line) {
            let len = sentence.chars().count();
            if !(12..=400).contains(&len) || sentence.ends_with('?') || !is_correction_sentence(sentence) {
                continue;
            }
            let content = clean_text(sentence, MAX_CONTENT_CHARS);
            let title = title_from_content(&content);
            if title.is_empty() || !seen_titles.insert(title.to_lowercase()) {
                continue;
            }
            found.push(NewMemory {
                scope: MemoryScope::Project,
                project_id: None,
                kind: MemoryKind::Feedback,
                title,
                content,
                globs: None,
                source_thread_id: None,
                // "Always" and "never" go for every chat, whatever its words are.
                pinned: true,
                status: MemoryStatus::PendingReview,
                by_agent: false,
            });
            if found.len() >= MAX_EXTRACTED_PER_MESSAGE {
                return found;
            }
        }
    }
    found
}

fn normalize_path(raw: &str) -> String {
    let slashed = raw.trim().replace('\\', "/");
    let mut out = slashed.as_str();
    while let Some(rest) = out.strip_prefix("./") {
        out = rest;
    }
    out.to_string()
}

/// The memories to tell an agent: the pinned ones, then those that fit the files and the words of the message. Pinned ones
/// for which there is no room are told when they fit.
pub fn select_memories(
    memories: &[Memory],
    touched_files: &[String],
    prompt_text: &str,
    max_pinned_chars: usize,
    max_relevant_chars: usize,
    top_k: usize,
) -> (Vec<Memory>, Vec<Memory>) {
    let normalized_files: Vec<String> = touched_files.iter().map(|f| normalize_path(f)).filter(|f| !f.is_empty()).collect();
    let prompt_words = words(prompt_text);

    let mut pinned = Vec::new();
    let mut pinned_used = 0usize;
    let mut scored: Vec<(i64, Memory)> = Vec::new();

    let mut active: Vec<&Memory> = memories.iter().filter(|m| m.status == MemoryStatus::Active).collect();
    // By nothing that changes when they are used: models keep the start of a request in their cache as long as it is the same.
    active.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.id.cmp(&b.id)));
    for m in active {
        if m.pinned {
            let line_chars = m.line().chars().count();
            let extra = if pinned.is_empty() { line_chars } else { line_chars + 1 };
            if pinned_used + extra <= max_pinned_chars {
                pinned_used += extra;
                pinned.push(m.clone());
                continue;
            }
        }

        let raw_globs = m.globs.as_deref().map(crate::globs::split).unwrap_or_default();
        let glob_score: i64 = if !raw_globs.is_empty() {
            let compiled: Vec<_> = raw_globs.iter().filter_map(|g| crate::globs::compile_anywhere(g).ok()).collect();
            let matched = normalized_files.iter().filter(|f| compiled.iter().any(|re| re.is_match(f))).count();
            if matched == 0 {
                // Scoped memories stay silent unless a touched file actually matches.
                continue;
            }
            (matched as i64) * 10
        } else {
            0
        };

        let keyword_score = if prompt_words.is_empty() {
            0
        } else {
            let mem_words = words(&format!("{} {}", m.title, m.content));
            (mem_words.intersection(&prompt_words).count() as i64) * 2
        };

        let base_score = glob_score + keyword_score;
        if base_score <= 0 {
            continue;
        }
        let score = base_score + m.helped_count.clamp(0, 10);
        scored.push((score, m.clone()));
    }

    scored.sort_by(|(sa, a), (sb, b)| sb.cmp(sa).then_with(|| b.updated_at.cmp(&a.updated_at)).then_with(|| a.id.cmp(&b.id)));

    let mut relevant = Vec::new();
    let mut relevant_used = 0usize;
    for (_, m) in scored {
        if relevant.len() >= top_k {
            break;
        }
        let line_chars = m.line().chars().count();
        let extra = if relevant.is_empty() { line_chars } else { line_chars + 1 };
        if relevant_used + extra <= max_relevant_chars {
            relevant_used += extra;
            relevant.push(m);
        }
    }

    (pinned, relevant)
}

impl Store {
    /// Keeps a memory, without the secrets in it, and names those whose place it takes. A suggestion takes nobody's place,
    /// and changes no other one: the person may just be approving what they read there.
    pub fn save_memory(&self, input: NewMemory) -> Result<(Memory, Vec<String>)> {
        let project_id = match input.scope {
            MemoryScope::User => None,
            MemoryScope::Project => match input.project_id.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()) {
                Some(pid) => Some(pid),
                None => bail!("Project-scoped memory requires a project_id."),
            },
        };
        let title = clean_text(&input.title, MAX_TITLE_CHARS);
        if title.is_empty() {
            bail!("Memory title cannot be empty.");
        }
        let content = clean_text(&input.content, MAX_CONTENT_CHARS);
        if content.is_empty() {
            bail!("Memory content cannot be empty.");
        }
        let globs = clean_globs(input.globs)?;
        let source_thread_id = input.source_thread_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let now = Utc::now();

        let mut conn = self.connection();
        let tx = conn.transaction()?;

        let is_suggestion = input.status == MemoryStatus::PendingReview;
        let same = in_scope(&tx, input.scope, project_id.as_deref())?.into_iter().find(|known| {
            same_words(&known.content, &content) && (is_suggestion || known.status != MemoryStatus::Active || known.globs == globs)
        });
        // Agents have it already, it waits already, or the person said no to it.
        if is_suggestion && let Some(same) = same {
            return Ok((same, Vec::new()));
        }
        let mut memory = Memory {
            id: same.as_ref().map_or_else(|| new_id("mem"), |same| same.id.clone()),
            scope: input.scope,
            project_id,
            kind: input.kind,
            title,
            content,
            globs,
            source_thread_id,
            pinned: input.pinned || same.as_ref().is_some_and(|same| same.pinned),
            status: input.status,
            helped_count: same.as_ref().map_or(0, |same| same.helped_count),
            created_at: same.as_ref().map_or(now, |same| same.created_at),
            updated_at: now,
            by_agent: input.by_agent,
        };
        let replaced = if is_suggestion { Vec::new() } else { take_the_place(&tx, &mut memory)? };
        write(&tx, &memory)?;
        trim_scope(&tx, &memory)?;
        tx.commit()?;
        Ok((memory, replaced))
    }

    pub fn get_memory(&self, id: &str) -> Result<Option<Memory>> {
        let sql = format!("SELECT {COLUMNS} FROM memories WHERE id = ?1");
        Ok(self.read_conn().prepare_cached(&sql)?.query_row(params![id], map_memory).optional()?)
    }

    pub fn list_memories(&self, project_id: Option<&str>, include_forgotten: bool, query: Option<&str>) -> Result<Vec<Memory>> {
        let pid = project_id.map(str::trim).filter(|s| !s.is_empty());
        let forgotten_clause = if include_forgotten { "" } else { " AND status != 'forgotten'" };
        let conn = self.read_conn();
        let mut rows = if let Some(pid) = pid {
            let sql = format!(
                "SELECT {COLUMNS} FROM memories \
                 WHERE (scope = 'user' OR (scope = 'project' AND project_id = ?1)){forgotten_clause} \
                 ORDER BY pinned DESC, helped_count DESC, updated_at DESC, rowid DESC"
            );
            let mut stmt = conn.prepare(&sql)?;
            stmt.query_map(params![pid], map_memory)?.collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            let sql = format!(
                "SELECT {COLUMNS} FROM memories \
                 WHERE scope = 'user'{forgotten_clause} \
                 ORDER BY pinned DESC, helped_count DESC, updated_at DESC, rowid DESC"
            );
            let mut stmt = conn.prepare(&sql)?;
            stmt.query_map([], map_memory)?.collect::<rusqlite::Result<Vec<_>>>()?
        };

        if let Some(query) = query.map(str::to_lowercase) {
            rows.retain(|m| {
                let text = format!("{} {} {} {}", m.title, m.content, m.globs.as_deref().unwrap_or(""), m.kind.as_str()).to_lowercase();
                query.split_whitespace().all(|word| text.contains(word))
            });
        }
        Ok(rows)
    }

    pub fn memory_counts(&self, project_id: Option<&str>) -> Result<MemoryCounts> {
        let mut counts = MemoryCounts::default();
        for m in self.list_memories(project_id, true, None)? {
            match m.status {
                MemoryStatus::Active => {
                    counts.active += 1;
                    if m.pinned {
                        counts.pinned += 1;
                    }
                }
                MemoryStatus::PendingReview => {
                    counts.pending_review += 1;
                    if m.pinned {
                        counts.pinned += 1;
                    }
                }
                MemoryStatus::Forgotten => counts.forgotten += 1,
            }
        }
        Ok(counts)
    }

    /// Changes a memory. One that is approved takes the place of others, which are named.
    pub fn update_memory(&self, id: &str, patch: MemoryPatch) -> Result<Option<(Memory, Vec<String>)>> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let sql = format!("SELECT {COLUMNS} FROM memories WHERE id = ?1");
        let Some(existing) = tx.query_row(&sql, params![id], map_memory).optional()? else {
            return Ok(None);
        };

        let title = match patch.title {
            Some(raw) => {
                let cleaned = clean_text(&raw, MAX_TITLE_CHARS);
                if cleaned.is_empty() {
                    bail!("Memory title cannot be empty.");
                }
                cleaned
            }
            None => existing.title.clone(),
        };
        let content = match patch.content {
            Some(raw) => {
                let cleaned = clean_text(&raw, MAX_CONTENT_CHARS);
                if cleaned.is_empty() {
                    bail!("Memory content cannot be empty.");
                }
                cleaned
            }
            None => existing.content.clone(),
        };
        let kind = patch.kind.unwrap_or(existing.kind);
        let globs = match patch.globs {
            Some(raw) => clean_globs(Some(raw))?,
            None => existing.globs.clone(),
        };
        let status = patch.status.unwrap_or(existing.status);
        let pinned = status != MemoryStatus::Forgotten && patch.pinned.unwrap_or(existing.pinned);
        let is_approved = existing.status != MemoryStatus::Active && status == MemoryStatus::Active;
        let mut updated = Memory { kind, title, content, globs, pinned, status, updated_at: Utc::now(), ..existing };
        let replaced = if is_approved { take_the_place(&tx, &mut updated)? } else { Vec::new() };
        write(&tx, &updated)?;
        trim_scope(&tx, &updated)?;
        tx.commit()?;
        Ok(Some((updated, replaced)))
    }

    pub fn forget_memory(&self, id: &str) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        Ok(self
            .connection()
            .execute("UPDATE memories SET status = 'forgotten', pinned = 0, updated_at = ?2 WHERE id = ?1", params![id, now])?
            > 0)
    }

    pub fn delete_memory(&self, id: &str) -> Result<bool> {
        Ok(self.connection().execute("DELETE FROM memories WHERE id = ?1", params![id])? > 0)
    }

    /// Counts the memories an agent had for a reply that went well.
    pub fn memories_helped(&self, ids: &[String]) -> Result<()> {
        let conn = self.connection();
        for id in ids {
            conn.execute("UPDATE memories SET helped_count = helped_count + 1 WHERE id = ?1", params![id])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_project_memory(project_id: &str, title: &str, content: &str) -> NewMemory {
        NewMemory {
            scope: MemoryScope::Project,
            project_id: Some(project_id.into()),
            kind: MemoryKind::Convention,
            title: title.into(),
            content: content.into(),
            globs: None,
            source_thread_id: Some("thr_1".into()),
            pinned: false,
            status: MemoryStatus::Active,
            by_agent: false,
        }
    }

    #[test]
    fn crud_pin_approve_forget_delete_and_scope_rules() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        assert!(store.save_memory(sample_project_memory("", "Title", "Body")).is_err());

        let user_mem = store
            .save_memory(NewMemory {
                scope: MemoryScope::User,
                project_id: Some(thread.project_id.clone()),
                kind: MemoryKind::Preference,
                title: "Concise replies".into(),
                content: "Lead with the outcome and keep summaries short.".into(),
                globs: None,
                source_thread_id: None,
                pinned: true,
                status: MemoryStatus::Active,
                by_agent: false,
            })
            .unwrap()
            .0;
        assert_eq!(user_mem.project_id, None);

        let pending = store
            .save_memory(NewMemory {
                status: MemoryStatus::PendingReview,
                ..sample_project_memory(&thread.project_id, "SQL migrations", "Keep migrations append-only.")
            })
            .unwrap()
            .0;
        assert_eq!(pending.status, MemoryStatus::PendingReview);
        assert_eq!(store.list_memories(None, false, None).unwrap().len(), 1);
        assert_eq!(store.list_memories(Some(&thread.project_id), false, None).unwrap().len(), 2);
        assert_eq!(store.list_memories(Some(&thread.project_id), false, Some("APPEND-ONLY")).unwrap().len(), 1);

        let approved = store
            .update_memory(&pending.id, MemoryPatch { status: Some(MemoryStatus::Active), pinned: Some(true), ..Default::default() })
            .unwrap()
            .unwrap()
            .0;
        assert_eq!((approved.status, approved.pinned), (MemoryStatus::Active, true));

        store.memories_helped(std::slice::from_ref(&approved.id)).unwrap();
        assert_eq!(store.get_memory(&approved.id).unwrap().unwrap().helped_count, 1);

        let counts = store.memory_counts(Some(&thread.project_id)).unwrap();
        assert_eq!(counts, MemoryCounts { active: 2, pending_review: 0, pinned: 2, forgotten: 0 });

        assert!(store.forget_memory(&approved.id).unwrap());
        let forgotten = store.get_memory(&approved.id).unwrap().unwrap();
        assert_eq!((forgotten.status, forgotten.pinned), (MemoryStatus::Forgotten, false));
        assert_eq!(store.list_memories(Some(&thread.project_id), false, None).unwrap().len(), 1);
        assert_eq!(store.list_memories(Some(&thread.project_id), true, None).unwrap().len(), 2);

        let pinned_ignored = store
            .update_memory(&approved.id, MemoryPatch { status: Some(MemoryStatus::Forgotten), pinned: Some(true), ..Default::default() })
            .unwrap()
            .unwrap()
            .0;
        assert!(!pinned_ignored.pinned);

        assert!(store.delete_memory(&approved.id).unwrap());
        assert!(store.get_memory(&approved.id).unwrap().is_none());
    }

    #[test]
    fn deduplicates_by_title_or_word_overlap_and_caps_active_scope() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        let first = store
            .save_memory(NewMemory {
                status: MemoryStatus::PendingReview,
                ..sample_project_memory(
                    &thread.project_id,
                    "SQLite journal mode",
                    "Configure SQLite databases to keep WAL journaling enabled for concurrent readers.",
                )
            })
            .unwrap()
            .0;

        let by_title = store
            .save_memory(NewMemory {
                pinned: true,
                status: MemoryStatus::Active,
                ..sample_project_memory(&thread.project_id, "sqlite journal mode", "Use WAL journaling mode with busy timeout.")
            })
            .unwrap()
            .0;
        assert_eq!((by_title.status, by_title.pinned), (MemoryStatus::Active, true));

        let by_overlap = store
            .save_memory(sample_project_memory(
                &thread.project_id,
                "WAL journaling timeout",
                "Use WAL journaling mode with busy timeout in SQLite.",
            ))
            .unwrap()
            .0;
        assert!(by_overlap.pinned, "it takes the place of a pinned one");
        assert_eq!(store.get_memory(&by_title.id).unwrap().unwrap().status, MemoryStatus::Forgotten);
        assert_eq!(store.get_memory(&first.id).unwrap().unwrap(), first, "what waits is left for the person");
        store.delete_memory(&first.id).unwrap();
        let again = store.save_memory(sample_project_memory(&thread.project_id, "WAL", &by_overlap.content)).unwrap().0;
        assert_eq!((again.id, again.pinned), (by_overlap.id.clone(), true), "the same words are the same memory");

        let alpha_tag = |mut n: usize| {
            let mut tag = String::with_capacity(5);
            for _ in 0..5 {
                tag.push((b'a' + (n % 16) as u8) as char);
                n /= 16;
            }
            tag
        };
        let oldest_unpinned =
            store.save_memory(sample_project_memory(&thread.project_id, "alphaunique", "betaunique gammaunique deltaunique.")).unwrap().0;
        for idx in 1..MOST_ACTIVE_PER_SCOPE {
            // Pure alphabetic per-row tokens prevent the underscore splitter from collapsing distinct rows.
            let tag = alpha_tag(idx);
            let mem = store
                .save_memory(sample_project_memory(&thread.project_id, &format!("t{tag}"), &format!("x{tag} y{tag} z{tag}.")))
                .unwrap()
                .0;
            store.memories_helped(std::slice::from_ref(&mem.id)).unwrap();
        }
        assert_eq!(store.list_memories(Some(&thread.project_id), false, None).unwrap().len(), MOST_ACTIVE_PER_SCOPE);
        assert!(store.get_memory(&by_overlap.id).unwrap().is_some(), "pinned memory must stay");
        assert!(store.get_memory(&oldest_unpinned.id).unwrap().is_none(), "oldest unpinned lowest-helped memory must be evicted");
    }

    #[test]
    fn a_suggestion_changes_nothing_until_it_is_approved_and_then_replaces_the_older_one() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        let list = || store.list_memories(Some(&thread.project_id), true, None).unwrap();
        let suggest = |content: &str| {
            let memory = sample_project_memory(&thread.project_id, content, content);
            store.save_memory(NewMemory { status: MemoryStatus::PendingReview, ..memory }).unwrap().0
        };
        let old = store
            .save_memory(NewMemory {
                pinned: true,
                ..sample_project_memory(&thread.project_id, "Package manager", "Always install packages with yarn for the website")
            })
            .unwrap()
            .0;
        let new = suggest("Always install packages with pnpm for the website manager");
        let kept = store.get_memory(&old.id).unwrap().unwrap();
        assert_ne!(new.id, old.id);
        assert_eq!((kept.content.as_str(), kept.status), (old.content.as_str(), MemoryStatus::Active));

        let approve = MemoryPatch { status: Some(MemoryStatus::Active), ..Default::default() };
        let approved = store.update_memory(&new.id, approve).unwrap().unwrap().0;
        assert!(approved.pinned, "it takes the place of a pinned one");
        assert_eq!(store.get_memory(&old.id).unwrap().unwrap().status, MemoryStatus::Forgotten);

        // Neither what agents know already nor what the person said no to is suggested again.
        assert_eq!(suggest("always install packages with pnpm for the website manager!").id, new.id);
        assert_eq!(suggest(&old.content).status, MemoryStatus::Forgotten);
        assert_eq!(list().len(), 2);
        for idx in 0..MOST_WAITING_PER_SCOPE + 5 {
            suggest(&format!("Never touch{idx} folder{idx}"));
        }
        let waiting = || list().into_iter().filter(|m| m.status == MemoryStatus::PendingReview).collect::<Vec<_>>();
        assert_eq!(waiting().len(), MOST_WAITING_PER_SCOPE);
        for idx in 0..MOST_WAITING_PER_SCOPE + 5 {
            let memory = sample_project_memory(&thread.project_id, "Agent", &format!("Agent{idx} says{idx}"));
            store.save_memory(NewMemory { status: MemoryStatus::PendingReview, by_agent: true, ..memory }).unwrap();
        }
        let of_agents = waiting().iter().filter(|m| m.by_agent).count();
        assert_eq!(of_agents, 1, "what agents suggest never pushes out what the person said");
    }

    #[test]
    fn a_memory_that_makes_way_can_be_had_back_and_others_are_left_alone() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        let save = |content: &str, globs: Option<&str>| {
            let memory = sample_project_memory(&thread.project_id, content, content);
            store.save_memory(NewMemory { globs: globs.map(String::from), ..memory }).unwrap()
        };
        let status = |memory: &Memory| store.get_memory(&memory.id).unwrap().unwrap().status;
        let (main, _) = save("Always deploy the main branch to Cloudflare", None);
        let (dev, replaced) = save("Always deploy the dev branch to Cloudflare staging", None);
        assert_eq!((replaced, status(&main)), (vec![], MemoryStatus::Active));
        let (page, replaced) = save("Always deploy the main branch to Cloudflare Pages", None);
        assert_eq!((replaced, status(&main), status(&dev)), (vec![main.title.clone()], MemoryStatus::Forgotten, MemoryStatus::Active));

        let restore = MemoryPatch { status: Some(MemoryStatus::Active), ..Default::default() };
        let (restored, replaced) = store.update_memory(&main.id, restore).unwrap().unwrap();
        assert_eq!((restored.content, replaced), (main.content, vec![page.title]));

        let (go, _) = save("Indent with tabs", Some("*.go"));
        let (_, replaced) = save("Indent with tabs", Some("Makefile"));
        assert_eq!((replaced, status(&go)), (vec![], MemoryStatus::Active));
        assert_eq!(save("Always run the api tests", None).1, save("Always run the web tests", None).1);
    }

    #[test]
    fn a_suggestion_never_changes_one_that_the_person_is_reading() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        let suggest = |content: &str| {
            let memory = sample_project_memory(&thread.project_id, "Tests", content);
            store.save_memory(NewMemory { status: MemoryStatus::PendingReview, ..memory }).unwrap().0
        };
        let read = suggest("Run the tests before a commit");
        assert_ne!(suggest("Skip the tests before a commit").id, read.id);
        assert_eq!(store.get_memory(&read.id).unwrap().unwrap(), read);
    }

    #[test]
    fn a_short_memory_leaves_a_detailed_one_alone_and_patterns_can_be_taken_away() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        let detailed =
            "Release builds need the signing certificate, a clean checkout, the staging tests and the notes of the last version.";
        let first = store
            .save_memory(NewMemory {
                globs: Some("scripts/*.{sh,mjs}, *.toml".into()),
                ..sample_project_memory(&thread.project_id, "Releases", detailed)
            })
            .unwrap()
            .0;
        assert_eq!(first.globs.as_deref(), Some("scripts/*.{sh,mjs}, *.toml"));
        store.save_memory(sample_project_memory(&thread.project_id, "Signing", "Release builds need a certificate")).unwrap();
        assert_eq!(store.get_memory(&first.id).unwrap().unwrap().content, detailed);

        let patch: MemoryPatch = serde_json::from_str(r#"{ "globs": "" }"#).unwrap();
        assert_eq!(store.update_memory(&first.id, patch).unwrap().unwrap().0.globs, None);
        assert_eq!(store.list_memories(Some(&thread.project_id), false, Some("staging release")).unwrap().len(), 1);
    }

    #[test]
    fn redacts_secrets_across_save_update_and_extract() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        // Build synthetic samples dynamically so scanners never confuse tests with live credentials.
        let ant_key = format!("sk-ant-api03-{}", "A1b2C3d4E5".repeat(4));
        let openai_pair = format!("OPENAI_API_KEY={}", "Ab12Cd34Ef56".repeat(2));
        let gh_token = format!("ghp_{}", "a1B2c3D4e5F6".repeat(3));
        let pg_url = "postgres://appuser:Sup3rSecretPass@db.internal:5432/app";

        let saved = store
            .save_memory(NewMemory {
                globs: Some(format!("config/{gh_token}.toml")),
                ..sample_project_memory(
                    &thread.project_id,
                    &format!("Key {ant_key}"),
                    &format!("Use {openai_pair} and {pg_url} with {gh_token}"),
                )
            })
            .unwrap()
            .0;
        for secret in [&ant_key, "Ab12Cd34Ef56Ab12Cd34Ef56", &gh_token, "Sup3rSecretPass"] {
            assert!(!saved.title.contains(secret), "title leaked secret: {}", saved.title);
            assert!(!saved.content.contains(secret), "content leaked secret: {}", saved.content);
            assert!(!saved.globs.as_deref().unwrap_or("").contains(secret), "globs leaked secret: {:?}", saved.globs);
        }

        let updated = store
            .update_memory(
                &saved.id,
                MemoryPatch {
                    title: Some(format!("Rotated {gh_token}")),
                    content: Some(format!("{ant_key} {openai_pair} {pg_url}")),
                    globs: Some(format!("env/{ant_key}/**")),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap()
            .0;
        for secret in [&ant_key, "Ab12Cd34Ef56Ab12Cd34Ef56", &gh_token, "Sup3rSecretPass"] {
            assert!(!updated.title.contains(secret), "updated title leaked secret: {}", updated.title);
            assert!(!updated.content.contains(secret), "updated content leaked secret: {}", updated.content);
            assert!(!updated.globs.as_deref().unwrap_or("").contains(secret), "updated globs leaked secret: {:?}", updated.globs);
        }

        let extracted = extract_corrections(&format!("Always keep {ant_key} out of logs and use {pg_url}."));
        assert_eq!(extracted.len(), 1);
        assert!(!extracted[0].title.contains(&ant_key));
        assert!(!extracted[0].content.contains(&ant_key));
        assert!(!extracted[0].content.contains("Sup3rSecretPass"));
    }

    #[test]
    fn extract_corrections_matches_directives_and_skips_questions_and_code() {
        let msg = "\
Always run cargo test before opening a PR.
Never skip migration checks?
```rust
Always ignore lines inside fenced code blocks.
```
Prefer pnpm over npm across all web packages.
From now on, keep responses brief and direct.
Stop using deprecated endpoints in new handlers.
short
";
        let extracted = extract_corrections(msg);
        assert_eq!(extracted.len(), 3, "must cap at 3 memories per message");
        assert!(extracted.iter().all(|m| m.kind == MemoryKind::Feedback && m.status == MemoryStatus::PendingReview));
        assert!(extracted.iter().all(|m| m.scope == MemoryScope::Project));
        assert!(extracted.iter().all(|m| !m.content.contains("migration checks?")));
        assert!(extracted.iter().all(|m| !m.content.contains("fenced code blocks")));
        assert!(extracted[1].content.contains("Prefer pnpm over npm"));
        assert_eq!(extract_corrections("How should we structure this module?").len(), 0);
        assert_eq!(extract_corrections("Prefer pnpm for installs without comparison.").len(), 0);
    }

    #[test]
    fn select_memories_filters_by_glob_excludes_non_matches_and_caps_chars() {
        let now = Utc::now();
        let make = |id: &str, title: &str, content: &str, globs: Option<&str>, pinned: bool, status: MemoryStatus, helped: i64| Memory {
            id: id.into(),
            scope: MemoryScope::Project,
            project_id: Some("p1".into()),
            kind: MemoryKind::Convention,
            title: title.into(),
            content: content.into(),
            globs: globs.map(str::to_string),
            source_thread_id: None,
            pinned,
            status,
            helped_count: helped,
            created_at: now,
            updated_at: now,
            by_agent: false,
        };
        let memories = vec![
            make("pin_ok", "Pinned", "Short rule", None, true, MemoryStatus::Active, 0),
            make("pin_big", "HugePinned", &"x".repeat(200), None, true, MemoryStatus::Active, 0),
            make("pending", "Pending", "Should never inject migrations", Some("**/*.sql"), false, MemoryStatus::PendingReview, 9),
            make("sql", "SQL Rule", "Keep SQL migrations reversible", Some("**/*.sql"), false, MemoryStatus::Active, 2),
            make("rs", "Rust Rule", "Avoid unwrap in production Rust handlers", Some("crates/**/*.rs"), false, MemoryStatus::Active, 10),
            make("kw", "Deploy", "Verify staging smoke checks before release", None, false, MemoryStatus::Active, 1),
            make("idle", "Unrelated", "Nothing matches this prompt at all", None, false, MemoryStatus::Active, 10),
        ];

        let (pinned, relevant) = select_memories(&memories, &["./migrations/001.sql".into()], "check staging release notes", 40, 200, 8);
        assert_eq!(pinned.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["pin_ok"]);
        let rel_ids: Vec<&str> = relevant.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(rel_ids, vec!["sql", "kw"]);
        assert!(!rel_ids.contains(&"rs"), "non-matching glob must be excluded even with high helped_count");
        assert!(!rel_ids.contains(&"pending"), "pending_review memory must be excluded");
        assert!(!rel_ids.contains(&"idle"), "helped_count alone must not select an unrelated memory");

        let long = [make("pin_big", "HugePinned", &"x".repeat(200), None, true, MemoryStatus::Active, 0)];
        let fits_words = select_memories(&long, &[], "about hugepinned", 40, 400, 8);
        assert_eq!((fits_words.0.len(), fits_words.1.len()), (0, 1), "one without room is still told when it fits");

        let total_pin_chars: usize = pinned.iter().map(|m| m.line().chars().count()).sum();
        let total_rel_chars: usize = relevant.iter().map(|m| m.line().chars().count()).sum::<usize>() + relevant.len().saturating_sub(1);
        assert!(total_pin_chars <= 40);
        assert!(total_rel_chars <= 200);
    }
}
