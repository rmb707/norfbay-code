//! Keeps the folder of a chat the same on this computer and on the one its agent works on.
//!
//! Both sides save the folder as a Git commit that no branch leads to, and send each other what the other one
//! lacks. Changes are put together here only: the version both had is known, so what the person changed
//! meanwhile stays. Files that Git ignores don't travel, such as builds and `.env`.
//!
//! Every step can be cut off, by a lost connection or because NB Code ends. Whatever was not finished is done again the
//! next time, so nothing is written down as done before it is.

use crate::checkpoints::{TempIndexGuard, git, git_codes, git_line};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use nb_providers::away::{Away, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

/// How many commits go along the first time, so that the agent sees what was done lately.
const COMMITS: &str = "200";
/// Enough for a big project over a slow line.
const SEND_LIMIT: Duration = Duration::from_secs(60 * 60);
const TAIL: u64 = 4096;
/// The same as in `away.py`.
const SNAPSHOT: [(&str, &str); 3] = [("NAME", "NB Code"), ("EMAIL", "nb-code@localhost"), ("DATE", "946684800 +0000")];

/// Length and end of each file of a conversation. Notes only grow, so that tells how much the other side has.
type Notes = BTreeMap<String, (u64, String)>;

/// The conversation of a coding agent, which goes along with the folder.
#[derive(Clone)]
pub struct Session {
    pub home: PathBuf,
    pub id: String,
}

pub struct Mirror {
    pub away: Away,
    pub project: String,
    pub folder: PathBuf,
    /// The branch that was made for the chat, and the one it started from.
    pub branch: Option<String>,
    pub base: Option<String>,
    pub session: Option<Session>,
    /// Other files the agent needs, which go to the same path.
    pub files: Vec<PathBuf>,
    /// Is called before files from there are written into the folder here.
    pub before_new: Arc<dyn Fn() -> Result<()> + Send + Sync>,
}

/// What this computer knows about the folder on the other one.
#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Known {
    computer: String,
    project: String,
    /// Which folder here it is about. A chat can delete its copy and get another one at the same place.
    copy: String,
    /// The files there, when both were last the same or they were last looked at.
    commit: String,
    /// The last commit that was sent, as far as the other computer said so.
    given: String,
    /// What the agent's branch there was like when its commits were last brought here.
    head: String,
    branch: String,
    /// And the branch here after that. Someone who works here can have gone on since.
    own_head: String,
    own_branch: String,
    /// What other branches and tags there were like, and what `git stash` had put away.
    refs: BTreeMap<String, String>,
    stashes: Vec<String>,
    /// Files that are only there, because something here that Git doesn't know has their name.
    apart: BTreeSet<String>,
    /// Files and folders that never go there: they are only part of the project because of what was done there, such as
    /// a change to what Git ignores.
    private: BTreeSet<String>,
    /// While something comes here: the files there should be after it, as a Git tree, and when it began. What else was
    /// here before that is `private`.
    expected: Option<(String, DateTime<Utc>)>,
    /// Branches that were made there and can be written anew there, like the chat's own. Any other only gets new
    /// commits from there, and loses none.
    made_there: BTreeSet<String>,
    notes: Notes,
    /// What `files` were like when they were sent.
    files: String,
    /// An agent has worked there since everything was last fetched.
    open: bool,
    /// The last look while the agent worked. What didn't fit then is only here if nobody can look again.
    seen: State,
    seen_at: Option<DateTime<Utc>>,
    /// What came from there and nobody was told of yet. Later steps can fail, or NB Code can end before it is said.
    untold: Taken,
}

/// What came from the other computer, as far as it needs to be said.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Taken {
    /// Files both sides changed in the same place. They hold both versions now.
    pub conflicts: Vec<String>,
    /// Files that can't hold two versions, and where the one from there is.
    pub beside: Vec<(String, String)>,
    /// Files that one side changed and the other deleted. They are kept.
    pub kept: Vec<String>,
    /// Files that stay there, because something here that Git doesn't know has their name.
    pub apart: Vec<String>,
    /// Files and folders here that Git no longer ignores, because its rules were changed there.
    pub private: Vec<String>,
    /// Branches that went another way here, and the ones that have the commits from there.
    pub renamed: Vec<(String, String)>,
    /// How many times something was put away with `git stash`.
    pub stashes: usize,
    /// The folder isn't on that computer.
    pub missing: bool,
}

/// The folder on the other computer.
#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    there: bool,
    commit: String,
    head: String,
    branch: String,
    /// The last commit that arrived there.
    given: String,
    refs: BTreeMap<String, String>,
    /// The latest first.
    stashes: Vec<String>,
}

impl State {
    fn ids(&self) -> impl Iterator<Item = &String> {
        [&self.commit, &self.head, &self.given].into_iter().chain(self.refs.values()).chain(&self.stashes)
    }
}

/// What the other computer said about it.
#[derive(Deserialize)]
struct There {
    #[serde(flatten)]
    now: State,
    known: Vec<String>,
    cut: BTreeSet<String>,
    notes: Notes,
    parts: Vec<Part>,
}

#[derive(Serialize, Deserialize)]
struct Part {
    path: String,
    from: u64,
    bytes: u64,
}

fn notes_dir() -> PathBuf {
    nb_core::nb_home_dir().join("away")
}

pub(crate) fn notes_file(chat: &str) -> PathBuf {
    notes_dir().join(format!("{chat}.json"))
}

/// Git's list of the files both sides have, with what is needed to see quickly which of them changed.
fn index_file(chat: &str) -> PathBuf {
    notes_dir().join(format!("{chat}.index"))
}

/// Whether the folder of a chat on another computer can have more than the one here.
pub fn is_open(chat: &str) -> bool {
    nb_core::files::read::<Known>(&notes_file(chat)).open
}

/// Says that somebody has had a terminal in that folder. From then on it can have more at any time.
fn terminal_file(chat: &str) -> PathBuf {
    notes_dir().join(format!("{chat}.terminal"))
}

pub fn has_terminal(chat: &str) -> Result<()> {
    std::fs::create_dir_all(notes_dir())?;
    Ok(std::fs::write(terminal_file(chat), "")?)
}

/// Call this when everything from there is here and no terminal is open any more.
pub fn terminal_is_closed(chat: &str) {
    let _ = std::fs::remove_file(terminal_file(chat));
}

/// Without notes there is no folder yet, and a terminal shows the home folder.
pub fn had_terminal(chat: &str) -> bool {
    terminal_file(chat).exists() && notes_file(chat).exists()
}

/// The chats whose folder on another computer can have more.
pub fn open_chats() -> Vec<String> {
    let files = std::fs::read_dir(notes_dir()).into_iter().flatten().flatten().map(|file| file.path());
    let chats = files.filter(|file| file.extension().is_some_and(|it| it == "json"));
    chats.filter_map(|file| Some(file.file_stem()?.to_str()?.to_string())).filter(|chat| is_open(chat)).collect()
}

