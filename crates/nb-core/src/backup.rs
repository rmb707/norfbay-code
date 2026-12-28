//! Copies of the database, going back to one of them, and what happens on the day its file is damaged.
use crate::files::keep_as;
use crate::store::Store;
use anyhow::{Context, Result, bail};
use chrono::{DateTime, NaiveDateTime, Utc};
use rusqlite::backup::{Backup as Copying, StepResult};
use rusqlite::{Connection, ErrorCode, OpenFlags, params};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

const KEPT_BACKUPS: usize = 2;
/// Left free on the disk after a backup.
const RESERVE_BYTES: u64 = 2 << 30;
/// How long finished things stay: rows such as an answered approval, and the chats from before a restore.
const KEPT_DAYS: i64 = 30;
const TIME_IN_NAME: &str = "%Y%m%d-%H%M%S";
/// Ends the name of a backup that a restore made. Those don't count among the daily ones.
const BEFORE_RESTORE: &str = "-before-restore";
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Every statement runs until nothing is left to change, a few rows at a time.
const CLEANUPS: [&str; 5] = [
    "DELETE FROM action_journal WHERE rowid IN
         (SELECT rowid FROM action_journal WHERE updated_at < ?1 LIMIT 200)",
    "DELETE FROM approvals WHERE rowid IN
         (SELECT rowid FROM approvals WHERE status <> 'pending' AND created_at < ?1 LIMIT 200)",
    "DELETE FROM thought_queue WHERE rowid IN
         (SELECT rowid FROM thought_queue WHERE status <> 'queued' AND created_at < ?1 LIMIT 200)",
    "DELETE FROM team_events WHERE rowid IN (SELECT rowid FROM team_events WHERE created_at < ?1 LIMIT 200)",
    "DELETE FROM team_presence WHERE rowid IN (SELECT rowid FROM team_presence WHERE updated_at < ?1 LIMIT 200)",
];
/// Up to 0.8.0 whole chats were kept here a second time. This drops the copy of those in one training file.
const TRAINING_CLEANUP: &str = "UPDATE training_records SET payload_json = '' WHERE rowid IN
     (SELECT rowid FROM training_records INDEXED BY idx_training_sync
      WHERE synced_to_drive IN (0, 1) AND created_at < ?1 AND shard_path = ?2 AND payload_json <> '' LIMIT 50)";

#[derive(Debug, Clone, Serialize)]
pub struct Backup {
    pub path: PathBuf,
    pub created_at: DateTime<Utc>,
    pub bytes: u64,
    /// `None` when the file can't be read.
    pub chats: Option<i64>,
    /// Holds what was there before another backup was restored.
    pub before_restore: bool,
}

/// What `Store::open` did because the file was damaged.
#[derive(Debug, Clone, Serialize)]
pub struct Recovery {
    pub damaged_file: PathBuf,
    /// `None` when there was no backup and the history starts empty.
    pub restored: Option<Backup>,
}

/// Where a backup is prepared before it takes the place of the database.
pub(crate) fn draft_for(database: &Path) -> PathBuf {
    database.with_extension("part")
}

fn folder_for(database: &Path) -> PathBuf {
    database.with_file_name("backups")
}

/// Newest first.
fn backups_of(database: &Path) -> Vec<Backup> {
    let mut found: Vec<Backup> = std::fs::read_dir(folder_for(database))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|file| {
            let name = file.file_name().into_string().ok()?;
            let time = name.strip_prefix("nb-code-")?.strip_suffix(".sqlite")?;
            let day = time.strip_suffix(BEFORE_RESTORE);
            Some(Backup {
                created_at: NaiveDateTime::parse_from_str(day.unwrap_or(time), &format!("{TIME_IN_NAME}%.f")).ok()?.and_utc(),
                bytes: file.metadata().ok()?.len(),
                chats: chats_in(&file.path()).ok(),
                before_restore: day.is_some(),
                path: file.path(),
            })
        })
        .collect();
    found.sort_by_key(|backup| std::cmp::Reverse(backup.created_at));
    found
}

/// The threads people see. A master thread belongs to its project.
fn chats_in(copy: &Path) -> rusqlite::Result<i64> {
    Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_ONLY)?.query_row(
        "SELECT COUNT(*) FROM threads WHERE kind <> 'master'",
        [],
        |r| r.get(0),
    )
}

/// Reads a whole database through for damage.
pub fn check(copy: &Path) -> Result<()> {
    let conn = Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let verdict: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if verdict != "ok" {
        bail!("{verdict}");
    }
    // An empty file is a good database too, but not one of ours.
    chats_in(copy)?;
    Ok(())
}

