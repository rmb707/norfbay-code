//! Git in a container has a folder of its own, because Git on this computer would do what a changed one tells it: run
//! programs, or write wherever a link leads. The container reads the project's objects from here, and what it commits is
//! fetched like from any other repository.

use super::container::{docker, words};
use crate::checkpoints::{TempIndexGuard, git, git_line};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

const LIMIT: Duration = Duration::from_secs(10 * 60);
/// How many bytes of new commits a container may send. It could fill the disk otherwise.
const MOST: u64 = if cfg!(test) { 4 << 20 } else { 4 << 30 };
/// What branches are called here for commits that are on none in the container.
const LOOSE: &str = "refs/heads/commits";
/// Commits both sides have, so that only new ones travel. More would not fit on a command line.
const MOST_KNOWN: usize = 2000;
/// What Git needs to know to treat the files alike on both sides, and where the project comes from.
const SETTINGS: &str =
    r"^(remote\..*\.(url|fetch)|branch\..*\.(remote|merge)|core\.(autocrlf|eol|filemode|ignorecase|precomposeunicode|symlinks|hookspath))$";

/// The branches of one side and what is checked out there.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Side {
    head: String,
    /// Empty between branches.
    branch: String,
    refs: BTreeMap<String, String>,
    /// What `git stash` put away, the latest first.
    stashes: Vec<String>,
    /// A rebase waits for somebody to go on.
    busy: bool,
    /// A Git is at work in there, or one was stopped and left its lock.
    #[serde(skip)]
    is_locked: bool,
    /// Its container was stopped after everything in there was fetched.
    at_rest: bool,
}

impl Side {
    /// What would be gone with the container although all commits of its branches are here.
    fn unfinished(&self) -> Option<String> {
        self.busy.then(|| "A rebase in this chat's container is not finished, and what it did so far is only there.".into())
    }
}

/// What `take` brought.
#[derive(Default)]
pub struct Taken {
    /// What the person should know.
    pub told: Vec<String>,
    /// What is only in the container.
    pub left: Option<String>,
}

/// The copy of a chat, and where its Git data is on this computer.
#[derive(Debug, Clone, Default)]
pub struct Repository {
    pub copy: PathBuf,
    pub objects: PathBuf,
    /// What belongs to this copy. In the container the whole repository is in its place.
    pub own: PathBuf,
}

const LOOK: &str = r#"
command -v git >/dev/null && [ -e "$0/HEAD" ] || exit 0
echo "head $(git rev-parse -q --verify HEAD)"
echo "branch $(git symbolic-ref -q HEAD)"
if [ -d "$0/rebase-merge" ] || [ -d "$0/rebase-apply" ]; then echo busy; fi
[ ! -e "$0/index.lock" ] || echo locked
git for-each-ref --format='ref %(objectname) %(refname)' refs/heads refs/tags refs/remotes
git rev-list -g refs/stash -- 2>/dev/null | sed 's/^/stash /'
exit 0"#;

