//! Search over every message. `message_search` holds only the words, keyed by the message's row, and a
//! message and its words are written together. Deleting or changing a message drops its words through
//! a trigger, and `index_missing_messages` adds whatever is not there.
use crate::domain::GlobalSearchHit;
use crate::store::{Store, parse_dt};
use crate::work_log::words;
use anyhow::Result;
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use std::borrow::Cow;
use std::sync::atomic::Ordering;
use std::sync::{LazyLock, PoisonError};
use std::time::{Duration, Instant};

/// Letters, digits and the marks that belong to them; accents are ignored.
const TOKENIZER: &str = "unicode61 remove_diacritics 2 categories ''L* N* Co M*''";

pub(crate) fn schema() -> String {
    format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS message_search USING fts5(
             content, project_id, role,
             content='', contentless_delete=1, prefix='1 2 3', tokenize='{TOKENIZER}'
         );
         CREATE TRIGGER IF NOT EXISTS message_search_deleted AFTER DELETE ON timeline_items BEGIN
             DELETE FROM message_search WHERE rowid = old.rowid;
         END;
         CREATE TRIGGER IF NOT EXISTS message_search_changed
         AFTER UPDATE OF project_id, role, content ON timeline_items BEGIN
             DELETE FROM message_search WHERE rowid = old.rowid;
         END;
         -- Has a row while words of deleted chats are still in the index, only marked there. `begun` is 1 once the
         -- rewrite that leaves them out has started.
         CREATE TABLE IF NOT EXISTS search_rewrite (id INTEGER PRIMARY KEY, begun INTEGER NOT NULL);"
    )
}

/// From this many matches on, reading messages newest first finds a page sooner than sorting them.
const MANY_MATCHES: i64 = 2_000;
const MAX_TERMS: usize = 32;
/// Rows indexed before others may use the database again: about 20 ms.
const INDEX_BATCH: usize = 200;
/// Pages of the index rewritten before others may write again. A word is never split, so a common one takes longer.
const MERGE_BATCH: i64 = 16;
/// Whoever clears out their chats deletes several in a row, and one rewrite is enough for all of them.
const NO_MORE_DELETED: Duration = Duration::from_millis(if cfg!(test) { 1_000 } else { 10_000 });

/// How often, a second apart, upkeep tries to empty a log that something is still reading.
const UPKEEP_TRIES: u32 = if cfg!(test) { 2 } else { 60 };

/// Nobody looks for the letters a picture is written in.
static EMBEDDED_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(";base64,[A-Za-z0-9+/=_-]{256,}").expect("a valid pattern"));

/// `said` is a message's content and its metadata.
pub(crate) fn index_message(conn: &Connection, rowid: i64, project_id: &str, role: &str, said: (&str, &str)) -> rusqlite::Result<usize> {
    let words = words(said.0, said.1);
    conn.prepare_cached("INSERT INTO message_search (rowid, content, project_id, role) VALUES (?1, ?2, ?3, ?4)")?.execute(params![
        rowid,
        searchable(&EMBEDDED_FILE.replace_all(&words, "")),
        project_id,
        role
    ])
}