/// `df` is on every Mac and Linux computer. Without an answer the backup goes ahead.
pub fn free_bytes(folder: &Path) -> Option<u64> {
    let answer = std::process::Command::new("df").arg("-Pk").arg(folder).output().ok()?;
    let text = String::from_utf8(answer.stdout).ok()?;
    let kilobytes: u64 = text.lines().nth(1)?.split_whitespace().rev().nth(2)?.parse().ok()?;
    Some(kilobytes * 1024)
}

/// Whether opening failed because of what is in the file, not because it is busy or the disk is full.
pub(crate) fn is_damaged(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<rusqlite::Error>().and_then(rusqlite::Error::sqlite_error_code),
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        )
    })
}

/// A crash of the file system can leave a file empty, which looks like a new installation.
pub(crate) fn lost_its_content(database: &Path) -> bool {
    std::fs::metadata(database).is_ok_and(|file| file.len() == 0) && !backups_of(database).is_empty()
}

/// Puts the newest good backup in the place of a damaged database, which is kept under another name.
pub(crate) fn recover(database: &Path) -> Result<Recovery> {
    // The copy comes first: when it fails, the damaged file is still there for the next start.
    let restored = backups_of(database).into_iter().find(|backup| check(&backup.path).is_ok());
    let draft = draft_for(database);
    if let Some(backup) = &restored {
        std::fs::copy(&backup.path, &draft)
            .and_then(|_| crate::files::sync_file(&draft))
            .with_context(|| format!("could not restore the backup {}", backup.path.display()))?;
    }
    let damaged_file = database.with_extension(format!("damaged-{}.sqlite", Utc::now().format(TIME_IN_NAME)));
    for suffix in ["-wal", "-shm"] {
        let from = format!("{}{suffix}", database.display());
        if Path::new(&from).exists() {
            std::fs::rename(&from, format!("{}{suffix}", damaged_file.display()))?;
        }
    }
    if restored.is_some() {
        // The name is never gone: a start without the file would look like a new installation.
        keep_as(database, &damaged_file)?;
        std::fs::rename(&draft, database)?;
    } else {
        std::fs::rename(database, &damaged_file)?;
    }
    Ok(Recovery { damaged_file, restored })
}

/// The damaged databases that were kept, and their logs.
fn damaged_of(database: &Path) -> Result<Vec<PathBuf>> {
    let start = format!("{}.damaged-", database.file_stem().unwrap_or_default().to_string_lossy());
    let folder = std::fs::read_dir(database.parent().context("a file in a folder")?)?;
    let files = folder.map(|file| Ok(file?.path())).collect::<Result<Vec<_>>>()?;
    let name = |file: &PathBuf| file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(files.into_iter().filter(|file| name(file).starts_with(&start) && !name(file).ends_with("-shm")).collect())
}

/// Takes the files out of `unused` that a database names which SQLite may not be able to read. A name can go on in
/// another part of the file, but then one half of it is still in one piece.
fn keep_named_in(file: &Path, unused: &mut HashSet<String>) -> Result<()> {
    const HALF: usize = 32;
    let names = unused.iter().filter(|name| name.len() == 2 * HALF);
    let halves: HashMap<Vec<u8>, String> =
        names.flat_map(|name| [&name[..HALF], &name[HALF..]].map(|half| (half.as_bytes().to_vec(), name.clone()))).collect();
    let mut digits = Vec::with_capacity(HALF);
    for byte in BufReader::new(std::fs::File::open(file)?).bytes() {
        let byte = byte?;
        if !matches!(byte, b'0'..=b'9' | b'a'..=b'f') {
            digits.clear();
            continue;
        }
        if digits.len() == HALF {
            digits.remove(0);
        }
        digits.push(byte);
        if digits.len() == HALF
            && let Some(name) = halves.get(&digits)
        {
            unused.remove(name);
        }
    }
    Ok(())
}

fn check_room(database: &Path) -> Result<()> {
    let needed = std::fs::metadata(database)?.len() + RESERVE_BYTES;
    if let Some(free) = database.parent().and_then(free_bytes).filter(|free| *free < needed) {
        bail!("a backup needs {} GB of free disk space, and {} GB are free", needed >> 30, free >> 30);
    }
    Ok(())
}

