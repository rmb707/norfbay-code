//! Remembers what Git made of the files it doesn't track.
//!
//! The project's own index says nothing about them, so for every checkpoint Git read each of them again, however big. Here
//! Git still says each time which files there are and what became of the tracked ones. Only a file that is untracked, and the
//! same as when it was read before, is not read again. Whatever goes wrong here, all of them are read, as without this.
//!
//! What tells that a file is the same are its dates, so this counts on the system to give it a new one with every change.
//! `keeps_dates`, `is_saved` and `nb_core::system_start` are about where it doesn't. In case there is one more such place,
//! some files are read again after each send (`check_some`), and nothing here is used for a copy that is made before files
//! are deleted.
//!
//! The notes are in `untracked` in NB Code's own folder, one file for each folder with checkpoints. They take about 150 bytes
//! for each untracked file, and go when their folder is gone.

use crate::checkpoints::{GIT_TIMEOUT, TempIndexGuard, git, git_codes, git_line, stage_everything, write_tree};
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A file has to be this old before its time tells that nobody wrote to it since. Two changes in one tick of the clock look
/// the same, and one long write gives a file its time when it begins.
const SETTLED: Duration = Duration::from_secs(60);
/// Then all files are read again. Git deletes what nothing refers to two weeks after it was last read, and could do so just
/// before a checkpoint refers to it.
const TOO_OLD: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How much is read again after each send.
const SHARE: u64 = 64 << 20;
const MOST_CHECKED: usize = 2000;
/// Where Git is quicker than this, there is nothing to gain.
const SLOW: Duration = Duration::from_millis(50);
/// Git compares each file with each name it is given. With more new files than this it takes them all.
const MOST_NAMED: usize = 1000;
/// Settings that say nothing about files, and change all the time.
const OTHER_SETTINGS: [&[u8]; 2] = [b"branch.", b"remote."];

type Name = Vec<u8>;

#[cfg(test)]
tokio::task_local! {
    /// Takes every file for an old one, so that nothing but its sign tells that it changed.
    static ALL_ARE_OLD: ();
}

/// Files that changed later than this are read every time.
pub(crate) fn settled() -> SystemTime {
    #[cfg(test)]
    if ALL_ARE_OLD.try_with(|()| ()).is_ok() {
        return SystemTime::now() + SETTLED;
    }
    SystemTime::now() - SETTLED
}

struct Known {
    /// Tells whether the file is still the same.
    sign: String,
    /// Its mode and hash, as Git writes them.
    entry: String,
}

#[derive(Default)]
struct Notes {
    /// Git's settings when the files were read.
    settings: String,
    /// When all files were last read, in seconds.
    since: u64,
    files: HashMap<Name, Known>,
}

impl Notes {
    fn is_usable(&self, settings: &str) -> bool {
        // A clock that was put back makes this fail as well.
        self.settings == settings && now().checked_sub(self.since).is_some_and(|age| age < TOO_OLD.as_secs())
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_secs())
}

/// What there is now.
struct Look {
    /// The project's own index, as it was when the files were listed.
    index: TempIndexGuard,
    /// Where the folder is in its repository.
    prefix: Name,
    began: u64,
    /// The names of all files that Git doesn't track and doesn't ignore, as Git lists them.
    names: Vec<u8>,
    says: Says,
    /// The same names. Without a sign, a file has to be read.
    files: Vec<(Name, Option<String>)>,
}

/// What decides how Git reads files.
#[derive(PartialEq)]
struct Says {
    settings: String,
    /// What `.gitattributes` says about each file.
    rules: Vec<u8>,
}

impl Says {
    async fn new(workspace: &Path, index: &TempIndexGuard, names: &[u8]) -> Result<Self> {
        // Git takes a deleted `.gitattributes` from the index, if it is still there.
        let rules = async {
            match names.is_empty() {
                true => Ok(Vec::new()),
                false => git(workspace, &["check-attr", "--all", "-z", "--stdin"], Some(index), Some(names)).await,
            }
        };
        let (settings, rules) = tokio::try_join!(settings(workspace), rules)?;
        Ok(Self { settings, rules })
    }
}

/// Names Git's settings for this folder. It is another name after a restart.
async fn settings(workspace: &Path) -> Result<String> {
    let (list, sparse) = tokio::try_join!(
        git(workspace, &["config", "--list", "-z"], None, None),
        git(workspace, &["rev-parse", "--git-path", "info/sparse-checkout"], None, None),
    )?;
    let mut all = Sha256::new();
    for setting in list.split_inclusive(|byte| *byte == 0).filter(|it| !OTHER_SETTINGS.iter().any(|other| it.starts_with(other))) {
        all.update(setting);
    }
    // An agent can put anything there, also a pipe that never ends.
    if let Ok(mut file) = nb_core::inside::open(&workspace.join(String::from_utf8(sparse)?.trim_end_matches('\n')))
        && file.metadata()?.is_file()
    {
        std::io::copy(&mut file, &mut all)?;
    }
    // When the power fails, a file can have its new content and still its old date.
    all.update(nb_core::system_start().context("the system doesn't say when it was started")?);
    Ok(hex::encode(all.finalize()))
}

/// Puts every file of `workspace` in our own index, and returns them as a tree. A file counts as unchanged only if it was
/// already the same at `settled`.
pub(crate) async fn stage_tree(workspace: &Path, index: &TempIndexGuard, settled: SystemTime) -> Result<String> {
    let (file, start) = (notes_file(workspace), Instant::now());
    let mut look = None;
    if let Some(notes) = read(&file).map(Arc::new) {
        look = Look::new(workspace, index, settled, &notes).await.ok();
        if let Some(look) = &look
            && let Ok((tree, changed)) = look.stage(workspace, index, &notes).await
        {
            if changed {
                let is_usable = notes.is_usable(&look.says.settings);
                look.remember(workspace, index, &file, if is_usable { notes.since } else { look.began }).await;
            }
            return Ok(tree);
        }
        if start.elapsed() >= GIT_TIMEOUT {
            bail!("git took too long to read the files");
        }
    }
    let began = Instant::now();
    match &look {
        Some(look) => {
            index.start_like(&look.index)?;
            add(workspace, index, &["--all", "--", "."], None).await?;
        }
        None => stage_everything(workspace, index).await?,
    }
    let is_slow = began.elapsed() >= SLOW;
    let tree = write_tree(workspace, index).await?;
    match look {
        Some(look) => look.remember(workspace, index, &file, look.began).await,
        // The next time it is known before Git reads the files what they and the settings were like.
        None if is_slow => write(&file, workspace, &Notes::default()),
        None => {}
    }
    Ok(tree)
}

async fn add(workspace: &Path, index: &TempIndexGuard, what: &[&str], names: Option<&[u8]>) -> Result<()> {
    git_codes(workspace, &[&["--literal-pathspecs", "add", "--ignore-errors"], what].concat(), Some(index), names, &[0, 1]).await?;
    Ok(())
}

