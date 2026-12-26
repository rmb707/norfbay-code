//! What each reply of a thread did to the files: the tree from before it, and the one it left behind.

use crate::store::{Store, parse_dt};
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::params;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// Id of the checkpoint from before the reply.
    pub id: String,
    /// The start of the message it answers.
    pub label: String,
    pub before_tree: String,
    /// Missing while the reply runs, and for replies from before this was recorded.
    pub after_tree: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl Store {
    /// The replies of a thread whose message is still in it, newest first.
    pub fn list_replies(&self, thread_id: &str, limit: usize) -> Result<Vec<Reply>> {
        let conn = self.connection();
        let mut query = conn.prepare(
            "SELECT saved.id, saved.label, saved.tree_sha, saved.after_tree_sha, saved.created_at
             FROM turn_checkpoints saved JOIN timeline_items message ON message.id = saved.timeline_item_id
             WHERE saved.thread_id = ?1
             ORDER BY saved.created_at DESC
             LIMIT ?2",
        )?;
        let replies = query.query_map(params![thread_id, limit as i64], |row| {
            Ok(Reply {
                id: row.get(0)?,
                label: row.get(1)?,
                before_tree: row.get(2)?,
                after_tree: row.get(3)?,
                created_at: parse_dt(&row.get::<_, String>(4)?),
            })
        })?;
        Ok(replies.collect::<rusqlite::Result<_>>()?)
    }

    /// Records what the reply to a message left behind, unless a newer reply may have changed files already.
    pub fn finish_reply(&self, message_id: &str, after_tree: &str) -> Result<()> {
        self.connection().execute(
            "UPDATE turn_checkpoints SET after_tree_sha = ?2
             WHERE timeline_item_id = ?1 AND NOT EXISTS (
                 SELECT 1 FROM turn_checkpoints newer
                 WHERE newer.thread_id = turn_checkpoints.thread_id AND newer.timeline_item_id IS NOT NULL
                   AND newer.created_at > turn_checkpoints.created_at)",
            params![message_id, after_tree],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::store::Store;
    use crate::{Thread, TurnCheckpoint, new_id};
    use chrono::{Duration, Utc};

    fn save(store: &Store, thread: &Thread, message: Option<&str>, tree: &str, minute: i64) {
        store
            .create_checkpoint(&TurnCheckpoint {
                id: new_id("ckpt"),
                thread_id: thread.id.clone(),
                project_id: thread.project_id.clone(),
                timeline_item_id: message.map(String::from),
                workspace_path: "/tmp".into(),
                tree_sha: tree.into(),
                head_sha: String::new(),
                branch: "main".into(),
                dirty_files: 0,
                label: "Before".into(),
                created_at: Utc::now() + Duration::minutes(minute),
            })
            .unwrap();
    }

    #[test]
    fn only_replies_still_in_the_chat_are_listed_and_only_the_last_one_is_finished() {
        let (store, thread, items) = crate::store::tests::thread_with(&[("user", "one"), ("user", "two")]);
        save(&store, &thread, Some(&items[0]), "first", 0);
        save(&store, &thread, Some(&items[1]), "second", 1);
        save(&store, &thread, None, "saved by hand", 2);
        save(&store, &thread, Some("taken back"), "gone", -1);
        store.finish_reply(&items[0], "too late").unwrap();
        store.finish_reply(&items[1], "after").unwrap();
        let replies = store.list_replies(&thread.id, 10).unwrap();
        let trees: Vec<_> = replies.iter().map(|reply| (reply.before_tree.as_str(), reply.after_tree.as_deref())).collect();
        assert_eq!(trees, [("second", Some("after")), ("first", None)]);
    }

    #[test]
    fn checkpoints_of_an_earlier_version_keep_working() {
        let folder = std::env::temp_dir().join(new_id("nb-replies-test"));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("nb-code.sqlite");
        let store = Store::open(&path).unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .connection()
            .execute_batch(&format!(
                "PRAGMA foreign_keys = OFF;
                 ALTER TABLE turn_checkpoints DROP COLUMN after_tree_sha;
                 INSERT INTO timeline_items (id, project_id, epoch_id, thread_id, role, content, created_at)
                     VALUES ('m', 'p', 'e', 't', 'user', 'Hi', '{now}');
                 INSERT INTO turn_checkpoints (id, thread_id, project_id, timeline_item_id, workspace_path, tree_sha, label, created_at)
                     VALUES ('c', 't', 'p', 'm', '/tmp', 'tree', 'Hi', '{now}');"
            ))
            .unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.list_replies("t", 5).unwrap()[0].after_tree, None);
        store.finish_reply("m", "after").unwrap();
        assert_eq!(store.list_replies("t", 5).unwrap()[0].after_tree.as_deref(), Some("after"));
        drop(store);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