/// Drops what is known about a chat's folder on another computer, once it is gone there.
fn forget(chat: &str) {
    let _ = std::fs::remove_file(terminal_file(chat));
    let _ = std::fs::remove_file(index_file(chat));
    let _ = std::fs::remove_file(notes_file(chat));
}

/// Takes the folder of a chat on another computer away. `folder` is what it is called here.
pub async fn leave(away: &Away, project: &str, folder: &Path) -> Result<()> {
    let mut letter = tempfile()?;
    writeln!(letter, "{}", json!({ "chat": away.chat, "project": project, "folder": folder }))?;
    letter.rewind()?;
    away.call("forget", letter, tempfile()?, Duration::from_secs(5 * 60)).await?;
    forget(&away.chat);
    Ok(())
}

/// When the agent's folder was last looked at while it worked.
pub fn seen_at(chat: &str) -> Option<DateTime<Utc>> {
    nb_core::files::read::<Known>(&notes_file(chat)).seen_at
}

impl Known {
    /// What must not go to the next computer. With the other one gone, nobody has another file of these names any more.
    fn stay_here(&self) -> BTreeSet<String> {
        self.private.union(&self.apart).cloned().collect()
    }
}

/// Drops what is known about a project's folders on computers that are gone. Whoever has more there still has to hear that
/// it is lost, and what never goes there doesn't go to the next one either.
pub fn forget_all_but(computers: &[&str], project: &str) {
    for file in std::fs::read_dir(notes_dir()).into_iter().flatten().flatten().map(|file| file.path()) {
        if file.extension().is_none_or(|it| it != "json") {
            continue;
        }
        let known: Known = nb_core::files::read(&file);
        let is_own = known.computer.starts_with(super::OWN);
        if known.project != project || known.open || is_own || computers.contains(&&*known.computer) {
            continue;
        }
        let _ = std::fs::remove_file(file.with_extension("index"));
        let mut still = Known { private: known.stay_here(), expected: known.expected, ..Known::default() };
        if still != Known::default() {
            // Tells what the person commits from now on, and which folder it is about.
            (still.own_head, still.copy) = (known.own_head, known.copy);
        }
        still.untold = known.untold;
        if still == Known::default() {
            let _ = std::fs::remove_file(&file);
        } else {
            let _ = nb_core::files::write(&file, &still);
        }
    }
}

