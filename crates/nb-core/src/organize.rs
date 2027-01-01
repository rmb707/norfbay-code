//! Where people put their threads: pinned, put off until later, read or unread, and in which project.
//! None of this counts as activity, so putting a thread in its place never moves it up in the list.

use crate::domain::{Thread, ThreadKind, new_id};
use crate::store::{PLACE, Store, parse_dt};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const RULE_RUNS_KEPT: i64 = 20;

/// Something a rule did with threads by itself.
#[derive(Debug, Clone, Serialize)]
pub struct RuleRun {
    pub id: String,
    pub rule: String,
    /// Their ids, and their titles at that time.
    pub threads: Vec<(String, String)>,
    pub at: String,
    /// Somebody has seen the message about it.
    pub told: bool,
}

/// Put off until the agent is done, instead of until a time.
pub const UNTIL_FINISHED: &str = "finished";
/// Named by a person. The app never changes such a name.
pub const BY_PERSON: &str = "person";
pub const BY_APP: &str = "app";
/// Its first message is its name until there is a better one.
pub const BY_FIRST_MESSAGE: &str = "message";
/// What a thread is called until it has a name.
pub const UNNAMED: &str = "New thread";
/// The project of the threads that have none. Each works in a folder of its own.
pub const NO_PROJECT: &str = "no-project";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThreadPlace {
    /// Its position among the pinned threads, the lowest first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<i64>,
    /// When it comes back: a time, or `UNTIL_FINISHED`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<String>,
    /// When it came back, until somebody opens it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub woke_at: Option<String>,
    /// `None` for names from before this was kept: they may be a person's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named_by: Option<String>,
}

impl ThreadPlace {
    pub(crate) const COLUMNS: &str = "pinned_rank, snoozed_until, woke_at, named_by";

    pub(crate) fn from_row(r: &Row<'_>, at: usize) -> rusqlite::Result<Self> {
        Ok(Self { pinned: r.get(at)?, snoozed_until: r.get(at + 1)?, woke_at: r.get(at + 2)?, named_by: r.get(at + 3)? })
    }
}

/// What a person can do with one thread or many.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Organize {
    Settle,
    Reopen,
    Archive,
    Pin,
    Unpin,
    Snooze { until: String },
    Wake,
    Move { project_id: String },
    Rename { title: String },
}

/// A thread as it was before a change, to put it back. The change says which part of it counts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Before {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub status: String,
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(flatten)]
    pub place: ThreadPlace,
    pub updated_at: DateTime<Utc>,
}

impl From<Thread> for Before {
    fn from(t: Thread) -> Self {
        Self {
            id: t.id,
            project_id: t.project_id,
            title: t.title,
            status: t.status,
            worktree_path: t.worktree_path,
            place: t.place,
            updated_at: t.updated_at,
        }
    }
}

/// Written the same way every time, so that times compare as text.
fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn snooze_until(until: &str) -> Result<String> {
    if until == UNTIL_FINISHED {
        return Ok(until.into());
    }
    let at = DateTime::parse_from_rfc3339(until).ok().context("Choose a day and a time to bring the thread back.")?.with_timezone(&Utc);
    if at <= Utc::now() {
        bail!("Choose a time in the future.");
    }
    Ok(stamp(at))
}

