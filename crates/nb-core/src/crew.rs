//! Agents a person gave a name and one job. They stay, and each task they get runs as a helper.

use crate::domain::{AgentRole, SubagentLane};
use crate::playbooks::{self, Playbook, Proof};
use crate::store::{LANE_COLUMNS, Store, lane_from_row};
use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

const MOST_NAME_CHARS: usize = 24;
const MOST_DOES_CHARS: usize = 80;
const MOST_JOB_CHARS: usize = 20_000;

/// What an agent may do. Fixed in code, whatever its job says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hands {
    /// Reads files and the web, and runs commands that change nothing.
    #[default]
    Look,
    /// Also changes files, in a copy of its own.
    Change,
    /// Also uses a browser and screens.
    Screens,
}

impl Hands {
    pub fn role(self) -> AgentRole {
        match self {
            Hands::Look => AgentRole::Scout,
            Hands::Change => AgentRole::Builder,
            Hands::Screens => AgentRole::Operator,
        }
    }

    /// What a helper with this role may do.
    pub fn of(role: AgentRole) -> Self {
        match role {
            AgentRole::Builder => Hands::Change,
            AgentRole::Operator => Hands::Screens,
            _ => Hands::Look,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrewMember {
    #[serde(default)]
    pub id: String,
    /// What it is called with, after an `@`. One word.
    #[serde(default)]
    pub name: String,
    /// Its job in a few words, for people and for the agents that hand it work.
    #[serde(default)]
    pub does: String,
    /// What it owns and what good looks like, in the person's own words.
    #[serde(default)]
    pub job: String,
    #[serde(default)]
    pub hands: Hands,
    /// Both or neither: without them it uses the model of the thread it is called into.
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// A command that has to pass before a task counts as done.
    #[serde(default)]
    pub check: Option<String>,
    /// How NB Code sees that its work was done. Without it, as for the job it came with.
    #[serde(default)]
    pub proof: Option<Proof>,
    /// The job it came with, whose page it follows as long as it has no job of its own.
    #[serde(default)]
    pub like: Option<String>,
    /// Without it nothing is kept of what it learned, and it is told nothing of that.
    #[serde(default = "yes")]
    pub learns: bool,
    /// The project it belongs to. Without one it is offered everywhere.
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default = "Utc::now")]
    pub created_at: DateTime<Utc>,
}

fn yes() -> bool {
    true
}

impl CrewMember {
    /// The agent that comes with a job. Its id is always the same, so that it can be linked to before it has joined.
    pub fn with_job(job: &Playbook) -> Self {
        Self {
            id: format!("crew_{}", job.name),
            name: job.name.into(),
            does: job.does.into(),
            job: String::new(),
            hands: job.hands,
            provider_id: None,
            model: None,
            effort: None,
            check: None,
            proof: None,
            like: Some(job.name.into()),
            learns: true,
            project_id: None,
            created_at: Utc::now(),
        }
    }

    pub fn playbook(&self) -> Option<&'static Playbook> {
        self.like.as_deref().and_then(playbooks::find)
    }

    pub fn proof(&self) -> Proof {
        self.proof_with(self.hands)
    }

    /// The same for a task in which it may do less than usual.
    pub fn proof_with(&self, hands: Hands) -> Proof {
        self.proof.or(self.playbook().map(|job| job.proof)).filter(|proof| proof.fits(hands)).unwrap_or_default()
    }

    /// What it does and how: the person's words, or else the page of the job it came with.
    pub fn page(&self) -> &str {
        match self.playbook() {
            _ if !self.job.is_empty() => &self.job,
            Some(job) => job.text,
            None => &self.does,
        }
    }

    /// Trims what was typed, and says what is wrong with the rest.
    pub fn tidy(mut self) -> Result<Self> {
        self.name = self.name.trim().trim_start_matches('@').to_lowercase();
        let fits = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
        if self.name.is_empty() || !self.name.chars().all(fits) {
            bail!("The name has to be one word of letters and digits, such as `bugs`.");
        }
        if self.name.chars().count() > MOST_NAME_CHARS {
            bail!("The name can have {MOST_NAME_CHARS} letters at most.");
        }
        (self.does, self.job) = (self.does.trim().into(), self.job.trim().into());
        if self.does.chars().count() > MOST_DOES_CHARS {
            bail!("Say what it does in {MOST_DOES_CHARS} letters at most. The rest goes into its job.");
        }
        if self.job.chars().count() > MOST_JOB_CHARS {
            bail!("The job can have {MOST_JOB_CHARS} letters at most.");
        }
        // A page that nobody changed stays the one of the job, which gets better with the app.
        if self.playbook().is_some_and(|job| job.text.trim() == self.job) {
            self.job.clear();
        }
        self.proof = self.proof.filter(|proof| self.playbook().is_none_or(|job| job.proof != *proof));
        if self.does.is_empty() && self.job.is_empty() {
            bail!("Say what its job is.");
        }
        for field in [&mut self.provider_id, &mut self.model, &mut self.effort, &mut self.check, &mut self.like, &mut self.project_id] {
            *field = field.take().map(|text| text.trim().to_string()).filter(|text| !text.is_empty());
        }
        if self.provider_id.is_none() || self.model.is_none() {
            (self.provider_id, self.model) = (None, None);
        }
        if self.proof.is_some_and(|proof| !proof.fits(self.hands)) {
            bail!("Its work can't be shown that way with what it may do. Choose another proof.");
        }
        Ok(self)
    }