fn add_backup(database: &Path, kind: &str) -> Result<Backup> {
    let folder = folder_for(database);
    std::fs::create_dir_all(&folder).with_context(|| format!("could not create {}", folder.display()))?;
    #[cfg(unix)]
    std::fs::set_permissions(&folder, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    check_room(database)?;
    let created_at = Utc::now();
    // Going back and forth in the same second must not cost what was there first.
    let time = created_at.format(if kind == BEFORE_RESTORE { "%Y%m%d-%H%M%S%.3f" } else { TIME_IN_NAME });
    let path = folder.join(format!("nb-code-{time}{kind}.sqlite"));
    // Always the same name, so the rest of one that was cut off is overwritten.
    let draft = folder.join("nb-code.part");
    let made = copy_to(database, &draft).and_then(|()| Ok(std::fs::rename(&draft, &path)?));
    if made.is_err() {
        let _ = std::fs::remove_file(&draft);
    }
    made?;
    remove_old(database)?;
    Ok(Backup {
        bytes: std::fs::metadata(&path)?.len(),
        chats: chats_in(&path).ok(),
        before_restore: kind == BEFORE_RESTORE,
        path,
        created_at,
    })
}

/// Keeps the newest daily backups. One made by hand takes the place of another from the same day, so pressing
/// the button twice doesn't cost yesterday's.
fn remove_old(database: &Path) -> Result<()> {
    let (restores, mut daily): (Vec<Backup>, Vec<Backup>) = backups_of(database).into_iter().partition(|backup| backup.before_restore);
    let limit = Utc::now() - chrono::Duration::days(KEPT_DAYS);
    let mut old: Vec<Backup> = restores.into_iter().filter(|backup| backup.created_at < limit).collect();
    while daily.len() > KEPT_BACKUPS {
        let day_before = daily[0].created_at - chrono::Duration::days(1);
        let same_day = daily.iter().skip(1).filter(|backup| backup.created_at > day_before).count();
        old.push(daily.remove(if same_day > 0 { same_day } else { daily.len() - 1 }));
    }
    for backup in old {
        std::fs::remove_file(&backup.path)?;
    }
    Ok(())
}

fn copy_to(database: &Path, draft: &Path) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.write(true).create(true).truncate(true).open(draft)?;
    // A connection of its own, so nobody waits for the copy.
    Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?
        .execute("VACUUM INTO ?1", params![draft.to_string_lossy()])
        .context("could not copy the database")?;
    check(draft).context("the copy is damaged")?;
    Ok(crate::files::sync_file(draft)?)
}

/// Copies a database that can only be copied as it is.
fn keep_damaged(database: &Path) -> Result<Backup> {
    let created_at = Utc::now();
    let path = database.with_extension(format!("damaged-{}.sqlite", created_at.format(TIME_IN_NAME)));
    for suffix in ["", "-wal"] {
        std::fs::copy(format!("{}{suffix}", database.display()), format!("{}{suffix}", path.display()))?;
    }
    Ok(Backup { bytes: std::fs::metadata(&path)?.len(), chats: None, before_restore: true, path, created_at })
}

/// A copy of a backup that was checked and updated to this version, so whatever is wrong with it shows before
/// anything else is touched.
pub struct ReadyBackup {
    // Closed before its file is deleted, which Windows insists on.
    copy: Store,
    _draft: Draft,
}

struct Draft(PathBuf);