impl Store {
    /// Changes one thread and returns it as it was. An error says why it was left alone.
    pub fn organize_thread(&self, thread_id: &str, change: &Organize) -> Result<Before> {
        let thread = self.get_thread(thread_id)?.context("This thread no longer exists.")?;
        if thread.kind == ThreadKind::Master && *change != Organize::Archive {
            bail!("The project's master thread stays where it is.");
        }
        let before = Before::from(thread);
        let now = Utc::now().to_rfc3339();
        match change {
            Organize::Settle | Organize::Archive => {
                let status = if *change == Organize::Settle { "completed" } else { "archived" };
                let mut db = self.connection();
                let conn = db.transaction()?;
                conn.execute(
                    "UPDATE threads SET status = ?1, snoozed_until = NULL, woke_at = NULL, updated_at = ?2 WHERE id = ?3",
                    params![status, now, thread_id],
                )?;
                crate::store::set_master_enabled_for_thread(&conn, thread_id, false)?;
                crate::swarm::free_what_nobody_uses(&conn)?;
                conn.commit()?;
            }
            Organize::Reopen => {
                self.connection()
                    .execute("UPDATE threads SET status = 'active', updated_at = ?1 WHERE id = ?2", params![now, thread_id])?;
            }
            Organize::Pin => {
                self.connection().execute(
                    "UPDATE threads SET pinned_rank = (SELECT COALESCE(MIN(pinned_rank), 1) - 1 FROM threads)
                     WHERE id = ?1 AND pinned_rank IS NULL",
                    params![thread_id],
                )?;
            }
            Organize::Unpin => {
                self.connection().execute("UPDATE threads SET pinned_rank = NULL WHERE id = ?1", params![thread_id])?;
            }
            Organize::Snooze { until } => {
                self.connection().execute(
                    "UPDATE threads SET snoozed_until = ?1, woke_at = NULL,
                            status = CASE WHEN status = 'completed' THEN 'active' ELSE status END
                     WHERE id = ?2",
                    params![snooze_until(until)?, thread_id],
                )?;
            }
            Organize::Wake => {
                self.connection().execute("UPDATE threads SET snoozed_until = NULL, woke_at = NULL WHERE id = ?1", params![thread_id])?;
            }
            Organize::Move { project_id } => self.move_thread(&before, project_id, None)?,
            Organize::Rename { title } => {
                let title = title.trim();
                if title.is_empty() {
                    bail!("A thread needs a name.");
                }
                self.connection()
                    .execute("UPDATE threads SET title = ?1, named_by = ?2 WHERE id = ?3", params![title, BY_PERSON, thread_id])?;
            }
        }
        Ok(before)
    }

    /// Takes a change back. What happened to the thread since stays: only what the change touched is restored.
    pub fn put_thread_back(&self, before: &Before, change: &Organize) -> Result<()> {
        let now = self.get_thread(&before.id)?.context("This thread no longer exists.")?;
        let place = &before.place;
        let as_changed = match change {
            Organize::Settle => now.status == "completed",
            Organize::Archive => now.status == "archived",
            Organize::Reopen => now.status == "active",
            Organize::Pin | Organize::Unpin => true,
            Organize::Snooze { .. } => now.place.snoozed_until.is_some(),
            Organize::Wake => now.place.snoozed_until.is_none(),
            Organize::Move { project_id } => now.project_id == *project_id,
            Organize::Rename { title } => now.title == title.trim(),
        };
        if !as_changed {
            bail!("It was changed again in the meantime.");
        }
        match change {
            Organize::Settle | Organize::Archive | Organize::Reopen => {
                if !["active", "completed", "archived"].contains(&before.status.as_str()) {
                    bail!("A thread is either active, settled or archived.");
                }
                let mut db = self.connection();
                let tx = db.transaction()?;
                tx.execute(
                    "UPDATE threads SET status = ?1, snoozed_until = ?2, woke_at = ?3, updated_at = ?4 WHERE id = ?5",
                    params![before.status, place.snoozed_until, place.woke_at, before.updated_at.to_rfc3339(), before.id],
                )?;
                crate::store::set_master_enabled_for_thread(&tx, &before.id, before.status == "active")?;
                tx.commit()?;
            }
            Organize::Pin | Organize::Unpin => {
                self.connection().execute("UPDATE threads SET pinned_rank = ?1 WHERE id = ?2", params![place.pinned, before.id])?;
            }
            Organize::Snooze { .. } | Organize::Wake => {
                self.connection().execute(
                    "UPDATE threads SET snoozed_until = ?1, woke_at = ?2, status = ?3 WHERE id = ?4",
                    params![place.snoozed_until, place.woke_at, before.status, before.id],
                )?;
            }
            Organize::Move { .. } => self.move_thread(&now.into(), &before.project_id, before.worktree_path.as_deref())?,
            Organize::Rename { .. } => {
                self.connection().execute(
                    "UPDATE threads SET title = ?1, named_by = ?2 WHERE id = ?3",
                    params![before.title, place.named_by, before.id],
                )?;
            }
        }
        Ok(())
    }