    /// Whether it is offered in this project.
    pub fn is_in(&self, project_id: &str) -> bool {
        self.project_id.as_deref().is_none_or(|own| own == project_id)
    }
}

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS crew (
        id TEXT PRIMARY KEY,
        body TEXT NOT NULL,
        created_at TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS crew_drafts (
        id TEXT PRIMARY KEY,
        body TEXT NOT NULL,
        created_at TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS crew_sent_away (job TEXT PRIMARY KEY);";

/// An agent the person hasn't agreed to yet: another agent suggests it, or they are trying it out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrewDraft {
    /// Its id is that of the draft, so that a task it is tried with is its own.
    #[serde(flatten)]
    pub member: CrewMember,
    /// The agent it would change.
    #[serde(default)]
    pub changes: Option<String>,
    /// The chat it was suggested in.
    #[serde(default)]
    pub thread_id: Option<String>,
}

impl Store {
    /// Keeps an agent. One that came with the app and was taken out is back with this.
    pub fn save_crew_member(&self, member: &CrewMember) -> Result<()> {
        if self.crew()?.iter().any(|other| other.name == member.name && other.id != member.id) {
            bail!("There is an agent called {} already.", member.name);
        }
        self.connection().execute("DELETE FROM crew_sent_away WHERE 'crew_' || job = ?1", params![member.id])?;
        self.connection().execute(
            "INSERT INTO crew (id, body, created_at) VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET body = excluded.body",
            params![member.id, serde_json::to_string(member)?, member.created_at.to_rfc3339()],
        )?;
        Ok(())
    }

    /// Everyone, the oldest first.
    pub fn crew(&self) -> Result<Vec<CrewMember>> {
        let conn = self.read_conn();
        let mut statement = conn.prepare("SELECT body FROM crew ORDER BY created_at, id")?;
        let bodies = statement.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        // One that a newer version wrote must not hide the others. It stays in the database.
        Ok(bodies.iter().filter_map(|body| serde_json::from_str(body).ok()).collect())
    }

    /// The agent with this id, which can be a draft.
    pub fn crew_member(&self, id: &str) -> Result<Option<CrewMember>> {
        let find = "SELECT body FROM crew WHERE id = ?1 UNION ALL SELECT body FROM crew_drafts WHERE id = ?1";
        let body: Option<String> = self.read_conn().prepare_cached(find)?.query_row(params![id], |r| r.get(0)).optional()?;
        Ok(body.map(|b| serde_json::from_str(&b)).transpose()?)
    }

    /// What it did stays in the threads it did it in. What it learned goes. One that came with the app doesn't come back.
    pub fn delete_crew_member(&self, id: &str) -> Result<bool> {
        let job = id.strip_prefix("crew_").and_then(playbooks::find);
        if let Some(job) = job {
            self.connection().execute("INSERT OR IGNORE INTO crew_sent_away (job) VALUES (?1)", params![job.name])?;
        }
        self.connection().execute("DELETE FROM lessons WHERE crew_id = ?1", params![id])?;
        Ok(self.connection().execute("DELETE FROM crew WHERE id = ?1", params![id])? > 0 || job.is_some())
    }

    /// The jobs whose agents the person took out.
    pub fn crew_sent_away(&self) -> Result<Vec<String>> {
        let conn = self.read_conn();
        let mut statement = conn.prepare("SELECT job FROM crew_sent_away")?;
        let jobs = statement.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(jobs)
    }

    pub fn save_crew_draft(&self, draft: &CrewDraft) -> Result<()> {
        self.connection().execute(
            "INSERT INTO crew_drafts (id, body, created_at) VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET body = excluded.body",
            params![draft.member.id, serde_json::to_string(draft)?, draft.member.created_at.to_rfc3339()],
        )?;
        Ok(())
    }

    /// The newest first.
    pub fn crew_drafts(&self) -> Result<Vec<CrewDraft>> {
        let conn = self.read_conn();
        let mut statement = conn.prepare("SELECT body FROM crew_drafts ORDER BY created_at DESC, id")?;
        let bodies = statement.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(bodies.iter().filter_map(|body| serde_json::from_str(body).ok()).collect())
    }

    /// Takes a draft away. What it was tried with belongs to the agent it became, if it became one.
    pub fn end_crew_draft(&self, id: &str, became: Option<&str>) -> Result<bool> {
        if let Some(agent) = became {
            for table in ["subagent_lanes", "lessons"] {
                self.connection().execute(&format!("UPDATE {table} SET crew_id = ?1 WHERE crew_id = ?2"), params![agent, id])?;
            }
        }
        Ok(self.connection().execute("DELETE FROM crew_drafts WHERE id = ?1", params![id])? > 0)
    }

    /// The tasks an agent got in this project, the newest first.
    pub fn crew_tasks_in(&self, project_id: &str, crew_id: &str, most: usize) -> Result<Vec<SubagentLane>> {
        let conn = self.read_conn();
        let mut statement = conn.prepare(&format!(
            "SELECT {LANE_COLUMNS} FROM subagent_lanes WHERE crew_id = ?1 AND project_id = ?2 ORDER BY created_at DESC LIMIT ?3"
        ))?;
        let lanes = statement.query_map(params![crew_id, project_id, most as i64], lane_from_row)?.collect::<rusqlite::Result<_>>()?;
        Ok(lanes)
    }

    /// The tasks an agent got, the newest first.
    pub fn crew_tasks(&self, crew_id: &str, most: usize) -> Result<Vec<SubagentLane>> {
        let conn = self.read_conn();
        let mut statement =
            conn.prepare(&format!("SELECT {LANE_COLUMNS} FROM subagent_lanes WHERE crew_id = ?1 ORDER BY created_at DESC LIMIT ?2"))?;
        let lanes = statement.query_map(params![crew_id, most as i64], lane_from_row)?.collect::<rusqlite::Result<_>>()?;
        Ok(lanes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(name: &str) -> CrewMember {
        serde_json::from_value(serde_json::json!({ "id": name, "name": name, "does": "Fixes what breaks" })).unwrap()
    }

    #[test]
    fn a_name_is_one_word_and_belongs_to_one_agent() {
        assert_eq!(member(" @Bugs ").tidy().unwrap().name, "bugs");
        for name in ["", "two words", "a/b", "](x"] {
            assert!(member(name).tidy().is_err(), "{name}");
        }
        assert!(CrewMember { does: " ".into(), ..member("idle") }.tidy().is_err(), "it has no job");

        let store = Store::open_in_memory().unwrap();
        store.save_crew_member(&member("bugs")).unwrap();
        store.save_crew_member(&CrewMember { does: "Fixes more".into(), ..member("bugs") }).unwrap();
        assert!(store.save_crew_member(&CrewMember { id: "other".into(), ..member("bugs") }).is_err());
        assert_eq!(store.crew().unwrap().len(), 1);
        assert_eq!(store.crew_member("bugs").unwrap().unwrap().does, "Fixes more");
    }

    #[test]
    fn an_agent_that_was_saved_with_a_face_still_opens() {
        let store = Store::open_in_memory().unwrap();
        let body = r#"{"id":"notes","name":"notes","face":"scribe","color":"teal","does":"Writes the notes"}"#;
        store.connection().execute("INSERT INTO crew (id, body, created_at) VALUES ('notes', ?1, '')", [body]).unwrap();
        assert_eq!(store.crew().unwrap()[0].does, "Writes the notes");
    }

    #[test]
    fn a_draft_is_no_agent_until_it_becomes_one() {
        let store = Store::open_in_memory().unwrap();
        store.save_crew_draft(&CrewDraft { member: member("notes"), changes: None, thread_id: None }).unwrap();
        assert!(store.crew().unwrap().is_empty() && store.crew_member("notes").unwrap().is_some());
        assert_eq!(store.crew_drafts().unwrap()[0].member.name, "notes");
        assert!(store.end_crew_draft("notes", Some("crew_1")).unwrap() && store.crew_member("notes").unwrap().is_none());
    }

    #[test]
    fn an_agent_that_was_taken_out_stays_out_until_it_is_brought_back() {
        let store = Store::open_in_memory().unwrap();
        let bugs = CrewMember::with_job(playbooks::find("bugs").unwrap());
        assert!(store.delete_crew_member(&bugs.id).unwrap() && !store.delete_crew_member("crew_nobody").unwrap());
        assert_eq!(store.crew_sent_away().unwrap(), ["bugs"]);
        store.save_crew_member(&bugs).unwrap();
        assert!(store.crew_sent_away().unwrap().is_empty());
    }

    #[test]
    fn what_shows_its_work_fits_what_it_may_do() {
        let timed = CrewMember { proof: Some(Proof::Faster), ..member("quick") };
        assert!(timed.clone().tidy().is_err(), "it changes nothing that could be faster");
        assert!(CrewMember { hands: Hands::Change, ..timed }.tidy().is_ok());
        let bugs = CrewMember::with_job(playbooks::find("bugs").unwrap());
        assert_eq!((bugs.proof(), member("own").proof()), (Proof::FailedFirst, Proof::Checks));
        assert_eq!(bugs.proof_with(Hands::Look), Proof::Checks, "where nothing may change it can't show a fix");
        assert_eq!(CrewMember { proof: Some(Proof::Checks), ..bugs }.proof(), Proof::Checks, "the person decides");
    }

    #[test]
    fn half_a_model_is_no_model() {
        let half = CrewMember { model: Some("m".into()), check: Some(" ".into()), ..member("bugs") }.tidy().unwrap();
        assert_eq!((half.model, half.check), (None, None));
    }
}