fn is_commit(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Mirror {
    fn known(&self) -> Known {
        nb_core::files::read(&notes_file(&self.away.chat))
    }

    /// Git makes this file together with the copy and leaves it alone after that.
    fn copy(&self) -> String {
        let made = std::fs::symlink_metadata(self.folder.join(".git"));
        #[cfg(unix)]
        {
            made.map(|about| format!("{}-{}.{}", about.ino(), about.mtime(), about.mtime_nsec())).unwrap_or_default()
        }
        #[cfg(not(unix))]
        {
            made.ok()
                .and_then(|about| {
                    let mod_ns = about.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
                    Some(format!("{}-{mod_ns}", about.len()))
                })
                .unwrap_or_default()
        }
    }

    fn remember(&self, known: &Known) -> Result<()> {
        nb_core::files::write(&notes_file(&self.away.chat), known)
    }

    fn remember_index(&self, index: &TempIndexGuard) -> Result<()> {
        let (to, new) = (index_file(&self.away.chat), notes_dir().join(format!("{}.new", self.away.chat)));
        if !index.path().exists() {
            // Git writes none for a folder without files.
            let _ = std::fs::remove_file(to);
            return Ok(());
        }
        std::fs::copy(index.path(), &new)?;
        // Git only compares the content of files that are as new as the index.
        File::options().write(true).open(&new)?.set_modified(std::fs::metadata(index.path())?.modified()?)?;
        Ok(std::fs::rename(new, to)?)
    }

    async fn snapshot(&self, index: &TempIndexGuard, known: &Known) -> Result<Snapshot> {
        let apart = known.apart.iter().chain(&known.private).cloned().collect();
        nb_providers::away::snapshot(&self.folder, &index_file(&self.away.chat), index.path(), &apart).await
    }

    /// Commits that both computers can have: what this project's folders there were like, and `more`. A pack leaves out
    /// what is in them.
    async fn all_known(&self, more: impl Iterator<Item = &String>) -> Result<Vec<String>> {
        let files = std::fs::read_dir(notes_dir()).into_iter().flatten().flatten().map(|file| file.path());
        let known = files.filter(|file| file.extension().is_some_and(|it| it == "json")).map(|file| nb_core::files::read::<Known>(&file));
        let known = known.filter(|it| it.computer == self.away.name && it.project == self.project);
        let ids: BTreeSet<String> = known.flat_map(|it| [it.commit, it.given]).chain(more.cloned()).filter(|id| is_commit(id)).collect();
        let ids: String = ids.iter().map(|id| format!("{id}\n")).collect();
        let found = text(git(&self.folder, &["cat-file", "--batch-check=%(objectname) %(objecttype)"], None, Some(ids.as_bytes())).await?);
        Ok(found.lines().filter_map(|line| line.strip_suffix(" commit")).map(String::from).collect())
    }

    /// Makes both folders the same before an agent works there. What was done there comes first, so nothing is lost.
    pub async fn sync(&self) -> Result<Taken> {
        let mut missing = false;
        for _ in 0..5 {
            let there = self.look(true).await?;
            missing |= !there.now.there;
            if self.give(&there).await? {
                return self.told(true, missing);
            }
        }
        bail!("the files in {} change all the time, so they could not be copied", self.folder.display())
    }

    /// Brings what was done there. Unless it is the `last` time for now, what doesn't fit together waits, and so does
    /// saying what became of the rest.
    pub async fn take(&self, last: bool) -> Result<Taken> {
        let missing = !self.look(last).await?.now.there;
        if last { self.told(false, missing) } else { Ok(Taken { missing, ..Taken::default() }) }
    }

    /// The folder there is gone. Brings what was seen of it and had to wait.
    pub async fn give_up(&self) -> Result<Taken> {
        self.bring_seen(&mut self.known()).await?;
        self.told(false, true)
    }

    async fn bring_seen(&self, known: &mut Known) -> Result<()> {
        let seen = std::mem::take(&mut known.seen);
        // In a new copy nothing of that belongs any more.
        if known.open && seen.there && known.copy == self.copy() {
            self.bring(known, &seen, true).await?;
        }
        self.remember(known)
    }

    fn told(&self, open: bool, missing: bool) -> Result<Taken> {
        let mut known = self.known();
        let untold = std::mem::take(&mut known.untold);
        self.remember(&Known { open, seen_at: None, ..known })?;
        Ok(Taken { missing, ..untold })
    }

    async fn look(&self, last: bool) -> Result<There> {
        let mut known = self.known();
        if known.copy != self.copy() {
            known.expected = None;
        }
        // The last time ended before this was done.
        self.keep_private(&mut known).await?;
        self.forget_private(&mut known).await?;
        self.remember(&known)?;
        let session = self.session.as_ref();
        let is_same_computer = known.computer == self.away.name;
        let both = if is_same_computer { known.notes.clone() } else { Notes::default() };
        let notes = |session: &Session| json!({ "home": session.home, "id": session.id, "have": notes_of(session), "both": both });
        let refs = if is_same_computer { known.refs.clone() } else { BTreeMap::new() };
        let had = refs.values().chain(&known.stashes).chain(known.seen.ids());
        let about = json!({
            "chat": self.away.chat, "project": self.project, "folder": self.folder, "last": last,
            "known": self.all_known(had).await?, "refs": refs, "session": session.map(notes),
        });
        let mut letter = tempfile()?;
        writeln!(letter, "{about}")?;
        letter.rewind()?;
        let mut heard = tempfile()?;
        self.away.call("take", letter, heard.try_clone()?, SEND_LIMIT).await?;
        heard.rewind()?;
        let mut heard = BufReader::new(heard);
        let mut line = String::new();
        heard.read_line(&mut line)?;
        let there: There = serde_json::from_str(&line).context("the answer was cut off")?;
        if !is_same_computer || !there.now.there {
            self.bring_seen(&mut known).await?;
            // The other one knows nothing of what this one was sent.
            known = Known {
                computer: self.away.name.clone(),
                project: self.project.clone(),
                private: known.stay_here(),
                own_head: known.own_head,
                made_there: known.made_there,
                untold: known.untold,
                notes: both,
                ..Known::default()
            };
        }

        for part in &there.parts {
            put_part(session.context("it sent notes nobody asked for")?, part, &mut heard)?;
        }
        if let Some(session) = session {
            known.notes.extend(notes_of(session).into_iter().filter(|(path, note)| there.notes.get(path) == Some(note)));
        }
        if !there.now.there {
            self.remember(&known)?;
            return Ok(there);
        }
        if !there.now.ids().all(|id| is_commit(id)) {
            bail!("the answer makes no sense");
        }
        let mut pack = heard.into_inner();
        pack.seek(SeekFrom::Start((line.len() as u64) + there.parts.iter().map(|part| part.bytes).sum::<u64>()))?;
        if pack.stream_position()? < pack.metadata()?.len() {
            self.unpack(pack, &there).await?;
        }
        let copy = self.copy();
        if known.copy != copy && !known.copy.is_empty() {
            self.leave_behind(&mut known, &there.now).await?;
        }
        known.copy = copy;
        self.remember(&known)?;
        self.bring(&mut known, &there.now, last).await?;
        (known.seen, known.seen_at) = if last { (State::default(), None) } else { (there.now.clone(), Some(Utc::now())) };
        self.remember(&known)?;
        Ok(there)
    }

    /// What was done in a copy that was deleted since then doesn't belong into the new one. If nobody has fetched it yet, it
    /// gets a branch of its own.
    async fn leave_behind(&self, known: &mut Known, there: &State) -> Result<()> {
        if known.open && there.commit != known.commit {
            self.set_aside(&there.branch, &there.commit, known).await?;
        }
        let _ = std::fs::remove_file(index_file(&self.away.chat));
        (known.commit, known.given) = (there.commit.clone(), there.given.clone());
        (known.head, known.branch) = (there.head.clone(), there.branch.clone());
        known.stashes.clone_from(&there.stashes);
        known.refs.extend(there.refs.clone());
        known.apart.clear();
        known.private.clear();
        known.expected = None;
        Ok(())
    }

    /// Makes the folder here have what the one there has. What doesn't fit has to wait unless this is the `last` time.
    async fn bring(&self, known: &mut Known, there: &State, last: bool) -> Result<()> {
        let index = TempIndexGuard::new()?;
        let began = Utc::now();
        // What was sent last may have arrived although nobody heard of it. That is what both had then.
        let base = if there.given != known.given && self.has(&there.given).await { &there.given } else { &known.commit };
        if there.commit != *base {
            let base = base.clone();
            if !self.put_together(&index, &base, there, known, last, began).await? {
                return Ok(());
            }
            self.remember_index(&index)?;
        } else if (&there.head, &there.branch) != (&known.head, &known.branch) {
            known.expected = Some((self.snapshot(&index, known).await?.tree, began));
        }
        known.commit.clone_from(&there.commit);
        known.given.clone_from(&there.given);
        self.remember(known)?;
        self.take_branches(known, there, last).await?;
        if last {
            self.take_stashes(known, there).await?;
        }
        self.keep_private(known).await?;
        self.remember(known)
    }

    async fn unpack(&self, mut pack: File, there: &There) -> Result<()> {
        // Like `git fetch`: a pack for every few files would make Git slow after a day.
        let mut start = [0; 12];
        pack.read_exact(&mut start)?;
        pack.seek_relative(-12)?;
        let objects = u32::from_be_bytes([start[8], start[9], start[10], start[11]]);
        let how: &[&str] = if objects < 100 { &["unpack-objects", "-q"] } else { &["index-pack", "--stdin", "--fix-thin"] };
        let mut unpack = nb_core::git::command(&self.folder, how).await?;
        run(unpack.stdin(pack).stdout(Stdio::null()), how[0]).await?;
        // Nothing here may lead to something that isn't there.
        let new = std::iter::once(&there.now.commit).chain(there.now.refs.values()).chain(&there.now.stashes).map(|id| format!("{id}\n"));
        let old = there.known.iter().filter(|id| is_commit(id)).map(|id| format!("^{id}\n"));
        let ids: String = new.chain(old).collect();
        let check = ["rev-list", "--objects", "--quiet", "--stdin"];
        git(&self.folder, &check, None, Some(ids.as_bytes())).await.context("a part of the changes is missing")?;
        Ok(())
    }

    async fn has(&self, commit: &str) -> bool {
        is_commit(commit) && git(&self.folder, &["cat-file", "-e", &format!("{commit}^{{commit}}")], None, None).await.is_ok()
    }

    /// Adds what changed there since `base` to the folder here. `false` when that has to wait.
    async fn put_together(
        &self,
        index: &TempIndexGuard,
        base: &str,
        there: &State,
        known: &mut Known,
        last: bool,
        began: DateTime<Utc>,
    ) -> Result<bool> {
        let folder = &self.folder;
        // Without a version both had, the last commit there comes closest.
        let base = self.tree_of(if self.has(base).await { base } else { &there.head }).await?;
        let theirs = self.tree_of(&there.commit).await?;
        let ours = self.snapshot(index, known).await?.tree;
        let in_the_way = self.in_the_way(&base, &ours, &theirs).await?;
        let theirs = self.without(&theirs, &in_the_way).await?;
        let base = self.without(&base, &in_the_way.union(&known.apart).cloned().collect()).await?;

        let mut taken = known.untold.clone();
        taken.apart.extend(in_the_way.difference(&known.apart).cloned());
        let merged = if theirs == base || theirs == ours {
            ours.clone()
        } else if ours == base {
            theirs
        } else {
            let head = git_line(folder, &["rev-parse", "HEAD"]).await;
            // Both sides come from this one, so Git finds it by itself. It can only be told since 2.40.
            let base = self.commit(&base, &head).await?;
            // Git writes the names it was given into the file, so these are readable ones instead of long numbers.
            // Outside of `refs/` Git makes nearly any name, and takes only those of capitals and `_` away again.
            let label = self.away.label.to_ascii_uppercase();
            let mut there: String = label.chars().map(|letter| if letter.is_ascii_uppercase() { letter } else { '_' }).collect();
            // Git's own names, such as HEAD, would take the branch away, and HERE is this side.
            if there.is_empty() || there.ends_with("HEAD") || matches!(&*there, "HERE" | "AUTO_MERGE") {
                there.push('_');
            }
            for (side, tree) in [("HERE", &ours), (&*there, &theirs)] {
                git(folder, &["update-ref", side, &self.commit(tree, &base).await?], None, None).await?;
            }
            let merged =
                git_codes(folder, &["merge-tree", "--write-tree", "--no-messages", "-z", "HERE", &there], None, None, &[0, 1]).await;
            for side in ["HERE", &there] {
                git(folder, &["update-ref", "-d", side], None, None).await?;
            }
            let (code, said) = merged?;
            if code == 1 && !last {
                return Ok(false);
            }
            let (tree, sides) = said.split_at(said.iter().position(|byte| *byte == 0).unwrap_or(said.len()));
            self.settle(&String::from_utf8_lossy(tree), &names(sides), &mut taken).await?
        };
        if merged != ours {
            (self.before_new)()?;
        }
        let shows_more = (&there.head, &there.branch) != (&known.head, &known.branch)
            || !known.apart.is_subset(&in_the_way)
            || self.changes_rules(&ours, &merged).await?;
        if shows_more {
            // Written down first, so that nothing goes there by mistake when this ends early.
            known.expected = Some((merged.clone(), began));
            self.remember(known)?;
        }
        // It changes nothing when a file was changed since.
        if merged != ours
            && let Err(e) = git(folder, &["read-tree", "-m", "-u", &ours, &merged], Some(index), None).await
        {
            known.expected = None;
            self.remember(known)?;
            return Err(e);
        }
        (known.apart, known.untold) = (in_the_way, taken);
        Ok(true)
    }

    /// Whether Git may ignore other files in `new` than in `old`. On a Mac capitals make no difference.
    async fn changes_rules(&self, old: &str, new: &str) -> Result<bool> {
        let changed = names(&git(&self.folder, &["diff-tree", "-r", "-z", "--name-only", "--no-renames", old, new], None, None).await?);
        Ok(changed.iter().any(|name| name.rsplit('/').next().is_some_and(|file| file.eq_ignore_ascii_case(".gitignore"))))
    }

    /// Something stays private until Git ignores it again or someone commits it here. It can be gone for a while, such as
    /// the folder of a build. A commit from there decides nothing.
    async fn forget_private(&self, known: &mut Known) -> Result<()> {
        if known.private.is_empty() {
            return Ok(());
        }
        let folder = &self.folder;
        let is_in = |file: &String, name: &str| file == name || (name.ends_with('/') && file.starts_with(name));
        let all: String = known.private.iter().map(|name| format!("{name}\0")).collect();
        let ask = ["check-ignore", "--no-index", "-z", "--stdin"];
        // Git gives no answer about names behind a link.
        let answer = git_codes(folder, &ask, None, Some(all.as_bytes()), &[0, 1]).await;
        let ignored = answer.map(|(_, found)| names(&found)).unwrap_or_default();
        let tracked = names(&git(folder, &["ls-files", "-z"], None, None).await?);
        let new = ["diff-tree", "-r", "-z", "--name-only", "--no-renames", "--diff-filter=AM", &known.own_head, "HEAD"];
        let committed = if is_commit(&known.own_head) { git(folder, &new, None, None).await } else { Ok(Vec::new()) };
        let committed = names(&committed.unwrap_or_default());

        let mut still = BTreeSet::new();
        for name in &known.private {
            if ignored.contains(name) && !tracked.iter().any(|file| is_in(file, name)) {
                continue;
            }
            if !committed.iter().any(|file| is_in(file, name)) {
                still.insert(name.clone());
            } else if name.ends_with('/') {
                // That was about these files, and not about others in the folder.
                let others = ["ls-files", "-z", "--others", "--", &format!(":(literal){name}")];
                still.extend(names(&git(folder, &others, None, None).await?));
                still.extend(tracked.iter().filter(|file| is_in(file, name) && !committed.contains(*file)).cloned());
            }
        }
        known.private = still;
        Ok(())
    }

    /// Finds files that count as part of the project only since something came from there: Git ignored them until its rules
    /// were changed there, or a commit from there has the same name. They may be secrets, or only big, and nobody here
    /// decided that they can go.
    async fn keep_private(&self, known: &mut Known) -> Result<()> {
        let Some((mut expected, began)) = known.expected.take() else { return Ok(()) };
        if git(&self.folder, &["cat-file", "-e", &format!("{expected}^{{tree}}")], None, None).await.is_err() {
            // Git deletes what nothing refers to after a while.
            expected = "HEAD".into();
        }
        let all = self.snapshot(&TempIndexGuard::new()?, known).await?.tree;
        let new = ["diff-tree", "-r", "-z", "--name-only", "--no-renames", "--diff-filter=A", &expected, &all];
        let mut new = names(&git(&self.folder, &new, None, None).await?);
        let made = |name: &String| std::fs::symlink_metadata(self.folder.join(name)).and_then(|about| about.created());
        new.retain(|name| made(name).map_or(true, |at| DateTime::<Utc>::from(at) < began));
        if new.is_empty() {
            return Ok(());
        }
        let both = names(&git(&self.folder, &["ls-tree", "-r", "-z", "--name-only", &expected], None, None).await?);
        let folders = |name: &str| name.match_indices('/').map(|(at, _)| name[..=at].to_string()).collect::<Vec<_>>();
        let used: HashSet<String> = both.iter().flat_map(|name| folders(name)).collect();
        // The whole folder, if nothing else in there is part of the project. More can come into it later.
        let private = new.into_iter().map(|name| folders(&name).into_iter().find(|folder| !used.contains(folder)).unwrap_or(name));
        for name in private.collect::<BTreeSet<_>>() {
            if known.private.insert(name.clone()) {
                known.untold.private.push(name);
            }
        }
        Ok(())
    }

    /// Finds out what became of files that both sides changed. Git leaves out the version from there when a file can't hold
    /// two, such as a picture, so that one gets a file of its own.
    async fn settle(&self, merged: &str, sides: &[String], taken: &mut Taken) -> Result<String> {
        // Each is `<mode> <blob> <stage>\t<name>`. Stage 2 is the version here, and 3 the one from there.
        let mut versions: BTreeMap<&str, HashMap<&str, (&str, &str)>> = BTreeMap::new();
        for side in sides {
            let Some((about, name)) = side.split_once('\t') else { continue };
            if let [mode, blob, stage] = about.split(' ').collect::<Vec<_>>()[..] {
                versions.entry(name).or_default().insert(stage, (mode, blob));
            }
        }
        let mut more = String::new();
        for (name, versions) in versions {
            let now = git_line(&self.folder, &["rev-parse", "--verify", "--quiet", &format!("{merged}:{name}")]).await;
            let (Some((_, here)), Some((mode, there))) = (versions.get("2"), versions.get("3")) else {
                // Of a renamed one Git also names the old place, where nothing is any more.
                taken.kept.extend((!now.is_empty()).then(|| name.to_string()));
                continue;
            };
            if now == *here || now == *there {
                let own = self.free_name(name, merged).await;
                more += &format!("{mode} {there}\t{own}\0");
                taken.beside.push((name.into(), own));
            } else {
                taken.conflicts.push(name.into());
            }
        }
        self.with(merged, &more).await
    }

    /// `photo.png` from Boat becomes `photo.boat.png`, or `photo.boat-2.png` when there is one already.
    async fn free_name(&self, name: &str, tree: &str) -> String {
        let (folder, file) = name.rsplit_once('/').map_or(("", name), |(folder, file)| (&name[..=folder.len()], file));
        let (start, end) = file.rfind('.').filter(|at| *at > 0).map_or((file, ""), |at| file.split_at(at));
        let label = self.away.label.to_lowercase();
        for number in 1.. {
            let number = if number == 1 { String::new() } else { format!("-{number}") };
            let own = format!("{folder}{start}.{label}{number}{end}");
            let in_tree = git_line(&self.folder, &["rev-parse", "--verify", "--quiet", &format!("{tree}:{own}")]).await;
            if in_tree.is_empty() && std::fs::symlink_metadata(self.folder.join(&own)).is_err() {
                return own;
            }
        }
        unreachable!("some number is free")
    }

    /// New files from there that can't come here, because something that Git doesn't know has their name: a file that it
    /// ignores, or on a Mac one whose name only has other capitals.
    async fn in_the_way(&self, base: &str, ours: &str, theirs: &str) -> Result<BTreeSet<String>> {
        let folder = &self.folder;
        let new = ["diff-tree", "-r", "-z", "--name-only", "--no-renames", "--diff-filter=A", ours, theirs];
        let new = names(&git(folder, &new, None, None).await?);
        if new.is_empty() {
            return Ok(BTreeSet::new());
        }
        let files_of = async |tree: &str| -> Result<HashSet<String>> {
            Ok(names(&git(folder, &["ls-tree", "-r", "-z", "--name-only", tree], None, None).await?).into_iter().collect())
        };
        let mine = files_of(ours).await?;
        let is_same_in_capitals = git_line(folder, &["config", "--type=bool", "core.ignorecase"]).await == "true";
        let (mut used, mut mine_in_small) = (HashSet::new(), HashSet::new());
        if is_same_in_capitals {
            let (before, after) = (files_of(base).await?, files_of(theirs).await?);
            let stay = mine.iter().filter(|name| after.contains(*name) || !before.contains(*name));
            used.extend(stay.map(|name| name.to_lowercase()));
            mine_in_small.extend(mine.iter().map(|name| name.to_lowercase()));
        }
        let is_mine = |name: &str| mine.contains(name) || (is_same_in_capitals && mine_in_small.contains(&name.to_lowercase()));
        let is_blocked = |name: &str| {
            let ends = name.match_indices('/').map(|(at, _)| at).chain([name.len()]);
            for part in ends.map(|end| &name[..end]) {
                let Ok(about) = std::fs::symlink_metadata(folder.join(part)) else { return false };
                if !about.is_dir() {
                    return !is_mine(part);
                }
            }
            has_others(folder, name, &is_mine)
        };
        Ok(new.into_iter().filter(|name| (is_same_in_capitals && !used.insert(name.to_lowercase())) || is_blocked(name)).collect())
    }

    async fn tree_of(&self, commit: &str) -> Result<String> {
        Ok(text(git(&self.folder, &["rev-parse", "--verify", &format!("{commit}^{{tree}}")], None, None).await?))
    }

    async fn without(&self, tree: &str, names: &BTreeSet<String>) -> Result<String> {
        let names: String = names.iter().map(|name| format!("0 {}\t{name}\0", "0".repeat(tree.len()))).collect();
        self.with(tree, &names).await
    }

    /// `tree` with `files` in it, each as `<mode> <blob>\t<name>` and a zero byte. The mode 0 takes one out.
    async fn with(&self, tree: &str, files: &str) -> Result<String> {
        if files.is_empty() {
            return Ok(tree.into());
        }
        let index = TempIndexGuard::new()?;
        git(&self.folder, &["read-tree", tree], Some(&index), None).await?;
        git(&self.folder, &["update-index", "-z", "--index-info"], Some(&index), Some(files.as_bytes())).await?;
        Ok(text(git(&self.folder, &["write-tree"], Some(&index), None).await?))
    }

    /// Brings what was committed there. The branch of the chat moves along if nothing was committed here meanwhile, also
    /// to another branch the agent went to. Commits that don't fit get a branch of their own, but not while the agent is
    /// at work: in the middle of a rebase nothing fits.
    async fn take_branches(&self, known: &mut Known, there: &State, last: bool) -> Result<()> {
        let folder = &self.folder;
        let (head, branch) = (&there.head, &there.branch);
        if (head, branch) != (&known.head, &known.branch) {
            let ours = git_line(folder, &["rev-parse", "HEAD"]).await;
            let own = git_line(folder, &["branch", "--show-current"]).await;
            let is_as_before = ours == known.own_head && own == known.own_branch && !self.is_in_the_middle().await;
            let mut is_done = true;
            // Its own branch may be written anew there, as after a rebase.
            if is_as_before && own == *branch && (branch.is_empty() || self.is_theirs(branch, known) || self.is_part_of(&ours, head).await)
            {
                self.point(&ours, head).await?;
                let why = format!("Commits from {}", self.away.label);
                git(folder, &["update-ref", "-m", &why, "HEAD", head, &ours], None, None).await?;
                known.own_head.clone_from(head);
                if !branch.is_empty() {
                    known.refs.insert(format!("refs/heads/{branch}"), head.clone());
                }
            } else if is_as_before && own != *branch && !branch.is_empty() && self.may_be(branch, head, known).await {
                let name = format!("refs/heads/{branch}");
                if git_line(folder, &["rev-parse", "--verify", "--quiet", &name]).await.is_empty() {
                    known.made_there.insert(branch.clone());
                }
                self.point(&ours, head).await?;
                git(folder, &["update-ref", &name, head], None, None).await?;
                git(folder, &["symbolic-ref", "HEAD", &name], None, None).await?;
                (known.own_head, known.own_branch) = (head.clone(), branch.clone());
                known.refs.insert(name, head.clone());
            } else if own == *branch || branch.is_empty() {
                is_done = self.is_part_of(head, &ours).await || (last && self.set_aside(branch, head, known).await?);
            } else {
                is_done = self.take_branch(&format!("refs/heads/{branch}"), head, known, last).await?;
            }
            if is_done {
                known.head.clone_from(head);
                known.branch.clone_from(branch);
                self.remember(known)?;
            }
        }
        for (name, commit) in &there.refs {
            if self.take_branch(name, commit, known, last).await? {
                known.refs.insert(name.clone(), commit.clone());
            }
        }
        Ok(())
    }

    /// Whether someone merges or rebases here. Git's own files say where they are, so those have to stay as they are.
    async fn is_in_the_middle(&self) -> bool {
        crate::thread_worktrees::has_in_progress_git_op(&self.folder).await.is_ok_and(|what| what.is_some())
    }

    /// Makes Git see the files here as changes since `head` instead of `ours`. What the person staged stays staged, unless
    /// the commits from there changed the same files.
    async fn point(&self, ours: &str, head: &str) -> Result<()> {
        if git(&self.folder, &["read-tree", "-m", "-i", ours, head], None, None).await.is_err() {
            git(&self.folder, &["read-tree", "--reset", head], None, None).await?;
        }
        git_codes(&self.folder, &["update-index", "-q", "--refresh"], None, None, &[0, 1]).await.map(drop)
    }

    async fn is_part_of(&self, commit: &str, other: &str) -> bool {
        let asked = git_codes(&self.folder, &["merge-base", "--is-ancestor", commit, other], None, None, &[0, 1]).await;
        asked.is_ok_and(|(code, _)| code == 0)
    }

    fn is_theirs(&self, branch: &str, known: &Known) -> bool {
        self.branch.as_deref() == Some(branch) || known.made_there.contains(branch)
    }

    /// Whether a branch here can become `commit` without losing anything or changing a folder it is open in.
    async fn may_be(&self, branch: &str, commit: &str, known: &Known) -> bool {
        let name = format!("refs/heads/{branch}");
        let here = git_line(&self.folder, &["rev-parse", "--verify", "--quiet", &name]).await;
        if !here.is_empty() && self.is_in_the_middle().await {
            return false;
        }
        let is_theirs = self.is_theirs(branch, known) && known.refs.get(&name) == Some(&here);
        let is_old = here.is_empty() || is_theirs || self.is_part_of(&here, commit).await;
        let open = git_line(&self.folder, &["worktree", "list", "--porcelain"]).await;
        is_old && !open.lines().any(|line| line.strip_prefix("branch ") == Some(&*name))
    }

    /// One branch or tag from there. `false` when it doesn't fit and this isn't the `last` look for now.
    async fn take_branch(&self, name: &str, commit: &str, known: &mut Known, last: bool) -> Result<bool> {
        let here = git_line(&self.folder, &["rev-parse", "--verify", "--quiet", name]).await;
        if let Some(tag) = name.strip_prefix("refs/tags/") {
            if here.is_empty() && !tag.starts_with('-') {
                git(&self.folder, &["update-ref", name, commit], None, None).await?;
            }
            return Ok(true);
        }
        let Some(branch) = name.strip_prefix("refs/heads/") else { return Ok(true) };
        if !here.is_empty() && self.is_part_of(commit, &here).await {
            return Ok(true);
        }
        let is_fine = !branch.starts_with('-') && self.may_be(branch, commit, known).await;
        // A name can also be impossible next to the ones that are here.
        if is_fine && git(&self.folder, &["update-ref", name, commit], None, None).await.is_ok() {
            if here.is_empty() {
                known.made_there.insert(branch.into());
            }
            return Ok(true);
        }
        Ok(last && self.set_aside(branch, commit, known).await?)
    }

    /// Gives commits from there a branch of their own, which is always possible. One with other commits stays.
    async fn set_aside(&self, branch: &str, commit: &str, known: &mut Known) -> Result<bool> {
        let from = if branch.is_empty() { "commits" } else { branch };
        let own = format!("{}-{}", from.trim_start_matches('-').replace('/', "-"), self.away.label.to_lowercase());
        for number in 1.. {
            let new = if number == 1 { own.clone() } else { format!("{own}-{number}") };
            let name = format!("refs/heads/{new}");
            let here = git_line(&self.folder, &["rev-parse", "--verify", "--quiet", &name]).await;
            if here.is_empty() || self.is_part_of(&here, commit).await {
                git(&self.folder, &["update-ref", &name, commit], None, None).await?;
                known.untold.renamed.push((from.into(), new));
                break;
            }
        }
        Ok(true)
    }

    /// Brings what the agent put away with `git stash` and left there.
    async fn take_stashes(&self, known: &mut Known, there: &State) -> Result<()> {
        let here = git_line(&self.folder, &["log", "-g", "--format=%H", "refs/stash", "--"]).await;
        let new: Vec<_> = there.stashes.iter().rev().filter(|id| !known.stashes.contains(id) && !here.contains(&**id)).collect();
        for id in &new {
            let what = git_line(&self.folder, &["log", "-1", "--format=%s", id]).await;
            git(&self.folder, &["stash", "store", "-m", &format!("{what} (from {})", self.away.label), id], None, None).await?;
        }
        known.stashes.extend(new.iter().map(|id| id.to_string()));
        known.untold.stashes += new.len();
        Ok(())
    }

    async fn commit(&self, tree: &str, parent: &str) -> Result<String> {
        let mut command = nb_core::git::command(&self.folder, &["commit-tree", tree, "-p", parent, "-m", "NB Code"]).await?;
        for (what, value) in SNAPSHOT {
            command.env(format!("GIT_AUTHOR_{what}"), value).env(format!("GIT_COMMITTER_{what}"), value);
        }
        Ok(text(run(command.stdin(Stdio::null()).stdout(Stdio::piped()), "commit-tree").await?))
    }

    /// Sends what the folder there lacks. `false` when it has changed since it was looked at.
    async fn give(&self, there: &There) -> Result<bool> {
        let folder = &self.folder;
        let head = git_line(folder, &["rev-parse", "--verify", "--quiet", "HEAD"]).await;
        if head.is_empty() {
            bail!("the project has no commit yet. Make one first.");
        }
        let branch = git_line(folder, &["branch", "--show-current"]).await;
        let mut known = self.known();
        let index = TempIndexGuard::new()?;
        let Snapshot { tree: mut files, own } = self.snapshot(&index, &known).await?;
        let there_only: Vec<_> = known.apart.iter().chain(&known.private).chain(&own).collect();
        if there.now.there && !there_only.is_empty() {
            let (names_there, folders): (Vec<_>, Vec<_>) = there_only.into_iter().partition(|name| !name.ends_with('/'));
            let names_there: HashSet<_> = names_there.into_iter().map(String::as_str).collect();
            let is_there_only = |name: &str| names_there.contains(name) || folders.iter().any(|folder| name.starts_with(&**folder));
            let listed = git(folder, &["ls-tree", "-r", "-z", &there.now.commit], None, None).await?;
            let (mut rows, mut kept) = (String::new(), BTreeSet::new());
            for row in names(&listed) {
                // Each is `<mode> <type> <id>\t<name>`.
                let Some((about, name)) = row.split_once('\t').filter(|(_, name)| is_there_only(name)) else { continue };
                if let [mode, _, id] = about.split(' ').collect::<Vec<_>>()[..] {
                    rows += &format!("{mode} {id}\t{name}\0");
                    kept.insert(name.to_string());
                }
            }
            files = self.with(&files, &rows).await?;
            known.apart = kept;
        }
        let commit = self.commit(&files, &head).await?;

        let mut parts = Vec::new();
        if let Some(session) = &self.session {
            for part in parts_for(session, &there.notes)? {
                let path = session.home.join(&part.path);
                parts.push((path.clone(), Part { path: path.to_string_lossy().into_owned(), ..part }));
            }
        }
        let ignored = self.ignored().await;
        let (files, looks) = self.other_files(&ignored);
        if !there.now.there || known.files != looks {
            parts.extend(files.into_iter().map(|(path, bytes)| {
                let part = Part { path: path.to_string_lossy().into_owned(), from: 0, bytes };
                (path, part)
            }));
        }
        let same = there.now.there && (&there.now.commit, &there.now.branch) == (&commit, &branch);
        if same && parts.is_empty() && known.files == looks {
            return Ok(true);
        }

        let mut refs = BTreeMap::new();
        if let Some(base) = &self.base {
            let name = git_line(folder, &["rev-parse", "--symbolic-full-name", base]).await;
            let tip = git_line(folder, &["rev-parse", "--verify", "--quiet", &format!("{base}^{{commit}}")]).await;
            if name.starts_with("refs/") && is_commit(&tip) {
                refs.insert(name, tip);
            }
        }
        let mut settings = BTreeMap::new();
        for name in ["user.name", "user.email"] {
            let value = git_line(folder, &["config", name]).await;
            if !value.is_empty() {
                settings.insert(name, value);
            }
        }
        let tips: Vec<&str> = std::iter::once(commit.as_str()).chain(refs.values().map(String::as_str)).collect();
        let news = (!same).then_some(News::between(folder, &tips, there).await?);
        let cut = news.as_ref().map(|news| news.cut.clone()).unwrap_or_default();
        let about = json!({
            "chat": self.away.chat, "project": self.project, "folder": folder, "commit": (!same).then_some(&commit), "head": head,
            "branch": branch, "refs": refs, "expected": there.now.there.then_some(&there.now.commit), "cut": cut, "pack": news.is_some(),
            "known": there.known,
            "parts": parts.iter().map(|(_, part)| part).collect::<Vec<_>>(), "settings": settings, "ignored": ignored,
        });
        let mut letter = tempfile()?;
        writeln!(letter, "{about}")?;
        for (path, part) in &parts {
            let mut file = File::open(path)?;
            file.seek(SeekFrom::Start(part.from))?;
            // A file that got shorter meanwhile fails here, and not there.
            if std::io::copy(&mut file.take(part.bytes), &mut letter)? != part.bytes {
                bail!("{} changed while it was sent", path.display());
            }
        }
        if let Some(news) = &news {
            news.pack(folder, &tips, letter.try_clone()?).await?;
        }
        letter.rewind()?;
        let mut answer = tempfile()?;
        self.away.call("give", letter, answer.try_clone()?, SEND_LIMIT).await?;
        answer.rewind()?;
        let answer: Value = serde_json::from_reader(answer).context("the answer was cut off")?;
        if answer["changed"] == true {
            return Ok(false);
        }
        known.copy = self.copy();
        if !same {
            (known.commit, known.given) = (commit.clone(), commit);
        }
        known.refs.extend(refs);
        if !branch.is_empty() {
            known.refs.insert(format!("refs/heads/{branch}"), head.clone());
        }
        (known.own_head, known.own_branch) = (head.clone(), branch.clone());
        (known.head, known.branch, known.files) = (head, branch, looks);
        known.notes = self.session.as_ref().map(notes_of).unwrap_or_default();
        self.remember_index(&index)?;
        self.remember(&known)?;
        Ok(true)
    }

    /// What Git ignores on this computer apart from the project's own `.gitignore`. It has to be the same there, or such
    /// files would come here from there.
    async fn ignored(&self) -> String {
        let named = git_line(&self.folder, &["config", "--type=path", "core.excludesFile"]).await;
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| Some(std::env::home_dir()?.join(".config")));
        let own = if named.is_empty() { config.map(|config| config.join("git/ignore")) } else { Some(self.folder.join(named)) };
        let of_project = self.folder.join(git_line(&self.folder, &["rev-parse", "--git-path", "info/exclude"]).await);
        own.iter().chain([&of_project]).filter_map(|file| std::fs::read_to_string(file).ok()).map(|text| text + "\n").collect()
    }

    /// Those that are there, with their lengths, and in short what they and `ignored` are like.
    fn other_files(&self, ignored: &str) -> (Vec<(PathBuf, u64)>, String) {
        let mut looks = Sha256::new();
        looks.update(ignored);
        let mut found = Vec::new();
        for path in &self.files {
            let Some(about) = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file) else { continue };
            looks.update(format!("{} {} {:?}\n", path.display(), about.len(), about.modified().ok()));
            found.push((path.clone(), about.len()));
        }
        (found, hex::encode(looks.finalize()))
    }
}