    /// Takes a thread and its messages to another project. Its subagents stay: they work in the folder of the old one.
    fn move_thread(&self, thread: &Before, project_id: &str, folder: Option<&str>) -> Result<()> {
        if self.is_loop_thread(&thread.id)? {
            bail!("A Loop belongs to its project. Keep its thread here or copy the plan to the other project.");
        }
        if thread.project_id == project_id {
            bail!("The thread is already in this project.");
        }
        if thread.worktree_path.is_some() && thread.project_id != NO_PROJECT {
            bail!("This thread works in its own copy of its project. Merge or discard that first.");
        }
        let project = self.get_project(project_id)?.context("This project no longer exists.")?;
        let runs_elsewhere = self.get_thread(&thread.id)?.is_some_and(|thread| !thread.runs_on.is_empty());
        if project.id == NO_PROJECT && runs_elsewhere {
            bail!("Chats without a project work on this computer. Move this chat here first.");
        }
        let epoch = self.get_active_epoch(&project.id)?;
        let folder = match folder {
            _ if project.id != NO_PROJECT => None,
            Some(folder) => Some(folder.to_string()),
            None => Some(self.new_scratch_folder()?),
        };
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        // The agent's own session belongs to the old folder. It gets the conversation from here instead.
        tx.execute(
            "UPDATE threads SET project_id = ?1, active_epoch_id = NULL, worktree_path = ?2,
                    provider_session_id = NULL, provider_session_driver = NULL
             WHERE id = ?3",
            params![project.id, folder, thread.id],
        )?;
        tx.execute(
            "UPDATE timeline_items SET project_id = ?1, epoch_id = ?2 WHERE thread_id = ?3 AND lane_id IS NULL",
            params![project.id, epoch.id, thread.id],
        )?;
        for table in ["thought_queue", "approvals"] {
            tx.execute(&format!("UPDATE {table} SET project_id = ?1 WHERE thread_id = ?2"), params![project.id, thread.id])?;
        }
        tx.commit()?;
        drop(conn);
        // Search keeps the project with each message.
        self.index_thread(&thread.id)
    }

    /// Where threads without a project have their folders.
    pub fn scratch_root(&self) -> PathBuf {
        self.file().unwrap_or_else(|| crate::nb_home_dir().join("nb")).with_file_name("scratch")
    }

    /// An empty folder for a thread without a project.
    pub fn new_scratch_folder(&self) -> Result<String> {
        let base = self.scratch_root();
        let id = new_id("t");
        let folder = base.join(format!("{}-{}", Utc::now().format("%Y-%m-%d"), &id[id.len() - 6..]));
        std::fs::create_dir_all(&folder).with_context(|| format!("could not create {}", folder.display()))?;
        Ok(folder.to_string_lossy().into_owned())
    }