const MAKE: &str = r#"
set -e
command -v git >/dev/null || exit 0
objects=$1 format=$2; shift 2
GIT_DIR=$0 git init -q --object-format="$format" 2>/dev/null || GIT_DIR=$0 git init -q
printf '%s\n' "$objects" > "$0/objects/info/alternates"
git config core.bare false
while [ $# -gt 1 ]; do git config --add "$1" "$2"; shift 2; done
cat > "$0/info/exclude""#;

const PACK: &str = r#"
set -e
git update-ref --stdin
git bundle create - --ignore-missing --glob='refs/nb-code/*' --not "$@"
git for-each-ref --format='delete %(refname)' refs/nb-code | git update-ref --stdin"#;

fn is_commit(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Reads what `LOOK` prints. The other side can say anything.
fn parse(said: &str) -> Side {
    let mut side = Side::default();
    for line in said.lines() {
        match line.split_once(' ').unwrap_or((line, "")) {
            ("head", id) if is_commit(id) => side.head = id.into(),
            ("branch", name) if name.starts_with("refs/heads/") => side.branch = name.into(),
            ("busy", _) => side.busy = true,
            ("locked", _) => side.is_locked = true,
            ("ref", about) => {
                let Some((id, name)) = about.split_once(' ') else { continue };
                // Nothing may later read one as an option.
                if is_commit(id) && name.starts_with("refs/") && !name.contains("/-") && !name.ends_with("/HEAD") {
                    side.refs.insert(name.into(), id.into());
                }
            }
            ("stash", id) if is_commit(id) => side.stashes.push(id.into()),
            _ => {}
        }
    }
    side
}

fn notes_file(chat: &str) -> PathBuf {
    nb_core::nb_home_dir().join("containers").join(format!("{chat}.json"))
}

/// Drops what is known about a container that is gone.
pub fn forget(chat: &str) {
    let _ = std::fs::remove_file(notes_file(chat));
}

pub fn is_known(chat: &str) -> bool {
    notes_file(chat).exists()
}

/// The chats whose container can have run when NB Code ended.
pub fn not_at_rest() -> Vec<String> {
    let files = std::fs::read_dir(nb_core::nb_home_dir().join("containers")).into_iter().flatten().flatten().map(|file| file.path());
    let files = files.filter(|file| file.extension().is_some_and(|it| it == "json") && !nb_core::files::read::<Side>(file).at_rest);
    files.filter_map(|file| Some(file.file_stem()?.to_str()?.to_string())).collect()
}

/// What is still only in a chat's container that was stopped after `take`. `None` when it can have more.
pub fn left_at_rest(chat: &str) -> Option<Option<String>> {
    let file = notes_file(chat);
    if !file.exists() {
        return Some(None);
    }
    let both: Side = nb_core::files::read(&file);
    both.at_rest.then(|| both.unfinished())
}

/// Call this with `true` when the container was stopped after `take`, and with `false` before it starts again.
pub fn set_at_rest(chat: &str, at_rest: bool) -> Result<()> {
    let file = notes_file(chat);
    if file.exists() {
        nb_core::files::write(&file, &Side { at_rest, ..nb_core::files::read(&file) })?;
    }
    Ok(())
}

/// A chat's container and its copy here.
pub struct Exchange<'a> {
    pub program: &'a str,
    pub container: &'a str,
    pub chat: &'a str,
    pub repository: &'a Repository,
}

impl Repository {
    pub async fn of(copy: &Path) -> Result<Self> {
        let line = async |args: &[&str]| git_line(copy, args).await;
        let history = PathBuf::from(line(&["rev-parse", "--path-format=absolute", "--git-common-dir"]).await);
        let own = PathBuf::from(line(&["rev-parse", "--path-format=absolute", "--absolute-git-dir"]).await);
        // Git keeps worktrees there. Anything else only claims to be one.
        if !copy.join(".git").is_file() || own.parent() != Some(&history.join("worktrees")) {
            bail!("This chat has no separate copy that Git knows, which a container needs.");
        }
        if [copy, &own].iter().any(|path| path.to_string_lossy().contains(char::is_control)) {
            bail!("The folder of this chat has a line break or something like it in its name, which Docker can't handle.");
        }
        let is_sparse = line(&["config", "--type=bool", "core.sparseCheckout"]).await == "true";
        if is_sparse || history.join("shallow").exists() || !line(&["config", "extensions.partialClone"]).await.is_empty() {
            bail!(
                "Only a part of this project's files or history is on this computer (a sparse, shallow or partial clone). A container needs all of it."
            );
        }
        if copy.join(".gitmodules").exists() {
            bail!("This project has Git submodules, which don't work in a container yet. Pick another place for this chat.");
        }
        Ok(Self { copy: copy.into(), objects: history.join("objects"), own })
    }

    /// Folders with more objects, which some clones share with others.
    pub fn borrowed(&self) -> Vec<PathBuf> {
        let named = std::fs::read_to_string(self.objects.join("info/alternates")).unwrap_or_default();
        let place = |line: &str| match Path::new(line).is_absolute() {
            true => Some(line.into()),
            false => self.objects.join(line).canonicalize().ok(),
        };
        named.lines().filter(|line| !line.is_empty()).filter_map(place).filter(|folder| folder.is_dir()).collect()
    }

    async fn line(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8_lossy(&git(&self.copy, args, None, None).await?).trim().into())
    }

    async fn here(&self) -> Result<Side> {
        let refs = self.line(&["for-each-ref", "--format=ref %(objectname) %(refname)", "refs/heads", "refs/tags", "refs/remotes"]).await?;
        let (head, branch) =
            (git_line(&self.copy, &["rev-parse", "HEAD"]).await, git_line(&self.copy, &["symbolic-ref", "-q", "HEAD"]).await);
        Ok(parse(&format!("head {head}\nbranch {branch}\n{refs}")))
    }

    /// Branches that a folder of this computer has checked out. They only change together with its files.
    async fn in_use(&self) -> Result<BTreeSet<String>> {
        let listed = self.line(&["worktree", "list", "--porcelain"]).await?;
        Ok(listed.lines().filter_map(|line| line.strip_prefix("branch ")).map(String::from).collect())
    }
}