impl Look {
    /// Also puts the tracked files in `index`, because that can go on meanwhile.
    async fn new(workspace: &Path, index: &TempIndexGuard, settled: SystemTime, notes: &Arc<Notes>) -> Result<Self> {
        let began = now();
        let places = ["rev-parse", "--show-prefix", "--path-format=absolute", "--git-path", "index"];
        let places = String::from_utf8(git(workspace, &places, None, None).await?)?;
        let [prefix, real] = places.lines().collect::<Vec<_>>()[..] else { bail!("a folder with a line break in its name") };
        let listed = TempIndexGuard::new()?;
        listed.start_from(workspace, real).await?;
        index.start_like(&listed)?;

        let (names, ()) = tokio::try_join!(
            git(workspace, &["ls-files", "--others", "--exclude-standard", "-z"], Some(&listed), None),
            add(workspace, index, &["--update", "--", "."], None),
        )?;
        let says = Says::new(workspace, index, &names).await?;
        let files = signs(workspace, &names, &says.rules, settled, notes).await?;
        Ok(Self { prefix: prefix.into(), began, names, says, files, index: listed })
    }

    /// Adds the untracked files to `index`, and tells whether the notes are still right.
    async fn stage(&self, workspace: &Path, index: &TempIndexGuard, notes: &Notes) -> Result<(String, bool)> {
        let is_usable = notes.is_usable(&self.says.settings);
        let (mut same, mut kept, mut others) = (Vec::new(), 0, Vec::new());
        let mut is_new = false;
        for (name, sign) in &self.files {
            match notes.files.get(name).filter(|known| is_usable && Some(&known.sign) == sign.as_ref()) {
                Some(known) => {
                    same.extend([known.entry.as_bytes(), b" 0\t", &self.prefix, name, b"\0"].concat());
                    kept += 1;
                }
                None => {
                    others.push(&name[..]);
                    is_new |= sign.is_some();
                }
            }
        }
        if others.len() > MOST_NAMED {
            bail!("too many new files to name them");
        }
        if !others.is_empty() {
            add(workspace, index, &["--pathspec-from-file=-", "--pathspec-file-nul"], Some(&others.join(&0))).await?;
        }
        if !same.is_empty() {
            git(workspace, &["update-index", "-z", "--index-info"], Some(index), Some(&same)).await?;
        }
        // This fails if a file that is not read again has been cleaned out of the repository.
        let tree = write_tree(workspace, index).await?;
        Ok((tree, is_new || !is_usable || kept != notes.files.len()))
    }

    /// Writes down what Git made of these files. Without that they are read again, so it may fail.
    async fn remember(&self, workspace: &Path, index: &TempIndexGuard, file: &Path, since: u64) {
        let (entries, says) = tokio::join!(entries(workspace, index), Says::new(workspace, index, &self.names));
        let Ok(mut entries) = entries else { return };
        // The rules changed while Git read the files, so nobody knows by which ones it did.
        if says.ok().as_ref() != Some(&self.says) {
            return;
        }
        let known = self.files.iter().filter_map(|(name, sign)| {
            let entry = entries.remove(name)?;
            Some((name.clone(), Known { sign: sign.clone()?, entry }))
        });
        write(file, workspace, &Notes { settings: self.says.settings.clone(), since, files: known.collect() });
    }
}

/// What is in `index`, as Git writes it.
pub(crate) async fn entries(workspace: &Path, index: &TempIndexGuard) -> Result<HashMap<Name, String>> {
    let listed = git(workspace, &["ls-files", "--stage", "-z"], Some(index), None).await?;
    let entry = |line: &[u8]| {
        let at = line.iter().position(|byte| *byte == b'\t')?;
        Some((line[at + 1..].to_vec(), String::from_utf8(line[..at].strip_suffix(b" 0")?.to_vec()).ok()?))
    };
    Ok(listed.split(|byte| *byte == 0).filter_map(entry).collect())
}

/// The names Git listed, each with what tells later that the file and the rules for it are still the same.
async fn signs(
    workspace: &Path,
    names: &[u8],
    rules: &[u8],
    settled: SystemTime,
    notes: &Arc<Notes>,
) -> Result<Vec<(Name, Option<String>)>> {
    let (workspace, names, rules, notes) = (workspace.to_path_buf(), names.to_vec(), rules.to_vec(), notes.clone());
    let signs = tokio::task::spawn_blocking(move || {
        let mut by_name: HashMap<&[u8], Vec<&[u8]>> = HashMap::new();
        let mut parts = rules.split(|byte| *byte == 0);
        while let (Some(name), Some(rule), Some(value)) = (parts.next(), parts.next(), parts.next()) {
            by_name.entry(name).or_default().extend([rule, value]);
        }
        let settled = settled.duration_since(UNIX_EPOCH).map_or((0, 0), |at| (at.as_secs() as i64, i64::from(at.subsec_nanos())));
        let sign = |name: &[u8]| {
            let rules = by_name.get(name).map(Vec::as_slice).unwrap_or_default();
            let known = notes.files.get(name).map(|known| known.sign.as_str());
            sign(&workspace.join(std::ffi::OsStr::from_bytes(name)), rules, settled, known)
        };
        names.split(|byte| *byte == 0).filter(|name| !name.is_empty()).map(|name| (name.to_vec(), sign(name))).collect()
    });
    Ok(signs.await?)
}

fn sign(file: &Path, rules: &[&[u8]], settled: (i64, i64), known: Option<&str>) -> Option<String> {
    let about = std::fs::symlink_metadata(file).ok()?;
    let (changed, written) = ((about.ctime(), about.ctime_nsec()), (about.mtime(), about.mtime_nsec()));
    // A filter does more than make the hash: LFS keeps a copy of the file, which `git lfs prune` deletes. And the program
    // behind it can have changed.
    let is_filtered = rules.as_chunks::<2>().0.iter().any(|rule| rule[0] == b"filter" && rule[1] != b"unset");
    // A whole second means dates without fractions, and those hide a second change in the same one.
    if is_filtered || about.is_dir() || changed.max(written) >= settled || changed.1 == 0 {
        return None;
    }
    // Asking about a link asks where it leads, and a drive on the network that is gone never answers.
    if !keeps_dates(if about.is_file() { file } else { file.parent()? }) {
        return None;
    }
    let rules = if rules.is_empty() { String::new() } else { hex::encode(&Sha256::digest(rules.join(&0))[..12]) };
    let place = (about.dev(), about.ino());
    let sign = format!("{:o} {place:?} {} {written:?} {changed:?} {rules}", about.mode(), about.size());
    // The same sign as in the notes was given after the file was saved.
    (known == Some(&sign) || !about.is_file() || is_saved(file)).then_some(sign)
}

/// Whether the file system gives a file a new date for every change, one that programs can't put back. FAT has no such date,
/// a drive on the network has it from another computer and later, and what is only in memory gets none for a second change
/// through a memory map. So these are the ones that were tried.
#[cfg(target_os = "linux")]
fn keeps_dates(place: &Path) -> bool {
    const EXT: i64 = 0xEF53;
    const XFS: i64 = 0x5846_5342;
    const BTRFS: i64 = 0x9123_683E;
    let Ok(path) = std::ffi::CString::new(place.as_os_str().as_bytes()) else { return false };
    // SAFETY: the path ends in a zero byte, and the answer is only read when the call filled it in.
    let mut about: libc::statfs = unsafe { std::mem::zeroed() };
    let answered = unsafe { libc::statfs(path.as_ptr(), &mut about) } == 0;
    answered && [EXT, XFS, BTRFS].contains(&(about.f_type as i64))
}

