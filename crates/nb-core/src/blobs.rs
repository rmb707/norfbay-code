//! Long messages and long tool output, kept in files next to the database so that it stays small. A file is named by
//! what is in it, so a copied chat shares it. The row keeps something an older version can still show after an update
//! that failed: the start of the message, and details that are JSON without their longest values.
use crate::TimelineItem;
use anyhow::{Context, Result, bail};
use regex::Regex;
use rusqlite::{Connection, Params};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

const LONG: usize = 16 * 1024;
/// Values of a message's details that go to the file when the details are long.
const LONG_VALUE: usize = 1024;
const START_CHARS: usize = 1000;
const REST_IS_IN: &str = "\n\n[A newer version of NB Code shows the rest of this message: nbblob:sha256:";
const LONG_VALUES: &str = "long_values";
static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new("nbblob:sha256:([0-9a-f]{64})").expect("a valid pattern"));

/// Bounded in-memory cache for hot blob payloads (keyed by folder + sha256) so timeline reads
/// avoid repeated synchronous disk I/O while holding or contending on DB calls.
const BLOB_CACHE_MAX_ENTRIES: usize = 256;
const BLOB_CACHE_MAX_BYTES: usize = 16 * 1024 * 1024;
static DRAFT_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct BlobCache {
    map: HashMap<(PathBuf, String), Arc<str>>,
    order: VecDeque<(PathBuf, String)>,
    bytes: usize,
}

impl BlobCache {
    fn get(&self, folder: &Path, name: &str) -> Option<String> {
        self.map.get(&(folder.to_path_buf(), name.to_string())).map(|s| s.to_string())
    }

    fn insert(&mut self, folder: &Path, name: String, text: &str) {
        if text.len() > 2 * 1024 * 1024 {
            return;
        }
        let key = (folder.to_path_buf(), name);
        if let Some(old) = self.map.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.len());
        }
        let val: Arc<str> = Arc::from(text);
        self.bytes += val.len();
        self.map.insert(key.clone(), val);
        self.order.push_back(key);
        while self.map.len() > BLOB_CACHE_MAX_ENTRIES || self.bytes > BLOB_CACHE_MAX_BYTES {
            let Some(evict) = self.order.pop_front() else { break };
            if let Some(removed) = self.map.remove(&evict) {
                self.bytes = self.bytes.saturating_sub(removed.len());
            }
        }
    }

    fn remove(&mut self, folder: &Path, name: &str) {
        if let Some(removed) = self.map.remove(&(folder.to_path_buf(), name.to_string())) {
            self.bytes = self.bytes.saturating_sub(removed.len());
        }
    }
}

static BLOB_CACHE: LazyLock<Mutex<BlobCache>> = LazyLock::new(Mutex::default);

type File = (PathBuf, String);

/// Files that are written before the row that names them, and how many such rows are on their way.
static AHEAD: LazyLock<Mutex<HashMap<File, usize>>> = LazyLock::new(Mutex::default);

fn ahead() -> MutexGuard<'static, HashMap<File, usize>> {
    AHEAD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps the files of a message from being cleaned up until its row is saved.
#[derive(Default)]
pub(crate) struct Ahead(Vec<File>);

impl Ahead {
    fn keep(&mut self, folder: &Path, name: &str) {
        let file = (folder.to_path_buf(), name.to_string());
        *ahead().entry(file.clone()).or_default() += 1;
        self.0.push(file);
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        let mut ahead = ahead();
        for file in self.0.drain(..) {
            if let Some(rows) = ahead.get_mut(&file) {
                *rows -= 1;
                if *rows == 0 {
                    ahead.remove(&file);
                }
            }
        }
    }
}

/// What goes in the row of a message.
pub(crate) struct Prepared {
    pub content: String,
    pub details: String,
    _files: Ahead,
}

/// The files of one database. One in memory has none and keeps everything in its rows.
#[derive(Clone)]
pub(crate) struct Blobs(Option<PathBuf>);

