//! What a turn needs from the database to survive two windows, a crash and a restart: its queue,
//! its approvals, and a copy of the reply while it is being written.
use crate::domain::{AutonomyPolicy, Project, QueuedThought, SubagentLane, TimelineItem, new_id};
use crate::store::{LANE_COLUMNS, Store, insert_timeline, is_about_a_fork, lane_from_row, note_copy_branch};
use anyhow::Result;
use chrono::Utc;
use rusqlite::{OptionalExtension, params};

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS running_turns (
        thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
        snapshot_json TEXT NOT NULL
    );
";

impl Store {
    /// What agents may do in a chat. One that somebody else asked for is supervised, whatever its project allows.
    pub fn autonomy_in(&self, project: &Project, thread_id: Option<&str>) -> AutonomyPolicy {
        if project.autonomy_policy.allows_mutating_shell() && thread_id.is_some_and(|id| self.is_from_outside(id)) {
            return AutonomyPolicy::Propose;
        }
        project.autonomy_policy
    }

    /// Remembers that somebody other than the owner asked for this chat. That stays, whatever becomes of its messages and
    /// its copy of the project, and its copies have it too.
    pub fn mark_from_outside(&self, thread_id: &str) -> Result<()> {
        self.connection().execute("UPDATE threads SET from_outside = 1 WHERE id = ?1", params![thread_id])?;
        Ok(())
    }

    /// When that can't be read, it is.
    pub fn is_from_outside(&self, thread_id: &str) -> bool {
        let sql = "SELECT EXISTS (SELECT 1 FROM threads WHERE id = ?1 AND from_outside = 1)";
        self.read_conn().prepare_cached(sql).and_then(|mut s| s.query_row(params![thread_id], |row| row.get(0))).unwrap_or(true)
    }

    /// Remembers that the person stopped this chat, or that they go on with it. Says whether that is new.
    pub fn set_stopped_by_person(&self, thread_id: &str, stopped: bool) -> Result<bool> {
        let sql = "UPDATE threads SET stopped_by_person = ?2 WHERE id = ?1 AND stopped_by_person != ?2";
        Ok(self.connection().execute(sql, params![thread_id, stopped])? > 0)
    }

    pub fn is_stopped_by_person(&self, thread_id: &str) -> Result<bool> {
        let sql = "SELECT EXISTS (SELECT 1 FROM threads WHERE id = ?1 AND stopped_by_person = 1)";
        Ok(self.read_conn().prepare_cached(sql)?.query_row(params![thread_id], |row| row.get(0))?)
    }