/// Chinese, Japanese, Thai, Lao, Burmese and Khmer do not mark where words end, and Korean joins them.
/// There every character counts as a word, and a query matches the same characters side by side.
fn searchable(text: &str) -> Cow<'_, str> {
    if text.is_ascii() || !text.contains(|c| unspaced(c) || split_accent(c).is_some()) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() * 2);
    for c in text.chars() {
        if unspaced(c) {
            out.extend(['\u{200b}', c, '\u{200b}']);
        } else if let Some((letter, accent)) = split_accent(c) {
            out.extend([letter, accent]);
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// The search engine takes accents off Latin letters only, but ignores one that is a character of its own.
/// Greek and Russian are often typed without theirs.
fn split_accent(c: char) -> Option<(char, char)> {
    [("άέήίόύώΆΈΉΊΌΎΏ", "αεηιουωΑΕΗΙΟΥΩ", '\u{301}'), ("ϊϋΪΫёЁ", "ιυΙΥеЕ", '\u{308}')].into_iter().find_map(|(with, without, accent)| {
        let at = with.chars().position(|it| it == c)?;
        Some((without.chars().nth(at)?, accent))
    })
}

fn unspaced(c: char) -> bool {
    matches!(c,
        '\u{0e00}'..='\u{0eff}'     // Thai, Lao
        | '\u{1000}'..='\u{109f}'   // Burmese
        | '\u{1780}'..='\u{17ff}'   // Khmer
        | '\u{2e80}'..='\u{2fdf}'   // Chinese radicals
        | '\u{3005}'..='\u{3007}'
        | '\u{3040}'..='\u{30ff}'   // Japanese kana
        | '\u{31f0}'..='\u{31ff}'
        | '\u{3400}'..='\u{4dbf}'   // Chinese characters
        | '\u{4e00}'..='\u{9fff}'
        | '\u{ac00}'..='\u{d7af}'   // Korean
        | '\u{f900}'..='\u{faff}'
        | '\u{20000}'..='\u{3ffff}')
}

/// The words of a query in the search engine's syntax: the end of each may be missing, and `"quoted words"`
/// have to stand together.
pub(crate) fn search_terms(query: &str) -> Vec<String> {
    let query = query.replace(['\u{201c}', '\u{201d}', '\u{201e}'], "\"").replace('\0', " ");
    let pieces: Vec<&str> = query.split('"').collect();
    let mut terms = Vec::new();
    for (at, piece) in pieces.iter().enumerate() {
        if at % 2 == 0 {
            terms.extend(piece.split_whitespace().map(|word| (word, "*")));
        } else {
            // The closing quote may still be on its way.
            terms.push((*piece, if at + 1 == pieces.len() { "*" } else { "" }));
        }
    }
    terms
        .into_iter()
        .filter(|(text, _)| text.contains(char::is_alphanumeric))
        .take(MAX_TERMS)
        .map(|(text, end)| format!("\"{}\"{end}", searchable(text)))
        .collect()
}

/// The part of each text around its matches. Works on a copy in memory, because the index holds no text.
pub(crate) fn snippets(texts: &[&str], terms: &str, marks: [&str; 3], words: usize) -> Result<Vec<String>> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(&format!("CREATE VIRTUAL TABLE found USING fts5(content, tokenize='{TOKENIZER}')"))?;
    let mut add = conn.prepare("INSERT INTO found (rowid, content) VALUES (?1, ?2)")?;
    for (at, text) in texts.iter().enumerate() {
        add.execute(params![at as i64, searchable(text)])?;
    }
    let mut cut = conn.prepare("SELECT snippet(found, 0, ?1, ?2, ?3, ?4) FROM found WHERE found MATCH ?5 AND rowid = ?6")?;
    (0..texts.len())
        .map(|at| {
            let [open, close, more] = marks;
            let text: Option<String> =
                cut.query_row(params![open, close, more, words as i64, terms, at as i64], |r| r.get(0)).optional()?;
            Ok(text.unwrap_or_default().replace('\u{200b}', ""))
        })
        .collect()
}

/// Whether an update has yet to add the older messages. The index named here is the last thing it makes.
pub(crate) fn is_unfinished(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'idx_timeline_created')", [], |r| r.get(0))
}

/// Whether the index is in the middle of a merge. Only its list of parts tells, in row 10: after 8 bytes come the
/// numbers of levels and parts and a counter, and then for each level how many of its parts are being merged, how many
/// it has, and 8 numbers for each of them. The last byte of a number is below 128.
fn is_merging(conn: &Connection) -> rusqlite::Result<bool> {
    let list: Vec<u8> = conn.query_row("SELECT block FROM message_search_data WHERE id = 10", [], |r| r.get(0))?;
    let numbers: Vec<usize> = list[8..]
        .split_inclusive(|byte| *byte < 128)
        .map(|bytes| bytes.iter().fold(0, |number, byte| number << 7 | usize::from(byte & 127)))
        .collect();
    let mut level = 3;
    while level < numbers.len() {
        if numbers[level] > 0 {
            return Ok(true);
        }
        level += 2 + 8 * numbers[level + 1];
    }
    Ok(false)
}