#[cfg(not(target_os = "linux"))]
fn keeps_dates(place: &Path) -> bool {
    let Ok(path) = std::ffi::CString::new(place.as_os_str().as_bytes()) else { return false };
    // SAFETY: the path ends in a zero byte, and the answer is only read when the call filled it in.
    let mut about: libc::statfs = unsafe { std::mem::zeroed() };
    let answered = unsafe { libc::statfs(path.as_ptr(), &mut about) } == 0;
    answered && about.f_fstypename.iter().map(|byte| *byte as u8).take_while(|byte| *byte != 0).eq(*b"apfs")
}

/// Saves what was written through a memory map. Until then the next such change leaves the dates as they are, and the one
/// after it gives the file a new one.
fn is_saved(file: &Path) -> bool {
    use std::os::fd::AsRawFd;
    // Someone can put a pipe or a link in its place now, and opening that could take forever.
    let Ok(file) = std::fs::File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(file) else { return false };
    // SAFETY: the file is open, and neither call touches memory of ours.
    #[cfg(target_os = "linux")]
    let done = unsafe {
        let how = libc::SYNC_FILE_RANGE_WAIT_BEFORE | libc::SYNC_FILE_RANGE_WRITE | libc::SYNC_FILE_RANGE_WAIT_AFTER;
        libc::sync_file_range(file.as_raw_fd(), 0, 0, how)
    };
    #[cfg(not(target_os = "linux"))]
    let done = unsafe { libc::fsync(file.as_raw_fd()) };
    done == 0
}

/// A file that holds something else than the notes say, although nothing tells that it changed.
pub(crate) struct Mistake {
    pub(crate) name: Name,
    /// Mode and hash, as Git writes them.
    pub(crate) noted: String,
    pub(crate) real: String,
}

/// Compares the notes with what Git has just read into `index`. With one mistake in them, all of them go.
pub(crate) async fn mistakes(workspace: &Path, index: &TempIndexGuard) -> Result<Vec<Mistake>> {
    let file = notes_file(workspace);
    let Some(notes) = read(&file).filter(|notes| !notes.files.is_empty()).map(Arc::new) else { return Ok(Vec::new()) };
    let mut entries = entries(workspace, index).await?;
    let others = notes.files.iter().filter_map(|(name, known)| {
        let (name, noted, real) = (name.clone(), known.entry.clone(), entries.remove(name)?);
        (noted != real).then_some(Mistake { name, noted, real })
    });
    let mut others: Vec<Mistake> = others.collect();
    if others.is_empty() {
        return Ok(others);
    }
    // Most of them are just files that changed.
    let names = others.iter().flat_map(|other| [&other.name[..], b"\0"].concat()).collect::<Vec<u8>>();
    let says = Says::new(workspace, index, &names).await?;
    let signs: HashMap<_, _> = signs(workspace, &names, &says.rules, SystemTime::now() + SETTLED, &notes).await?.into_iter().collect();
    others.retain(|other| signs[&other.name].as_ref() == Some(&notes.files[&other.name].sign));
    if !notes.is_usable(&says.settings) || others.is_empty() {
        return Ok(Vec::new());
    }
    tracing::warn!("{} files in {} changed without a new date, so all are read again", others.len(), workspace.display());
    let _ = std::fs::remove_file(file);
    Ok(others)
}

/// Reads some of the files again that count as unchanged, others each time.
/// Throttled per workspace so 200 concurrent turns do not launch 200 simultaneous background sweeps.
pub(crate) async fn check_some(workspace: &Path) -> Result<()> {
    #[cfg(not(test))]
    {
        use std::sync::{LazyLock, Mutex};
        static LAST_CHECKED: LazyLock<Mutex<HashMap<PathBuf, Instant>>> = LazyLock::new(Mutex::default);
        const MIN_GAP: Duration = Duration::from_secs(300);
        let mut map = LAST_CHECKED.lock().unwrap_or_else(|e| e.into_inner());
        let key = workspace.to_path_buf();
        if let Some(prev) = map.get(&key)
            && prev.elapsed() < MIN_GAP
        {
            return Ok(());
        }
        if map.len() >= 256 {
            map.retain(|_, at| at.elapsed() < MIN_GAP);
        }
        map.insert(key, Instant::now());
    }
    let _permit = crate::governor::acquire_git_op().await;
    let Some(notes) = read(&notes_file(workspace)) else { return Ok(()) };
    let mut names: Vec<Name> = notes.files.into_keys().collect();
    if names.is_empty() {
        return Ok(());
    }
    names.sort_unstable();
    let anywhere = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.subsec_nanos() as usize / 1000);
    let start = anywhere % names.len();
    names.rotate_left(start);
    let mut left = SHARE;
    let mut share = Vec::new();
    for name in names.into_iter().take(MOST_CHECKED) {
        let Ok(about) = std::fs::symlink_metadata(workspace.join(std::ffi::OsStr::from_bytes(&name))) else { continue };
        // A file that is larger than all of the share is still read when it is the first.
        if about.len() > left && !share.is_empty() {
            break;
        }
        left = left.saturating_sub(about.len());
        share.extend([&name[..], b"\0"].concat());
    }
    let index = TempIndexGuard::new()?;
    index.start_from(workspace, &git_line(workspace, &["rev-parse", "--path-format=absolute", "--git-path", "index"]).await).await?;
    git(workspace, &["update-index", "--add", "-z", "--stdin"], Some(&index), Some(&share)).await?;
    mistakes(workspace, &index).await?;
    Ok(())
}

fn folder() -> PathBuf {
    nb_core::nb_home_dir().join("untracked")
}

fn notes_file(workspace: &Path) -> PathBuf {
    folder().join(hex::encode(&Sha256::digest(workspace.as_os_str().as_bytes())[..16]))
}

/// The folder comes first, then a hash of all the rest: settings, time, and a sign, entry and name for each file.
fn write(file: &Path, workspace: &Path, notes: &Notes) {
    let mut text = [notes.settings.as_bytes(), b"\0", notes.since.to_string().as_bytes(), b"\0"].concat();
    for (name, known) in &notes.files {
        text.extend([known.sign.as_bytes(), b"\t", known.entry.as_bytes(), b"\t", name, b"\0"].concat());
    }
    let hash = hex::encode(Sha256::digest(&text));
    let all = [workspace.as_os_str().as_bytes(), b"\0", hash.as_bytes(), b"\0", &text].concat();
    // In one step: another chat in this folder can read or write them now, and NB Code can end.
    let draft = file.with_extension(nb_core::new_id("new"));
    let written = std::fs::create_dir_all(folder()).and_then(|()| std::fs::write(&draft, all)).and_then(|()| std::fs::rename(&draft, file));
    if let Err(error) = written {
        tracing::warn!("could not note the untracked files of {}: {error}", workspace.display());
        let _ = std::fs::remove_file(&draft);
    }
    // Nobody waits for it: a folder can be on a drive that doesn't answer.
    tokio::task::spawn_blocking(tidy_up);
}