    /// Whether its messages can quote a stranger. They still do when the copy with the stranger's files is deleted.
    pub fn quotes_strangers(&self, thread_id: &str) -> bool {
        let conn = self.read_conn();
        let from_outside: bool = conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM threads WHERE id = ?1 AND from_outside = 1)")
            .and_then(|mut s| s.query_row(params![thread_id], |row| row.get(0)))
            .unwrap_or(true);
        from_outside || is_about_a_fork(&conn, thread_id).unwrap_or(true)
    }

    /// The details of the message a chat began with.
    pub fn began_with(&self, thread_id: &str) -> Result<Option<String>> {
        let sql = "SELECT metadata_json FROM timeline_items WHERE thread_id = ?1 AND lane_id IS NULL AND role = 'user'
                   ORDER BY created_at, rowid LIMIT 1";
        Ok(self.read_conn().prepare_cached(sql)?.query_row(params![thread_id], |row| row.get(0)).optional()?)
    }

    /// Saves a message made of queued ones and takes them off the queue in the same step, so a
    /// crash can neither send them twice nor lose them. `false` when one of them was already taken.
    pub fn send_queued_thoughts(&self, ids: &[String], message: &TimelineItem) -> Result<bool> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        for id in ids {
            let taken = tx.execute("UPDATE thought_queue SET status = 'absorbed' WHERE id = ?1 AND status = 'queued'", params![id])?;
            if taken == 0 {
                return Ok(false);
            }
        }
        insert_timeline(&tx, message, &self.blobs)?;
        tx.commit()?;
        Ok(true)
    }

    /// Takes one message off the queue for whoever handles it, until it is in the conversation or put back. False when someone
    /// else has it, or took it out.
    pub fn take_queued_thought(&self, id: &str) -> Result<bool> {
        let take = "UPDATE thought_queue SET status = 'starting' WHERE id = ?1 AND status = 'queued'";
        Ok(self.connection().execute(take, params![id])? == 1)
    }

    /// The same for all that waits in a thread, to steer with it.
    pub fn take_queued_thoughts(&self, project_id: &str, thread_id: &str) -> Result<Vec<QueuedThought>> {
        let items = self.list_queued_thoughts_for_thread(project_id, thread_id)?;
        let conn = self.connection();
        let mut take = conn.prepare("UPDATE thought_queue SET status = 'starting' WHERE id = ?1 AND status = 'queued'")?;
        let mut taken = Vec::new();
        for item in items {
            if take.execute(params![item.id])? == 1 {
                taken.push(item);
            }
        }
        Ok(taken)
    }

    /// Saves the message that was taken in its conversation, and is done with it in the queue in the same step.
    pub fn settle_queued_thought(&self, id: &str, message: &TimelineItem) -> Result<()> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        tx.execute("UPDATE thought_queue SET status = 'absorbed' WHERE id = ?1", params![id])?;
        insert_timeline(&tx, message, &self.blobs)?;
        tx.commit()?;
        Ok(())
    }

    /// Is done with messages that were taken, once they are in the conversation.
    pub fn end_taken_thoughts(&self, taken: &[QueuedThought]) -> Result<()> {
        let conn = self.connection();
        let mut end = conn.prepare("UPDATE thought_queue SET status = 'absorbed' WHERE id = ?1")?;
        for thought in taken {
            end.execute(params![thought.id])?;
        }
        Ok(())
    }

    /// Puts messages back in the queue that were taken and not settled: this one, or all when NB Code starts, because
    /// whoever took them is gone.
    pub fn put_thoughts_back(&self, id: Option<&str>) -> Result<()> {
        let put = "UPDATE thought_queue SET status = 'queued' WHERE status = 'starting' AND (?1 IS NULL OR id = ?1)";
        self.connection().execute(put, params![id])?;
        Ok(())
    }

    /// Moves a message the model never got to read from the conversation to the queue. `text` is what it was given,
    /// for words that are in no message, such as those the person said instead of a yes.
    pub fn requeue_steer(&self, thread_id: &str, message_id: &str, text: &str) -> Result<()> {
        let message = self.get_message(message_id)?;
        let content = message.as_ref().map_or(text, |message| message.content.as_str());
        let meta =
            message.as_ref().map(|item| serde_json::from_str::<serde_json::Value>(&item.metadata_json)).transpose()?.unwrap_or_default();
        let parts: Vec<(usize, usize, bool)> = match meta.get("queue_parts") {
            Some(parts) => serde_json::from_value(parts.clone())?,
            None => vec![(0, content.len(), meta["by_agent"] == true)],
        };
        anyhow::ensure!(!parts.is_empty(), "Missing queue contents");
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM timeline_items WHERE id = ?1 AND thread_id=?2", params![message_id, thread_id])?;
        for (start, end, agent) in parts {
            let words = content.get(start..end).ok_or_else(|| anyhow::anyhow!("Invalid queue offsets"))?;
            tx.execute(
                "INSERT INTO thought_queue (id, project_id, thread_id, content, status, created_at, by_agent)
                 SELECT ?1, project_id, id, ?3, 'queued', ?4, ?5 FROM threads WHERE id = ?2",
                params![new_id("tht"), thread_id, words, Utc::now().to_rfc3339(), agent],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Takes a message of the person out of a thread and returns it.
    pub fn take_out(&self, thread_id: &str, message_id: &str) -> Result<Option<TimelineItem>> {
        let message = self.list_thread_timeline(thread_id, 200)?.into_iter().find(|item| item.id == message_id && item.role == "user");
        if message.is_some() {
            self.connection().execute("DELETE FROM timeline_items WHERE id = ?1", params![message_id])?;
        }
        Ok(message)
    }

    /// Records the copy a helper writes in: its folder, its branch and what it started with.
    pub fn save_lane_copy(&self, lane: &SubagentLane) -> Result<()> {
        let [folder, branch, own_folder, own_branch] = lane.copy_columns();
        let conn = self.connection();
        conn.execute(
            "UPDATE subagent_lanes SET worktree_path = ?1, branch = ?2, own_folder = ?3, own_branch = ?4, start_commit = ?5,
             start_tree = ?6 WHERE id = ?7",
            params![folder, branch, own_folder, own_branch, lane.start_commit, lane.start_tree, lane.id],
        )?;
        note_copy_branch(&conn, folder, branch)?;
        Ok(())
    }

    /// Records what a helper runs on from now on, so that its next message goes there too.
    pub fn save_lane_route(&self, lane: &SubagentLane) -> Result<()> {
        self.connection().execute(
            "UPDATE subagent_lanes SET provider_id = ?1, model = ?2, effort = ?3 WHERE id = ?4",
            params![lane.provider_id, lane.model, lane.effort, lane.id],
        )?;
        Ok(())
    }

    /// Remembers whether NB Code chose what a helper runs on, or somebody named it.
    pub fn save_lane_auto_route(&self, lane_id: &str, is_auto: bool) -> Result<()> {
        self.connection().execute("UPDATE subagent_lanes SET auto_route = ?1 WHERE id = ?2", params![is_auto, lane_id])?;
        Ok(())
    }

    /// Whether another provider may go on with the work of a helper. Versions that didn't write it down did so only for
    /// helpers on the cluster.
    pub fn lane_is_auto_routed(&self, lane_id: &str) -> Result<bool> {
        let sql = "SELECT COALESCE(auto_route, provider_id = 'fleet-local' AND crew_id IS NULL) FROM subagent_lanes WHERE id = ?1";
        Ok(self.read_conn().prepare_cached(sql)?.query_row(params![lane_id], |row| row.get(0))?)
    }

    /// From now on this is the person's task, whoever called the helper first.
    pub fn person_called_lane(&self, lane_id: &str) -> Result<()> {
        self.connection().execute("UPDATE subagent_lanes SET by_agent = 0 WHERE id = ?1", params![lane_id])?;
        Ok(())
    }

    /// Records the files with which the work of a helper held up, as a tree.
    pub fn save_proven_tree(&self, lane_id: &str, tree: &str) -> Result<()> {
        self.connection().execute("UPDATE subagent_lanes SET proven_tree = ?1 WHERE id = ?2", params![tree, lane_id])?;
        Ok(())
    }

    pub fn proven_tree(&self, lane_id: &str) -> Result<Option<String>> {
        let tree = "SELECT proven_tree FROM subagent_lanes WHERE id = ?1";
        Ok(self.read_conn().prepare_cached(tree)?.query_row(params![lane_id], |row| row.get(0)).optional()?.flatten())
    }

    /// The helpers that have a copy of their own on the disk: all of them, or those of a thread.
    pub fn lanes_with_a_copy(&self, thread_id: Option<&str>) -> Result<Vec<SubagentLane>> {
        let conn = self.read_conn();
        let mut statement = conn.prepare(&format!(
            "SELECT {LANE_COLUMNS} FROM subagent_lanes
             WHERE COALESCE(own_folder, worktree_path) IS NOT NULL AND (?1 IS NULL OR parent_thread_id = ?1)"
        ))?;
        let lanes = statement.query_map(params![thread_id], lane_from_row)?.collect::<rusqlite::Result<_>>()?;
        Ok(lanes)
    }

    /// Records that a helper no longer has a copy of its own.
    pub fn forget_lane_copy(&self, lane_id: &str) -> Result<()> {
        self.connection().execute(
            "UPDATE subagent_lanes SET worktree_path = NULL, branch = NULL, own_folder = NULL, own_branch = NULL,
             start_commit = NULL, start_tree = NULL, proven_tree = NULL WHERE id = ?1",
            params![lane_id],
        )?;
        Ok(())
    }

    /// Keeps a copy of a turn while it runs, for the next start if this one never ends it.
    pub fn save_running_turn(&self, thread_id: &str, snapshot_json: &str) -> Result<()> {
        copy_running_turn(&self.connection(), thread_id, snapshot_json)
    }

    pub fn clear_running_turn(&self, thread_id: &str) -> Result<()> {
        self.connection().execute("DELETE FROM running_turns WHERE thread_id = ?1", params![thread_id])?;
        Ok(())
    }

    /// The turns that were still running when the app last went away.
    pub fn list_running_turns(&self) -> Result<Vec<(String, String)>> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare("SELECT thread_id, snapshot_json FROM running_turns")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

pub(crate) fn copy_running_turn(conn: &rusqlite::Connection, thread_id: &str, snapshot_json: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO running_turns (thread_id, snapshot_json) VALUES (?1, ?2)
         ON CONFLICT(thread_id) DO UPDATE SET snapshot_json = excluded.snapshot_json",
        params![thread_id, snapshot_json],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PullRequestLink;
    use crate::domain::{ApprovalRequest, AutonomyPolicy, Project, SandboxMode, Thread, ThreadKind};

    fn thread() -> (Store, Thread, String) {
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now();
        let project = store
            .upsert_project(&Project {
                id: new_id("proj"),
                title: "Turns".into(),
                workspace_root: "/tmp/nb-code-turns".into(),
                default_provider: "p".into(),
                default_model: "m".into(),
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
        let epoch = store.get_active_epoch(&project.id).unwrap().id;
        (store, thread, epoch)
    }

    fn message(thread: &Thread, epoch: &str, content: &str, metadata: &str) -> TimelineItem {
        TimelineItem {
            id: new_id("msg"),
            project_id: thread.project_id.clone(),
            epoch_id: epoch.into(),
            thread_id: Some(thread.id.clone()),
            lane_id: None,
            role: "user".into(),
            content: content.into(),
            metadata_json: metadata.into(),
            tokens_in: 0,
            tokens_out: 0,
            cached_tokens: 0,
            provider_id: None,
            model: None,
            node: None,
            latency_ms: None,
            created_at: Utc::now(),
        }
    }

    fn contents(store: &Store, thread: &Thread) -> Vec<String> {
        store.list_thread_timeline(&thread.id, 50).unwrap().into_iter().map(|i| i.content).collect()
    }

    #[test]
    fn a_chat_from_outside_is_supervised_whatever_the_project_allows() {
        let (store, thread, _) = thread();
        let mut project = store.get_project(&thread.project_id).unwrap().unwrap();
        project.autonomy_policy = AutonomyPolicy::FullBypass;
        let own = store.create_thread(&project.id, ThreadKind::Task, "Mine".into(), None, None, None, None).unwrap();
        assert_eq!(store.autonomy_in(&project, Some(&thread.id)), AutonomyPolicy::FullBypass);

        store.mark_from_outside(&thread.id).unwrap();
        assert_eq!(store.autonomy_in(&project, Some(&thread.id)), AutonomyPolicy::Propose);
        assert_eq!(store.autonomy_in(&project, Some(&own.id)), AutonomyPolicy::FullBypass, "the others go on as before");
        assert_eq!(store.autonomy_in(&project, None), AutonomyPolicy::FullBypass);

        project.autonomy_policy = AutonomyPolicy::Manual;
        assert_eq!(store.autonomy_in(&project, Some(&thread.id)), AutonomyPolicy::Manual);
    }

    #[test]
    fn a_chat_stays_from_outside_without_its_messages_and_in_every_copy() {
        let (store, thread, epoch) = thread();
        store.mark_from_outside(&thread.id).unwrap();
        let first = message(&thread, &epoch, "from outside", "{}");
        insert_timeline(&store.connection(), &first, &store.blobs).unwrap();
        let (fork, _) = store.fork_thread(&thread.id, None, None).unwrap();
        store.rewind_thread_timeline(&thread.id, Some(&first.id), first.created_at).unwrap();
        assert!(contents(&store, &thread).is_empty());
        let (empty_fork, _) = store.fork_thread(&thread.id, None, None).unwrap();

        for (id, copy) in [(&thread.id, "/tmp/nb-one"), (&fork.id, "/tmp/nb-two"), (&empty_fork.id, "/tmp/nb-three")] {
            assert!(store.is_from_outside(id));
            store.set_thread_worktree(id, Some(copy), Some("b"), Some("main")).unwrap();
            assert!(store.is_outside_copy(copy).unwrap(), "{copy}");
        }
        let own = store.create_thread(&thread.project_id, ThreadKind::Task, "Mine".into(), None, None, None, None).unwrap();
        store.set_thread_worktree(&own.id, Some("/tmp/nb-mine"), Some("b"), Some("main")).unwrap();
        assert!(!store.is_from_outside(&own.id) && !store.is_outside_copy("/tmp/nb-mine").unwrap());
        assert!(!store.is_from_outside(&store.fork_thread(&own.id, None, None).unwrap().0.id));
    }

    #[test]
    fn a_chat_about_a_fork_quotes_strangers_also_without_its_copy() {
        let (store, thread, _) = thread();
        let chat = |title: &str| store.create_thread(&thread.project_id, ThreadKind::Task, title.into(), None, None, None, None).unwrap();
        let works_in = |id: &str, copy: Option<&str>| store.set_thread_worktree(id, copy, copy.map(|_| "b"), copy.map(|_| "main")).unwrap();
        let pull = |id: &str, fork_by: Option<&str>| {
            store
                .save_pull_request(&PullRequestLink {
                    thread_id: id.into(),
                    url: "https://github.com/ada/site/pull/42".into(),
                    number: 42,
                    title: "Tidy up".into(),
                    status: "ready".into(),
                    fork_by: fork_by.map(String::from),
                    watch: None,
                    created_at: Utc::now(),
                })
                .unwrap()
        };
        works_in(&thread.id, Some("/tmp/nb-fork"));
        store.mark_outside_copy(&thread.project_id, "/tmp/nb-fork").unwrap();
        pull(&thread.id, Some("rita"));
        assert!(store.quotes_strangers(&thread.id));
        let before = store.fork_thread(&thread.id, None, None).unwrap().0;
        works_in(&thread.id, None);
        let after = store.fork_thread(&thread.id, None, None).unwrap().0;
        works_in(&after.id, Some("/tmp/nb-after"));
        assert!([&thread, &before, &after].iter().all(|chat| store.quotes_strangers(&chat.id)));

        let from_slack = chat("From Slack");
        store.mark_from_outside(&from_slack.id).unwrap();
        assert!(store.quotes_strangers(&from_slack.id));

        // A chat started from a stranger's branch has no pull request link, only the note of whose files its copy holds.
        let from_branch = chat("From branch");
        works_in(&from_branch.id, Some("/tmp/nb-from-branch"));
        store.mark_outside_copy_of(&thread.project_id, "/tmp/nb-from-branch", "pull request #42 by mona").unwrap();
        assert!(store.quotes_strangers(&from_branch.id));
        works_in(&from_branch.id, None);
        assert!(store.quotes_strangers(&from_branch.id));
        assert!(store.quotes_strangers(&store.fork_thread(&from_branch.id, None, None).unwrap().0.id));

        // The person's own: a copy, work that came back from Boat (marked with or without its name), a member's fork PR,
        // and what they offer to others from their own fork.
        let (own, boat, boat_named, member, offered) = (chat("Own"), chat("Boat"), chat("Boat named"), chat("Member"), chat("Offered"));
        for (chat, copy) in [
            (&own, "/tmp/nb-own"),
            (&boat, "/tmp/nb-boat"),
            (&boat_named, "/tmp/nb-boat-named"),
            (&member, "/tmp/nb-member"),
            (&offered, "/tmp/nb-offered"),
        ] {
            works_in(&chat.id, Some(copy));
        }
        store.mark_outside_copy(&thread.project_id, "/tmp/nb-boat").unwrap();
        store.mark_outside_copy_of(&thread.project_id, "/tmp/nb-boat-named", crate::outside::FROM_BOAT).unwrap();
        store.mark_outside_copy_of(&thread.project_id, "/tmp/nb-member", "pull request #41 by rita").unwrap();
        crate::outside::author_may_write(std::path::Path::new("/tmp/nb-member")).unwrap();
        pull(&boat.id, None);
        pull(&member.id, Some("rita"));
        pull(&offered.id, Some("ada"));
        for chat in [&own, &boat, &boat_named, &member, &offered] {
            assert!(!store.quotes_strangers(&chat.id), "{}", chat.title);
            works_in(&chat.id, None);
            assert!(!store.quotes_strangers(&store.fork_thread(&chat.id, None, None).unwrap().0.id), "{}", chat.title);
            assert!(!store.quotes_strangers(&chat.id), "{}", chat.title);
        }
    }

    #[test]
    fn queued_messages_are_sent_once_or_not_at_all() {
        let (store, thread, epoch) = thread();
        let first = store.enqueue_thought(&thread.project_id, &thread.id, "one").unwrap();
        let second = store.enqueue_thought(&thread.project_id, &thread.id, "two").unwrap();
        let ids = [first.id.clone(), second.id.clone()];

        assert!(store.send_queued_thoughts(&ids, &message(&thread, &epoch, "one\n\ntwo", "{}")).unwrap());
        assert!(!store.send_queued_thoughts(&ids, &message(&thread, &epoch, "again", "{}")).unwrap());
        assert_eq!(contents(&store, &thread), ["one\n\ntwo"]);

        // One was withdrawn in another window: nothing goes out, and the other one stays queued.
        let kept = store.enqueue_thought(&thread.project_id, &thread.id, "kept").unwrap();
        let gone = store.enqueue_thought(&thread.project_id, &thread.id, "gone").unwrap();
        store.delete_queued_thought(&gone.id).unwrap();
        let ids = [kept.id.clone(), gone.id];
        assert!(!store.send_queued_thoughts(&ids, &message(&thread, &epoch, "kept\n\ngone", "{}")).unwrap());
        let left = store.list_queued_thoughts_for_thread(&thread.project_id, &thread.id).unwrap();
        assert_eq!(left.iter().map(|t| &t.id).collect::<Vec<_>>(), [&kept.id]);
    }

    #[test]
    fn taking_the_queue_leaves_what_it_did_not_hand_over() {
        let (store, thread, _) = thread();
        for i in 0..45 {
            store.enqueue_thought(&thread.project_id, &thread.id, &format!("m{i}")).unwrap();
        }
        let taken = store.take_queued_thoughts(&thread.project_id, &thread.id).unwrap().len();
        let left = store.list_queued_thoughts_for_thread(&thread.project_id, &thread.id).unwrap().len();
        assert_eq!(taken + left, 45);
    }

    #[test]
    fn what_was_taken_when_nb_code_closed_waits_again() {
        let (store, thread, _) = thread();
        for text in ["sent", "call", "after it"] {
            store.enqueue_thought(&thread.project_id, &thread.id, text).unwrap();
        }
        let taken = store.take_queued_thoughts(&thread.project_id, &thread.id).unwrap();
        store.end_taken_thoughts(&taken[..1]).unwrap();
        store.put_thoughts_back(None).unwrap();
        let waiting = store.list_queued_thoughts_for_thread(&thread.project_id, &thread.id).unwrap();
        assert_eq!(waiting.iter().map(|one| one.content.as_str()).collect::<Vec<_>>(), ["call", "after it"]);
    }

    #[test]
    fn a_queued_message_has_one_taker_and_goes_back_to_its_place() {
        let (store, thread, _) = thread();
        let ids: Vec<String> =
            ["first", "second"].map(|text| store.enqueue_thought(&thread.project_id, &thread.id, text).unwrap().id).into();
        let waiting = || store.list_queued_thoughts_for_thread(&thread.project_id, &thread.id).unwrap();
        assert!(store.take_queued_thought(&ids[0]).unwrap() && !store.take_queued_thought(&ids[0]).unwrap());
        assert_eq!(waiting().iter().map(|next| next.content.as_str()).collect::<Vec<_>>(), ["second"]);
        store.put_thoughts_back(Some(&ids[0])).unwrap();
        assert_eq!(waiting().iter().map(|next| next.content.as_str()).collect::<Vec<_>>(), ["first", "second"]);
        assert!(store.delete_queued_thought(&ids[0]).unwrap() && !store.take_queued_thought(&ids[0]).unwrap(), "it was taken out");
    }

    #[test]
    fn an_unread_steer_moves_to_the_queue() {
        let (store, thread, epoch) = thread();
        store.append_timeline(&message(&thread, &epoch, "go left", "{}")).unwrap();
        let steer = message(&thread, &epoch, "go left", r#"{"kind":"steer"}"#);
        store.append_timeline(&steer).unwrap();
        store.requeue_steer(&thread.id, &steer.id, "go left, as the model got it").unwrap();
        assert_eq!(contents(&store, &thread), ["go left"]);
        let queued = store.list_queued_thoughts_for_thread(&thread.project_id, &thread.id).unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].content, "go left");
        store.requeue_steer(&thread.id, "", "no, use pnpm").unwrap();
        let queued = store.list_queued_thoughts_for_thread(&thread.project_id, &thread.id).unwrap();
        assert_eq!(queued.last().unwrap().content, "no, use pnpm", "it was said to a question and is in no message");
        assert_eq!(contents(&store, &thread), ["go left"]);
    }

    #[test]
    fn a_running_turn_is_kept_until_it_ends() {
        let (store, thread, _) = thread();
        store.save_running_turn(&thread.id, r#"{"text":"a"}"#).unwrap();
        store.save_running_turn(&thread.id, r#"{"text":"ab"}"#).unwrap();
        assert_eq!(store.list_running_turns().unwrap(), [(thread.id.clone(), r#"{"text":"ab"}"#.into())]);
        store.clear_running_turn(&thread.id).unwrap();
        assert!(store.list_running_turns().unwrap().is_empty());
    }

    #[test]
    fn an_approval_is_answered_once() {
        let (store, thread, _) = thread();
        store
            .create_approval(&ApprovalRequest {
                id: "appr".into(),
                project_id: thread.project_id.clone(),
                thread_id: Some(thread.id.clone()),
                lane_id: None,
                tool_name: "run_command".into(),
                canonical_args_json: "{}".into(),
                observation_digest: None,
                call_digest: "digest".into(),
                reason: "rm".into(),
                status: "pending".into(),
                created_at: Utc::now(),
                decided_at: None,
            })
            .unwrap();
        assert_eq!(store.decide_approval("appr", false).unwrap().unwrap().status, "denied");
        assert!(store.decide_approval("appr", true).unwrap().is_none());
        assert!(!store.take_approval(&thread.project_id, Some(&thread.id), None, "digest").unwrap());
    }

    fn helper(id: &str, thread: &Thread, epoch: &str) -> SubagentLane {
        serde_json::from_value(serde_json::json!({
            "id": id, "project_id": thread.project_id, "parent_epoch_id": epoch, "parent_thread_id": thread.id, "title": "L",
            "agent_role": "builder", "status": "running", "provider_id": "p", "model": "m",
            "effort": "high", "prompt": "", "gates": [],
            "created_at": Utc::now(), "updated_at": Utc::now(),
        }))
        .unwrap()
    }

    #[test]
    fn a_helper_waits_with_what_it_said_or_neither_is_saved() {
        let (store, thread, epoch) = thread();
        let said = |id: &str, lane: &str| TimelineItem {
            id: id.into(),
            thread_id: None,
            lane_id: Some(lane.into()),
            ..message(&thread, &epoch, "Half of it", "{}")
        };
        let of = |lane: &str| {
            let words = store.list_timeline(&thread.project_id, None, Some(lane), 20).unwrap();
            (store.get_lane(lane).unwrap().unwrap().status, words.len())
        };
        store.create_lane(&helper("works", &thread, &epoch)).unwrap();
        store.create_lane(&SubagentLane { status: "stopped".into(), ..helper("stopped", &thread, &epoch) }).unwrap();
        assert!(store.lane_waits("works", "Later", &[said("one", "works")]).unwrap());
        assert_eq!(of("works"), ("queued".into(), 1));
        assert!(!store.lane_waits("stopped", "Later", &[said("two", "stopped")]).unwrap());
        assert_eq!(of("stopped"), ("stopped".into(), 0), "nothing is added to one that was stopped");

        store.create_lane(&helper("full", &thread, &epoch)).unwrap();
        store
            .connection()
            .execute_batch("CREATE TRIGGER full BEFORE INSERT ON timeline_items BEGIN SELECT RAISE(ABORT, 'disk full'); END")
            .unwrap();
        assert!(store.lane_waits("full", "Later", &[said("three", "full")]).is_err());
        assert_eq!(of("full"), ("running".into(), 0));
        assert!(store.lane_waits("full", "Later", &[]).unwrap(), "it can wait without its words");
    }

    #[test]
    fn whether_a_helper_may_change_its_provider_is_known_for_old_ones_too() {
        let (store, thread, epoch) = thread();
        let on = |id: &str, provider: &str, crew: Option<&str>| {
            let crew_id = crew.map(String::from);
            store.create_lane(&SubagentLane { provider_id: provider.into(), crew_id, ..helper(id, &thread, &epoch) }).unwrap();
            store.lane_is_auto_routed(id).unwrap()
        };
        let old = [on("hub", "p", None), on("cluster", "fleet-local", None), on("agent", "fleet-local", Some("crew_bugs"))];
        assert_eq!(old, [false, true, false], "as the version that made them did it");
        store.save_lane_auto_route("hub", true).unwrap();
        store.save_lane_auto_route("cluster", false).unwrap();
        assert_eq!(["hub", "cluster"].map(|id| store.lane_is_auto_routed(id).unwrap()), [true, false]);
    }

    #[test]
    fn an_older_version_does_not_see_the_copy_of_a_named_agent() {
        let (store, thread, epoch) = thread();
        let (folder, branch) = (Some("/tmp/copy".to_string()), Some("nb/copy".to_string()));
        let named = SubagentLane { crew_id: Some("crew_bugs".into()), worktree_path: folder, branch, ..helper("named", &thread, &epoch) };
        store.create_lane(&named).unwrap();
        let old = |lane: &str| -> (Option<String>, Option<String>) {
            let sql = "SELECT worktree_path, branch FROM subagent_lanes WHERE id = ?1";
            store.connection().query_row(sql, params![lane], |row| Ok((row.get(0)?, row.get(1)?))).unwrap()
        };
        assert_eq!(old("named"), (None, None), "it would merge the branch of the whole thread");
        assert_eq!(store.get_lane("named").unwrap().unwrap().branch.as_deref(), Some("nb/copy"));
        assert_eq!(store.lanes_with_a_copy(Some(&thread.id)).unwrap().len(), 1);

        let unnamed = SubagentLane { crew_id: None, id: "unnamed".into(), ..named };
        store.create_lane(&unnamed).unwrap();
        assert_eq!(old("unnamed").1.as_deref(), Some("nb/copy"), "it knows those");
        store.forget_lane_copy("named").unwrap();
        assert_eq!(store.lanes_with_a_copy(None).unwrap().len(), 1);
    }

    /// Git and Repowise ask, before they start something in a folder that an agent could have changed.
    #[test]
    fn a_project_with_a_sandboxed_helper_counts_as_sandboxed() {
        use crate::SandboxMode::{Off, WorkspaceWrite};
        let (store, thread, epoch) = thread();
        store.set_project_sandbox_mode(&thread.project_id, Off).unwrap();
        store.set_thread_sandbox_mode(&thread.id, Some(WorkspaceWrite)).unwrap();
        let root = format!("/tmp/{}", crate::new_id("helped"));
        let its = store.get_project(&thread.project_id).unwrap().unwrap();
        let other = crate::Project { id: crate::new_id("proj"), title: "Other".into(), workspace_root: root.clone(), ..its };
        let other = store.upsert_project(&other).unwrap();
        let folder = std::path::Path::new(&root);
        let known = || (crate::outside::sandbox_of(folder, folder).is_some(), store.strictest_sandbox(&other.id).unwrap());
        assert_eq!(known(), (false, Off));
        store.create_lane(&SubagentLane { project_id: other.id.clone(), ..helper("elsewhere", &thread, &epoch) }).unwrap();
        assert_eq!(known(), (true, WorkspaceWrite));
    }

    #[test]
    fn subagents_cut_off_by_a_restart_stop_counting_as_running() {
        let (store, thread, epoch) = thread();
        store.create_lane(&helper("lane", &thread, &epoch)).unwrap();
        assert_eq!(store.count_running_lanes(), 1);
        assert_eq!(store.reconcile_stale_lanes().unwrap(), ["lane"]);
        assert_eq!(store.count_running_lanes(), 0);
        let lane = store.get_lane("lane").unwrap().unwrap();
        assert_eq!(lane.status, "failed");
        assert!(lane.activity_detail.unwrap().contains("Retry"));
    }
}