fn name_of(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// What the row of a message holds when its text is in a file.
pub(crate) fn start_of(text: &str) -> String {
    let start: String = text.chars().take(START_CHARS).collect();
    format!("{start}{REST_IS_IN}{}]", name_of(text.as_bytes()))
}

/// The files that rows of messages name.
pub(crate) fn named_in(conn: &Connection, texts: &str, of: impl Params) -> Result<HashSet<String>> {
    let mut named = HashSet::new();
    let mut statement = conn.prepare(texts)?;
    let mut rows = statement.query(of)?;
    while let Some(row) = rows.next()? {
        for text in [row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_str()?] {
            named.extend(NAME.captures_iter(text).map(|name| name[1].to_string()));
        }
    }
    Ok(named)
}

impl Blobs {
    pub(crate) fn next_to(database: &Path) -> Self {
        Self(Some(database.with_file_name("blobs")))
    }

    pub(crate) fn none() -> Self {
        Self(None)
    }

    /// Puts a long text in a file and returns what goes in the row. Where that fails, the row takes all of it.
    fn put_text<'a>(&self, text: &'a str, files: &mut Ahead) -> Cow<'a, str> {
        if text.len() < LONG || !self.save(text, files) {
            return text.into();
        }
        start_of(text).into()
    }

    /// Writes the long texts of a message, before the database is locked for its row.
    pub(crate) fn prepare(&self, item: &TimelineItem) -> Prepared {
        let mut files = Ahead::default();
        let content = self.put_text(&item.content, &mut files).into_owned();
        let details = self.put_details(&item.metadata_json, &mut files).into_owned();
        Prepared { content, details, _files: files }
    }

    /// The files whose rows are still to come.
    pub(crate) fn ahead(&self) -> HashSet<String> {
        ahead().keys().filter(|(folder, _)| Some(folder) == self.0.as_ref()).map(|(_, name)| name.clone()).collect()
    }

    pub(crate) fn text(&self, saved: String) -> String {
        let name = saved.strip_suffix(']').and_then(|start| start.rsplit_once(REST_IS_IN)).map(|(_, name)| name);
        name.and_then(|name| self.read(name)).unwrap_or(saved)
    }

    /// The same as `put_text` for details. Short values stay in the row, where queries read them.
    pub(crate) fn put_details<'a>(&self, details: &'a str, files: &mut Ahead) -> Cow<'a, str> {
        if details.len() < LONG {
            return details.into();
        }
        let Ok(all) = serde_json::from_str::<Map<String, Value>>(details) else { return details.into() };
        let (long, mut short): (Map<_, _>, Map<_, _>) = all.into_iter().partition(|(_, value)| value.to_string().len() >= LONG_VALUE);
        let long = Value::from(long).to_string();
        if long.len() < LONG_VALUE || !self.save(&long, files) {
            return details.into();
        }
        short.insert(LONG_VALUES.into(), format!("nbblob:sha256:{}", name_of(long.as_bytes())).into());
        Value::from(short).to_string().into()
    }

    pub(crate) fn details(&self, saved: String) -> String {
        self.with_long_values(&saved).unwrap_or(saved)
    }

    fn with_long_values(&self, saved: &str) -> Option<String> {
        if !saved.contains(LONG_VALUES) {
            return None;
        }
        let mut details: Map<String, Value> = serde_json::from_str(saved).ok()?;
        let file = details.remove(LONG_VALUES)?;
        let long: Map<String, Value> = serde_json::from_str(&self.read(file.as_str()?.strip_prefix("nbblob:sha256:")?)?).ok()?;
        // An older version may have changed one of them since.
        for (key, value) in long {
            details.entry(key).or_insert(value);
        }
        Some(Value::from(details).to_string())
    }

    /// `SELECT content, metadata_json` with both read in full.
    pub(crate) fn message(&self, content: String, details: String) -> (String, String) {
        (self.text(content), self.details(details))
    }

    /// Content-addressed blob write using a unique temporary file so callers can safely write blobs
    /// BEFORE taking the SQLite writer lock without racing concurrent writers.
    fn save(&self, text: &str, files: &mut Ahead) -> bool {
        let Some(folder) = &self.0 else { return false };
        let hash = name_of(text.as_bytes());
        files.keep(folder, &hash);
        let saved = write(folder, &hash, text.as_bytes());
        if let Err(e) = &saved {
            eprintln!("a long message stays in the database: {e:#}");
            return false;
        }
        BLOB_CACHE.lock().unwrap_or_else(PoisonError::into_inner).insert(folder, hash, text);
        true
    }

    fn read(&self, name: &str) -> Option<String> {
        let folder = self.0.as_ref()?;
        if let Some(hit) = BLOB_CACHE.lock().unwrap_or_else(PoisonError::into_inner).get(folder, name) {
            return Some(hit);
        }
        let path = file_in(folder, name).ok()?;
        let text = std::fs::read_to_string(&path).inspect_err(|e| eprintln!("could not read {}: {e}", path.display())).ok()?;
        BLOB_CACHE.lock().unwrap_or_else(PoisonError::into_inner).insert(folder, name.to_string(), &text);
        Some(text)
    }

    /// The names of all files, and of what a crash left of one.
    pub(crate) fn all(&self) -> HashSet<String> {
        let folders = self.0.iter().filter_map(|folder| std::fs::read_dir(folder).ok()).flatten().flatten();
        let files = folders.filter_map(|folder| std::fs::read_dir(folder.path()).ok()).flatten().flatten();
        // The Finder leaves files of its own.
        files.filter_map(|file| file.file_name().into_string().ok()).filter(|name| file_in(Path::new(""), name).is_ok()).collect()
    }

    /// Removes a file unless a message was saved with it since then.
    pub(crate) fn remove_older(&self, name: &str, then: SystemTime) -> Result<()> {
        let Some(folder) = &self.0 else { return Ok(()) };
        let path = file_in(folder, name)?;
        if std::fs::metadata(&path).and_then(|file| file.modified()).is_ok_and(|saved| saved < then) {
            BLOB_CACHE.lock().unwrap_or_else(PoisonError::into_inner).remove(folder, name);
            std::fs::remove_file(&path).with_context(|| format!("could not remove {}", path.display()))?;
        }
        Ok(())
    }
}