impl ReadyBackup {
    fn new(backup: &Path, draft: PathBuf) -> Result<Self> {
        let draft = Draft(draft);
        std::fs::copy(backup, &draft.0)?;
        check(&draft.0)?;
        let conn = Connection::open(&draft.0)?;
        // A journal file that a kill left behind would be applied to the next copy of this name.
        conn.pragma_update(None, "journal_mode", "MEMORY")?;
        Ok(Self { copy: Store::with(conn)?, _draft: draft })
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Store {
    /// The database file, unless it is in memory.
    pub fn file(&self) -> Option<PathBuf> {
        self.connection().path().filter(|path| !path.is_empty()).map(PathBuf::from)
    }

    pub fn backups(&self) -> Vec<Backup> {
        self.file().map(|database| backups_of(&database)).unwrap_or_default()
    }

    /// How many threads there are now, counted as in the backups.
    pub fn chats(&self) -> Option<i64> {
        chats_in(&self.file()?).ok()
    }

    /// Copies the database while it is in use and keeps the newest copies. A copy that is not good never
    /// takes the place of one that is.
    pub fn back_up(&self) -> Result<Backup> {
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let made = self.file().context("this database is only in memory").and_then(|database| add_backup(&database, ""));
        *self.backup_problem.lock().unwrap_or_else(PoisonError::into_inner) = made.as_ref().err().map(|e| format!("{e:#}"));
        made
    }

    /// Why the last backup failed, if it did.
    pub fn backup_problem(&self) -> Option<String> {
        self.backup_problem.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The first half of a restore. It changes nothing.
    pub fn ready_backup(&self, name: &str) -> Result<ReadyBackup> {
        let database = self.file().context("this database is only in memory")?;
        let chosen = backups_of(&database)
            .into_iter()
            .find(|backup| backup.path.file_name().is_some_and(|file| file == name))
            .context("this backup is not there any more")?;
        let draft = draft_for(&database);
        let ready = ReadyBackup::new(&chosen.path, draft.clone()).context("this backup can't be used").inspect_err(|_| {
            let _ = std::fs::remove_file(&draft);
        })?;
        check_room(&database)?;
        Ok(ready)
    }

    /// The second half: puts the backup in the place of all chats. What there is now becomes a backup first,
    /// which is returned. Nothing may be working on the chats meanwhile.
    pub fn restore(&self, ready: ReadyBackup) -> Result<Backup> {
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let database = self.file().context("this database is only in memory")?;
        // Held to the end, so nothing is written after the backup that would then be in neither of the two.
        let mut conn = self.connection();
        let kept = match add_backup(&database, BEFORE_RESTORE) {
            // Going back is the way out of that.
            Err(e) if is_damaged(&e) => keep_damaged(&database),
            made => made,
        }
        .context("could not save the chats of now first")?;
        // All in one transaction: a kill leaves the chats of before or those of the backup, never a mixture.
        let copied = Copying::new(&ready.copy.connection(), &mut conn).and_then(|copying| copying.step(-1));
        if !matches!(copied, Ok(StepResult::Done)) {
            let _ = std::fs::remove_file(&kept.path);
            copied?;
            bail!("another program is using the database");
        }
        self.indexing.store(crate::search::is_unfinished(&conn)?, Ordering::Relaxed);
        // Brings the write-ahead log, as large as the backup now, back to nothing. Later is fine too.
        let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        Ok(kept)
    }

    /// Once a day: removes what is no longer needed and makes a backup.
    pub fn maintain(&self) -> Result<()> {
        if let Err(e) = self.forget_deleted_words() {
            eprintln!("could not take the words of deleted chats out of the search: {e:#}");
        }
        let now = Utc::now();
        // One from the future was made while the clock was wrong, and says nothing about today.
        let is_from_today = |backup: &Backup| backup.created_at <= now && backup.created_at > now - chrono::Duration::days(1);
        if !self.backups().iter().any(is_from_today) {
            // Whatever keeps it from cleaning up must not cost the backup.
            if let Err(e) = self.clean_up().and_then(|_| self.remove_unused_blobs(self.blobs.all())) {
                eprintln!("could not remove what is no longer needed: {e:#}");
            }
            self.back_up()?;
            self.empty_log()?;
        }
        Ok(())
    }

    /// Removes what is no longer needed, so the file does not grow for years.
    fn clean_up(&self) -> Result<usize> {
        let before = (Utc::now() - chrono::Duration::days(KEPT_DAYS)).to_rfc3339();
        let mut changed = 0;
        for statement in CLEANUPS {
            changed += self.repeat(statement, params![before])?;
        }
        for file in self.training_files()?.iter().filter(|file| Path::new(file).is_file()) {
            changed += self.repeat(TRAINING_CLEANUP, params![before, file])?;
        }
        Ok(changed)
    }

    /// Removes those of the files with long messages that neither a message, a backup nor a damaged database names.
    pub(crate) fn remove_unused_blobs(&self, mut unused: HashSet<String>) -> Result<()> {
        let Some(database) = self.file().filter(|_| !unused.is_empty()) else { return Ok(()) };
        // A backup being made may still hold a message that is gone.
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let started = SystemTime::now();
        // Whoever writes a file from now on makes it newer than that.
        let ahead = self.blobs.ahead();
        unused.retain(|name| !ahead.contains(name));
        // What was saved before is in the database once this one has had its turn.
        drop(self.connection());
        let readable = backups_of(&database).into_iter().filter(|backup| backup.chats.is_some()).map(|backup| backup.path);
        for copy in readable.chain([database.clone()]) {
            let conn = Connection::open_with_flags(&copy, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            for name in crate::blobs::named_in(&conn, "SELECT content, metadata_json FROM timeline_items", [])? {
                unused.remove(&name);
            }
        }
        for file in damaged_of(&database)? {
            keep_named_in(&file, &mut unused).with_context(|| format!("could not read {}", file.display()))?;
        }
        for name in unused {
            let _nobody_saves = self.connection();
            self.blobs.remove_older(&name, started)?;
        }
        Ok(())
    }

    /// Runs a statement until it changes nothing, with room for others in between.
    fn repeat(&self, statement: &str, params: &[&dyn rusqlite::ToSql]) -> Result<usize> {
        let mut changed = 0;
        loop {
            let rows = self.connection().execute(statement, params)?;
            if rows == 0 {
                return Ok(changed);
            }
            changed += rows;
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn training_files(&self) -> Result<Vec<String>> {
        let conn = self.connection();
        let mut files = conn.prepare("SELECT DISTINCT shard_path FROM training_records WHERE shard_path IS NOT NULL")?;
        Ok(files.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::{Folder, OLD_VERSIONS};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn titles(store: &Store) -> Vec<String> {
        store.list_projects().unwrap().into_iter().map(|p| p.title).collect()
    }

    #[test]
    fn a_damaged_database_is_replaced_by_the_last_backup_and_kept() {
        let folder = Folder::new();
        let path = folder.database(OLD_VERSIONS[1]);
        let store = Store::open(&path).unwrap();
        store.finish_update().unwrap();
        assert!(store.recovery().is_none());
        let backup = store.back_up().unwrap();
        #[cfg(unix)]
        assert_eq!(std::fs::metadata(&backup.path).unwrap().permissions().mode() & 0o777, 0o600);
        drop(store);

        for damage in
            [&b"this is not a database, but it is long enough to have a header.........................................."[..], b""]
        {
            std::fs::write(&path, damage).unwrap();
            let store = Store::open(&path).unwrap();
            let recovery = store.recovery().unwrap().clone();
            assert_eq!(std::fs::read(&recovery.damaged_file).unwrap(), damage);
            assert_eq!(recovery.restored.as_ref().unwrap().path, backup.path);
            assert_eq!(titles(&store), ["Old"]);
            assert_eq!(store.search_messages("zebra", None, None, 5).unwrap().len(), 1);
            drop(store);
            std::fs::remove_file(&recovery.damaged_file).unwrap();
        }

        // Without a backup the app still starts, and says what happened.
        std::fs::remove_dir_all(folder.0.join("backups")).unwrap();
        std::fs::write(&path, vec![7u8; 9000]).unwrap();
        let store = Store::open(&path).unwrap();
        assert!(store.recovery().unwrap().restored.is_none());
        assert!(titles(&store).is_empty());
    }

    #[test]
    fn a_damaged_backup_is_passed_over_and_a_failed_one_removes_nothing() {
        let folder = Folder::new();
        let path = folder.database(OLD_VERSIONS[1]);
        let store = Store::open(&path).unwrap();
        let good = store.back_up().unwrap();
        let newer = good.path.with_file_name("nb-code-20990101-000000.sqlite");
        std::fs::write(&newer, vec![7u8; 9000]).unwrap();
        assert_eq!(store.backups().len(), 2);

        // Damage in the middle, which opening does not notice.
        let bytes = std::fs::read(&path).unwrap();
        store.connection().execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        let mut broken = bytes.clone();
        for byte in &mut broken[4096 * 2..4096 * 12] {
            *byte = 7;
        }
        // In its place: Windows shortens no file that a program has open like this.
        std::io::Write::write_all(&mut std::fs::File::options().write(true).open(&path).unwrap(), &broken).unwrap();
        assert!(store.back_up().is_err());
        assert!(store.backup_problem().unwrap().contains("malformed"));
        assert_eq!(store.backups().len(), 2);
        assert!(std::fs::read_dir(folder.0.join("backups")).unwrap().flatten().all(|f| f.path().extension().unwrap() != "part"));
        drop(store);

        std::fs::write(&path, vec![7u8; 9000]).unwrap();
        let store = Store::open(&path).unwrap();
        assert_eq!(store.recovery().unwrap().restored.as_ref().unwrap().path, good.path);
        store.back_up().unwrap();
        assert!(store.backup_problem().is_none());
    }

    #[test]
    fn a_failed_restore_leaves_the_damaged_file_for_the_next_start() {
        let folder = Folder::new();
        let path = folder.database(OLD_VERSIONS[1]);
        Store::open(&path).unwrap().back_up().unwrap();
        std::fs::write(&path, vec![7u8; 9000]).unwrap();
        // Something in the way of the copy, as a full disk would be.
        let blocked = folder.0.join("nb-code.part");
        std::fs::create_dir(&blocked).unwrap();
        assert!(Store::open(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), vec![7u8; 9000]);
        std::fs::remove_dir(&blocked).unwrap();
        assert_eq!(titles(&Store::open(&path).unwrap()), ["Old"]);
    }

    #[test]
    fn a_busy_or_newer_database_is_not_mistaken_for_a_damaged_one() {
        let folder = Folder::new();
        let path = folder.database("PRAGMA user_version = 99");
        assert!(Store::open(&path).is_err());
        assert!(path.exists());
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 1);
    }

    #[test]
    fn only_the_newest_backups_stay() {
        let folder = Folder::new();
        let store = Store::open(&folder.0.join("nb-code.sqlite")).unwrap();
        std::fs::create_dir(folder.0.join("backups")).unwrap();
        for day in ["20260101", "20260102", "20260103"] {
            std::fs::write(folder.0.join(format!("backups/nb-code-{day}-000000.sqlite")), "x").unwrap();
        }
        std::fs::write(folder.0.join("backups/my own copy.sqlite"), "x").unwrap();
        store.maintain().unwrap();
        let left = store.backups();
        assert_eq!(left.len(), KEPT_BACKUPS);
        assert!(Utc::now() - left[0].created_at < chrono::Duration::minutes(1));
        assert!(left[1].path.ends_with("nb-code-20260103-000000.sqlite"));
        assert!(folder.0.join("backups/my own copy.sqlite").exists());
        // One a day is enough.
        store.maintain().unwrap();
        assert_eq!(store.backups()[1].path, left[1].path);
    }

    /// A file with a long message, as old as one from before the clean-up.
    fn blob(folder: &Folder, name: &str) -> PathBuf {
        let path = folder.0.join("blobs").join(&name[..2]).join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "long").unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(60)).unwrap();
        path
    }

    #[test]
    fn the_daily_backup_is_made_when_cleaning_up_fails() {
        let folder = Folder::new();
        let store = Store::open(&folder.database(OLD_VERSIONS[1])).unwrap();
        // A folder can't be removed as a file.
        let stuck = folder.0.join("blobs/aa").join("a".repeat(64));
        std::fs::create_dir_all(&stuck).unwrap();
        let mut folder_as_file = std::fs::OpenOptions::new();
        folder_as_file.read(true);
        // FILE_FLAG_BACKUP_SEMANTICS, without which Windows opens no folder.
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(folder_as_file.write(true), 0x0200_0000);
        folder_as_file.open(&stuck).unwrap().set_modified(SystemTime::now() - Duration::from_secs(60)).unwrap();
        assert!(store.remove_unused_blobs(store.blobs.all()).is_err());
        store.maintain().unwrap();
        assert_eq!((store.backups().len(), store.backup_problem()), (1, None));
    }

    #[test]
    fn long_messages_of_a_damaged_database_stay() {
        let folder = Folder::new();
        let store = Store::open(&folder.database(OLD_VERSIONS[1])).unwrap();
        let name = |digit: &str| digit.repeat(64);
        let named = ["a", "b", "c", "d"].map(|digit| blob(&folder, &name(digit)));
        let unnamed = blob(&folder, &name("e"));
        // Not a database any more. The names end up in two places, or in the log alone.
        let start = |digit: &str, digits: usize| format!("nbblob:sha256:{}", &name(digit)[..digits]);
        let text = format!("\0{}\0\0{}\0{}\0{}", start("a", 64), start("b", 40), &name("b")[40..], start("c", 10));
        std::fs::write(folder.0.join("nb-code.damaged-20261201-000000.sqlite"), format!("{text}\0{}", &name("c")[10..])).unwrap();
        std::fs::write(folder.0.join("nb-code.damaged-20261201-000000.sqlite-wal"), start("d", 64)).unwrap();
        store.maintain().unwrap();
        assert!(named.iter().all(|file| file.exists()), "{named:?}");
        assert!(!unnamed.exists());
    }

    #[test]
    fn a_wrong_clock_does_not_end_the_daily_backups() {
        let folder = Folder::new();
        let store = Store::open(&folder.database(OLD_VERSIONS[1])).unwrap();
        let made = store.back_up().unwrap();
        std::fs::rename(&made.path, made.path.with_file_name("nb-code-20990101-000000.sqlite")).unwrap();
        store.maintain().unwrap();
        assert_eq!(store.backups().len(), 2);
        store.maintain().unwrap();
        assert_eq!(store.backups().len(), 2, "one a day");
    }

    #[test]
    fn a_backup_made_by_hand_does_not_cost_yesterdays() {
        let folder = Folder::new();
        let path = folder.database(OLD_VERSIONS[1]);
        let store = Store::open(&path).unwrap();
        let ago = |hours| {
            let made = store.back_up().unwrap();
            let time = Utc::now() - chrono::Duration::hours(hours);
            std::fs::rename(made.path, path.with_file_name(format!("backups/nb-code-{}.sqlite", time.format(TIME_IN_NAME)))).unwrap();
        };
        ago(50);
        ago(26);
        ago(2);
        store.back_up().unwrap();
        let ages = || store.backups().iter().map(|b| (Utc::now() - b.created_at).num_hours()).collect::<Vec<_>>();
        assert_eq!(ages(), [0, 26]);
        ago(1);
        store.back_up().unwrap();
        assert_eq!(ages(), [0, 26]);
    }

    fn restore(store: &Store, backup: &Backup) -> Result<Backup> {
        store.restore(store.ready_backup(backup.path.file_name().unwrap().to_str().unwrap())?)
    }

    #[test]
    fn going_back_to_a_backup_and_forward_again_loses_nothing() {
        let folder = Folder::new();
        let store = Store::open(&folder.database(OLD_VERSIONS[1])).unwrap();
        store.finish_update().unwrap();
        let backup = store.back_up().unwrap();
        assert_eq!(backup.chats, Some(1));
        let mut later = store.get_project("p1").unwrap().unwrap();
        store.delete_project("p1").unwrap();
        (later.id, later.title, later.workspace_root) = ("p2".into(), "Later".into(), "/later".into());
        store.upsert_project(&later).unwrap();

        let kept = restore(&store, &backup).unwrap();
        assert_eq!((titles(&store), kept.chats, kept.before_restore), (vec!["Old".to_string()], Some(0), true));
        assert_eq!(store.search_messages("zebra", None, None, 5).unwrap().len(), 1);
        assert!(!store.is_indexing());
        // Every step can be undone, also one taken right after another.
        let second = restore(&store, &kept).unwrap();
        assert_eq!(titles(&store), ["Later"]);
        restore(&store, &second).unwrap();
        assert_eq!(titles(&store), ["Old"]);
        assert_eq!(store.backups().iter().filter(|b| b.before_restore).count(), 3);

        // They don't push out the daily ones, and stay for a month.
        store.back_up().unwrap();
        let old = kept.path.with_file_name("nb-code-20260101-000000.000-before-restore.sqlite");
        std::fs::rename(&kept.path, &old).unwrap();
        assert!(store.backups().iter().any(|b| b.path == old && b.chats == Some(0)));
        store.back_up().unwrap();
        assert_eq!(store.backups().iter().filter(|b| b.before_restore).count(), 2);
        assert!(!folder.0.join("nb-code.part").exists());
        drop(store);
        assert_eq!(titles(&Store::open(&folder.0.join("nb-code.sqlite")).unwrap()), ["Old"]);
    }

    #[test]
    fn a_backup_that_is_no_good_changes_nothing() {
        let folder = Folder::new();
        let store = Store::open(&folder.database(OLD_VERSIONS[1])).unwrap();
        let good = store.back_up().unwrap();
        let copy = |day: &str| good.path.with_file_name(format!("nb-code-{day}-000000.sqlite"));
        std::fs::write(copy("20200101"), "").unwrap();
        std::fs::write(copy("20200102"), vec![7u8; 9000]).unwrap();
        std::fs::copy(&good.path, copy("20200103")).unwrap();
        Connection::open(copy("20200103")).unwrap().execute_batch("PRAGMA user_version = 99").unwrap();
        let mut half = std::fs::read(&good.path).unwrap();
        half.truncate(half.len() / 2);
        std::fs::write(copy("20200104"), half).unwrap();
        for day in ["20200101", "20200102", "20200103", "20200104", "20200105"] {
            assert!(restore(&store, &Backup { path: copy(day), ..good.clone() }).is_err(), "{day}");
        }
        assert!(store.ready_backup("../nb-code.sqlite").is_err());
        assert_eq!(titles(&store), ["Old"]);
        assert_eq!(store.backups().len(), 5);
        assert!(!folder.0.join("nb-code.part").exists());
    }

    #[test]
    fn a_restore_that_runs_out_of_space_changes_nothing() {
        let folder = Folder::new();
        let store = Store::open(&folder.database(OLD_VERSIONS[1])).unwrap();
        let small = store.back_up().unwrap();
        let mut message = store.list_timeline("p1", None, None, 1).unwrap().remove(0);
        (message.id, message.content) = ("m2".into(), "okapi ".repeat(50_000));
        store.append_timeline(&message).unwrap();
        let large = restore(&store, &small).unwrap();
        store.connection().query_row("PRAGMA max_page_count = 1", [], |_| Ok(())).unwrap();
        assert!(format!("{:#}", restore(&store, &large).unwrap_err()).contains("full"));
        assert_eq!(store.list_timeline("p1", None, None, 5).unwrap().len(), 1);
        assert_eq!(store.backups().len(), 2);
        assert!(!folder.0.join("nb-code.part").exists());
        store.connection().query_row("PRAGMA max_page_count = 1000000", [], |_| Ok(())).unwrap();
        restore(&store, &large).unwrap();
        assert_eq!(store.list_timeline("p1", None, None, 5).unwrap().len(), 2);
    }

    #[test]
    fn a_backup_of_an_older_version_is_brought_up_to_date() {
        let folder = Folder::new();
        let store = Store::open(&folder.0.join("nb-code.sqlite")).unwrap();
        store.finish_update().unwrap();
        let path = folder.0.join("backups/nb-code-20260101-000000.sqlite");
        std::fs::create_dir(folder.0.join("backups")).unwrap();
        Connection::open(&path).unwrap().execute_batch(OLD_VERSIONS[1]).unwrap();
        store.restore(store.ready_backup("nb-code-20260101-000000.sqlite").unwrap()).unwrap();
        assert_eq!(titles(&store), ["Old"]);
        assert!(store.is_indexing());
        store.finish_update().unwrap();
        assert_eq!(store.search_messages("zebra", None, None, 5).unwrap().len(), 1);
    }

    #[test]
    fn a_database_with_damage_in_the_middle_can_go_back_too() {
        let folder = Folder::new();
        let path = folder.database(OLD_VERSIONS[1]);
        let store = Store::open(&path).unwrap();
        store.finish_update().unwrap();
        let good = store.back_up().unwrap();
        store.connection().query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
        let page: usize =
            store.connection().query_row("SELECT rootpage FROM sqlite_schema WHERE name = 'timeline_items'", [], |r| r.get(0)).unwrap();
        drop(store);
        let mut broken = std::fs::read(&path).unwrap();
        broken[4096 * (page - 1)..4096 * page].fill(7);
        std::fs::write(&path, &broken).unwrap();

        let store = Store::open(&path).unwrap();
        assert!(store.list_timeline("p1", None, None, 5).is_err());
        let kept = restore(&store, &good).unwrap();
        assert_eq!(std::fs::read(&kept.path).unwrap(), broken);
        assert_eq!(store.list_timeline("p1", None, None, 5).unwrap().len(), 1);
        let verdict: String = store.connection().query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
        assert_eq!(verdict, "ok");
    }

    #[test]
    fn a_full_disk_loses_nothing_that_was_saved() {
        let folder = Folder::new();
        let path = folder.database(OLD_VERSIONS[1]);
        let store = Store::open(&path).unwrap();
        let mut message = store.list_timeline("p1", None, None, 1).unwrap().remove(0);
        let pages: i64 = store.connection().query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
        store.connection().query_row(&format!("PRAGMA max_page_count = {pages}"), [], |_| Ok(())).unwrap();
        message.id = "m2".into();
        message.content = "okapi ".repeat(20_000);
        assert!(format!("{:#}", store.append_timeline(&message).unwrap_err()).contains("full"));
        store.connection().query_row("PRAGMA max_page_count = 1000000", [], |_| Ok(())).unwrap();
        assert_eq!(store.list_timeline("p1", None, None, 5).unwrap().len(), 1);
        store.append_timeline(&message).unwrap();
        assert_eq!(store.search_messages("okapi", None, None, 5).unwrap().len(), 1);
        store.back_up().unwrap();
    }

    #[test]
    fn finished_rows_go_after_a_while_and_open_ones_stay() {
        let folder = Folder::new();
        let store = Store::open_in_memory().unwrap();
        let shard = folder.0.join("shard").display().to_string();
        std::fs::write(&shard, "").unwrap();
        let old = "2020-01-01T00:00:00+00:00";
        let now = Utc::now().to_rfc3339();
        store
            .connection()
            .execute_batch(&format!(
                "INSERT INTO approvals (id, project_id, tool_name, canonical_args_json, call_digest, reason, status, created_at)
                     VALUES ('old', 'p', 't', '{{}}', 'd', 'r', 'approved', '{old}'), ('open', 'p', 't', '{{}}', 'd', 'r', 'pending', '{old}'),
                            ('new', 'p', 't', '{{}}', 'd', 'r', 'approved', '{now}');
                 INSERT INTO training_records (id, project_id, epoch_id, provenance, provider_id, model, shard_path, payload_json, created_at)
                     VALUES ('in a file', 'p', 'e', 'x', 'x', 'x', '{shard}', '{{}}', '{old}'), ('only here', 'p', 'e', 'x', 'x', 'x', NULL, '{{}}', '{old}'),
                            ('in a file that is gone', 'p', 'e', 'x', 'x', 'x', '{shard}-gone', '{{}}', '{old}');"
            ))
            .unwrap();
        assert_eq!(store.clean_up().unwrap(), 2);
        assert_eq!(store.clean_up().unwrap(), 0);
        let left: i64 = store.connection().query_row("SELECT COUNT(*) FROM approvals", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 2);
        let emptied: String = store
            .connection()
            .query_row("SELECT group_concat(id) FROM training_records WHERE payload_json = ''", [], |r| r.get(0))
            .unwrap();
        assert_eq!(emptied, "in a file");
    }
}