/// The commits that the other computer gets, and where its history ends.
struct News {
    known: Vec<String>,
    /// These have no parents there.
    cut: BTreeSet<String>,
    /// Makes Git here see the history as short as it is there.
    list: TempIndexGuard,
}

impl News {
    async fn between(folder: &Path, tips: &[&str], there: &There) -> Result<Self> {
        let own = folder.join(git_line(folder, &["rev-parse", "--git-path", "shallow"]).await);
        let own = std::fs::read_to_string(own).unwrap_or_default();
        let known: Vec<String> = there.known.iter().filter(|id| is_commit(id)).cloned().collect();
        let mut cut: BTreeSet<String> = there.cut.iter().filter(|id| is_commit(id)).cloned().collect();
        cut.extend(own.split_whitespace().map(String::from));
        let list = short_history(&cut)?;
        let file = list.beside(SHALLOW).to_string_lossy().into_owned();
        let short = ["--shallow-file", &*file];
        let mut has = HashSet::new();
        if !known.is_empty() {
            let all = [&short[..], &["rev-list"], &known.iter().map(String::as_str).collect::<Vec<_>>()].concat();
            has.extend(text(git(folder, &all, Some(&list), None).await?).lines().map(String::from));
        }
        let without: Vec<String> = known.iter().map(|id| format!("^{id}")).collect();
        let without: Vec<&str> = without.iter().map(String::as_str).collect();
        let new = [&short[..], &["rev-list", "--parents", "-n", COMMITS], tips, &without].concat();
        let new = text(git(folder, &new, Some(&list), None).await?);
        let new: Vec<Vec<&str>> = new.lines().map(|line| line.split(' ').collect()).collect();
        let sent: HashSet<&str> = new.iter().map(|commit| commit[0]).collect();
        let ends = |commit: &&Vec<&str>| commit[1..].iter().any(|parent| !sent.contains(parent) && !has.contains(*parent));
        cut.extend(new.iter().filter(ends).map(|commit| commit[0].to_string()));
        Ok(Self { known, list: short_history(&cut)?, cut })
    }