/// `None` without notes, and empty ones if they are damaged.
fn read(file: &Path) -> Option<Notes> {
    let all = std::fs::read(file).ok()?;
    let notes = || {
        let mut parts = all.splitn(3, |byte| *byte == 0);
        let (_, hash, text) = (parts.next()?, parts.next()?, parts.next()?);
        if hex::encode(Sha256::digest(text)).as_bytes() != hash {
            return None;
        }
        let mut lines = text.split(|byte| *byte == 0);
        let settings = String::from_utf8(lines.next()?.to_vec()).ok()?;
        let since = std::str::from_utf8(lines.next()?).ok()?.parse().ok()?;
        let files = lines.filter(|line| !line.is_empty()).map(|line| {
            let mut parts = line.splitn(3, |byte| *byte == b'\t');
            let mut text = || String::from_utf8(parts.next()?.to_vec()).ok();
            let (sign, entry) = (text()?, text()?);
            Some((parts.next()?.to_vec(), Known { sign, entry }))
        });
        Some(Notes { settings, since, files: files.collect::<Option<_>>()? })
    };
    Some(notes().unwrap_or_default())
}

/// Removes the notes about folders that are gone, and what was left when NB Code ended while it wrote.
fn tidy_up() {
    for file in std::fs::read_dir(folder()).into_iter().flatten().flatten().map(|file| file.path()) {
        let is_left = match file.extension() {
            Some(_) => file.metadata().and_then(|about| about.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > SETTLED)),
            // Damaged notes don't say which folder they are about. The next checkpoint there writes them anew.
            None => folder_of(&file).is_ok_and(|folder| !folder.is_dir()),
        };
        if is_left {
            let _ = std::fs::remove_file(file);
        }
    }
}

