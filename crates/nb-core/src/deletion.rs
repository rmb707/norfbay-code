//! Deleting chats for good: their rows, their text in the free space of the database, and the files that
//! belong to them. Messages name what people attached and the pictures agents took by their path.
use crate::blobs::Blobs;
use crate::store::{BUSY_TIMEOUT, Store};
use anyhow::{Context, Result};
use regex::Regex;
use rusqlite::{Connection, OpenFlags, Params, Transaction, params};
use serde::Serialize;
use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;

/// A file in NB Code's own folder. The names are made there and hold no other characters.
static OWN_FILE: LazyLock<Regex> = LazyLock::new(|| {
    // Windows paths have backslashes, which are doubled in JSON.
    let name = r"[/\\](attachments|media|project-icons)[/\\]+([A-Za-z0-9_\-](?:[A-Za-z0-9._\-]*[A-Za-z0-9_\-])?)";
    Regex::new(name).expect("a valid pattern")
});

/// The end of the mark beside a picture whose message is not in its thread yet.
pub const UNSENT: &str = ".unsent";

/// The agents a thread started, and those that they started.
const LANES: &str = "WITH RECURSIVE lanes(id) AS (
    SELECT id FROM subagent_lanes WHERE parent_thread_id = ?1
    UNION SELECT l.id FROM subagent_lanes l JOIN lanes ON l.parent_lane_id = lanes.id)";
const PROJECT_TEXTS: &str = "SELECT content, metadata_json FROM timeline_items WHERE project_id = ?1
    UNION ALL SELECT content, '' FROM thought_queue WHERE project_id = ?1
    UNION ALL SELECT icon_path, '' FROM projects WHERE id = ?1 AND icon_path IS NOT NULL";
const ALL_TEXTS: &str = "SELECT content, metadata_json FROM timeline_items
    UNION ALL SELECT content, '' FROM thought_queue
    UNION ALL SELECT draft, '' FROM stashed_drafts
    UNION ALL SELECT icon_path, '' FROM projects WHERE icon_path IS NOT NULL";

fn thread_texts() -> String {
    format!(
        "{LANES} SELECT content, metadata_json FROM timeline_items WHERE thread_id = ?1 OR lane_id IN (SELECT id FROM lanes)
         UNION ALL SELECT content, '' FROM thought_queue WHERE thread_id = ?1"
    )
}

/// What a deletion takes away, for the question before it.
#[derive(Debug, Serialize, PartialEq)]
pub struct Contents {
    pub threads: i64,
    pub messages: i64,
    pub automations: i64,
    /// Those that another chat shows as well stay.
    pub files: usize,
}

fn files_named(conn: &Connection, blobs: &Blobs, texts: &str, of: impl Params) -> rusqlite::Result<HashSet<String>> {
    let mut named = HashSet::new();
    let mut statement = conn.prepare(texts)?;
    let mut rows = statement.query(of)?;
    while let Some(row) = rows.next()? {
        let (content, details) = blobs.message(row.get(0)?, row.get(1)?);
        for text in [content, details] {
            named.extend(OWN_FILE.captures_iter(&text).map(|name| format!("{}/{}", &name[1], &name[2])));
        }
    }
    Ok(named)
}

impl Store {
    pub fn thread_contents(&self, thread_id: &str) -> Result<Contents> {
        self.contents("thread_id", &thread_texts(), thread_id)
    }

    pub fn project_contents(&self, project_id: &str) -> Result<Contents> {
        self.contents("project_id", PROJECT_TEXTS, project_id)
    }

    fn contents(&self, owner: &str, texts: &str, id: &str) -> Result<Contents> {
        let (messages, threads, automations, named) = self.read_aside(|conn| {
            let count = |of: &str| conn.query_row(&format!("SELECT COUNT(*) FROM {of}"), params![id], |r| r.get(0));
            Ok((
                count(&format!("timeline_items WHERE {owner} = ?1 AND lane_id IS NULL AND role IN ('user', 'assistant')"))?,
                count("threads WHERE id = ?1 OR project_id = ?1")?,
                count("automations WHERE project_id = ?1")?,
                files_named(conn, &self.blobs, texts, params![id])?,
            ))
        })?;
        Ok(Contents { threads, messages, automations, files: self.existing(named).len() })
    }