    async fn pack(&self, folder: &Path, tips: &[&str], letter: File) -> Result<()> {
        let mut wanted = tempfile()?;
        writeln!(wanted, "{}\n--not\n{}", tips.join("\n"), self.known.join("\n"))?;
        wanted.rewind()?;
        let list = self.list.beside(SHALLOW).to_string_lossy().into_owned();
        let args = ["--shallow-file", &list, "pack-objects", "--revs", "--thin", "--stdout", "-q", "--threads=2"];
        let mut pack = self.list.command(folder, &args).await?;
        run(pack.stdin(wanted).stdout(letter), "pack-objects").await.map(drop)
    }
}

/// Its name beside an index.
const SHALLOW: &str = "shallow";

fn short_history(cut: &BTreeSet<String>) -> Result<TempIndexGuard> {
    let list = TempIndexGuard::new()?;
    std::fs::write(list.beside(SHALLOW), cut.iter().map(|id| format!("{id}\n")).collect::<String>())?;
    Ok(list)
}

/// A file without a name, which is gone once nobody has it open.
fn tempfile() -> Result<File> {
    let place = TempIndexGuard::new()?;
    let mut options = File::options();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(place.path()).context("a temporary file could not be made")
}

fn names(listed: &[u8]) -> Vec<String> {
    listed.split(|byte| *byte == 0).filter(|name| !name.is_empty()).map(|name| String::from_utf8_lossy(name).into_owned()).collect()
}