fn file_in(folder: &Path, name: &str) -> Result<PathBuf> {
    let hash = name.split_once(".part").map_or(name, |(prefix, _)| prefix);
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("{name} is not the name of a saved message");
    }
    Ok(folder.join(&hash[..2]).join(name))
}

fn write(folder: &Path, hash: &str, bytes: &[u8]) -> Result<()> {
    let path = file_in(folder, hash)?;
    if let Ok(meta) = std::fs::metadata(&path)
        && meta.is_file()
    {
        return Ok(std::fs::File::options().write(true).open(&path)?.set_modified(SystemTime::now())?);
    }
    let shard = path.parent().context("a file in a folder")?;
    let mut folders = std::fs::DirBuilder::new();
    let mut options = std::fs::File::options();
    #[cfg(unix)]
    {
        std::os::unix::fs::DirBuilderExt::mode(&mut folders, 0o700);
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    folders.recursive(true).create(shard)?;
    let seq = DRAFT_SEQ.fetch_add(1, Ordering::Relaxed);
    let draft = shard.join(format!("{hash}.part.{}.{seq}", std::process::id()));
    let mut file = options.write(true).create_new(true).open(&draft)?;
    let res = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        // Some file systems round their own time down to before the start of a clean-up.
        file.set_modified(SystemTime::now())?;
        // The row must not outlive its file in a power cut.
        file.sync_all()?;
        std::fs::rename(&draft, &path)?;
        #[cfg(unix)]
        std::fs::File::open(shard)?.sync_all()?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&draft);
    }
    res?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Thread;
    use crate::store::{Store, tests::Folder, tests::thread_in};
    use serde_json::json;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn picture() -> String {
        format!("okapi ![shot](data:image/png;base64,{}) zebra", "QUJD".repeat(25_000))
    }

    fn details() -> String {
        json!({ "kind": "steer", "notes": [{ "at": 0, "text": format!("giraffe {}", "so ".repeat(7000)) }], "tools": "x".repeat(40_000) })
            .to_string()
    }

    fn long_item(store: &Store, thread: &Thread, id: &str) -> TimelineItem {
        TimelineItem {
            id: id.into(),
            project_id: thread.project_id.clone(),
            epoch_id: store.get_active_epoch(&thread.project_id).unwrap().id,
            thread_id: Some(thread.id.clone()),
            lane_id: None,
            role: "user".into(),
            content: picture(),
            metadata_json: details(),
            tokens_in: 0,
            tokens_out: 0,
            cached_tokens: 0,
            provider_id: None,
            model: None,
            node: None,
            latency_ms: None,
            created_at: chrono::Utc::now(),
        }
    }

    fn long_message(store: &Store, thread: &Thread, id: &str) -> TimelineItem {
        let message = long_item(store, thread, id);
        store.append_timeline(&message).unwrap();
        message
    }

    fn row(store: &Store, id: &str) -> (String, String) {
        let sql = "SELECT content, metadata_json FROM timeline_items WHERE id = ?1";
        store.connection().query_row(sql, [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    }

    /// A chat with one long message, in a file.
    fn chat() -> (Folder, Store, Thread) {
        let folder = Folder::new();
        let store = Store::open(&folder.0.join("nb-code.sqlite")).unwrap();
        let thread = thread_in(&store, &[]).0;
        long_message(&store, &thread, "m1");
        (folder, store, thread)
    }

    #[test]
    #[cfg_attr(not(unix), allow(unused_variables))]
    fn a_long_message_is_in_files_and_reads_as_it_was() {
        let (folder, store, thread) = chat();
        long_message(&store, &thread, "m2");
        assert_eq!(store.blobs.all().len(), 2, "the same text is kept once");
        let (content, metadata) = row(&store, "m1");
        assert!(content.len() + metadata.len() < 2000, "{content} {metadata}");
        #[cfg(unix)]
        for name in store.blobs.all() {
            let path = file_in(&folder.0.join("blobs"), &name).unwrap();
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        }

        let same = |message: &TimelineItem| {
            assert_eq!(message.content, picture());
            let read: Value = serde_json::from_str(&message.metadata_json).unwrap();
            assert_eq!(read, serde_json::from_str::<Value>(&details()).unwrap());
        };
        same(&store.get_message("m1").unwrap().unwrap());
        store.list_thread_timeline(&thread.id, 10).unwrap().iter().for_each(same);
        let copy = store.fork_thread(&thread.id, None, None).unwrap().0;
        store.list_thread_timeline(&copy.id, 10).unwrap().iter().for_each(same);
        assert_eq!(store.first_message(&thread.id).unwrap().unwrap(), picture());

        for word in ["zebra", "giraffe"] {
            let hits = store.search_messages(word, None, None, 10).unwrap();
            assert_eq!(hits.len(), 4, "{word}");
            assert!(hits.iter().all(|hit| hit.snippet.contains(&format!("[[{word}]]"))), "{hits:?}");
        }
        assert!(store.search_messages("QUJDQUJD", None, None, 10).unwrap().is_empty(), "a picture is no word");
        store.connection().execute_batch("DELETE FROM message_search").unwrap();
        store.finish_update().unwrap();
        assert_eq!(store.search_messages("zebra", None, None, 10).unwrap().len(), 4);
    }

    #[test]
    fn details_of_a_long_message_can_change() {
        let (_folder, store, _) = chat();
        store.update_message_details("m1", &json!({ "kind": "sent", "tools": null, "context": { "tokens": 5 } })).unwrap();
        let read: Value = serde_json::from_str(&store.get_message("m1").unwrap().unwrap().metadata_json).unwrap();
        assert_eq!((&read["kind"], &read["context"]["tokens"], read.get("tools")), (&json!("sent"), &json!(5), None));
        assert!(read["notes"][0]["text"].as_str().unwrap().starts_with("giraffe"));
    }

    #[test]
    fn a_long_message_the_model_never_read_moves_to_the_queue() {
        let (_folder, store, thread) = chat();
        store.requeue_steer(&thread.id, "m1", "").unwrap();
        assert!(store.get_message("m1").unwrap().is_none());
        assert_eq!(store.list_queued_thoughts_for_thread(&thread.project_id, &thread.id).unwrap()[0].content, picture());
    }

    #[test]
    fn an_older_version_can_show_and_change_a_long_message() {
        let (_folder, store, _) = chat();
        let (content, metadata) = row(&store, "m1");
        assert!(content.starts_with("okapi ![shot]") && content.contains("newer version of NB Code"));
        assert_eq!(serde_json::from_str::<Value>(&metadata).unwrap()["kind"], "steer");
        // As it does that itself.
        let change =
            r#"UPDATE timeline_items SET metadata_json = json_patch(metadata_json, '{"tools":"new"}') WHERE json_valid(metadata_json)"#;
        assert_eq!(store.connection().execute(change, []).unwrap(), 1);
        let read: Value = serde_json::from_str(&store.get_message("m1").unwrap().unwrap().metadata_json).unwrap();
        assert_eq!(read["tools"], "new");
        assert!(read["notes"].is_array());
    }

    #[test]
    fn what_can_not_go_in_a_file_stays_in_the_database() {
        let folder = Folder::new();
        let store = Store::open(&folder.0.join("nb-code.sqlite")).unwrap();
        std::fs::write(folder.0.join("blobs"), "in the way").unwrap();
        let thread = thread_in(&store, &[]).0;
        let message = long_message(&store, &thread, "m1");
        assert_eq!(row(&store, "m1"), (message.content, message.metadata_json));
    }

    #[test]
    fn a_file_stays_while_a_message_or_a_backup_needs_it() {
        let (folder, store, thread) = chat();
        let backup = store.back_up().unwrap();
        store.rewind_thread_timeline(&thread.id, Some("m1"), chrono::Utc::now()).unwrap();
        store.remove_unused_blobs(store.blobs.all()).unwrap();
        assert_eq!(store.blobs.all().len(), 2);

        let ready = store.ready_backup(backup.path.file_name().unwrap().to_str().unwrap()).unwrap();
        store.restore(ready).unwrap();
        assert_eq!(store.get_message("m1").unwrap().unwrap().content, picture());

        std::fs::remove_dir_all(folder.0.join("backups")).unwrap();
        store.remove_unused_blobs(store.blobs.all()).unwrap();
        assert_eq!(store.blobs.all().len(), 2);
        store.delete_thread(&thread.id).unwrap();
        assert!(store.blobs.all().is_empty());
    }

    #[test]
    fn a_file_saved_again_during_a_clean_up_stays() {
        let (_folder, store, thread) = chat();
        let started = SystemTime::now();
        long_message(&store, &thread, "m2");
        for name in store.blobs.all() {
            store.blobs.remove_older(&name, started).unwrap();
        }
        assert_eq!(store.blobs.all().len(), 2);
    }

    #[test]
    fn a_file_stays_until_its_row_is_saved() {
        let (_folder, store, thread) = chat();
        store.delete_thread(&thread.id).unwrap();
        let clean_up = || store.remove_unused_blobs(store.blobs.all()).unwrap();
        let message = long_item(&store, &thread, "m2");
        let first = store.blobs.prepare(&message);
        let second = store.blobs.prepare(&message);
        drop(first);
        clean_up();
        assert_eq!(store.blobs.all().len(), 2, "the other row is still to come");
        drop(second);
        clean_up();
        assert!(store.blobs.all().is_empty());
    }

    #[test]
    fn a_picture_named_only_in_a_long_message_outlives_another_chat() {
        let (folder, store, thread) = chat();
        let picture = folder.0.join("attachments/1-0001-ours.png");
        std::fs::create_dir_all(picture.parent().unwrap()).unwrap();
        std::fs::write(&picture, "x").unwrap();
        let other = store.fork_thread(&thread.id, None, None).unwrap().0;
        for (id, chat) in [("m3", &thread), ("m4", &other)] {
            let text = format!("{} {}", "long ".repeat(5000), picture.display());
            store
                .append_timeline(&TimelineItem { id: id.into(), content: text, ..long_message(&store, chat, &format!("{id}-before")) })
                .unwrap();
        }
        assert_eq!(store.thread_contents(&thread.id).unwrap().files, 1);
        store.delete_thread(&thread.id).unwrap();
        assert!(picture.is_file());
        store.delete_thread(&other.id).unwrap();
        assert!(!picture.exists());
        assert!(store.blobs.all().is_empty());
    }
}