    /// Deletes a thread for good: its messages, agents, approvals, files and everything else that belongs to it.
    pub fn delete_thread(&self, thread_id: &str) -> Result<bool> {
        self.erase(&thread_texts(), thread_id, |tx| {
            for (table, owner) in [
                ("timeline_items", "thread_id = ?1 OR"),
                ("approvals", "thread_id = ?1 OR"),
                ("action_journal", ""),
                ("training_records", ""),
                ("team_leases", ""),
            ] {
                tx.execute(&format!("{LANES} DELETE FROM {table} WHERE {owner} lane_id IN (SELECT id FROM lanes)"), params![thread_id])?;
            }
            tx.execute(&format!("{LANES} DELETE FROM subagent_lanes WHERE id IN (SELECT id FROM lanes)"), params![thread_id])?;
            tx.execute("DELETE FROM thought_queue WHERE thread_id = ?1", params![thread_id])?;
            tx.execute("UPDATE threads SET led_by = NULL WHERE led_by = ?1", params![thread_id])?;
            crate::store::set_master_enabled_for_thread(tx, thread_id, false)?;
            let deleted = tx.execute("DELETE FROM threads WHERE id = ?1", params![thread_id])?;
            crate::swarm::free_what_nobody_uses(tx).map(|()| deleted)
        })
    }

    /// Deletes a project and all its threads for good. The folder on disk stays as it is.
    pub fn delete_project(&self, project_id: &str) -> Result<bool> {
        self.erase(PROJECT_TEXTS, project_id, |tx| {
            for table in ["action_journal", "approvals", "training_records"] {
                tx.execute(&format!("DELETE FROM {table} WHERE project_id = ?1"), params![project_id])?;
            }
            tx.execute("DELETE FROM projects WHERE id = ?1", params![project_id])
        })
    }

    fn erase(&self, texts: &str, id: &str, delete: impl FnOnce(&Transaction) -> rusqlite::Result<usize>) -> Result<bool> {
        let mut conn = self.connection();
        let named = files_named(&conn, &self.blobs, texts, params![id])?;
        let long_messages = crate::blobs::named_in(&conn, texts, params![id])?;
        let tx = conn.transaction()?;
        let deleted = delete(&tx)?;
        tx.execute("INSERT OR REPLACE INTO search_rewrite (id, begun) VALUES (1, 0)", [])?;
        tx.commit()?;
        drop(conn);
        self.forget_deleted_words_soon();
        self.overwrite_old_pages()?;
        self.remove_unused(named).context("the chat is deleted, but not all of its files")?;
        self.remove_unused_blobs(long_messages)?;
        Ok(deleted > 0)
    }