/// Whether a folder in the project has files that aren't part of it. False when there is no such folder.
fn has_others(root: &Path, folder: &str, is_mine: &impl Fn(&str) -> bool) -> bool {
    std::fs::read_dir(root.join(folder)).into_iter().flatten().flatten().any(|entry| {
        let name = format!("{folder}/{}", entry.file_name().to_string_lossy());
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) { has_others(root, &name, is_mine) } else { !is_mine(&name) }
    })
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).trim().to_string()
}

async fn run(command: &mut tokio::process::Command, what: &str) -> Result<Vec<u8>> {
    command.stderr(Stdio::piped());
    let done = nb_core::running::finish(command, None, SEND_LIMIT).await?;
    if !done.status.success() {
        bail!("git {what} failed: {}", nb_core::redact_text(String::from_utf8_lossy(&done.stderr).trim()));
    }
    Ok(done.stdout)
}

fn notes_of(session: &Session) -> Notes {
    let mut notes = Notes::new();
    let Some(log) = log_of(session) else { return notes };
    let mut waiting = vec![log.with_extension("")];
    let mut files = vec![log];
    while let Some(folder) = waiting.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => waiting.push(entry.path()),
                Ok(kind) if kind.is_file() => files.push(entry.path()),
                _ => {}
            }
        }
    }
    for file in files {
        if let (Ok(about), Ok(name)) = (std::fs::metadata(&file), file.strip_prefix(&session.home))
            && let Ok(end) = end_of(&file, about.len())
        {
            notes.insert(name.to_string_lossy().into_owned(), (about.len(), end));
        }
    }
    notes
}