    /// Pins these threads in this order. Pinned ones that are not named follow in the order they had.
    pub fn order_pinned_threads(&self, thread_ids: &[String]) -> Result<()> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let mut order = thread_ids.to_vec();
        let pinned: Vec<String> = tx
            .prepare("SELECT id FROM threads WHERE pinned_rank IS NOT NULL ORDER BY pinned_rank")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        order.extend(pinned.into_iter().filter(|id| !thread_ids.contains(id)));
        for (rank, id) in order.iter().enumerate() {
            tx.execute("UPDATE threads SET pinned_rank = ?1 WHERE id = ?2 AND kind != 'master'", params![rank as i64 + 1, id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Names a thread for the person, unless they chose its name themselves. `by` says what it was named from.
    pub fn name_thread(&self, thread_id: &str, title: &str, by: &str) -> Result<bool> {
        let named = self.connection().execute(
            "UPDATE threads SET title = ?1, named_by = ?2
             WHERE id = ?3 AND (named_by IN (?4, ?5) OR (named_by IS NULL AND title IN ('', ?6)))",
            params![title, by, thread_id, BY_APP, BY_FIRST_MESSAGE, UNNAMED],
        )?;
        Ok(named > 0)
    }

    /// Brings a snoozed thread back to the top. `false` when it wasn't snoozed.
    pub fn wake_thread(&self, thread_id: &str) -> Result<bool> {
        let now = Utc::now();
        let woke = self.connection().execute(
            "UPDATE threads SET snoozed_until = NULL, woke_at = ?1, updated_at = ?2 WHERE id = ?3 AND snoozed_until IS NOT NULL",
            params![stamp(now), now.to_rfc3339(), thread_id],
        )?;
        Ok(woke > 0)
    }

    /// Snoozed threads whose time has come, and all that wait for their agent.
    pub fn threads_to_wake(&self, now: DateTime<Utc>) -> Result<Vec<Thread>> {
        let due: Vec<String> = self
            .connection()
            .prepare_cached("SELECT id FROM threads WHERE snoozed_until <= ?1 OR snoozed_until = ?2")?
            .query_map(params![stamp(now), UNTIL_FINISHED], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        due.iter().filter_map(|id| self.get_thread(id).transpose()).collect()
    }

    /// Remembers what waits for the person in a thread, or that they have seen it.
    pub fn set_thread_unread(&self, thread_id: &str, unread: Option<(&str, &str)>) -> Result<()> {
        self.connection().prepare_cached("UPDATE threads SET unread = ?1, unread_detail = ?2 WHERE id = ?3")?.execute(params![
            unread.map(|u| u.0),
            unread.map(|u| u.1),
            thread_id
        ])?;
        Ok(())
    }

    /// The hint that a thread is back goes away when somebody opens it.
    pub fn forget_wake(&self, thread_id: &str) -> Result<bool> {
        let seen =
            self.connection().execute("UPDATE threads SET woke_at = NULL WHERE id = ?1 AND woke_at IS NOT NULL", params![thread_id])?;
        Ok(seen > 0)
    }

    /// Every thread with something unread: its id, the state and the words for it.
    pub fn unread_threads(&self) -> Result<Vec<(String, String, String)>> {
        let conn = self.connection();
        let mut stmt = conn.prepare("SELECT id, unread, COALESCE(unread_detail, '') FROM threads WHERE unread IS NOT NULL")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The latest thread that has messages and still no name.
    pub fn unnamed_thread(&self) -> Result<Option<Thread>> {
        let id: Option<String> = self
            .connection()
            .prepare_cached(
                "SELECT id FROM threads WHERE title IN ('', ?1) AND named_by IS NULL AND kind = 'task' AND status != 'archived'
                   AND EXISTS (SELECT 1 FROM timeline_items i WHERE i.thread_id = threads.id AND i.role = 'user')
                 ORDER BY updated_at DESC LIMIT 1",
            )?
            .query_row(params![UNNAMED], |r| r.get(0))
            .optional()?;
        id.map_or(Ok(None), |id| self.get_thread(&id))
    }

    /// The first message a person wrote in a thread, and how many there are.
    pub fn first_message(&self, thread_id: &str) -> Result<Option<String>> {
        let sql = format!(
            "SELECT content FROM timeline_items WHERE thread_id = ?1 AND lane_id IS NULL AND role = 'user' ORDER BY {PLACE} LIMIT 1"
        );
        Ok(self.connection().query_row(&sql, params![thread_id], |r| r.get(0)).optional()?.map(|text| self.blobs.text(text)))
    }

    /// How many messages of the person there are up to this one.
    pub fn messages_up_to(&self, thread_id: &str, item_id: &str) -> Result<i64> {
        let sql = format!(
            "SELECT COUNT(*) FROM timeline_items WHERE thread_id = ?1 AND lane_id IS NULL AND role = 'user'
             AND ({PLACE}) <= (SELECT {PLACE} FROM timeline_items WHERE id = ?2)"
        );
        Ok(self.connection().query_row(&sql, params![thread_id, item_id], |r| r.get(0))?)
    }

    /// Finished threads nobody touched since then. Pinned and snoozed ones stay, and so does whatever waits for the person.
    pub fn threads_quiet_since(&self, then: DateTime<Utc>) -> Result<Vec<Thread>> {
        let quiet: Vec<(String, String)> = self
            .connection()
            .prepare(
                "SELECT id, updated_at FROM threads
                 WHERE status = 'active' AND kind != 'master' AND pinned_rank IS NULL AND snoozed_until IS NULL AND unread IS NULL
                   AND EXISTS (SELECT 1 FROM timeline_items i WHERE i.thread_id = threads.id AND i.role = 'assistant')",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let old = quiet.iter().filter(|(_, touched)| parse_dt(touched) < then);
        old.filter_map(|(id, _)| self.get_thread(id).transpose()).collect()
    }

    /// Threads that were settled or archived before then and have a separate copy of their project no other thread uses.
    pub fn settled_worktree_threads(&self, then: DateTime<Utc>) -> Result<Vec<Thread>> {
        let settled: Vec<(String, String)> = self
            .connection()
            .prepare(
                "SELECT id, updated_at FROM threads
                 WHERE status IN ('completed', 'archived') AND worktree_path != '' AND branch != '' AND project_id != ?1
                   AND NOT EXISTS (SELECT 1 FROM threads o WHERE o.worktree_path = threads.worktree_path AND o.id != threads.id AND o.status = 'active')",
            )?
            .query_map(params![NO_PROJECT], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let old = settled.iter().filter(|(_, touched)| parse_dt(touched) < then);
        old.filter_map(|(id, _)| self.get_thread(id).transpose()).collect()
    }

    /// Writes down what a rule did, and forgets what is long ago.
    pub fn add_rule_run(&self, rule: &str, threads: &[(String, String)]) -> Result<String> {
        let id = new_id("run");
        let conn = self.connection();
        conn.execute(
            "INSERT INTO rule_runs (id, rule, threads, at) VALUES (?1, ?2, ?3, ?4)",
            params![id, rule, serde_json::to_string(threads)?, stamp(Utc::now())],
        )?;
        conn.execute(
            "DELETE FROM rule_runs WHERE id NOT IN (SELECT id FROM rule_runs ORDER BY at DESC, rowid DESC LIMIT ?1)",
            params![RULE_RUNS_KEPT],
        )?;
        Ok(id)
    }

    /// What the rules did, the latest first.
    pub fn rule_runs(&self) -> Result<Vec<RuleRun>> {
        let conn = self.connection();
        let mut runs = conn.prepare("SELECT id, rule, threads, at, told FROM rule_runs ORDER BY at DESC, rowid DESC")?;
        let rows = runs.query_map([], |r| {
            let threads: String = r.get(2)?;
            Ok(RuleRun {
                id: r.get(0)?,
                rule: r.get(1)?,
                threads: serde_json::from_str(&threads).unwrap_or_default(),
                at: r.get(3)?,
                told: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn tell_rule_runs(&self) -> Result<()> {
        self.connection().execute("UPDATE rule_runs SET told = 1 WHERE told = 0", [])?;
        Ok(())
    }

    /// Takes a run off the list, to undo it.
    pub fn take_rule_run(&self, id: &str, rule: &str) -> Result<Option<RuleRun>> {
        let run = self.rule_runs()?.into_iter().find(|run| run.id == id && run.rule == rule);
        self.connection().execute("DELETE FROM rule_runs WHERE id = ?1 AND rule = ?2", params![id, rule])?;
        Ok(run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Project;
    use crate::store::tests::{Folder, OLD_VERSIONS, thread_with};
    use chrono::Duration;

    fn change(store: &Store, id: &str, change: Organize) -> Before {
        store.organize_thread(id, &change).unwrap()
    }

    /// Another project, made from the first one there is.
    fn project(store: &Store, title: &str) -> String {
        let (template, thread, _) = thread_with(&[]);
        let like = template.get_project(&thread.project_id).unwrap().unwrap();
        let root = format!("/tmp/nb-code-{title}");
        store
            .upsert_project(&Project { id: new_id("proj"), title: title.into(), workspace_root: root, active_epoch_id: None, ..like })
            .unwrap()
            .id
    }

    fn place(store: &Store, id: &str) -> ThreadPlace {
        store.get_thread(id).unwrap().unwrap().place
    }

    #[test]
    fn a_master_can_be_archived_restored_and_deleted() {
        let (store, child, _) = thread_with(&[("user", "keep this")]);
        let project = &child.project_id;
        let master = store.enable_project_master(project).unwrap();
        let enabled = || store.get_project(project).unwrap().unwrap().master_enabled;
        store.set_leader(&child.id, Some(&master.id)).unwrap();
        assert!(store.organize_thread(&master.id, &Organize::Settle).is_err());
        change(&store, &master.id, Organize::Archive);
        assert!(!enabled());
        store.update_thread(&master.id, None, Some("active"), None, None, None, None).unwrap();
        assert!(enabled());
        assert!(store.delete_thread(&master.id).unwrap());
        assert!(!enabled());
        assert!(store.get_thread(&child.id).unwrap().unwrap().led_by.is_none());
        assert_eq!(store.list_thread_timeline(&child.id, 10).unwrap()[0].content, "keep this");
        assert_ne!(store.enable_project_master(project).unwrap().id, master.id);
    }

    #[test]
    fn every_change_can_be_taken_back_exactly() {
        let (store, thread, _) = thread_with(&[("user", "hello")]);
        let other = project(&store, "Other");
        let original = store.get_thread(&thread.id).unwrap().unwrap();
        let tomorrow = (Utc::now() + Duration::days(1)).to_rfc3339();
        for step in [
            Organize::Settle,
            Organize::Archive,
            Organize::Pin,
            Organize::Snooze { until: tomorrow },
            Organize::Snooze { until: UNTIL_FINISHED.into() },
            Organize::Move { project_id: other.clone() },
            Organize::Rename { title: "Release notes".into() },
        ] {
            let before = change(&store, &thread.id, step.clone());
            let changed = store.get_thread(&thread.id).unwrap().unwrap();
            assert_ne!(serde_json::to_value(&changed).unwrap(), serde_json::to_value(&original).unwrap(), "{step:?} did something");
            store.put_thread_back(&before, &step).unwrap();
            let restored = store.get_thread(&thread.id).unwrap().unwrap();
            assert_eq!(serde_json::to_value(&restored).unwrap(), serde_json::to_value(&original).unwrap(), "{step:?}");
        }
    }

    #[test]
    fn taking_a_change_back_keeps_what_happened_since() {
        let (store, thread, _) = thread_with(&[("user", "hello")]);
        let before = change(&store, &thread.id, Organize::Settle);
        change(&store, &thread.id, Organize::Rename { title: "Named meanwhile".into() });
        store.put_thread_back(&before, &Organize::Settle).unwrap();
        let now = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!((now.status.as_str(), now.title.as_str()), ("active", "Named meanwhile"));
    }

    #[test]
    fn a_change_that_someone_else_followed_with_another_is_not_taken_back() {
        let (store, thread, _) = thread_with(&[("user", "hello")]);
        let (other, third) = (project(&store, "Other"), project(&store, "Third"));
        let rename = |title: &str| Organize::Rename { title: title.into() };
        let tomorrow = || Organize::Snooze { until: (Utc::now() + Duration::days(1)).to_rfc3339() };
        for (mine, theirs) in [
            (Organize::Settle, Organize::Archive),
            (tomorrow(), Organize::Archive),
            (tomorrow(), Organize::Settle),
            (rename("Mine"), rename("Theirs")),
            (Organize::Move { project_id: other.clone() }, Organize::Move { project_id: third.clone() }),
        ] {
            let before = change(&store, &thread.id, mine.clone());
            let undo_theirs = change(&store, &thread.id, theirs.clone());
            let now = serde_json::to_value(store.get_thread(&thread.id).unwrap().unwrap()).unwrap();
            assert!(store.put_thread_back(&before, &mine).is_err(), "{mine:?} after {theirs:?}");
            assert_eq!(serde_json::to_value(store.get_thread(&thread.id).unwrap().unwrap()).unwrap(), now, "{mine:?} after {theirs:?}");
            store.put_thread_back(&undo_theirs, &theirs).unwrap();
            store.put_thread_back(&before, &mine).unwrap();
        }
    }

    #[test]
    fn a_snoozed_thread_comes_back_at_the_top_with_a_hint() {
        let (store, thread, _) = thread_with(&[]);
        let now = Utc::now();
        change(&store, &thread.id, Organize::Snooze { until: (now + Duration::hours(1)).to_rfc3339() });
        assert!(store.threads_to_wake(now).unwrap().is_empty());
        let due = store.threads_to_wake(now + Duration::hours(2)).unwrap();
        assert_eq!(due.iter().map(|t| &t.id).collect::<Vec<_>>(), [&thread.id]);

        assert!(store.wake_thread(&thread.id).unwrap());
        assert!(!store.wake_thread(&thread.id).unwrap(), "only once");
        let woken = store.get_thread(&thread.id).unwrap().unwrap();
        assert!(woken.place.woke_at.is_some() && woken.updated_at > thread.updated_at);
        assert!(store.forget_wake(&thread.id).unwrap());
        assert_eq!(place(&store, &thread.id).woke_at, None);
    }

    #[test]
    fn a_time_that_makes_no_sense_changes_nothing() {
        let (store, thread, _) = thread_with(&[]);
        let yesterday = (Utc::now() - Duration::days(1)).to_rfc3339();
        for until in ["", "soon", yesterday.as_str()] {
            assert!(store.organize_thread(&thread.id, &Organize::Snooze { until: until.into() }).is_err(), "{until}");
        }
        assert_eq!(place(&store, &thread.id).snoozed_until, None);
    }

    #[test]
    fn settling_ends_a_snooze_and_snoozing_reopens() {
        let (store, thread, _) = thread_with(&[]);
        change(&store, &thread.id, Organize::Snooze { until: UNTIL_FINISHED.into() });
        change(&store, &thread.id, Organize::Settle);
        assert_eq!(place(&store, &thread.id).snoozed_until, None);
        change(&store, &thread.id, Organize::Snooze { until: UNTIL_FINISHED.into() });
        assert_eq!(store.get_thread(&thread.id).unwrap().unwrap().status, "active");
    }

    #[test]
    fn pins_keep_the_order_they_were_given() {
        let (store, a, _) = thread_with(&[]);
        let new = || store.create_thread(&a.project_id, ThreadKind::Task, "T".into(), None, None, None, None).unwrap().id;
        let (b, c) = (new(), new());
        let order = || {
            let mut pinned: Vec<_> = store.list_threads(&a.project_id, false).unwrap();
            pinned.retain(|t| t.place.pinned.is_some());
            pinned.sort_by_key(|t| t.place.pinned);
            pinned.into_iter().map(|t| t.id).collect::<Vec<_>>()
        };
        for id in [&a.id, &b, &c] {
            change(&store, id, Organize::Pin);
        }
        assert_eq!(order(), [&c, &b, &a.id].map(String::clone), "the newest pin is first");
        store.order_pinned_threads(&[a.id.clone(), c.clone()]).unwrap();
        assert_eq!(order(), [&a.id, &c, &b].map(String::clone), "one that was not named keeps its pin");
        let before = change(&store, &c, Organize::Unpin);
        store.put_thread_back(&before, &Organize::Unpin).unwrap();
        assert_eq!(order(), [&a.id, &c, &b].map(String::clone), "back in its old place");
    }

    #[test]
    fn a_moved_thread_takes_its_messages_along() {
        let (store, thread, _) = thread_with(&[("user", "zebra crossing"), ("assistant", "ok")]);
        store.set_thread_provider_session(&thread.id, "session", Some("claude_cli")).unwrap();
        store.enqueue_thought(&thread.project_id, &thread.id, "next").unwrap();
        let other = project(&store, "Other");
        change(&store, &thread.id, Organize::Move { project_id: other.clone() });

        let moved = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!((moved.project_id.as_str(), moved.provider_session_id), (other.as_str(), None));
        assert_eq!(store.list_thread_timeline(&thread.id, 10).unwrap().len(), 2);
        assert_eq!(store.list_queued_thoughts_for_thread(&other, &thread.id).unwrap().len(), 1);
        assert_eq!(store.search_messages("zebra", Some(&other), None, 10).unwrap().len(), 1, "search knows the new project");
        assert_eq!(store.search_messages("zebra", Some(&thread.project_id), None, 10).unwrap().len(), 0);
        store.delete_project(&thread.project_id).unwrap();
        assert_eq!(store.list_thread_timeline(&thread.id, 10).unwrap().len(), 2, "nothing of it is left in the old project");
    }

    #[test]
    fn a_thread_with_its_own_copy_of_the_project_is_not_moved() {
        let (store, thread, _) = thread_with(&[]);
        let other = project(&store, "Other");
        store.set_thread_worktree(&thread.id, Some("/tmp/copy"), Some("nb/x"), Some("main")).unwrap();
        let refused = store.organize_thread(&thread.id, &Organize::Move { project_id: other }).unwrap_err();
        assert!(refused.to_string().contains("own copy"), "{refused}");
        assert_eq!(store.get_thread(&thread.id).unwrap().unwrap().project_id, thread.project_id);
    }

    #[test]
    fn the_app_never_renames_what_a_person_named() {
        let (store, thread, _) = thread_with(&[]);
        assert!(!store.name_thread(&thread.id, "Guess", BY_APP).unwrap(), "an old name may be a person's");
        let unnamed = store.create_thread(&thread.project_id, ThreadKind::Task, UNNAMED.into(), None, None, None, None).unwrap().id;
        assert!(store.name_thread(&unnamed, "First guess", BY_APP).unwrap());
        assert!(store.name_thread(&unnamed, "Second guess", BY_APP).unwrap());
        change(&store, &unnamed, Organize::Rename { title: "Mine".into() });
        assert!(!store.name_thread(&unnamed, "Third guess", BY_APP).unwrap());
        store.update_thread(&unnamed, Some("Also mine"), None, None, None, None, None).unwrap();
        assert!(!store.name_thread(&unnamed, "Fourth guess", BY_APP).unwrap());
        assert_eq!(store.get_thread(&unnamed).unwrap().unwrap().title, "Also mine");
    }

    #[test]
    fn a_new_name_does_not_move_the_row() {
        let (store, thread, _) = thread_with(&[]);
        let before = store.get_thread(&thread.id).unwrap().unwrap().updated_at;
        store.update_thread(&thread.id, Some("Other"), None, None, None, None, None).unwrap();
        change(&store, &thread.id, Organize::Pin);
        assert_eq!(store.get_thread(&thread.id).unwrap().unwrap().updated_at, before);
    }

    #[test]
    fn what_waits_for_the_person_survives_a_restart() {
        let folder = Folder::new();
        let path = folder.0.join("nb.sqlite");
        let id = {
            let store = Store::open(&path).unwrap();
            let project = project(&store, "P");
            let id = store.create_thread(&project, ThreadKind::Task, "T".into(), None, None, None, None).unwrap().id;
            store.set_thread_unread(&id, Some(("done", "Reply ready"))).unwrap();
            id
        };
        let store = Store::open(&path).unwrap();
        assert_eq!(store.unread_threads().unwrap(), [(id.clone(), "done".to_string(), "Reply ready".to_string())]);
        store.set_thread_unread(&id, None).unwrap();
        assert!(store.unread_threads().unwrap().is_empty());
    }

    #[test]
    fn only_finished_quiet_threads_count_as_quiet() {
        let (store, thread, _) = thread_with(&[("user", "a"), ("assistant", "b")]);
        let later = Utc::now() + Duration::days(1);
        let quiet = || store.threads_quiet_since(later).unwrap().len();
        assert_eq!(quiet(), 1);
        assert_eq!(store.threads_quiet_since(Utc::now() - Duration::days(1)).unwrap().len(), 0);
        store.set_thread_unread(&thread.id, Some(("done", ""))).unwrap();
        assert_eq!(quiet(), 0, "a reply nobody read");
        store.set_thread_unread(&thread.id, None).unwrap();
        change(&store, &thread.id, Organize::Pin);
        assert_eq!(quiet(), 0, "pinned");
        let never_answered = store.create_thread(&thread.project_id, ThreadKind::Task, "T".into(), None, None, None, None).unwrap();
        assert!(store.threads_quiet_since(later).unwrap().iter().all(|t| t.id != never_answered.id));
    }

    #[test]
    fn threads_of_older_versions_open_without_a_place() {
        for old in OLD_VERSIONS {
            let folder = Folder::new();
            let store = Store::open(&folder.database(old)).unwrap();
            for project in store.list_projects().unwrap() {
                for thread in store.list_threads(&project.id, true).unwrap() {
                    assert_eq!(thread.place, ThreadPlace::default());
                    if thread.kind != ThreadKind::Master {
                        change(&store, &thread.id, Organize::Pin);
                    }
                }
            }
        }
    }
}