fn folder_of(notes: &Path) -> Result<PathBuf> {
    let mut name = Vec::new();
    BufReader::new(std::fs::File::open(notes)?).read_until(0, &mut name)?;
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(name.strip_suffix(b"\0").context("cut short")?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoints::{Rewind, keep_tree};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// A repository of which each checkpoint is compared with one that knows nothing of those before.
    struct Repo {
        root: PathBuf,
        /// The folder with the checkpoints.
        at: PathBuf,
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_file(notes_file(&self.at));
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    impl Repo {
        fn new(init: &[&str]) -> Self {
            // Not in the temporary folder, which is in memory on many systems.
            Self::in_folder(std::env::current_exe().unwrap().parent().unwrap(), init)
        }

        fn in_folder(parent: &Path, init: &[&str]) -> Self {
            let root = parent.join(nb_core::new_id("nb-untracked"));
            let at = root.join("project");
            fs::create_dir_all(&at).unwrap();
            let repo = Self { root, at };
            repo.git(&[&["init", "-q", "-b", "main"], init].concat());
            repo.remembers();
            repo
        }

        /// With a first commit, and untracked files that Git has read before.
        async fn with_files() -> Self {
            let repo = Self::new(&[]);
            for name in ["a.txt", "b.txt", "src/one.rs", "src/two.rs"] {
                repo.put(name, &format!("{name}\n"));
            }
            repo.git(&["add", "-A"]);
            repo.git(&["commit", "-qm", "first"]);
            for name in ["new.txt", "data/big.bin", "data/deep/x", "src/three.rs"] {
                repo.put(name, &format!("new {name}\n"));
            }
            repo.same("the start").await;
            repo
        }

        /// Not in a container or on ZFS, for example, where every file is read every time.
        fn has_notes(&self) -> bool {
            keeps_dates(&self.at)
        }

        /// As after a checkpoint that took long.
        fn remembers(&self) {
            fs::create_dir_all(folder()).unwrap();
            write(&notes_file(&self.at), &self.at, &Notes::default());
        }

        fn try_git(&self, args: &[&str]) -> std::process::Output {
            let who = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
            let local = ["-c", "protocol.file.allow=always", "-c", "advice.addEmbeddedRepo=false"];
            std::process::Command::new("git").args(who).args(local).args(args).current_dir(&self.at).output().unwrap()
        }

        fn git(&self, args: &[&str]) -> String {
            let done = self.try_git(args);
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
            String::from_utf8_lossy(&done.stdout).trim().into()
        }

        fn put(&self, name: &str, text: &str) {
            let file = self.at.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }

        fn remove(&self, name: &str) {
            let file = self.at.join(name);
            fs::remove_dir_all(&file).or_else(|_| fs::remove_file(&file)).unwrap();
        }

        async fn fresh(&self) -> String {
            let index = TempIndexGuard::new().unwrap();
            stage_everything(&self.at, &index).await.unwrap();
            write_tree(&self.at, &index).await.unwrap()
        }

        async fn ours(&self) -> String {
            ALL_ARE_OLD.scope((), async { stage_tree(&self.at, &TempIndexGuard::new().unwrap(), settled()).await.unwrap() }).await
        }

        /// With the notes from the step before, and again with those from now.
        async fn same(&self, step: &str) {
            let before = (self.git(&["status", "--porcelain", "-uall"]), self.git(&["ls-files", "--stage", "-v"]));
            let fresh = self.fresh().await;
            for time in ["first", "second"] {
                let ours = self.ours().await;
                if ours != fresh {
                    let differs = self.git(&["diff-tree", "-r", &fresh, &ours]);
                    panic!("after {step}, the {time} time: {differs}");
                }
            }
            let after = (self.git(&["status", "--porcelain", "-uall"]), self.git(&["ls-files", "--stage", "-v"]));
            assert_eq!(before, after, "the project's own index, after {step}");
        }

        async fn all(&self, steps: &[&[&str]]) {
            for step in steps {
                match step {
                    ["put", name, text] => self.put(name, text),
                    ["put as old", name, text] => {
                        let written = fs::metadata(self.at.join(name)).unwrap().modified().unwrap();
                        self.put(name, text);
                        fs::File::options().write(true).open(self.at.join(name)).unwrap().set_modified(written).unwrap();
                    }
                    ["remove", name] => self.remove(name),
                    ["chmod", mode, name] => {
                        fs::set_permissions(self.at.join(name), fs::Permissions::from_mode(u32::from_str_radix(mode, 8).unwrap())).unwrap();
                    }
                    ["link", to, name] => {
                        let _ = fs::remove_file(self.at.join(name));
                        symlink(to, self.at.join(name)).unwrap();
                    }
                    ["move", from, to] => fs::rename(self.at.join(from), self.at.join(to)).unwrap(),
                    // A merge with conflicts ends with an error.
                    ["merge", ..] => drop(self.try_git(step)),
                    _ => drop(self.git(step)),
                }
                self.same(&format!("{step:?}")).await;
            }
        }

        /// What the notes say about this file.
        fn entry(&self, name: &str) -> Option<String> {
            read(&notes_file(&self.at))?.files.get(name.as_bytes()).map(|known| known.entry.clone())
        }
    }

    #[tokio::test]
    async fn a_file_that_stayed_the_same_is_not_read_again() {
        let repo = Repo::with_files().await;
        if !repo.has_notes() {
            return;
        }
        assert_eq!(read(&notes_file(&repo.at)).unwrap().files.len(), 4, "only untracked files");
        // Only someone who believes the notes finds this in the file.
        let other = mistake(&repo, "data/big.bin");
        let blob = |tree: &str, name: &str| repo.git(&["rev-parse", &format!("{tree}:{name}")]);
        assert_eq!(blob(&repo.ours().await, "data/big.bin"), other);

        repo.put("new.txt", "changed\n");
        let tree = repo.ours().await;
        assert_eq!(repo.git(&["show", &format!("{tree}:new.txt")]), "changed");
        assert_eq!(blob(&tree, "data/big.bin"), other, "the others are still known");
        // A commit says nothing about untracked files either.
        repo.git(&["commit", "-qam", "more", "--allow-empty"]);
        assert_eq!(blob(&repo.ours().await, "data/big.bin"), other);
        // A rewind saves what is there without them.
        let rewind = Rewind::prepare(&repo.at, &tree).await.unwrap();
        assert_ne!(blob(&rewind.safety.tree_sha, "data/big.bin"), other);
    }

    #[tokio::test]
    async fn is_right_after_what_git_does() {
        let repo = Repo::with_files().await;
        repo.all(&[
            &["put", "a.txt", "changed\n"],
            &["commit", "-qam", "second"],
            &["commit", "-q", "--amend", "-m", "second again"],
            &["add", "new.txt"],
            &["put", "new.txt", "half staged\n"],
            &["commit", "-qm", "with the staged half"],
            &["rm", "-q", "--cached", "new.txt"],
            &["put", "new.txt", "HALF staged\n"],
            &["commit", "-qm", "no longer tracked"],
            &["switch", "-qc", "side"],
            &["put", "b.txt", "side\n"],
            &["commit", "-qam", "side"],
            &["switch", "-q", "main"],
            &["put", "b.txt", "main\n"],
            &["commit", "-qam", "main"],
            &["merge", "-q", "side"],
            &["merge", "--abort"],
            &["mv", "src/one.rs", "src/moved.rs"],
            &["reset", "-q"],
            &["add", "-A"],
            &["stash", "-q"],
            &["stash", "pop", "-q"],
            &["stash", "-q", "-u"],
            &["stash", "pop", "-q"],
            &["reset", "-q", "--soft", "HEAD~1"],
            &["reset", "-q", "--mixed", "HEAD~1"],
            &["add", "-N", "."],
            &["reset", "-q", "--hard", "side"],
        ])
        .await;
    }

    #[tokio::test]
    async fn is_right_with_files_that_git_was_told_to_overlook() {
        let repo = Repo::with_files().await;
        repo.all(&[
            &["update-index", "--assume-unchanged", "a.txt"],
            &["put", "a.txt", "overlooked\n"],
            &["rm", "-q", "--cached", "a.txt"],
            &["add", "a.txt"],
            &["update-index", "--skip-worktree", "b.txt"],
            &["put", "b.txt", "overlooked\n"],
            &["remove", "b.txt"],
            &["rm", "-q", "--sparse", "--cached", "b.txt"],
            &["put", "b.txt", "overlooked\n"],
        ])
        .await;
    }

    #[tokio::test]
    async fn is_right_when_files_come_and_go() {
        let repo = Repo::with_files().await;
        repo.all(&[
            &["remove", "new.txt"],
            &["put", "new.txt", "new new.txt\n"],
            &["put", "new.txt", "NEW new.txt\n"],
            &["put as old", "new.txt", "New new.txt\n"],
            &["put as old", "a.txt", "b.txt\n"],
            &["move", "new.txt", "renamed.txt"],
            &["move", "data", "moved"],
            &["remove", "a.txt"],
            &["put", "a.txt/inside", "a folder now\n"],
            &["remove", "a.txt"],
            &["put", "a.txt", "a file again\n"],
            &["remove", "src"],
            &["put", "src", "a file now\n"],
            &["remove", "src"],
            &["put", "src/one.rs", "a folder again\n"],
            &["remove", "moved/deep"],
            &["put", "moved/deep", "a file now\n"],
            &["put", "a b.txt", "x\n"],
            &["put", "new\nline ünï.txt", "x\n"],
            &["put", ":(glob)*.txt", "x\n"],
            &["put", "-dash", "x\n"],
            &["put", "\"[a-z]\"", "x\n"],
            &["config", "core.ignorecase", "true"],
            &["put", "SRC/One.rs", "beside a tracked file\n"],
        ])
        .await;
    }

    #[tokio::test]
    async fn is_right_when_ignore_rules_change() {
        let repo = Repo::with_files().await;
        repo.all(&[
            &["put", ".gitignore", "data/\n"],
            &["put", ".gitignore", "*.txt\n"],
            &["put", "data/.gitignore", "*\n!deep\n"],
            &["remove", "data/.gitignore"],
            &["put", ".git/info/exclude", "three.rs\n"],
            &["remove", ".git/info/exclude"],
            // Tracked but ignored, gone, and back.
            &["put", "a.txt", "changed\n"],
            &["remove", "a.txt"],
            &["put", "a.txt", "back\n"],
            &["rm", "-q", "--cached", "a.txt"],
            &["add", "-f", "new.txt"],
            &["remove", ".gitignore"],
        ])
        .await;
    }

    #[tokio::test]
    async fn is_right_when_git_changes_what_it_reads() {
        let repo = Repo::with_files().await;
        repo.all(&[
            &["put", "lines.txt", "one\r\ntwo\r\n$Id$\r\n"],
            &["put", "data/lines.txt", "one\r\ntwo\r\n$Id: x $\r\n"],
            &["put", ".gitattributes", "* text=auto\n"],
            &["put", "data/.gitattributes", "*.txt -text ident\n"],
            &["remove", "data/.gitattributes"],
            &["add", ".gitattributes"],
            &["commit", "-qm", "rules"],
            &["remove", ".gitattributes"],
            &["reset", "-q", "--hard"],
            &["rm", "-q", ".gitattributes"],
            &["put", ".git/info/attributes", "*.txt text\n"],
            &["remove", ".git/info/attributes"],
            &["config", "core.autocrlf", "input"],
            &["config", "--unset", "core.autocrlf"],
            &["put", ".gitattributes", "*.txt filter=odd\n"],
            &["config", "filter.odd.clean", "tr a-z A-Z"],
        ])
        .await;
        assert!(
            repo.entry("lines.txt").is_none() && repo.entry("data/big.bin").is_some() == repo.has_notes(),
            "a filter can change without a sign"
        );
    }

    #[tokio::test]
    async fn is_right_with_links_modes_and_other_repositories() {
        let repo = Repo::with_files().await;
        repo.all(&[
            &["chmod", "755", "new.txt"],
            &["config", "core.fileMode", "false"],
            &["config", "core.fileMode", "true"],
            &["chmod", "000", "new.txt"],
            &["chmod", "644", "new.txt"],
            &["link", "a.txt", "link"],
            &["link", "b.txt", "link"],
            &["link", "data", "link"],
            &["remove", "link"],
            &["put", "link", "a file\n"],
            &["init", "-q", "data"],
            &["-C", "data", "add", "deep"],
            &["-C", "data", "commit", "-qm", "inside"],
            &["put", "data/deep/x", "not for the outer one\n"],
            &["-C", "data", "commit", "-qam", "inside again"],
            &["submodule", "--quiet", "add", "./data", "library"],
            &["commit", "-qam", "a submodule"],
            &["put", "library/deep/x", "changed\n"],
            &["-C", "library", "commit", "-qam", "further"],
            &["remove", "data/.git"],
        ])
        .await;
    }

    #[tokio::test]
    async fn is_right_in_a_sparse_checkout() {
        let repo = Repo::with_files().await;
        repo.all(&[
            &["sparse-checkout", "set", "--no-cone", "/data/", "/a.txt"],
            &["put", "src/two.rs", "back\n"],
            &["put", "data/more", "x\n"],
            &["sparse-checkout", "set", "--no-cone", "/src/"],
            &["sparse-checkout", "set", "--cone", "--sparse-index", "data"],
            &["put", "src/four.rs", "outside\n"],
            &["sparse-checkout", "disable"],
        ])
        .await;
    }

    #[tokio::test]
    async fn is_right_in_any_kind_of_repository() {
        let empty = Repo::new(&[]);
        empty.all(&[&["put", "a.txt", "a\n"], &["put", "b/c", "c\n"], &["add", "a.txt"], &["rm", "-q", "--cached", "a.txt"]]).await;
        let long = Repo::new(&["--object-format=sha256"]);
        long.all(&[&["put", "a.txt", "a\n"], &["add", "a.txt"], &["put", "b/c", "c\n"], &["commit", "-qm", "first"]]).await;

        let mut repo = Repo::with_files().await;
        repo.git(&["worktree", "add", "-q", "../copy"]);
        let copy = Repo { root: repo.root.join("copy"), at: repo.root.join("copy") };
        copy.remembers();
        copy.put("new.txt", "another\n");
        copy.all(&[&["put", "a.txt", "changed\n"], &["commit", "-qam", "there"], &["put", "x/y", "y\n"]]).await;
        repo.same("work in the copy").await;

        // A project that is a folder of the repository.
        repo.at = repo.at.join("src");
        repo.remembers();
        let steps: [&[&str]; 5] = [
            &["put", "inside/x", "x\n"],
            &["put", "../.gitattributes", "* text=auto\n"],
            &["put", "../new.txt", "not its file\n"],
            &["put", "inside/lines", "a\r\nb\r\n"],
            &["add", "."],
        ];
        repo.all(&steps).await;
        assert!(repo.entry("three.rs").is_none(), "it is staged");
        let _ = fs::remove_file(notes_file(repo.at.parent().unwrap()));
    }

    #[tokio::test]
    async fn a_filtered_file_is_read_every_time() {
        let repo = Repo::new(&[]);
        // The project's own filters only run once the user allows them.
        nb_core::git::allow([repo.at.as_path()]).unwrap();
        // Like Git LFS, which whoever runs this can have in their own settings: it keeps a copy of each file and hands Git the name of that copy.
        let keep = "d=$(git rev-parse --absolute-git-dir)/kept; mkdir -p $d; cat > $d/new; h=$(git hash-object --no-filters $d/new)";
        repo.git(&["config", "filter.kept.clean", &format!("{keep}; mv $d/new $d/$h; echo $h")]);
        repo.git(&["config", "filter.kept.smudge", "read h; cat \"$(git rev-parse --absolute-git-dir)/kept/$h\""]);
        repo.git(&["config", "filter.kept.required", "true"]);
        repo.put(".gitattributes", "*.bin filter=kept\n");
        repo.put("model.bin", "precious\n");
        repo.same("the start").await;
        fs::remove_dir_all(repo.at.join(".git/kept")).unwrap();
        let tree = repo.ours().await;
        repo.put("model.bin", "changed\n");
        Rewind::prepare(&repo.at, &tree).await.unwrap().apply().await.unwrap();
        assert_eq!(fs::read_to_string(repo.at.join("model.bin")).unwrap(), "precious\n");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_file_in_memory_is_read_every_time() {
        let shared = Path::new("/dev/shm");
        if !shared.is_dir() {
            return;
        }
        let repo = Repo::in_folder(shared, &[]);
        repo.put("data.db", "one");
        let map = Mapped::new(&repo.at.join("data.db"), 3);
        map.write(b'a');
        repo.same("the first write").await;
        // This leaves size and times as they were.
        map.write(b'b');
        repo.same("the second write").await;
        assert!(repo.entry("data.db").is_none());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn nobody_asks_where_a_link_leads() {
        let repo = Repo::new(&[]);
        if !repo.has_notes() {
            return;
        }
        symlink("/dev/shm", repo.at.join("link")).unwrap();
        assert!(sign(&repo.at.join("link"), &[], (i64::MAX, 0), None).is_some(), "it would be taken for a file in memory");
    }

    #[tokio::test]
    async fn sees_a_change_in_the_same_moment() {
        let repo = Repo::with_files().await;
        for round in 0..40 {
            repo.put("new.txt", &format!("a{round:03}"));
            stage_tree(&repo.at, &TempIndexGuard::new().unwrap(), settled()).await.unwrap();
            repo.put("new.txt", &format!("b{round:03}"));
            let tree = stage_tree(&repo.at, &TempIndexGuard::new().unwrap(), settled()).await.unwrap();
            assert_eq!(repo.git(&["show", &format!("{tree}:new.txt")]), format!("b{round:03}"));
        }
        assert!(repo.entry("new.txt").is_none(), "it is too new to tell");
    }

    #[tokio::test]
    async fn damaged_notes_are_not_believed() {
        let repo = Repo::with_files().await;
        if !repo.has_notes() {
            return;
        }
        let file = notes_file(&repo.at);
        let good = fs::read(&file).unwrap();
        let flipped = |at: usize| {
            let mut bad = good.clone();
            bad[at] ^= 1;
            bad
        };
        // Another file's hash in place of the right one.
        let (right, other) = (repo.git(&["hash-object", "new.txt"]), repo.git(&["hash-object", "a.txt"]));
        let at = good.windows(right.len()).position(|part| part == right.as_bytes()).unwrap();
        let mut wrong = good.clone();
        wrong[at..at + other.len()].copy_from_slice(other.as_bytes());
        let half = good[..good.len() / 2].to_vec();
        // They still say which folder they are about, so that other tests don't tidy them away.
        let header = [repo.at.as_os_str().as_bytes(), b"\0"].concat();
        let headed = |rest: &[u8]| [&header[..], rest].concat();
        let (nothing, zeros, words) = (headed(b""), headed(b"\0\0\0"), headed(b"what"));
        for bad in [wrong, half, nothing, zeros, words, flipped(good.len() - 2), flipped(good.len() / 2)] {
            fs::write(&file, bad).unwrap();
            repo.same("damage").await;
            assert!(repo.entry("new.txt").is_some(), "written anew");
        }
        fs::remove_file(&file).unwrap();
        repo.same("their loss").await;

        // Git threw away what it had read, or this is another repository in the same place.
        repo.remembers();
        repo.same("the start").await;
        repo.git(&["gc", "-q", "--prune=now"]);
        repo.same("a cleanup").await;
        repo.remove(".git");
        repo.git(&["init", "-q"]);
        repo.same("a new repository").await;
        assert!(!repo.git(&["status", "--porcelain", "-uall"]).contains("nb-"));
    }

    #[tokio::test]
    async fn several_at_once_do_not_disturb_each_other() {
        let repo = Repo::with_files().await;
        for round in 0..6 {
            repo.put("new.txt", &format!("round {round}\n"));
            repo.put(&format!("more/{round}"), "x\n");
            let fresh = repo.fresh().await;
            let trees = futures::future::join_all((0..6).map(|_| repo.ours())).await;
            assert!(trees.iter().all(|tree| *tree == fresh), "round {round}: {trees:?} and not {fresh}");
        }
    }

    #[tokio::test]
    async fn notes_go_with_their_folder() {
        let repo = Repo::with_files().await;
        let gone = repo.root.join("gone");
        write(&notes_file(&gone), &gone, &Notes::default());
        let draft = notes_file(&gone).with_extension("new_x");
        fs::write(&draft, "half of it").unwrap();
        fs::File::options().write(true).open(&draft).unwrap().set_modified(SystemTime::now() - 2 * SETTLED).unwrap();
        let unreadable = notes_file(&repo.root.join("unreadable"));
        fs::write(&unreadable, "what").unwrap();
        tidy_up();
        assert!(!notes_file(&gone).exists() && !draft.exists() && notes_file(&repo.at).exists() && unreadable.exists());
        fs::remove_file(unreadable).unwrap();
    }

    /// Changes one byte of a mapped file at a time, which gives a file new times only when the system has saved the last change.
    struct Mapped(*mut u8);

    // SAFETY: only the test that made it uses it, on one thread at a time.
    unsafe impl Send for Mapped {}

    impl Mapped {
        fn new(file: &Path, len: usize) -> Self {
            use std::os::fd::AsRawFd;
            let file = fs::File::options().read(true).write(true).open(file).unwrap();
            let (all, how) = (libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED);
            // SAFETY: a new map of a file that only this test touches. It stays until the test ends.
            let map = unsafe { libc::mmap(std::ptr::null_mut(), len, all, how, file.as_raw_fd(), 0) };
            assert_ne!(map, libc::MAP_FAILED);
            Self(map.cast())
        }

        fn write(&self, byte: u8) {
            // SAFETY: the map has at least one byte.
            unsafe { self.0.write_volatile(byte) }
        }
    }

    /// macOS can give such a file its new date only when the change is saved, which `check_some` has to make up for.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn sees_what_is_written_through_a_memory_map() {
        let repo = Repo::with_files().await;
        let map = Mapped::new(&repo.at.join("data/big.bin"), 1);
        for byte in b'a'..b'g' {
            map.write(byte);
            repo.same(&format!("{} through the map", char::from(byte))).await;
        }
    }

    /// Fails where a program can put back every date, as on a USB stick with FAT, unless files there are read every time.
    #[tokio::test]
    async fn dates_that_were_put_back_hide_nothing() {
        let repo = Repo::with_files().await;
        repo.all(&[&["put as old", "new.txt", "NEW new.txt\n"], &["put as old", "data/big.bin", "NEW data/big.bin\n"]]).await;
    }

    /// Makes the notes say that `name` holds what `a.txt` holds, as if it had changed since without a sign.
    fn mistake(repo: &Repo, name: &str) -> String {
        let other = repo.git(&["hash-object", "-w", "a.txt"]);
        let mut notes = read(&notes_file(&repo.at)).unwrap();
        notes.files.get_mut(name.as_bytes()).unwrap().entry = format!("100644 {other}");
        write(&notes_file(&repo.at), &repo.at, &notes);
        other
    }

    #[tokio::test]
    async fn a_mistake_never_comes_back_with_a_rewind() {
        let repo = Repo::with_files().await;
        if !repo.has_notes() {
            return;
        }
        mistake(&repo, "data/big.bin");
        let tree = repo.ours().await;
        assert_eq!(repo.git(&["show", &format!("{tree}:data/big.bin")]), "a.txt", "the checkpoint is wrong");
        repo.put("new.txt", "changed\n");
        Rewind::prepare(&repo.at, &tree).await.unwrap().apply().await.unwrap();
        assert_eq!(fs::read_to_string(repo.at.join("new.txt")).unwrap(), "new new.txt\n", "the rewind did its work");
        assert_eq!(fs::read_to_string(repo.at.join("data/big.bin")).unwrap(), "new data/big.bin\n");
        repo.same("the rewind").await;
    }

    #[tokio::test]
    async fn what_is_saved_before_files_are_deleted_is_read() {
        let repo = Repo::with_files().await;
        if !repo.has_notes() {
            return;
        }
        let name = "data/big.bin".to_string();
        mistake(&repo, &name);
        let discard = crate::git_diff::git_discard_files(&repo.at, std::slice::from_ref(&name));
        let kept = ALL_ARE_OLD.scope((), discard).await.unwrap();
        assert!(!repo.at.join("data/big.bin").exists());
        assert_eq!(repo.git(&["show", &format!("{kept}:data/big.bin")]), "new data/big.bin");
    }

    #[tokio::test]
    async fn a_mistake_is_found_and_ends_the_notes() {
        let repo = Repo::with_files().await;
        if !repo.has_notes() {
            return;
        }
        ALL_ARE_OLD.scope((), check_some(&repo.at)).await.unwrap();
        assert!(repo.entry("data/big.bin").is_some(), "nothing was wrong");
        repo.put("new.txt", "changed\n");
        check_some(&repo.at).await.unwrap();
        assert!(repo.entry("data/big.bin").is_some(), "a file that changed is no mistake");

        mistake(&repo, "data/big.bin");
        check_some(&repo.at).await.unwrap();
        assert!(!notes_file(&repo.at).exists());
        repo.same("the check").await;
    }

    #[tokio::test]
    async fn notes_end_with_a_restart_and_after_a_week() {
        let repo = Repo::with_files().await;
        if !repo.has_notes() {
            return;
        }
        let other = mistake(&repo, "data/big.bin");
        let believes = async || {
            let tree = repo.ours().await;
            repo.git(&["rev-parse", &format!("{tree}:data/big.bin")]) == other
        };
        assert!(believes().await);
        let file = notes_file(&repo.at);
        let change = |change: &dyn Fn(&mut Notes)| {
            mistake(&repo, "data/big.bin");
            let mut notes = read(&file).unwrap();
            change(&mut notes);
            write(&file, &repo.at, &notes);
        };
        change(&|notes| notes.since -= TOO_OLD.as_secs());
        assert!(!believes().await, "a week later");
        assert!(now() - read(&file).unwrap().since < 60, "all were read now");
        change(&|notes| notes.since += 1000);
        assert!(!believes().await, "the clock was put back");
        // Part of the settings is which start of the system this is.
        change(&|notes| notes.settings = notes.settings.replace(char::is_numeric, "a"));
        assert!(!believes().await, "after a restart");
    }

    #[tokio::test]
    async fn rules_that_change_while_git_reads_leave_no_notes() {
        let repo = Repo::with_files().await;
        repo.put("lines.txt", "one\r\ntwo\r\n");
        repo.same("the lines").await;
        let (index, notes, file) = (TempIndexGuard::new().unwrap(), Arc::new(Notes::default()), notes_file(&repo.at));
        for settle in [false, true] {
            fs::remove_file(&file).unwrap();
            let look = Look::new(&repo.at, &index, SystemTime::now() + SETTLED, &notes).await.unwrap();
            if !settle {
                repo.put(".git/info/attributes", "*.txt text\n");
            }
            look.stage(&repo.at, &index, &notes).await.unwrap();
            look.remember(&repo.at, &index, &file, look.began).await;
            assert_eq!(file.exists(), settle);
            let _ = fs::remove_file(repo.at.join(".git/info/attributes"));
            repo.remembers();
            repo.same("the rules from before").await;
        }
    }

    /// Many small steps in an order nobody thought of. The same ones each time, so that a failure can be repeated.
    async fn random_steps(seed: u64, steps: usize) {
        let repo = Repo::with_files().await;
        let mut state = seed;
        let mut pick = |from: usize| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 33) as usize % from
        };
        // With rules for line ends a file doesn't come back byte by byte.
        let has_rules = seed % 2 == 1;
        let names = ["a.txt", "b.txt", "new.txt", "data/big.bin", "data/deep/x", "src/one.rs", "src/three.rs"];
        let ignored = ["", "data/\n", "*.txt\n", "src\n!src/one.rs\n"];
        let mut saved: Vec<(String, HashMap<&str, Vec<u8>>)> = Vec::new();
        for step in 0..steps {
            let (name, other) = (names[pick(names.len())], names[pick(names.len())]);
            let (file, from) = (repo.at.join(name), repo.at.join(other));
            let is_file = fs::symlink_metadata(&file).is_ok_and(|about| about.is_file());
            let what = pick(24);
            match what {
                0 | 1 => {
                    let _ = fs::remove_file(&file);
                    repo.put(name, &format!("{:03}\r\n", pick(3)));
                }
                2 => drop(fs::remove_file(&file)),
                3 => drop(repo.try_git(&["add", "-f", name])),
                4 => drop(repo.try_git(&["rm", "-q", "--cached", name])),
                5 => drop(repo.try_git(&["commit", "-qm", "step"])),
                6 => repo.put(".gitignore", ignored[pick(ignored.len())]),
                7 if has_rules => repo.put(".gitattributes", ["", "* text=auto\n", "*.txt text\n"][pick(3)]),
                8 => drop(repo.try_git(&["reset", "-q", ["--hard", "--mixed", "--soft"][pick(3)], "HEAD"])),
                9 => drop(repo.try_git(&["checkout", "-q", "HEAD~1"])),
                10 => drop(repo.try_git(&["checkout", "-q", "main"])),
                11 => drop(repo.try_git(&["add", "-A"])),
                12 | 13 if is_file => {
                    let written = fs::metadata(&file).unwrap().modified().unwrap();
                    fs::write(&file, format!("{:03}\r\n", pick(9))).unwrap();
                    fs::File::options().write(true).open(&file).unwrap().set_modified(written).unwrap();
                }
                14 | 15 if cfg!(target_os = "linux") && is_file && fs::metadata(&file).unwrap().len() > 0 => {
                    let map = Mapped::new(&file, 1);
                    map.write(b'a' + pick(20) as u8);
                    repo.same(&format!("seed {seed}, step {step}: a first write to {name}")).await;
                    map.write(b'a' + pick(20) as u8);
                }
                // As an editor saves, and as `cp -p` and `rsync -t` do.
                16 if is_file => {
                    let draft = repo.root.join("draft");
                    fs::write(&draft, format!("{:03}\r\n", pick(9))).unwrap();
                    fs::File::options()
                        .write(true)
                        .open(&draft)
                        .unwrap()
                        .set_modified(fs::metadata(&file).unwrap().modified().unwrap())
                        .unwrap();
                    fs::rename(&draft, &file).unwrap();
                }
                17 if is_file && fs::symlink_metadata(&from).is_ok_and(|about| about.is_file()) => {
                    let draft = repo.root.join("draft");
                    fs::rename(&file, &draft).unwrap();
                    fs::rename(&from, &file).or_else(|_| fs::rename(&draft, &file)).unwrap();
                    let _ = fs::rename(&draft, &from);
                }
                18 => {
                    let copy = repo.root.join("copy");
                    let done = std::process::Command::new("cp").arg("-a").arg(repo.at.join("data")).arg(&copy).output().unwrap();
                    if done.status.success() {
                        fs::remove_dir_all(repo.at.join("data")).unwrap();
                        fs::rename(&copy, repo.at.join("data")).unwrap();
                    }
                }
                19 if has_rules => drop(repo.git(&["config", "core.autocrlf", ["input", "false", "true"][pick(3)]])),
                20 => {
                    let _ = fs::remove_file(&file);
                    let _ = symlink(["a.txt", "b.txt"][pick(2)], &file);
                }
                21 => {
                    // As if the power failed while they were written.
                    let notes = fs::read(notes_file(&repo.at)).unwrap_or_default();
                    fs::write(notes_file(&repo.at), &notes[..pick(notes.len() + 1)]).unwrap();
                }
                22 => drop(repo.git(&["gc", "-q", "--prune=now"])),
                23 if !saved.is_empty() && !has_rules => {
                    let (tree, files) = saved.swap_remove(pick(saved.len()));
                    // A cleanup can have removed it, as nothing refers to it here.
                    let tracked = repo.git(&["ls-files"]);
                    if let Ok(rewind) = Rewind::prepare(&repo.at, &tree).await {
                        rewind.apply().await.unwrap();
                        for (name, content) in files.into_iter().filter(|(name, _)| !tracked.lines().any(|line| line == *name)) {
                            assert_eq!(content_of(&repo.at.join(name)), content, "seed {seed}, step {step}: {name} after a rewind");
                        }
                    }
                }
                _ => {}
            }
            repo.same(&format!("seed {seed}, step {step}: {what} {name} {other}")).await;
            if pick(3) == 0 {
                let tree = repo.ours().await;
                keep_tree(&repo.at, &tree, "refs/nb-code/checkpoints").await.unwrap();
                // Git itself misses such changes in tracked files: it doesn't look at the fractions of their dates.
                let (listed, tracked) = (repo.git(&["ls-tree", "-r", "--name-only", &tree]), repo.git(&["ls-files"]));
                let has = |list: &str, name: &str| list.lines().any(|line| line == name);
                let files = names.into_iter().filter(|name| has(&listed, name) && !has(&tracked, name));
                saved.push((tree, files.map(|name| (name, content_of(&repo.at.join(name)))).collect()));
            }
        }
    }

    /// Where a link leads, or what a file holds.
    fn content_of(file: &Path) -> Vec<u8> {
        fs::read_link(file).map(|to| to.into_os_string().into_encoded_bytes()).or_else(|_| fs::read(file)).unwrap()
    }

    #[tokio::test]
    async fn is_right_whatever_the_order() {
        futures::future::join_all((0..4).map(|seed| random_steps(seed, 25))).await;
    }

    /// For after a change here: `cargo test -p nb-daemon thousands_of_steps -- --ignored`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "takes a minute"]
    async fn is_right_after_thousands_of_steps() {
        let first = now() * 100;
        println!("seeds from {first}");
        let runs = (first..first + 8).map(|seed| tokio::spawn(random_steps(seed, 150)));
        futures::future::try_join_all(runs).await.unwrap();
    }
}