impl Exchange<'_> {
    /// Runs a script in the container's copy, which is told where Git's folder is.
    fn command(&self, script: &str, args: &[&str]) -> Command {
        let mut command = Command::new(self.program);
        command.args(["exec", "-i", "-w"]).arg(&self.repository.copy).args([self.container, "sh", "-c", script]);
        command.arg(&self.repository.own).args(args);
        command
    }

    async fn run(&self, script: &str, args: &[&str], input: &str) -> Result<String> {
        let mut command = self.command(script, args);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let done = nb_core::running::start(&mut command)?.output(Some(input.as_bytes()), LIMIT).await?;
        if !done.status.success() {
            bail!("Git in the container: {}", nb_core::redact_text(String::from_utf8_lossy(&done.stderr).trim()));
        }
        Ok(String::from_utf8_lossy(&done.stdout).into())
    }

    async fn there(&self) -> Result<Option<Side>> {
        let side = parse(&self.run(LOOK, &[], "").await?);
        Ok((!side.head.is_empty() || !side.refs.is_empty()).then_some(side))
    }

    /// Brings commits and branches from the container.
    pub async fn take(&self) -> Result<Taken> {
        let file = notes_file(self.chat);
        if !file.exists() {
            return Ok(Taken::default());
        }
        let Some(mut there) = self.there().await? else { return Ok(Taken::default()) };
        let both: Side = nb_core::files::read(&file);
        let is_ours = |name: &str| name.starts_with("refs/heads/") || name.starts_with("refs/tags/");
        let changed = there.refs.iter().filter(|(name, id)| is_ours(name) && both.refs.get(*name) != Some(id));
        let changed: Vec<_> = changed.map(|(name, id)| (name.clone(), id.clone())).collect();
        let stashes: Vec<_> = there.stashes.iter().filter(|id| !both.stashes.contains(id)).collect();
        // In the middle of a rebase its commits are not what the person will want.
        let head = Some(&there.head).filter(|id| !there.busy && !id.is_empty());
        self.fetch(changed.iter().map(|(_, id)| id).chain(stashes.iter().copied()).chain(head), &both).await?;

        let repository = self.repository;
        let (mut here, in_use) = (repository.here().await?, repository.in_use().await?);
        let was = here.head.clone();
        let (mut told, mut failed) = (Vec::new(), None);
        // What the branch it works on is called here.
        let mut branch = there.branch.clone();
        for (name, id) in &changed {
            let now = here.refs.get(name);
            let old = now.cloned().unwrap_or_default();
            if &old == id {
                continue;
            }
            let last = both.refs.get(name);
            let is_as_it_was = last == now;
            let may_change = match now {
                None => true,
                Some(_) if *name == here.branch => is_as_it_was,
                Some(_) if name.starts_with("refs/tags/") => continue,
                Some(_) => is_as_it_was && !in_use.contains(name) && self.goes_on(&old, id).await,
            };
            if may_change && self.point(name, id, &old).await.is_ok() {
                here.refs.insert(name.clone(), id.clone());
                continue;
            }
            // Also when no branch here can have that name, such as `a/b` beside `a`.
            match self.keep(name, id, last, &mut here, &in_use).await {
                Ok(to) => {
                    let why = if may_change { "can't be called that here" } else { "has other commits here" };
                    told.push(format!("`{}` {why}, so what the container has of it is on `{}`.", short(name), short(&to)));
                    if *name == branch {
                        branch = to;
                    }
                }
                // The others come nevertheless, and this one is tried again next time.
                Err(e) => {
                    match last {
                        Some(last) => there.refs.insert(name.clone(), last.clone()),
                        None => there.refs.remove(name),
                    };
                    failed = Some(e.context(format!("`{}` could not be saved here", short(name))));
                }
            }
        }
        let is_on_a_branch = async |id: &str| {
            let refs = ["for-each-ref", "--count=1", "--contains", id, "refs/heads", "refs/tags", "refs/remotes"];
            repository.line(&refs).await.map(|found| !found.is_empty())
        };
        if !there.busy && !there.head.is_empty() && !is_on_a_branch(&there.head).await? {
            let to = self.keep(LOOSE, &there.head, Some(&both.head), &mut here, &in_use).await?;
            told.push(format!("The container has commits that are on no branch. They are on `{}` now.", short(&to)));
        }
        let has_moved = branch != here.branch || (branch.is_empty() && there.head != was);
        if !there.busy && (here.branch.as_str(), &was) == (&both.branch, &both.head) && has_moved {
            if branch.is_empty() {
                repository.line(&["update-ref", "--no-deref", "-m", "from the container", "HEAD", &there.head]).await?;
            } else if here.refs.get(&branch) == Some(&there.head) && !in_use.contains(&branch) {
                repository.line(&["symbolic-ref", "-m", "from the container", "HEAD", &branch]).await?;
            }
        }
        if repository.here().await?.head != was {
            // The files are the same ones. Only what Git compares them with is new.
            repository.line(&["reset", "-q"]).await?;
        }
        for id in stashes.iter().rev() {
            let subject = git_line(&repository.copy, &["log", "-1", "--format=%s", id]).await;
            repository.line(&["stash", "store", "-m", &subject, id]).await?;
        }
        nb_core::files::write(&file, &there)?;
        match failed {
            Some(e) => Err(e),
            None => Ok(Taken { told, left: there.unfinished() }),
        }
    }

    async fn point(&self, name: &str, id: &str, old: &str) -> Result<()> {
        self.repository.line(&["update-ref", "-m", "from the container", name, id, old]).await.map(drop)
    }

    /// Saves commits of the container under a name that is free here, and returns that. The branch that has what came
    /// `last` goes on instead of getting another one beside it.
    async fn keep(&self, name: &str, id: &str, last: Option<&String>, here: &mut Side, in_use: &BTreeSet<String>) -> Result<String> {
        let (kind, inside) = name.split_at(if name.starts_with("refs/tags/") { "refs/tags/".len() } else { "refs/heads/".len() });
        let stem = format!("{kind}{}-container", inside.replace('/', "-"));
        let is_ours = |name: &str| {
            let end = name.strip_prefix(&stem);
            end.is_some_and(|end| end.is_empty() || end.strip_prefix('-').is_some_and(|at| at.parse::<u32>().is_ok()))
        };
        let is_earlier = |(name, at): &(&String, &String)| is_ours(name) && Some(*at) == last && !in_use.contains(*name);
        let earlier = here.refs.iter().find(is_earlier).map(|(name, at)| (name.clone(), at.clone()));
        let (to, old) = match earlier {
            Some((to, old)) if self.goes_on(&old, id).await => (to, old),
            _ => {
                let mut names = (1..).map(|at| if at == 1 { stem.clone() } else { format!("{stem}-{at}") });
                (names.find(|name| !here.refs.contains_key(name)).expect("there are more names than branches"), String::new())
            }
        };
        self.point(&to, id, &old).await?;
        here.refs.insert(to.clone(), id.into());
        Ok(to)
    }

    /// Whether nothing of `old` is lost in `new`.
    async fn goes_on(&self, old: &str, new: &str) -> bool {
        git(&self.repository.copy, &["merge-base", "--is-ancestor", old, new], None, None).await.is_ok()
    }

    /// Whether these commits are here with everything they lead to. Parts of them can be here from a time when the rest
    /// was refused.
    async fn has_all(&self, ids: &BTreeSet<&String>) -> bool {
        let ids: String = ids.iter().map(|id| format!("{id}\n")).collect();
        let look = ["rev-list", "--objects", "--stdin", "--not", "--all", "--quiet"];
        git(&self.repository.copy, &look, None, Some(ids.as_bytes())).await.is_ok()
    }

    /// Gets the commits of the container that aren't here yet. Git checks each and that nothing is missing.
    async fn fetch(&self, ids: impl Iterator<Item = &String>, both: &Side) -> Result<()> {
        let copy = &self.repository.copy;
        let new: BTreeSet<&String> = ids.collect();
        if new.is_empty() || self.has_all(&new).await {
            return Ok(());
        }
        let names: String = new.iter().zip(1..).map(|(id, at)| format!("update refs/nb-code/{at} {id}\n")).collect();
        let known = [&both.head].into_iter().chain(both.refs.values()).filter(|id| !id.is_empty()).take(MOST_KNOWN);
        let args: Vec<&str> = known.map(String::as_str).collect();
        let place = TempIndexGuard::new()?;
        let bundle = place.beside("bundle");
        let mut pack = self.command(PACK, &args);
        pack.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut packing = nb_core::running::start(&mut pack)?;
        let mut from_there = packing.stdout.take().context("it can't be read")?.take(MOST);
        let mut to_here = tokio::fs::File::create_new(&bundle).await?;
        let copying = async {
            let size = tokio::io::copy(&mut from_there, &mut to_here).await?;
            if size == MOST { Err(std::io::Error::other("they are too many for one time")) } else { to_here.flush().await }
        };
        let (done, ()) = tokio::try_join!(packing.output(Some(names.as_bytes()), LIMIT), copying)
            .context("The commits in the container could not be fetched")?;
        if !done.status.success() {
            bail!(
                "The commits in the container could not be fetched: {}",
                nb_core::redact_text(String::from_utf8_lossy(&done.stderr).trim())
            );
        }
        let ours = format!("refs/nb-code/{}", self.chat);
        let (from, to) = (bundle.to_string_lossy(), format!("+refs/nb-code/*:{ours}/*"));
        let fetch = ["-c", "transfer.fsckObjects=true", "fetch", "-q", "--no-tags", "--no-write-fetch-head", "--no-auto-maintenance"];
        let fetched = git(copy, &[&fetch[..], &["--no-recurse-submodules", &from, &to]].concat(), Some(&place), None).await;
        // They have done their work: from here on the branches hold what came.
        let left = git(copy, &["for-each-ref", "--format=delete %(refname)", &ours], None, None).await?;
        git(copy, &["update-ref", "--stdin"], None, Some(&left)).await?;
        fetched.context("The commits in the container could not be fetched")?;
        // It can have sent others than those that were asked for.
        if !self.has_all(&new).await {
            bail!("The commits in the container could not be fetched: some of what they need is missing");
        }
        Ok(())
    }

    /// Tells the container about branches and commits of this computer. Call `take` before. What the container has changed
    /// since then stays as it is there, and `take` brings it the next time.
    pub async fn give(&self) -> Result<()> {
        let (repository, file) = (self.repository, notes_file(self.chat));
        let here = repository.here().await?;
        let there = self.there().await?;
        let is_new = there.is_none();
        let there = match there {
            Some(there) => there,
            None => {
                self.make().await?;
                Side::default()
            }
        };
        // Before anything changes, so that the next time does all of it.
        if there.is_locked {
            bail!("another Git is at work there, or one was stopped and left its index.lock");
        }
        let both: Side = if is_new { Side::default() } else { nb_core::files::read(&file) };
        let is_where_it_was = (&there.head, &there.branch) == (&both.head, &both.branch);
        let goes_along = !there.busy && is_where_it_was && (is_new || (&here.head, &here.branch) != (&both.head, &both.branch));
        // Branches of other repositories aren't its work.
        let is_as_it_was = |name: &String| {
            let is_checked_out = !is_where_it_was && *name == there.branch;
            name.starts_with("refs/remotes/") || (!is_checked_out && there.refs.get(name) == both.refs.get(name))
        };
        // A rebase in there still needs the branch it works for.
        let gone = there.refs.iter().filter(|(name, _)| !there.busy && !here.refs.contains_key(*name) && is_as_it_was(name));
        // Git compares with the last word of each line, so nothing that is committed right now is lost either.
        let gone: String = gone.map(|(name, id)| format!("delete {name} {id}\n")).collect();
        let new = here.refs.iter().filter(|(name, id)| there.refs.get(*name) != Some(id) && is_as_it_was(name));
        let last = |name: &String| there.refs.get(name).cloned().unwrap_or_else(|| "0".repeat(here.head.len()));
        let new: String = new.map(|(name, id)| format!("update {name} {id} {}\n", last(name))).collect();
        for change in [gone, new] {
            if !change.is_empty() {
                self.run(POINT, &[], &change).await?;
            }
        }
        if goes_along {
            let to = if here.branch.is_empty() { &here.head } else { &here.branch };
            // A commit on no branch would be lost.
            let from = if there.branch.is_empty() { &*there.head } else { "" };
            self.run(CHECK_OUT, &[to, from], "").await?;
        }
        let now = self.there().await?.unwrap_or_default();
        // A rebase that waits says nothing about where it goes on.
        let (head, branch) = if goes_along || there.busy { (here.head, here.branch) } else { (both.head, both.branch) };
        // Only what both have now. Of the others the notes keep the last state both had, which shows `take` what is new.
        let mut refs = both.refs;
        refs.retain(|name, _| now.refs.contains_key(name) || here.refs.contains_key(name));
        refs.extend(here.refs.into_iter().filter(|(name, id)| now.refs.get(name) == Some(id)));
        nb_core::files::write(&file, &Side { head, branch, refs, stashes: both.stashes, busy: now.busy, ..Side::default() })
    }

    /// Makes Git's folder in a new container.
    async fn make(&self) -> Result<()> {
        let Repository { copy, objects, own } = self.repository;
        let own = own.to_string_lossy();
        let who = docker(self.program, &words(["exec", self.container, "sh", "-c", "echo $(id -u):$(id -g)"]), LIMIT).await?;
        let folder = r#"mkdir -p "$0" && chown "$1" "$0""#;
        docker(self.program, &words(["exec", "-u", "0", self.container, "sh", "-c", folder, &own, &who]), LIMIT).await?;
        let format = git_line(copy, &["rev-parse", "--show-object-format"]).await;
        let settings = git(copy, &["config", "--null", "--get-regexp", SETTINGS], None, None).await.unwrap_or_default();
        let settings = String::from_utf8_lossy(&settings).into_owned();
        let settings: Vec<_> =
            settings.split('\0').filter_map(|line| line.split_once('\n')).map(|(k, v)| (k, without_password(v))).collect();
        let objects = objects.to_string_lossy();
        let mut args: Vec<&str> = vec![&objects, &format];
        args.extend(settings.iter().flat_map(|(name, value)| [*name, value.as_str()]));
        let exclude = git_line(copy, &["rev-parse", "--git-path", "info/exclude"]).await;
        let exclude = std::fs::read_to_string(copy.join(exclude)).unwrap_or_default();
        self.run(MAKE, &args, &exclude).await.map(drop)
    }
}

