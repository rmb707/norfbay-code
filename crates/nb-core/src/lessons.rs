//! What named agents learned: notes on a problem that took a search, kept once the work that came of it held up.
//!
//! Each stands for itself and is never rewritten together with the others, which is how such notes get lost. One that
//! didn't help goes again. An agent is told the one that fits its task best, because more of them make agents worse
//! (see docs/agents.md).

use crate::crew::CrewMember;
use crate::new_id;
use crate::store::Store;
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Per agent and project. The least useful one makes room.
const MOST_KEPT: usize = 40;
const MOST_CHARS: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lesson {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub crew_id: String,
    /// What someone sees or has to do when this is of use.
    pub when: String,
    /// The files it is about.
    pub place: String,
    pub why: String,
    /// What worked.
    #[serde(rename = "do")]
    pub what: String,
    /// How that was checked.
    #[serde(default)]
    pub shown_by: String,
    #[serde(default)]
    pub helped: i64,
    #[serde(default)]
    pub hurt: i64,
    #[serde(default = "Utc::now")]
    pub created_at: DateTime<Utc>,
}

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS lessons (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        crew_id TEXT NOT NULL,
        body TEXT NOT NULL,
        helped INTEGER NOT NULL DEFAULT 0,
        hurt INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_lessons ON lessons(crew_id, project_id);";

/// Takes a block that is meant for NB Code out of an answer. What is left is for the person.
pub fn take_block(answer: &str, kind: &str) -> (String, Option<String>) {
    let Some((before, rest)) = answer.split_once(&format!("```{kind}\n")) else { return (answer.into(), None) };
    let (block, after) = rest.split_once("```").unwrap_or((rest, ""));
    let left = format!("{}\n\n{}", before.trim_end(), after.trim_start());
    (left.trim().into(), Some(block.trim().into()))
}

/// Takes the note for later out of an answer.
pub fn take_from(answer: &str) -> (String, Option<Lesson>) {
    let (left, block) = take_block(answer, "lesson");
    let block = block.unwrap_or_default();
    let field = |name: &str| {
        let line = block.lines().find_map(|line| line.trim().strip_prefix(name)?.strip_prefix(':'))?.trim();
        (!line.is_empty()).then(|| line.chars().take(MOST_CHARS).collect())
    };
    let lesson = || {
        Some(Lesson {
            id: String::new(),
            project_id: String::new(),
            crew_id: String::new(),
            when: field("When")?,
            place: field("Where")?,
            why: field("Why")?,
            what: field("Do")?,
            shown_by: String::new(),
            helped: 0,
            hurt: 0,
            created_at: Utc::now(),
        })
    };
    (left, lesson())
}

/// The words a text is about, without the short ones that every text has.
fn words(text: &str) -> HashSet<String> {
    let parts = text.split(|c: char| !c.is_alphanumeric()).filter(|word| word.chars().count() > 3);
    // Good enough for "uploads" to find "upload".
    parts.map(|word| word.to_lowercase().trim_end_matches('s').to_string()).filter(|word| !COMMON.contains(&word.as_str())).collect()
}

const COMMON: [&str; 26] = [
    "about", "after", "again", "also", "because", "been", "before", "could", "does", "doe", "file", "from", "have", "into", "just", "make",
    "should", "that", "them", "then", "there", "thi", "what", "when", "with", "work",
];

/// How much two texts are about the same thing: from 0 to 1, by the shorter one.
fn alike(one: &HashSet<String>, other: &HashSet<String>) -> f64 {
    let both = one.intersection(other).count();
    if both < 2 { 0.0 } else { both as f64 / one.len().min(other.len()) as f64 }
}

/// The lesson that fits a task or a failure best, when one fits at all.
pub fn best_for<'a>(lessons: &'a [Lesson], text: &str) -> Option<&'a Lesson> {
    let asked = words(text);
    let fit = |lesson: &Lesson| alike(&words(&format!("{} {}", lesson.when, lesson.place)), &asked);
    let fitting = lessons.iter().map(|lesson| (fit(lesson), lesson)).filter(|(fit, _)| *fit >= 0.3);
    fitting
        .max_by(|(a, one), (b, other)| a.total_cmp(b).then((one.helped - one.hurt).cmp(&(other.helped - other.hurt))))
        .map(|(_, best)| best)
}

impl std::fmt::Display for Lesson {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "When: {}\nWhere: {}\nWhy: {}\nDo: {}\nShown by: {}", self.when, self.place, self.why, self.what, self.shown_by)
    }
}

fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Lesson>> {
    let (body, project_id, helped, hurt) = (r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
    Ok(serde_json::from_str::<Lesson>(&body).ok().map(|lesson| Lesson { project_id, helped, hurt, ..lesson }))
}

impl Store {
    /// Keeps a lesson. One about the same thing makes way for it.
    pub fn learn(&self, member: &CrewMember, project_id: &str, lesson: Lesson) -> Result<Lesson> {
        let lesson = Lesson { id: new_id("lesson"), project_id: project_id.into(), crew_id: member.id.clone(), ..lesson };
        let about = |lesson: &Lesson| words(&format!("{} {}", lesson.when, lesson.place));
        let known: Vec<Lesson> = self.lessons_of(&member.id)?.into_iter().filter(|known| known.project_id == project_id).collect();
        let same = known.iter().filter(|known| alike(&about(known), &about(&lesson)) > 0.7);
        let least = known.iter().min_by_key(|known| (known.helped - known.hurt, known.created_at)).filter(|_| known.len() >= MOST_KEPT);
        for old in same.chain(least) {
            self.forget_lesson(&old.id)?;
        }
        self.connection().execute(
            "INSERT INTO lessons (id, project_id, crew_id, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![lesson.id, lesson.project_id, lesson.crew_id, serde_json::to_string(&lesson)?, lesson.created_at.to_rfc3339()],
        )?;
        Ok(lesson)
    }

    /// What everybody learned in a project.
    pub fn lessons_in(&self, project_id: &str) -> Result<Vec<Lesson>> {
        self.lessons("project_id", project_id)
    }

    pub fn lessons_of(&self, crew_id: &str) -> Result<Vec<Lesson>> {
        self.lessons("crew_id", crew_id)
    }

    /// The newest first.
    fn lessons(&self, column: &str, value: &str) -> Result<Vec<Lesson>> {
        let conn = self.connection();
        let mut statement = conn.prepare(&format!(
            "SELECT body, project_id, helped, hurt FROM lessons WHERE {column} = ?1 ORDER BY created_at DESC, rowid DESC"
        ))?;
        let lessons = statement.query_map(params![value], from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(lessons.into_iter().flatten().collect())
    }

    pub fn forget_lesson(&self, id: &str) -> Result<bool> {
        Ok(self.connection().execute("DELETE FROM lessons WHERE id = ?1", params![id])? > 0)
    }

    /// How the work went that a lesson was told for. One that went wrong twice, and more often than not, is forgotten.
    pub fn judge_lesson(&self, id: &str, helped: bool) -> Result<()> {
        let column = if helped { "helped" } else { "hurt" };
        self.connection().execute(&format!("UPDATE lessons SET {column} = {column} + 1 WHERE id = ?1"), params![id])?;
        self.connection().execute("DELETE FROM lessons WHERE id = ?1 AND hurt > 1 AND hurt > helped", params![id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = "It was the limit of the proxy.\n\n```lesson\nWhen: an upload over 1 MB ends with error 413\nWhere: deploy/nginx.conf\nWhy: the proxy has a limit of its own\nDo: raise client_max_body_size there\n```\n";

    #[test]
    fn a_lesson_is_taken_out_of_the_answer() {
        let (answer, lesson) = take_from(ANSWER);
        assert_eq!(answer, "It was the limit of the proxy.");
        assert_eq!(lesson.unwrap().place, "deploy/nginx.conf");
        assert_eq!(take_from("Nothing new.").0, "Nothing new.");
        let (answer, lesson) = take_from("Done.\n```lesson\nWhen: always\n```\nBye.");
        assert_eq!((answer.as_str(), lesson), ("Done.\n\nBye.", None), "half a lesson is none, and still not for the person");
    }

    #[test]
    fn the_one_that_fits_is_told_and_one_that_misleads_is_forgotten() {
        let (store, thread, _) = crate::store::tests::thread_with(&[]);
        let bugs: CrewMember = serde_json::from_value(serde_json::json!({ "id": "c1", "name": "bugs", "does": "d" })).unwrap();
        let lesson = take_from(ANSWER).1.unwrap();
        store.learn(&bugs, &thread.project_id, lesson.clone()).unwrap();
        let other = Lesson { when: "the clock shows the wrong day".into(), place: "src/clock.ts".into(), ..lesson.clone() };
        store.learn(&bugs, &thread.project_id, other).unwrap();
        let again = Lesson { what: "raise both limits".into(), ..lesson };
        store.learn(&bugs, &thread.project_id, again).unwrap();

        let known = store.lessons_in(&thread.project_id).unwrap();
        assert_eq!(known.len(), 2, "the newer one about the upload is instead of the first");
        let told = best_for(&known, "Large uploads fail with an error").expect("it is about uploads");
        assert_eq!(told.what, "raise both limits");
        assert_eq!(best_for(&known, "Rename the settings page"), None);

        store.judge_lesson(&told.id, true).unwrap();
        for _ in 0..2 {
            store.judge_lesson(&told.id, false).unwrap();
        }
        assert_eq!(store.lessons_of("c1").unwrap().len(), 1, "wrong twice and right once");
    }
}