    /// The database file has the pages as they were until the write-ahead log is copied into it, and the log has them until
    /// it is emptied. Neither works while something still reads the old ones, such as a backup that is being made.
    fn overwrite_old_pages(&self) -> Result<()> {
        for _ in 0..40 {
            if self.empty_log()? {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let store = self.clone();
        std::thread::spawn(move || {
            while matches!(store.empty_log(), Ok(false)) {
                std::thread::sleep(Duration::from_secs(1));
            }
        });
        Ok(())
    }

    /// Copies the write-ahead log into the database and empties it. `false` while somebody still reads from it.
    pub(crate) fn empty_log(&self) -> Result<bool> {
        let conn = self.connection();
        // Everyone else would wait along.
        conn.busy_timeout(Duration::ZERO)?;
        let busy = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get::<_, bool>(0));
        conn.busy_timeout(BUSY_TIMEOUT)?;
        Ok(!busy?)
    }

    fn existing(&self, mut named: HashSet<String>) -> HashSet<String> {
        let database = self.file();
        named.retain(|name| database.as_ref().is_some_and(|file| file.with_file_name(name).is_file()));
        named
    }

    /// Removes the files that no message names any more: a copied thread shows the same ones.
    fn remove_unused(&self, named: HashSet<String>) -> Result<()> {
        let mut unused = self.existing(named);
        let Some(database) = self.file().filter(|_| !unused.is_empty()) else { return Ok(()) };
        // Reads every message, so it has a connection of its own and nobody waits for it.
        let conn = Connection::open_with_flags(&database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        for name in files_named(&conn, &self.blobs, ALL_TEXTS, [])? {
            unused.remove(&name);
        }
        for name in unused {
            let file = database.with_file_name(name);
            std::fs::remove_file(&file).with_context(|| format!("{} can't be removed", file.display()))?;
        }
        Ok(())
    }

    /// Pictures of messages that NB Code was still taking when it ended: each has its mark beside it. Has to be asked
    /// before new messages come, as theirs are marked too.
    pub fn unsent_pictures(&self) -> HashSet<String> {
        let folder = self.file().map(|database| database.with_file_name("attachments"));
        let files = folder.and_then(|folder| std::fs::read_dir(folder).ok()).into_iter().flatten().flatten();
        let names = files.filter_map(|file| file.file_name().into_string().ok());
        names.filter_map(|name| Some(format!("attachments/{}", name.strip_suffix(UNSENT)?))).collect()
    }

    /// Removes those of them that no message names, and the marks of all. The marks stay if that fails, for the next start.
    pub fn remove_unsent(&self, pictures: HashSet<String>) -> Result<()> {
        self.remove_unused(pictures.clone())?;
        let Some(database) = self.file() else { return Ok(()) };
        for picture in pictures {
            std::fs::remove_file(database.with_file_name(picture + UNSENT))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::{Folder, OLD_VERSIONS};

    /// Two threads: `t1` with its own picture and one that `t2` shows too.
    fn chats(folder: &Folder) -> Store {
        let store = Store::open(&folder.database(OLD_VERSIONS[1])).unwrap();
        for name in ["attachments/1-0001-mine.png", "attachments/2-0002-ours.png", "media/shot-3.jpg", "project-icons/p1-4.png"] {
            std::fs::create_dir_all(folder.0.join(name).parent().unwrap()).unwrap();
            std::fs::write(folder.0.join(name), "x").unwrap();
        }
        let home = folder.0.display();
        let long = "filler ".repeat(3000);
        store
            .connection()
            .execute_batch(&format!(
                "INSERT INTO threads (id, project_id, title, provider_id, model, effort, created_at, updated_at)
                     SELECT 't2', project_id, 'Other', provider_id, model, effort, created_at, updated_at FROM threads WHERE id = 't1';
                 INSERT INTO automations (id, project_id, body, created_at) VALUES ('auto', 'p1', '{{}}', '2026-12-02T00:00:00+00:00');
                 UPDATE projects SET icon_path = '{home}/project-icons/p1-4.png';
                 INSERT INTO timeline_items (id, project_id, epoch_id, thread_id, role, content, metadata_json, created_at) VALUES
                     ('a', 'p1', 'e1', 't1', 'user', 'okapi ![mine]({home}/attachments/1-0001-mine.png) ![ours]({home}/attachments/2-0002-ours.png). {long}',
                      '{{\"output\":\"{home}/media/shot-3.jpg\"}}', '2026-12-02T00:00:00+00:00'),
                     ('b', 'p1', 'e1', 't2', 'user', 'see {home}/attachments/2-0002-ours.png.', '{{}}', '2026-12-02T00:00:00+00:00');"
            ))
            .unwrap();
        store.finish_update().unwrap();
        store
    }

    fn files(folder: &Folder) -> Vec<String> {
        let mut names: Vec<String> = ["attachments", "media", "project-icons"]
            .iter()
            .flat_map(|name| std::fs::read_dir(folder.0.join(name)).unwrap())
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn deleted_text_leaves_the_file_when_a_backup_no_longer_reads_it() {
        let folder = Folder::new();
        let store = chats(&folder);
        store.connection().query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
        let file = store.file().unwrap();
        let has_it = |end: &str| {
            let bytes = std::fs::read(format!("{}{end}", file.display())).unwrap_or_default();
            bytes.windows(5).any(|part| part == b"okapi")
        };
        let holds_it = || has_it("") || has_it("-wal");
        let backup = Connection::open(&file).unwrap();
        backup.execute_batch("BEGIN; SELECT count(*) FROM timeline_items;").unwrap();
        store.delete_thread("t1").unwrap();
        assert!(holds_it(), "the backup needs it");
        backup.execute_batch("COMMIT").unwrap();
        assert!((0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            !holds_it()
        }));
    }

    #[test]
    fn text_that_was_changed_before_the_deletion_leaves_the_file_too() {
        let folder = Folder::new();
        let store = chats(&folder);
        // A row that grows after another chat added one moves, and its old place keeps what it said.
        store
            .connection()
            .execute_batch(
                "INSERT INTO turn_checkpoints (id, thread_id, project_id, workspace_path, tree_sha, label, created_at) VALUES
                     ('1', 't1', 'p1', '/p', '1', 'quagga', '2026-12-02T00:00:00+00:00'),
                     ('2', 't2', 'p1', '/p', '1', 'zebra', '2026-12-02T00:00:00+00:00');
                 UPDATE turn_checkpoints SET after_tree_sha = '48e9017d7c9367b73097de279ee333743bdecafa' WHERE id = '1';",
            )
            .unwrap();
        store.delete_thread("t1").unwrap();
        let bytes = std::fs::read(store.file().unwrap()).unwrap();
        assert!(!bytes.windows(6).any(|part| part == b"quagga"));
    }

    #[test]
    fn a_picture_whose_message_never_came_is_removed_at_the_next_start() {
        let folder = Folder::new();
        let store = chats(&folder);
        let attachments = folder.0.join("attachments");
        // The last was marked and not written yet. Nobody marked `4-0004-other.png`, which no message names either.
        for name in ["1-0001-mine.png.unsent", "3-0003-shown.jpg", "3-0003-shown.jpg.unsent", "4-0004-other.png", "5-0005-shown.jpg.unsent"]
        {
            std::fs::write(attachments.join(name), "").unwrap();
        }
        let unsent = store.unsent_pictures();
        std::fs::write(attachments.join("6-0006-shown.jpg"), "").unwrap();
        std::fs::write(attachments.join("6-0006-shown.jpg.unsent"), "").unwrap();
        store.remove_unsent(unsent).unwrap();
        let left = [
            "1-0001-mine.png",
            "2-0002-ours.png",
            "4-0004-other.png",
            "6-0006-shown.jpg",
            "6-0006-shown.jpg.unsent",
            "p1-4.png",
            "shot-3.jpg",
        ];
        assert_eq!(files(&folder), left, "what a message names stays, and so does what came after the start");
    }

    #[test]
    fn a_message_put_aside_keeps_its_files() {
        let folder = Folder::new();
        let store = chats(&folder);
        let picture = folder.0.join("attachments/1-0001-mine.png");
        store.stash_draft(Some("t1"), &serde_json::json!({ "text": "again", "attachments": [{ "path": picture }] })).unwrap();
        store.delete_thread("t1").unwrap();
        assert!(picture.is_file());
    }

    /// Files that have this in them. SQLite's `-shm` says only where the others have what, and Windows locks it.
    fn holding(folder: &Folder, text: &str) -> Vec<std::path::PathBuf> {
        let files = std::fs::read_dir(&folder.0).unwrap().flatten().map(|file| file.path()).filter(|path| path.is_file());
        let files = files.filter(|path| !cfg!(windows) || !path.to_string_lossy().ends_with("-shm"));
        files.filter(|path| std::fs::read(path).unwrap().windows(text.len()).any(|part| part == text.as_bytes())).collect()
    }

    /// The mark stays until the index is rewritten.
    #[test]
    fn deleting_a_chat_does_not_wait_for_the_index() {
        let folder = Folder::new();
        let store = chats(&folder);
        store.delete_thread("t1").unwrap();
        let due: bool = store.connection().query_row("SELECT EXISTS(SELECT 1 FROM search_rewrite)", [], |r| r.get(0)).unwrap();
        assert!(due);
    }

    #[test]
    fn a_deleted_chat_leaves_no_text_and_no_files() {
        let folder = Folder::new();
        let store = chats(&folder);
        assert_eq!(store.thread_contents("t1").unwrap(), Contents { threads: 1, messages: 2, automations: 0, files: 3 });
        assert_eq!(store.search_messages("okapi", None, None, 10).unwrap().len(), 1);
        assert!(store.delete_thread("t1").unwrap());
        assert_eq!(files(&folder), ["2-0002-ours.png", "p1-4.png"]);
        assert!(holding(&folder, "okapi ![").is_empty() && holding(&folder, "filler filler").is_empty(), "the text goes at once");
        // Its words in the search index go a little later.
        assert!(
            (0..200).any(|_| {
                std::thread::sleep(Duration::from_millis(50));
                holding(&folder, "api").is_empty()
            }),
            "still in {:?}",
            holding(&folder, "api")
        );
        assert_eq!(store.project_contents("p1").unwrap(), Contents { threads: 1, messages: 1, automations: 1, files: 2 });
        assert!(store.delete_project("p1").unwrap());
        assert!(files(&folder).is_empty());
        assert!(!store.delete_project("p1").unwrap());
    }
}