/// Goes to a branch or commit, but not away from a commit that nobody knows yet. Without Git in there, the agent just works
/// with the files.
const CHECK_OUT: &str = r#"
command -v git >/dev/null || exit 0
if [ -n "$2" ] && [ "$(git rev-parse HEAD)" != "$2" ]; then echo "it has a new commit that is on no branch" >&2; exit 1; fi
case $1 in
  refs/*) git symbolic-ref HEAD "$1" ;;
  *) git update-ref --no-deref HEAD "$1" ;;
esac && git reset -q"#;

/// An address of a repository can have a token in it, which is not for the container.
fn without_password(address: &str) -> String {
    match address.split_once("://") {
        Some((kind, rest)) if kind.starts_with("http") => {
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            format!("{kind}://{}/{path}", host.rsplit('@').next().unwrap_or_default())
        }
        _ => address.into(),
    }
}

/// Sets branches, all at once if that works. One that can't have its name doesn't keep the others.
const POINT: &str = r#"
command -v git >/dev/null || exit 0
all=$(cat)
printf '%s\n' "$all" | git update-ref --stdin 2>/dev/null && exit 0
printf '%s\n' "$all" | while read -r one; do printf '%s\n' "$one" | git update-ref --stdin || true; done"#;

fn short(name: &str) -> &str {
    name.trim_start_matches("refs/heads/")
}