impl Store {
    /// The newest messages that contain every word of the query, with the matches between `[[` and `]]`.
    pub fn search_messages(&self, query: &str, project_id: Option<&str>, role: Option<&str>, limit: usize) -> Result<Vec<GlobalSearchHit>> {
        let terms = search_terms(query).join(" ");
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let mut wanted = format!("content : ({terms})");
        for (column, value) in [("project_id", project_id), ("role", role.filter(|r| *r != "all"))] {
            if let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) {
                wanted.push_str(&format!(" AND {column} : \"{}\"", value.replace(['"', '\0'], "")));
            }
        }
        let (mut hits, texts) = self.read_aside(|conn| {
            let matches: i64 = conn.query_row(
                "SELECT COUNT(*) FROM (SELECT 1 FROM message_search WHERE message_search MATCH ?1 LIMIT ?2)",
                params![wanted, MANY_MATCHES],
                |r| r.get(0),
            )?;
            // Until an update has made the index by date, the messages written last stand for the newest.
            let (order, newest) = match (matches == MANY_MATCHES, is_unfinished(conn)?) {
                (true, false) => ("INDEXED BY idx_timeline_created", ""),
                (true, true) => ("NOT INDEXED", "ORDER BY rowid DESC LIMIT ?2"),
                (false, _) => ("NOT INDEXED", ""),
            };
            let mut stmt = conn.prepare(&format!(
                "SELECT ti.id, ti.project_id, COALESCE(p.title, 'Project'), ti.thread_id, t.title, ti.role,
                        ti.created_at, ti.content, ti.metadata_json
                 FROM timeline_items ti {order}
                 LEFT JOIN projects p ON p.id = ti.project_id
                 LEFT JOIN threads t ON t.id = ti.thread_id
                 WHERE ti.rowid IN (SELECT rowid FROM message_search WHERE message_search MATCH ?1 {newest})
                 ORDER BY ti.created_at DESC LIMIT ?2"
            ))?;
            let rows = stmt.query_map(params![wanted, limit.clamp(1, 100) as i64], |r| {
                let created: String = r.get(6)?;
                let hit = GlobalSearchHit {
                    item_id: r.get(0)?,
                    project_id: r.get(1)?,
                    project_title: r.get(2)?,
                    thread_id: r.get(3)?,
                    thread_title: r.get(4)?,
                    role: r.get(5)?,
                    snippet: String::new(),
                    created_at: parse_dt(&created),
                };
                // Brackets in the message must not read as the start or end of a match.
                let (content, metadata) = self.blobs.message(r.get(7)?, r.get(8)?);
                let text = words(&content, &metadata).replace("[[", "[\u{2060}[").replace("]]", "]\u{2060}]");
                Ok((hit, text))
            })?;
            rows.collect::<rusqlite::Result<(Vec<_>, Vec<_>)>>()
        })?;
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        for (hit, snippet) in hits.iter_mut().zip(snippets(&texts, &terms, ["[[", "]]", "…"], 22)?) {
            hit.snippet = snippet;
        }
        Ok(hits)
    }

    /// The messages of a project that say the most about the query: id, role and the text around the matches.
    pub fn recall_messages(&self, project_id: &str, query: &str, limit: usize) -> Result<Vec<(String, String, String)>> {
        let terms = search_terms(query).join(" OR ");
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(String, String, String)> = self
            .connection()
            .prepare(
                "SELECT ti.id, ti.role, ti.content, ti.metadata_json
                 FROM (SELECT rowid AS found, rank FROM message_search WHERE message_search MATCH ?1
                       ORDER BY rank LIMIT ?2)
                 JOIN timeline_items ti ON ti.rowid = found
                 ORDER BY rank",
            )?
            .query_map(params![format!("content : ({terms}) AND project_id : \"{project_id}\""), limit as i64], |r| {
                let (content, metadata) = self.blobs.message(r.get(2)?, r.get(3)?);
                Ok((r.get(0)?, r.get(1)?, words(&content, &metadata).into_owned()))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let texts: Vec<&str> = rows.iter().map(|(_, _, content)| content.as_str()).collect();
        let cut = snippets(&texts, &terms, ["[", "]", "..."], 24)?;
        Ok(rows.into_iter().zip(cut).map(|((id, role, _), snippet)| (id, role, snippet)).collect())
    }

    /// Whether older messages are still being added to search.
    pub fn is_indexing(&self) -> bool {
        self.indexing.load(Ordering::Relaxed)
    }

    /// The part of an update that reads every message. It runs while the app is in use. Returns how many messages were added to search: all of
    /// them after updating from a version with another index, and those an older version wrote.
    pub fn finish_update(&self) -> Result<usize> {
        let added = self.index_missing_messages()?;
        // One at a time, so others get their turn in between.
        for step in [
            "CREATE INDEX IF NOT EXISTS idx_timeline_usage
                 ON timeline_items(thread_id, role, tokens_in, tokens_out, cached_tokens) WHERE lane_id IS NULL",
            // For deleting a chat. Most rows are of no agent.
            "CREATE INDEX IF NOT EXISTS idx_journal_lane ON action_journal(lane_id) WHERE lane_id IS NOT NULL",
            "CREATE INDEX IF NOT EXISTS idx_training_lane ON training_records(lane_id) WHERE lane_id IS NOT NULL",
            // The index of versions up to 0.8.0, which kept a second copy of every message.
            "DROP TABLE IF EXISTS timeline_fts",
            // Comes last: at the next start this index tells that search is complete.
            "CREATE INDEX IF NOT EXISTS idx_timeline_created ON timeline_items(created_at)",
        ] {
            self.connection().execute_batch(step)?;
            std::thread::sleep(Duration::from_millis(5));
        }
        self.indexing.store(false, Ordering::Relaxed);
        self.number_earlier_messages()?;
        self.forget_deleted_words()?;
        Ok(added)
    }

    /// Rewrites the index without the words of deleted chats, once nobody deletes any more.
    pub(crate) fn forget_deleted_words_soon(&self) {
        let store = self.clone();
        let turn = self.next_rewrite();
        std::thread::spawn(move || {
            std::thread::sleep(NO_MORE_DELETED);
            if let Err(e) = store.rewrite_index(turn, false) {
                eprintln!("could not take the words of deleted chats out of the search, and will try again: {e:#}");
            }
        });
    }

    /// The same at once, when a quit or a full disk kept it from happening. Upkeep and updates call this, so it does not
    /// wait for long on a program that keeps reading: the backup comes after.
    pub(crate) fn forget_deleted_words(&self) -> Result<()> {
        self.rewrite_index(self.next_rewrite(), true)
    }

    /// Whoever asked last does it, and the one before stops.
    fn next_rewrite(&self) -> u64 {
        self.rewrites.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn rewrite_index(&self, turn: u64, in_a_hurry: bool) -> Result<()> {
        let _alone = self.rewriting.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.connection().query_row("SELECT EXISTS(SELECT 1 FROM search_rewrite)", [], |r| r.get(0))? {
            return Ok(());
        }
        // A common word takes long, so a file gets a connection of its own: nobody waits for that to read.
        let store = self.file().map_or_else(|| Ok(self.clone()), |file| Self::open_file(&file))?;
        let mut tries = 0;
        while self.rewrites.load(Ordering::Relaxed) == turn {
            let started = Instant::now();
            if store.rewrite_some()? {
                // Those who write get as much time as this takes.
                std::thread::sleep(started.elapsed());
            } else if store.empty_log()? {
                // Only now are the words gone from the file. A chat deleted meanwhile set `begun` back.
                store.connection().execute("DELETE FROM search_rewrite WHERE begun = 1", [])?;
                return Ok(());
            } else if in_a_hurry && tries == UPKEEP_TRIES {
                // The mark stays, and this waits for the reader in the background.
                self.forget_deleted_words_soon();
                return Ok(());
            } else {
                tries += 1;
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        Ok(())
    }

    /// `false` when the whole index was rewritten since the last chat was deleted.
    fn rewrite_some(&self) -> Result<bool> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let merge = |pages: i64| -> rusqlite::Result<bool> {
            let before = tx.total_changes();
            tx.execute("INSERT INTO message_search (message_search, rank) VALUES ('merge', ?1)", [pages])?;
            Ok(tx.total_changes() - before > 1)
        };
        let begun: Option<bool> = tx.query_row("SELECT begun FROM search_rewrite", [], |r| r.get(0)).optional()?;
        let merging = is_merging(&tx)?;
        // After a restore there may be nothing to do any more.
        if begun.is_none() || begun == Some(true) && !merging {
            return Ok(false);
        }
        // One that was under way when a chat was deleted may be past its words, so it comes to its end first. And messages
        // saved meanwhile can keep one from going on. Below zero it starts again with the whole index.
        if !(merging && merge(MERGE_BATCH)?) {
            merge(-MERGE_BATCH)?;
            tx.execute("UPDATE search_rewrite SET begun = 1", [])?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Newest first, so the messages people look for most can be found soonest.
    pub(crate) fn index_missing_messages(&self) -> Result<usize> {
        // The index named here is the smallest way through all rows. After a restart of the computer nothing
        // is in memory and this still takes a while, so a file is read on a connection of its own: the app
        // starts meanwhile, and one that takes long to start counts as a failed update.
        let missing = self.read_aside(|conn| {
            conn.prepare(
                "SELECT rowid FROM timeline_items INDEXED BY idx_timeline_project
                 WHERE rowid NOT IN (SELECT rowid FROM message_search) ORDER BY rowid DESC",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()
        })?;
        missing.chunks(INDEX_BATCH).try_fold(0, |added, batch| {
            // A mutex is not fair: without a pause everyone else would wait until the end.
            std::thread::sleep(Duration::from_millis(5));
            Ok(added + self.index_batch(batch)?)
        })
    }

    /// The same for one thread, whose messages are few enough to do at once.
    pub(crate) fn index_thread(&self, thread_id: &str) -> Result<()> {
        let rowids: Vec<i64> = self
            .connection()
            .prepare_cached("SELECT rowid FROM timeline_items WHERE thread_id = ?1")?
            .query_map([thread_id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rowids.chunks(INDEX_BATCH).try_for_each(|batch| self.index_batch(batch).map(|_| ()))
    }

    fn index_batch(&self, rowids: &[i64]) -> Result<usize> {
        let mut conn = self.connection();
        let tx = conn.transaction()?;
        let mut added = 0;
        for rowid in rowids {
            let row: Option<(String, String, String, String)> = tx
                .prepare_cached(
                    "SELECT project_id, role, content, metadata_json FROM timeline_items
                     WHERE rowid = ?1 AND rowid NOT IN (SELECT rowid FROM message_search WHERE rowid = ?1)",
                )?
                .query_row([rowid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .optional()?;
            if let Some((project_id, role, content, metadata)) = row {
                let (content, metadata) = self.blobs.message(content, metadata);
                added += index_message(&tx, *rowid, &project_id, &role, (&content, &metadata))?;
            }
        }
        tx.commit()?;
        Ok(added)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::{Folder, thread_in, thread_with};

    fn found(store: &Store, query: &str) -> Vec<String> {
        store.search_messages(query, None, None, 50).unwrap().into_iter().map(|hit| hit.snippet).collect()
    }

    #[test]
    fn finds_what_people_type() {
        let (store, _, _) = thread_with(&[
            ("user", "The servers are running in crates/nb-core/src/store.rs"),
            ("assistant", "Café CRÈME, don't use `global_search()`; that's 50% off"),
            ("user", "数据库迁移失败了"),
            ("user", "กรุงเทพมหานคร สวัสดีครับ"),
            ("user", "서버를 다시 시작했습니다"),
            ("user", "हिन्दी में लिखा गया संदेश, İstanbul"),
            ("user", "Ещё раз: αποτυχία σύνδεσης"),
            ("user", "if [[ -f x ]]; then marker"),
        ]);
        for query in [
            "runni",
            "SERVER run",
            "store.rs",
            "src/store.rs",
            "nb-core",
            "cafe creme",
            "Cafe\u{301}",
            "don't",
            "don’t",
            "global_search",
            "global_search()",
            "50%",
            "数据",
            "迁移失败",
            "数据库 失败",
            "กรุงเทพ",
            "สวัสดี",
            "서버",
            "시작했습니다",
            "हिन्दी",
            "संदेश",
            "istanbul",
            "\"are running\"",
            "“are running”",
            "\"are runn",
            "еще",
            "ЕЩЁ РАЗ",
            "αποτυχια",
            "ΣΥΝΔΕΣΗΣ",
            "σύνδεσης",
        ] {
            assert_eq!(found(&store, query).len(), 1, "{query}");
        }
        for query in ["", "  ", "\"", "***", "( OR", "-", "NOT", "\"running are\"", "unning", "据数", "\0", "a\0b\"", "^ {", "content:x"]
        {
            assert_eq!(found(&store, query), Vec::<String>::new(), "{query:?}");
        }
        assert_eq!(found(&store, "servers"), ["The [[servers]] are running in crates/nb-core/src/store.rs"]);
        assert_eq!(found(&store, "失败"), ["数据库迁移[[失败]]了"]);
        assert_eq!(found(&store, "еще"), ["[[Ещ\u{435}\u{308}]] раз: αποτυχι\u{301}α συ\u{301}νδεσης"]);
        assert_eq!(found(&store, "marker"), ["if [\u{2060}[ -f x ]\u{2060}]; then [[marker]]"]);
    }

    #[test]
    fn filters_by_project_and_role_and_puts_the_newest_first() {
        let (store, thread, ids) = thread_with(&[("user", "error one"), ("epoch_divider", "error two"), ("user", "error three")]);
        store.connection().execute("UPDATE timeline_items SET created_at = '2020-01-01T00:00:00+00:00' WHERE id = ?1", [&ids[2]]).unwrap();
        let hits = |project: Option<&str>, role: Option<&str>| -> Vec<String> {
            store.search_messages("error", project, role, 50).unwrap().into_iter().map(|h| h.item_id).collect()
        };
        assert_eq!(hits(None, None).last(), Some(&ids[2]));
        assert_eq!(hits(Some(&thread.project_id), Some("all")).len(), 3);
        assert_eq!(hits(Some(""), Some("epoch_divider")), [ids[1].clone()]);
        assert!(hits(Some("proj_other"), None).is_empty());
        assert_eq!(store.recall_messages(&thread.project_id, "what about three errors", 5).unwrap()[0].0, ids[2]);
    }

    #[test]
    fn common_words_are_answered_in_order_too() {
        let (store, thread, _) = thread_with(&[("user", "seed")]);
        let conn = store.connection();
        conn.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
             INSERT INTO timeline_items (id, project_id, epoch_id, thread_id, role, content, created_at)
             SELECT 'm' || i, project_id, epoch_id, thread_id, 'user', 'common ' || i, printf('2026-01-01T00:%02d:%02d+00:00', (?1 - i) / 60 % 60, (?1 - i) % 60)
             FROM n, timeline_items WHERE thread_id = ?2",
            params![MANY_MATCHES + 500, thread.id],
        )
        .unwrap();
        drop(conn);
        for indexing in [true, false] {
            if !indexing {
                assert_eq!(store.finish_update().unwrap(), 0);
            } else {
                assert_eq!(store.index_missing_messages().unwrap(), MANY_MATCHES as usize + 500);
            }
            assert_eq!(store.is_indexing(), indexing);
            let hits = store.search_messages("common", None, None, 3).unwrap();
            assert!(hits.len() == 3 && hits.is_sorted_by_key(|h| std::cmp::Reverse(h.created_at)));
            // During an update, those written last stand for the newest. Here they are the oldest.
            let first = if indexing { "2026-01-01T00:00:02+00:00" } else { "2026-01-01T00:41:39+00:00" };
            assert_eq!(hits[0].created_at, parse_dt(first));
        }
        // An update or a restore may end while a search is on its way, which then still reads what was there before.
        store.connection().execute_batch("DROP INDEX idx_timeline_created").unwrap();
        assert!(!store.is_indexing());
        assert_eq!(store.search_messages("common", None, None, 3).unwrap().len(), 3);
    }

    const DUE: &str = "INSERT OR REPLACE INTO search_rewrite (id, begun) VALUES (1, 0)";

    /// 300 messages in four parts of the index, one with "zyzzyva" and one with "zebra". That of the zyzzyva is deleted.
    /// It comes after all other words, so the rewrite takes it out last.
    fn with_words_to_forget(folder: &Folder) -> (Store, crate::Thread) {
        let store = Store::open(&folder.0.join("nb-code.sqlite")).unwrap();
        store.finish_update().unwrap();
        let text = |n: u32| (0..120).map(|i| format!("w{:x} ", (n * 7919 + i * 104_729) % 65_521)).collect::<String>();
        let texts: Vec<String> = (0..300).map(text).collect();
        let (thread, _) = thread_in(&store, &[("user", "zyzzyva"), ("user", "zebra")]);
        for some in texts.chunks(100) {
            let items: Vec<_> = some.iter().map(|text| message(&store, &thread, text)).collect();
            store.append_together(&items).unwrap();
        }
        store.connection().execute_batch(&format!("DELETE FROM timeline_items WHERE content = 'zyzzyva'; {DUE}")).unwrap();
        (store, thread)
    }

    fn message(store: &Store, thread: &crate::Thread, text: &str) -> crate::TimelineItem {
        let one = store.list_thread_timeline(&thread.id, 1).unwrap().remove(0);
        crate::TimelineItem { id: crate::new_id("itm"), content: text.into(), ..one }
    }

    fn is_due(store: &Store) -> bool {
        store.connection().query_row("SELECT EXISTS(SELECT 1 FROM search_rewrite)", [], |r| r.get(0)).unwrap()
    }

    /// Whether the index has a word, also one that is only marked as deleted. Words with the same start share it.
    fn index_has(store: &Store, word: &str) -> bool {
        store
            .connection()
            .query_row("SELECT EXISTS(SELECT 1 FROM message_search_data WHERE instr(block, ?1))", [&word.as_bytes()[1..]], |r| r.get(0))
            .unwrap()
    }

    fn is_whole(store: &Store) {
        let conn = store.connection();
        conn.execute("INSERT INTO message_search (message_search) VALUES ('integrity-check')", []).unwrap();
        let verdict: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
        assert_eq!(verdict, "ok");
    }

    /// How many steps the rewrite takes when nothing else happens.
    fn steps() -> usize {
        let folder = Folder::new();
        let (store, _) = with_words_to_forget(&folder);
        let steps = std::iter::repeat_with(|| store.rewrite_some().unwrap()).take_while(|more| *more).count();
        assert!(!index_has(&store, "zyzzyva") && steps > 5, "{steps}");
        steps
    }

    /// Before the first step, in the middle and after the last: a kill, and a backup that is restored later. A copy of the files is what a kill leaves.
    #[test]
    fn deleted_words_go_after_a_kill_or_a_restore_in_the_middle_of_the_rewrite() {
        let steps = steps();
        for stop in [0, 1, steps / 2, steps] {
            let folder = Folder::new();
            let (store, _) = with_words_to_forget(&folder);
            assert!((0..stop).all(|_| store.rewrite_some().unwrap()));
            let killed = Folder::new();
            for file in ["nb-code.sqlite", "nb-code.sqlite-wal"] {
                std::fs::copy(folder.0.join(file), killed.0.join(file)).unwrap();
            }
            let again = Store::open(&killed.0.join("nb-code.sqlite")).unwrap();
            assert!(is_due(&again));
            again.finish_update().unwrap();

            let backup = store.back_up().unwrap();
            store.forget_deleted_words().unwrap();
            assert!(!is_due(&store));
            let name = backup.path.file_name().unwrap().to_str().unwrap();
            store.restore(store.ready_backup(name).unwrap()).unwrap();
            assert!(is_due(&store));
            store.finish_update().unwrap();
            for store in [store, again] {
                assert!(!is_due(&store) && !index_has(&store, "zyzzyva"), "after {stop} steps");
                assert_eq!(found(&store, "zebra").len(), 1);
                is_whole(&store);
            }
        }
    }

    /// The search engine then has parts to merge that keep it from going on, and says there is nothing left to do.
    #[test]
    fn messages_saved_or_deleted_meanwhile_do_not_end_the_rewrite_early() {
        for stop in [1, steps() / 2] {
            for (saved, deleted) in [(1, false), (3, false), (1, true), (3, true)] {
                let folder = Folder::new();
                let (store, thread) = with_words_to_forget(&folder);
                // In one part, as another deletion finds it. Then it takes one message to get in the way.
                while store.rewrite_some().unwrap() {}
                store.append_timeline(&message(&store, &thread, "yapok")).unwrap();
                store.connection().execute_batch(&format!("INSERT INTO message_search (message_search) VALUES ('optimize'); DELETE FROM timeline_items WHERE content = 'yapok'; {DUE}")).unwrap();
                for _ in 0..stop {
                    store.rewrite_some().unwrap();
                }
                for n in 0..saved {
                    store.append_timeline(&message(&store, &thread, &format!("later {n}"))).unwrap();
                }
                if deleted {
                    store.connection().execute_batch(&format!("DELETE FROM timeline_items WHERE content = 'zebra'; {DUE}")).unwrap();
                }
                store.forget_deleted_words().unwrap();
                assert!(!index_has(&store, "yapok"), "{saved} saved after {stop} steps");
                assert_eq!(index_has(&store, "zebra"), !deleted, "{saved} saved after {stop} steps");
                assert_eq!(found(&store, "later").len(), saved);
                is_whole(&store);
            }
        }
    }

    #[test]
    fn a_later_deletion_takes_over_the_rewrite() {
        let folder = Folder::new();
        let (store, _) = with_words_to_forget(&folder);
        let (first, last) = (store.next_rewrite(), store.next_rewrite());
        store.rewrite_index(first, false).unwrap();
        assert!(is_due(&store) && index_has(&store, "zyzzyva"), "the last one does it for both");
        store.rewrite_index(last, false).unwrap();
        assert!(!is_due(&store) && !index_has(&store, "zyzzyva"));
    }

    #[test]
    fn a_full_disk_puts_the_rewrite_off() {
        let folder = Folder::new();
        let (store, _) = with_words_to_forget(&folder);
        let pages: i64 = store.connection().query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
        store.connection().query_row(&format!("PRAGMA max_page_count = {pages}"), [], |_| Ok(())).unwrap();
        let full = (0..100).find_map(|_| store.rewrite_some().err()).unwrap();
        assert!(format!("{full:#}").contains("full"));
        assert!(is_due(&store) && found(&store, "zebra").len() == 1);
        store.maintain().unwrap();
        assert!(!is_due(&store) && !index_has(&store, "zyzzyva"));
    }

    #[test]
    fn a_reader_that_stays_does_not_hold_up_the_backup() {
        let folder = Folder::new();
        let (store, _) = with_words_to_forget(&folder);
        let reader = Connection::open(folder.0.join("nb-code.sqlite")).unwrap();
        reader.execute_batch("BEGIN; SELECT count(*) FROM timeline_items;").unwrap();
        let (done, upkeep) = std::sync::mpsc::channel();
        let other = store.clone();
        std::thread::spawn(move || done.send(other.maintain().is_ok()));
        assert!(upkeep.recv_timeout(Duration::from_secs(30)).expect("upkeep goes on"));
        assert!(is_due(&store) && store.backups().len() == 1);
        reader.execute_batch("COMMIT").unwrap();
        assert!((0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            !is_due(&store)
        }));
    }

    /// What versions up to 0.13.0 run after a deletion. They don't know the mark.
    #[test]
    fn an_older_version_can_go_on_with_the_rewrite() {
        let folder = Folder::new();
        let (store, _) = with_words_to_forget(&folder);
        assert!((0..3).all(|_| store.rewrite_some().unwrap()));
        store.connection().execute("DELETE FROM timeline_items WHERE content = 'zebra'", []).unwrap();
        for pages in [-200, 200, 200] {
            store.connection().execute("INSERT INTO message_search (message_search, rank) VALUES ('merge', ?1)", [pages]).unwrap();
        }
        is_whole(&store);
        store.finish_update().unwrap();
        assert!(!is_due(&store) && !index_has(&store, "zyzzyva"));
        is_whole(&store);
    }

    #[test]
    fn removed_and_changed_messages_do_not_stay_in_search() {
        let (store, thread, ids) = thread_with(&[("user", "alpha"), ("user", "beta"), ("user", "gamma")]);
        store.connection().execute("UPDATE timeline_items SET content = 'delta' WHERE id = ?1", [&ids[0]]).unwrap();
        assert!(found(&store, "alpha").is_empty());
        assert_eq!(store.index_missing_messages().unwrap(), 1);
        assert_eq!(found(&store, "delta").len(), 1);
        store.rewind_thread_timeline(&thread.id, Some(&ids[1]), chrono::Utc::now()).unwrap();
        assert_eq!(store.index_missing_messages().unwrap(), 0);
        let left =
            |table: &str| -> i64 { store.connection().query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap() };
        assert_eq!((left("timeline_items"), left("message_search")), (1, 1));
        store.connection().execute("DELETE FROM projects", []).unwrap();
        assert_eq!((left("timeline_items"), left("message_search")), (0, 0));
    }
}