/// Claude Code names the folder of a conversation after the folder it works in.
fn log_of(session: &Session) -> Option<PathBuf> {
    let name = format!("{}.jsonl", session.id);
    let folders = std::fs::read_dir(session.home.join("projects")).ok()?.flatten();
    folders.map(|folder| folder.path().join(&name)).find(|log| log.is_file())
}

fn end_of(path: &Path, size: u64) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(size.saturating_sub(TAIL)))?;
    let mut end = Vec::new();
    file.take(size.min(TAIL)).read_to_end(&mut end)?;
    Ok(hex::encode(Sha256::digest(end)))
}

/// What the notes there lack.
fn parts_for(session: &Session, theirs: &Notes) -> Result<Vec<Part>> {
    let mut parts = Vec::new();
    for (path, (size, end)) in notes_of(session) {
        let from = match theirs.get(&path) {
            Some((had, was)) if *had == size && *was == end => continue,
            Some((had, was)) if *had <= size && end_of(&session.home.join(&path), *had)? == *was => *had,
            _ => 0,
        };
        parts.push(Part { path, from, bytes: size - from });
    }
    Ok(parts)
}

/// Saves a part of the agent's notes. The other computer names the file, so only notes of this conversation count.
fn put_part(session: &Session, part: &Part, source: &mut impl Read) -> Result<()> {
    let name = Path::new(&part.path);
    let steps: Vec<_> = name.components().collect();
    let is_note = match &steps[..] {
        [Component::Normal(projects), Component::Normal(_), rest @ ..] if *projects == "projects" && !rest.is_empty() => {
            let own = [session.id.clone(), format!("{}.jsonl", session.id)];
            rest.iter().all(|step| matches!(step, Component::Normal(_))) && own.iter().any(|own| rest[0].as_os_str() == own.as_str())
        }
        _ => false,
    };
    if !is_note {
        bail!("it wanted to save {}, which isn't part of this chat", name.display());
    }
    let path = session.home.join(name);
    let folder = path.parent().context("a note is in a folder")?;
    std::fs::create_dir_all(folder)?;
    let mut source = source.take(part.bytes);
    let copied = if part.from == 0 {
        let new = path.with_extension("part");
        let copied = std::io::copy(&mut source, &mut File::create(&new)?)?;
        if copied == part.bytes {
            std::fs::rename(&new, &path)?
        } else {
            std::fs::remove_file(&new)?
        }
        copied
    } else {
        let mut file = File::options().write(true).open(&path)?;
        if file.metadata()?.len() != part.from {
            bail!("the notes of this chat changed while more came");
        }
        file.seek(SeekFrom::End(0))?;
        std::io::copy(&mut source, &mut file)?
    };
    if copied != part.bytes {
        bail!("the answer was cut off");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_notes_of_the_conversation_are_saved() {
        let session = Session { home: "/tmp/nowhere".into(), id: "s1".into() };
        let refused = [
            "CLAUDE.md",
            "settings.json",
            "../.zshrc",
            "/etc/hosts",
            "projects/p/other.jsonl",
            "projects/p/s1/../../../settings.json",
            "projects/../s1.jsonl",
            "projects/p",
        ];
        for path in refused {
            let part = Part { path: path.into(), from: 0, bytes: 0 };
            let error = put_part(&session, &part, &mut std::io::empty()).expect_err(path).to_string();
            assert!(error.contains("isn't part of this chat"), "{path}: {error}");
        }
    }
}
