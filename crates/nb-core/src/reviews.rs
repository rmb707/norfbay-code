//! Stored automated code reviews, deduplicated findings, and per-project review settings.

use crate::store::{Store, parse_dt};
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewSeverity {
    Critical,
    High,
    Medium,
    Low,
}

impl ReviewSeverity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "critical" => Some(Self::Critical),
            "high" => Some(Self::High),
            "medium" => Some(Self::Medium),
            "low" => Some(Self::Low),
            _ => None,
        }
    }

    pub fn rank(&self) -> u8 {
        match self {
            Self::Critical => 0,
            Self::High => 1,
            Self::Medium => 2,
            Self::Low => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewCategory {
    Bug,
    Security,
    Perf,
    Correctness,
    Maintainability,
}

impl ReviewCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Bug => "bug",
            Self::Security => "security",
            Self::Perf => "perf",
            Self::Correctness => "correctness",
            Self::Maintainability => "maintainability",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "bug" => Some(Self::Bug),
            "security" => Some(Self::Security),
            "perf" | "performance" => Some(Self::Perf),
            "correctness" => Some(Self::Correctness),
            "maintainability" => Some(Self::Maintainability),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingStatus {
    Open,
    Fixed,
    Dismissed,
}

impl FindingStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Fixed => "fixed",
            Self::Dismissed => "dismissed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "open" => Some(Self::Open),
            "fixed" => Some(Self::Fixed),
            "dismissed" => Some(Self::Dismissed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewTargetKind {
    Uncommitted,
    Branch,
    Pr,
}

impl ReviewTargetKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Uncommitted => "uncommitted",
            Self::Branch => "branch",
            Self::Pr => "pr",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "uncommitted" => Some(Self::Uncommitted),
            "branch" => Some(Self::Branch),
            "pr" | "pull_request" => Some(Self::Pr),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewFinding {
    pub id: String,
    pub review_id: String,
    pub project_id: String,
    pub head_sha: String,
    pub fingerprint: String,
    pub file: String,
    pub start_line: u32,
    pub end_line: u32,
    pub severity: ReviewSeverity,
    pub category: ReviewCategory,
    pub confidence: f64,
    pub title: String,
    pub explanation: String,
    pub suggested_patch: Option<String>,
    pub status: FindingStatus,
    pub pr_url: Option<String>,
    pub posted_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodeReview {
    pub id: String,
    pub project_id: String,
    pub thread_id: Option<String>,
    pub target_kind: ReviewTargetKind,
    pub target_ref: String,
    pub head_sha: String,
    pub status: String,
    pub summary: String,
    pub filtered_nits: u32,
    /// Changed files that were too long to give to the model whole.
    pub left_out: u32,
    pub model: String,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub findings: Vec<ReviewFinding>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectReviewSettings {
    pub auto_review_before_pr: bool,
    /// The model the person chose for reviews that only some may do. Without one it is that of the chat.
    pub reviewer: Option<Reviewer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reviewer {
    pub provider_id: String,
    pub model: String,
}

/// A finding is stored once per commit, and `code_review_findings` says which reviews found it. So a second review of the same
/// commit shows what is still wrong, and what the person decided about it stays decided.
pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS code_reviews (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        thread_id TEXT REFERENCES threads(id) ON DELETE CASCADE,
        target_kind TEXT NOT NULL,
        target_ref TEXT NOT NULL DEFAULT '',
        head_sha TEXT NOT NULL DEFAULT '',
        status TEXT NOT NULL DEFAULT 'completed',
        summary TEXT NOT NULL DEFAULT '',
        filtered_nits INTEGER NOT NULL DEFAULT 0,
        left_out INTEGER NOT NULL DEFAULT 0,
        model TEXT NOT NULL DEFAULT '',
        error TEXT,
        created_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_code_reviews_project ON code_reviews(project_id, created_at);

    CREATE TABLE IF NOT EXISTS review_findings (
        id TEXT PRIMARY KEY,
        review_id TEXT NOT NULL,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        head_sha TEXT NOT NULL DEFAULT '',
        fingerprint TEXT NOT NULL,
        file TEXT NOT NULL,
        start_line INTEGER NOT NULL,
        end_line INTEGER NOT NULL,
        severity TEXT NOT NULL,
        category TEXT NOT NULL,
        confidence REAL NOT NULL DEFAULT 0.85,
        title TEXT NOT NULL,
        explanation TEXT NOT NULL,
        suggested_patch TEXT,
        status TEXT NOT NULL DEFAULT 'open',
        pr_url TEXT,
        posted_at TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_review_findings_project ON review_findings(project_id, status);
    CREATE UNIQUE INDEX IF NOT EXISTS idx_review_findings_dedup ON review_findings(project_id, head_sha, file, start_line, fingerprint);

    CREATE TABLE IF NOT EXISTS code_review_findings (
        review_id TEXT NOT NULL REFERENCES code_reviews(id) ON DELETE CASCADE,
        finding_id TEXT NOT NULL REFERENCES review_findings(id) ON DELETE CASCADE,
        PRIMARY KEY (review_id, finding_id)
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS idx_code_review_findings_finding ON code_review_findings(finding_id);

    CREATE TABLE IF NOT EXISTS project_review_settings (
        project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
        auto_review_before_pr INTEGER NOT NULL DEFAULT 0,
        updated_at TEXT NOT NULL
    );";

const REVIEW_COLUMNS: &str =
    "id, project_id, thread_id, target_kind, target_ref, head_sha, status, summary, filtered_nits, model, error, created_at, left_out";

const FINDING_COLUMNS: &str = concat!(
    "id, review_id, project_id, head_sha, fingerprint, file, start_line, end_line, severity, category, ",
    "confidence, title, explanation, suggested_patch, status, pr_url, posted_at, created_at, updated_at"
);

fn normalize_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// What makes two findings on one line the same. The explanation isn't part of it: a model words it differently every time,
/// while it is asked to keep the title of what was found before.
pub fn finding_fingerprint(category: ReviewCategory, title: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(category.as_str().as_bytes());
    hasher.update(b"\n");
    hasher.update(normalize_text(title).as_bytes());
    let digest = hasher.finalize();
    hex::encode(&digest[..16])
}

/// Canonical repository-relative path with forward slashes and no leading `./` or `/`.
pub fn normalize_file_path(path: &str) -> String {
    let replaced = path.trim().replace('\\', "/");
    let mut normalized = replaced.as_str();
    loop {
        if let Some(rest) = normalized.strip_prefix("./") {
            normalized = rest;
        } else if let Some(rest) = normalized.strip_prefix('/') {
            normalized = rest;
        } else {
            break;
        }
    }
    normalized.to_string()
}

/// What is open, in one line, such as `2 bugs · 1 security · 0 nits`.
pub fn summarize_findings(findings: &[ReviewFinding], filtered_nits: u32) -> String {
    let open = || findings.iter().filter(|finding| finding.status == FindingStatus::Open);
    let nit_word = if filtered_nits == 1 { "nit" } else { "nits" };
    if open().next().is_none() {
        return if filtered_nits == 0 {
            "No issues found".to_string()
        } else {
            format!("No issues found · {filtered_nits} {nit_word} filtered")
        };
    }

    let (mut bugs, mut security, mut perf, mut correctness, mut maintainability) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for finding in open() {
        match finding.category {
            ReviewCategory::Bug => bugs += 1,
            ReviewCategory::Security => security += 1,
            ReviewCategory::Perf => perf += 1,
            ReviewCategory::Correctness => correctness += 1,
            ReviewCategory::Maintainability => maintainability += 1,
        }
    }

    let mut parts = Vec::new();
    if bugs > 0 {
        parts.push(format!("{bugs} {}", if bugs == 1 { "bug" } else { "bugs" }));
    }
    if security > 0 {
        parts.push(format!("{security} security"));
    }
    if perf > 0 {
        parts.push(format!("{perf} perf"));
    }
    if correctness > 0 {
        parts.push(format!("{correctness} correctness"));
    }
    if maintainability > 0 {
        parts.push(format!("{maintainability} maintainability"));
    }
    parts.push(format!("{filtered_nits} {nit_word}"));
    parts.join(" · ")
}

fn map_review(row: &rusqlite::Row<'_>) -> rusqlite::Result<CodeReview> {
    let target_kind: String = row.get(3)?;
    let filtered_nits: i64 = row.get(8)?;
    let created_at: String = row.get(11)?;
    let left_out: i64 = row.get(12)?;
    Ok(CodeReview {
        id: row.get(0)?,
        project_id: row.get(1)?,
        thread_id: row.get(2)?,
        target_kind: ReviewTargetKind::parse(&target_kind).unwrap_or(ReviewTargetKind::Uncommitted),
        target_ref: row.get(4)?,
        head_sha: row.get(5)?,
        status: row.get(6)?,
        summary: row.get(7)?,
        filtered_nits: u32::try_from(filtered_nits.max(0)).unwrap_or(0),
        left_out: u32::try_from(left_out.max(0)).unwrap_or(0),
        model: row.get(9)?,
        error: row.get(10)?,
        created_at: parse_dt(&created_at),
        findings: Vec::new(),
    })
}

fn map_finding(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReviewFinding> {
    let start_line: i64 = row.get(6)?;
    let end_line: i64 = row.get(7)?;
    let severity: String = row.get(8)?;
    let category: String = row.get(9)?;
    let status: String = row.get(14)?;
    let posted_at: Option<String> = row.get(16)?;
    let created_at: String = row.get(17)?;
    let updated_at: String = row.get(18)?;
    Ok(ReviewFinding {
        id: row.get(0)?,
        review_id: row.get(1)?,
        project_id: row.get(2)?,
        head_sha: row.get(3)?,
        fingerprint: row.get(4)?,
        file: row.get(5)?,
        start_line: u32::try_from(start_line.max(0)).unwrap_or(0),
        end_line: u32::try_from(end_line.max(0)).unwrap_or(0),
        severity: ReviewSeverity::parse(&severity).unwrap_or(ReviewSeverity::Medium),
        category: ReviewCategory::parse(&category).unwrap_or(ReviewCategory::Bug),
        confidence: row.get(10)?,
        title: row.get(11)?,
        explanation: row.get(12)?,
        suggested_patch: row.get(13)?,
        status: FindingStatus::parse(&status).unwrap_or(FindingStatus::Open),
        pr_url: row.get(15)?,
        posted_at: posted_at.map(|s| parse_dt(&s)),
        created_at: parse_dt(&created_at),
        updated_at: parse_dt(&updated_at),
    })
}

fn findings_for_review(conn: &Connection, review_id: &str) -> Result<Vec<ReviewFinding>> {
    let sql = format!(
        "SELECT {FINDING_COLUMNS} FROM review_findings
         WHERE id IN (SELECT finding_id FROM code_review_findings WHERE review_id = ?1)
         ORDER BY CASE severity
             WHEN 'critical' THEN 0
             WHEN 'high' THEN 1
             WHEN 'medium' THEN 2
             ELSE 3
         END ASC, file ASC, start_line ASC, created_at ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![review_id], map_finding)?;
    let mut findings = Vec::new();
    for row in rows {
        findings.push(row?);
    }
    Ok(findings)
}

fn finding_by_id(conn: &Connection, finding_id: &str) -> Result<Option<ReviewFinding>> {
    let sql = format!("SELECT {FINDING_COLUMNS} FROM review_findings WHERE id = ?1");
    Ok(conn.query_row(&sql, params![finding_id], map_finding).optional()?)
}

impl Store {
    pub fn create_code_review(&self, review: &CodeReview) -> Result<()> {
        let conn = self.connection();
        // What only the reviews of a deleted thread found.
        conn.execute(
            "DELETE FROM review_findings WHERE project_id = ?1 AND id NOT IN (SELECT finding_id FROM code_review_findings)",
            params![review.project_id],
        )?;
        conn.execute(
            &format!("INSERT INTO code_reviews ({REVIEW_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)"),
            params![
                review.id,
                review.project_id,
                review.thread_id,
                review.target_kind.as_str(),
                review.target_ref,
                review.head_sha,
                review.status,
                review.summary,
                i64::from(review.filtered_nits),
                review.model,
                review.error,
                review.created_at.to_rfc3339(),
                i64::from(review.left_out),
            ],
        )?;
        Ok(())
    }

    /// Saves what a review found. A finding that an earlier review of the same commit already had is kept as it is, with what the
    /// person decided about it. Only one that counted as fixed is open again. Returns how many were known already.
    pub fn save_review_findings(&self, review_id: &str, findings: &[ReviewFinding]) -> Result<usize> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let mut known = 0;
        for finding in findings {
            let saved: String = tx.query_row(
                &format!(
                    "INSERT INTO review_findings ({FINDING_COLUMNS})
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
                     ON CONFLICT(project_id, head_sha, file, start_line, fingerprint)
                     DO UPDATE SET status = CASE status WHEN 'fixed' THEN 'open' ELSE status END
                     RETURNING id"
                ),
                params![
                    finding.id,
                    review_id,
                    finding.project_id,
                    finding.head_sha,
                    finding.fingerprint,
                    finding.file,
                    i64::from(finding.start_line),
                    i64::from(finding.end_line),
                    finding.severity.as_str(),
                    finding.category.as_str(),
                    finding.confidence,
                    finding.title,
                    finding.explanation,
                    finding.suggested_patch,
                    finding.status.as_str(),
                    finding.pr_url,
                    finding.posted_at.map(|dt| dt.to_rfc3339()),
                    finding.created_at.to_rfc3339(),
                    finding.updated_at.to_rfc3339(),
                ],
                |row| row.get(0),
            )?;
            if saved != finding.id {
                known += 1;
            }
            tx.execute("INSERT OR IGNORE INTO code_review_findings (review_id, finding_id) VALUES (?1, ?2)", params![review_id, saved])?;
        }
        tx.commit()?;
        Ok(known)
    }

    /// What the next review should know: what the person dismissed in this project, and what is open at this commit. Newest first.
    pub fn earlier_review_findings(&self, project_id: &str, head_sha: &str, limit: usize) -> Result<Vec<ReviewFinding>> {
        let conn = self.connection();
        let mut stmt = conn.prepare(&format!(
            "SELECT {FINDING_COLUMNS} FROM review_findings
             WHERE project_id = ?1 AND (status = 'dismissed' OR (status = 'open' AND head_sha = ?2))
             ORDER BY updated_at DESC LIMIT ?3"
        ))?;
        let rows = stmt.query_map(params![project_id, head_sha, limit as i64], map_finding)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Reviews that were running when the daemon went away never end by themselves.
    pub fn end_cut_off_reviews(&self) -> Result<()> {
        self.connection().execute(
            "UPDATE code_reviews SET status = 'failed', error = 'NB Code was closed during this review. Run it again.' WHERE status = 'running'",
            [],
        )?;
        Ok(())
    }

    pub fn update_code_review(
        &self,
        review_id: &str,
        status: &str,
        summary: &str,
        filtered_nits: u32,
        model: &str,
        error: Option<&str>,
    ) -> Result<()> {
        self.connection().execute(
            "UPDATE code_reviews
             SET status = ?1, summary = ?2, filtered_nits = ?3, model = ?4, error = ?5
             WHERE id = ?6",
            params![status, summary, i64::from(filtered_nits), model, error, review_id],
        )?;
        Ok(())
    }

    /// Newest first. An empty `thread_id` asks for the reviews of the project's own folder, and none for those of all threads.
    pub fn list_code_reviews(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
        target_kind: Option<&str>,
        target_ref: Option<&str>,
        limit: usize,
    ) -> Result<Vec<CodeReview>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.connection();
        let sql = format!(
            "SELECT {REVIEW_COLUMNS} FROM code_reviews
             WHERE project_id = ?1
               AND (?2 IS NULL OR COALESCE(thread_id, '') = ?2)
               AND (?3 IS NULL OR target_kind = ?3)
               AND (?4 IS NULL OR target_ref = ?4)
             ORDER BY created_at DESC, rowid DESC
             LIMIT ?5"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![project_id, thread_id, target_kind, target_ref, limit as i64], map_review)?;
        let mut reviews = Vec::new();
        for row in rows {
            reviews.push(row?);
        }
        drop(stmt);
        for review in &mut reviews {
            review.findings = findings_for_review(&conn, &review.id)?;
        }
        Ok(reviews)
    }

    pub fn get_code_review(&self, review_id: &str) -> Result<Option<CodeReview>> {
        let conn = self.connection();
        let sql = format!("SELECT {REVIEW_COLUMNS} FROM code_reviews WHERE id = ?1");
        let Some(mut review) = conn.query_row(&sql, params![review_id], map_review).optional()? else {
            return Ok(None);
        };
        review.findings = findings_for_review(&conn, &review.id)?;
        Ok(Some(review))
    }

    pub fn get_review_finding(&self, finding_id: &str) -> Result<Option<ReviewFinding>> {
        let conn = self.connection();
        finding_by_id(&conn, finding_id)
    }

    pub fn update_review_finding_status(&self, finding_id: &str, status: FindingStatus) -> Result<Option<ReviewFinding>> {
        let conn = self.connection();
        let changed = conn.execute(
            "UPDATE review_findings SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![status.as_str(), Utc::now().to_rfc3339(), finding_id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        finding_by_id(&conn, finding_id)
    }

    pub fn mark_review_finding_posted(&self, finding_id: &str, pr_url: &str, posted_at: DateTime<Utc>) -> Result<Option<ReviewFinding>> {
        let conn = self.connection();
        let changed = conn.execute(
            "UPDATE review_findings SET pr_url = ?1, posted_at = ?2, updated_at = ?3 WHERE id = ?4",
            params![pr_url, posted_at.to_rfc3339(), Utc::now().to_rfc3339(), finding_id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        finding_by_id(&conn, finding_id)
    }

    pub fn project_review_settings(&self, project_id: &str) -> Result<ProjectReviewSettings> {
        let read = "SELECT auto_review_before_pr, reviewer FROM project_review_settings WHERE project_id = ?1";
        let row: Option<(bool, Option<String>)> =
            self.connection().query_row(read, params![project_id], |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
        let (auto_review_before_pr, reviewer) = row.unwrap_or_default();
        Ok(ProjectReviewSettings { auto_review_before_pr, reviewer: reviewer.and_then(|chosen| serde_json::from_str(&chosen).ok()) })
    }

    pub fn set_project_review_settings(&self, project_id: &str, settings: &ProjectReviewSettings) -> Result<()> {
        let reviewer = settings.reviewer.as_ref().map(serde_json::to_string).transpose()?;
        self.connection().execute(
            "INSERT INTO project_review_settings (project_id, auto_review_before_pr, reviewer, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(project_id) DO UPDATE SET
               auto_review_before_pr = excluded.auto_review_before_pr,
               reviewer = excluded.reviewer,
               updated_at = excluded.updated_at",
            params![project_id, settings.auto_review_before_pr, reviewer, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::new_id;

    fn sample_review(project_id: &str, thread_id: Option<&str>, head_sha: &str) -> CodeReview {
        CodeReview {
            id: new_id("rev"),
            project_id: project_id.into(),
            thread_id: thread_id.map(String::from),
            target_kind: ReviewTargetKind::Uncommitted,
            target_ref: String::new(),
            head_sha: head_sha.into(),
            status: "completed".into(),
            summary: "No issues found".into(),
            filtered_nits: 0,
            left_out: 0,
            model: "test-model".into(),
            error: None,
            created_at: Utc::now(),
            findings: Vec::new(),
        }
    }

    fn sample_finding(
        review_id: &str,
        project_id: &str,
        head_sha: &str,
        file: &str,
        start_line: u32,
        severity: ReviewSeverity,
        category: ReviewCategory,
        title: &str,
        explanation: &str,
    ) -> ReviewFinding {
        let now = Utc::now();
        ReviewFinding {
            id: new_id("rfnd"),
            review_id: review_id.into(),
            project_id: project_id.into(),
            head_sha: head_sha.into(),
            fingerprint: finding_fingerprint(category, title),
            file: normalize_file_path(file),
            start_line,
            end_line: start_line + 1,
            severity,
            category,
            confidence: 0.9,
            title: title.into(),
            explanation: explanation.into(),
            suggested_patch: Some("return Err(invalid);".into()),
            status: FindingStatus::Open,
            pr_url: None,
            posted_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn reviews_and_findings_crud_and_cascade_delete() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        let thread_review = sample_review(&thread.project_id, Some(&thread.id), "abc123");
        let project_review = sample_review(&thread.project_id, None, "def456");
        store.create_code_review(&thread_review).unwrap();
        store.create_code_review(&project_review).unwrap();

        let low = sample_finding(
            &thread_review.id,
            &thread.project_id,
            "abc123",
            "./src\\b.rs",
            20,
            ReviewSeverity::Low,
            ReviewCategory::Perf,
            "Extra allocation",
            "Avoid cloning in hot loop.",
        );
        let critical = sample_finding(
            &thread_review.id,
            &thread.project_id,
            "abc123",
            "/src/a.rs",
            10,
            ReviewSeverity::Critical,
            ReviewCategory::Security,
            "SQL injection",
            "Untrusted input concatenated into query.",
        );
        let project_finding = sample_finding(
            &project_review.id,
            &thread.project_id,
            "def456",
            "src/c.rs",
            5,
            ReviewSeverity::High,
            ReviewCategory::Bug,
            "Nil dereference",
            "Unwrap fails on empty input.",
        );

        assert_eq!(store.save_review_findings(&thread_review.id, &[low.clone(), critical.clone()]).unwrap(), 0);
        store.save_review_findings(&project_review.id, std::slice::from_ref(&project_finding)).unwrap();

        store.update_code_review(&thread_review.id, "completed", "1 security · 1 perf · 1 nit", 1, "model-v2", None).unwrap();
        let fetched = store.get_code_review(&thread_review.id).unwrap().unwrap();
        assert_eq!(fetched.summary, "1 security · 1 perf · 1 nit");
        assert_eq!(fetched.filtered_nits, 1);
        assert_eq!(fetched.model, "model-v2");
        // Severity ordering places critical before low.
        assert_eq!(fetched.findings.iter().map(|f| f.file.as_str()).collect::<Vec<_>>(), ["src/a.rs", "src/b.rs"]);

        let posted_at = Utc::now();
        let posted = store.mark_review_finding_posted(&critical.id, "https://github.com/o/r/pull/42", posted_at).unwrap().unwrap();
        assert_eq!(posted.pr_url.as_deref(), Some("https://github.com/o/r/pull/42"));
        assert!(posted.posted_at.is_some());

        let fixed = store.update_review_finding_status(&low.id, FindingStatus::Fixed).unwrap().unwrap();
        assert_eq!(fixed.status, FindingStatus::Fixed);
        assert!(store.update_review_finding_status("rfnd_missing", FindingStatus::Dismissed).unwrap().is_none());

        assert_eq!(store.list_code_reviews(&thread.project_id, Some(&thread.id), None, None, 10).unwrap().len(), 1);
        assert_eq!(store.list_code_reviews(&thread.project_id, None, Some("uncommitted"), None, 10).unwrap().len(), 2);
        let of_the_folder = store.list_code_reviews(&thread.project_id, Some(""), None, None, 10).unwrap();
        assert_eq!(of_the_folder.iter().map(|r| &r.id).collect::<Vec<_>>(), [&project_review.id]);

        // Deleting a thread cascades only to its own reviews and findings.
        store.delete_thread(&thread.id).unwrap();
        assert!(store.get_code_review(&thread_review.id).unwrap().is_none());
        store.create_code_review(&sample_review(&thread.project_id, None, "def456")).unwrap();
        assert!(store.get_review_finding(&critical.id).unwrap().is_none());
        assert!(store.get_code_review(&project_review.id).unwrap().is_some());
        assert!(store.get_review_finding(&project_finding.id).unwrap().is_some());

        // Deleting the project cascades to remaining reviews, findings, and review settings.
        let settings = ProjectReviewSettings { auto_review_before_pr: true, reviewer: None };
        store.set_project_review_settings(&thread.project_id, &settings).unwrap();
        store.delete_project(&thread.project_id).unwrap();
        assert!(store.get_code_review(&project_review.id).unwrap().is_none());
        assert!(store.get_review_finding(&project_finding.id).unwrap().is_none());
        assert!(!store.project_review_settings(&thread.project_id).unwrap().auto_review_before_pr);
    }

    #[test]
    fn a_second_review_shows_the_known_findings_with_what_was_decided() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        let reviews = ["sha111", "sha111", "sha222"].map(|sha| sample_review(&thread.project_id, Some(&thread.id), sha));
        for review in &reviews {
            store.create_code_review(review).unwrap();
        }
        let found = |review: &CodeReview, line, title, explanation| {
            let (severity, category) = (ReviewSeverity::High, ReviewCategory::Bug);
            sample_finding(&review.id, &thread.project_id, &review.head_sha, "./src/lib.rs", line, severity, category, title, explanation)
        };
        let [open, dismissed, fixed] = [
            found(&reviews[0], 42, "Off-by-one slice end", "Panics when the slice is empty."),
            found(&reviews[0], 50, "Lost error", "The error is dropped."),
            found(&reviews[0], 60, "Wrong unit", "Seconds are read as minutes."),
        ];
        assert_eq!(store.save_review_findings(&reviews[0].id, &[open.clone(), dismissed.clone(), fixed.clone()]).unwrap(), 0);
        store.update_review_finding_status(&dismissed.id, FindingStatus::Dismissed).unwrap();
        store.update_review_finding_status(&fixed.id, FindingStatus::Fixed).unwrap();

        // The same three, told in other words.
        let again = [
            found(&reviews[1], 42, "  off-by-one   slice end ", "An empty slice makes it panic."),
            found(&reviews[1], 50, "Lost error", "Nobody sees that it failed."),
            found(&reviews[1], 60, "Wrong unit", "It mixes up minutes and seconds."),
        ];
        assert_eq!(store.save_review_findings(&reviews[1].id, &again).unwrap(), 3);
        let shown = |review: &CodeReview| -> Vec<(String, FindingStatus)> {
            store.get_code_review(&review.id).unwrap().unwrap().findings.into_iter().map(|f| (f.id, f.status)).collect()
        };
        let expected =
            [(open.id.clone(), FindingStatus::Open), (dismissed.id.clone(), FindingStatus::Dismissed), (fixed.id, FindingStatus::Open)];
        assert_eq!(shown(&reviews[1]), expected);
        assert_eq!(shown(&reviews[0]), expected);

        // At another commit the open ones have to be found again. What was dismissed is still known.
        let known = store.earlier_review_findings(&thread.project_id, "sha222", 10).unwrap();
        assert_eq!(known.iter().map(|f| &f.id).collect::<Vec<_>>(), [&dismissed.id]);
        assert_eq!(store.save_review_findings(&reviews[2].id, &[found(&reviews[2], 42, "Off-by-one slice end", "")]).unwrap(), 0);
    }

    #[test]
    fn a_review_that_was_cut_off_has_failed() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        let done = sample_review(&thread.project_id, Some(&thread.id), "sha111");
        let running = CodeReview { status: "running".into(), ..sample_review(&thread.project_id, Some(&thread.id), "sha111") };
        store.create_code_review(&done).unwrap();
        store.create_code_review(&running).unwrap();
        store.end_cut_off_reviews().unwrap();
        assert_eq!(store.get_code_review(&done.id).unwrap().unwrap().status, "completed");
        let ended = store.get_code_review(&running.id).unwrap().unwrap();
        assert_eq!((ended.status.as_str(), ended.error.is_some()), ("failed", true));
    }

    #[test]
    fn summarize_findings_formats_clean_mixed_and_nits() {
        assert_eq!(summarize_findings(&[], 0), "No issues found");
        assert_eq!(summarize_findings(&[], 1), "No issues found · 1 nit filtered");
        assert_eq!(summarize_findings(&[], 3), "No issues found · 3 nits filtered");

        let make = |category| sample_finding("rev", "proj", "sha", "a.rs", 1, ReviewSeverity::High, category, "Title", "Expl");
        let mixed = vec![make(ReviewCategory::Bug), make(ReviewCategory::Bug), make(ReviewCategory::Security), make(ReviewCategory::Perf)];
        assert_eq!(summarize_findings(&mixed, 0), "2 bugs · 1 security · 1 perf · 0 nits");
        assert_eq!(
            summarize_findings(&[make(ReviewCategory::Bug), make(ReviewCategory::Correctness), make(ReviewCategory::Maintainability)], 1),
            "1 bug · 1 correctness · 1 maintainability · 1 nit"
        );
    }

    #[test]
    fn project_review_settings_default_false_and_round_trip() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        assert_eq!(store.project_review_settings(&thread.project_id).unwrap(), ProjectReviewSettings::default());
        let reviewer = Some(Reviewer { provider_id: "claude".into(), model: "opus".into() });
        for (auto_review_before_pr, reviewer) in [(true, None), (true, reviewer.clone()), (false, reviewer), (false, None)] {
            let settings = ProjectReviewSettings { auto_review_before_pr, reviewer };
            store.set_project_review_settings(&thread.project_id, &settings).unwrap();
            assert_eq!(store.project_review_settings(&thread.project_id).unwrap(), settings);
        }
    }
}
