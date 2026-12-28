//! Shows what a change does by taking it away: a fix is one when the same command fails without it, and something is faster
//! when it takes longer without it.
//!
//! The change is put aside in the helper's own copy of the project, where everything the command needs is in place. Its
//! tests stay, because they are what has to fail. A note on the disk says how to bring the change back, in case NB Code
//! ends in between.

use crate::checkpoints::{current_tree, restore_workspace_snapshot};
use crate::git_diff::git_read;
use crate::helper_work::{CHECK_TIMEOUT, run_command, run_for};
use crate::thread_worktrees::top_level;
use anyhow::{Context, Result, bail, ensure};
use nb_core::git::blocking_command;
use nb_core::inside;
use nb_providers::sandbox::SandboxPolicy;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Eq)]
pub enum Shown {
    /// It fails without the change and passes with it. With what it said when it failed.
    Yes(String),
    /// Without the change it can't be built or loaded, so nothing was tried there.
    NeverRan(String),
    /// It fails with the change.
    StillFails(String),
    /// It passes without the change as well, so it says nothing about it.
    PassedBefore,
    /// Only tests were changed.
    NothingToPutAside,
}

/// How to make the files of a helper what they were.
#[derive(Clone, Serialize, Deserialize)]
struct Aside {
    folder: PathBuf,
    /// The files as they were, as a tree that git keeps.
    with: String,
    /// The change that was taken away. Without one, anything can be different.
    change: Option<TakenAway>,
}

#[derive(Clone, Serialize, Deserialize)]
struct TakenAway {
    /// What it touched or added.
    changed: Vec<String>,
    deleted: Vec<String>,
}

fn notes() -> PathBuf {
    nb_core::nb_home_dir().join("set-aside")
}

/// Brings back what was put aside when NB Code ended.
pub fn bring_all_back() {
    bring_back_from(&notes());
}

fn bring_back_from(notes: &Path) {
    for note in std::fs::read_dir(notes).into_iter().flatten().flatten() {
        let aside = std::fs::read(note.path()).ok().and_then(|text| serde_json::from_slice::<Aside>(&text).ok());
        match aside.map(|aside| aside.bring_back()) {
            Some(Err(e)) => tracing::error!("a change is still put aside, see {}: {e:#}", note.path().display()),
            _ => _ = std::fs::remove_file(note.path()),
        }
    }
}

impl Aside {
    fn bring_back(&self) -> Result<()> {
        let Some(TakenAway { changed, deleted }) = &self.change else { return make_all(&self.folder, &self.with) };
        for path in deleted {
            let _ = inside::remove_file(&self.folder.join(path));
        }
        restore(&self.folder, &self.with, changed)
    }

    /// Notes down how to bring it back, before anything happens to the files.
    fn noted(self, note: PathBuf) -> Result<PutAside> {
        std::fs::create_dir_all(notes())?;
        std::fs::write(&note, serde_json::to_vec(&self)?).context("could not note what is put aside")?;
        Ok(PutAside { aside: self, note })
    }
}

/// Files that are not what they should be for a moment. They are again when this is dropped.
pub struct PutAside {
    aside: Aside,
    note: PathBuf,
}

/// Lets someone else try things in the folder of a helper and in the rest of its repository, until what this returns is
/// dropped.
pub async fn lend(folder: &Path, lane_id: &str) -> Result<PutAside> {
    let top = top_level(folder).await;
    let with = current_tree(&top, true).await?;
    Aside { folder: top, with, change: None }.noted(notes().join(format!("{lane_id}.json")))
}

impl Drop for PutAside {
    fn drop(&mut self) {
        // Never block a Tokio async worker thread synchronously while running `git restore` / `restore_workspace_snapshot`.
        let run = || match self.aside.bring_back() {
            Ok(()) => _ = std::fs::remove_file(&self.note),
            Err(e) => tracing::error!("a change is still put aside, see {}: {e:#}", self.note.display()),
        };
        if tokio::runtime::Handle::try_current().is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread) {
            tokio::task::block_in_place(run);
        } else {
            run();
        }
    }
}

/// Makes every file what it is in `tree`. This runs where nothing can be waited for, so it gets a thread of its own.
fn make_all(folder: &Path, tree: &str) -> Result<()> {
    let make = async {
        if current_tree(folder, false).await? != tree {
            restore_workspace_snapshot(folder, tree).await?;
        }
        Ok(())
    };
    let alone = || tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(make);
    std::thread::scope(|scope| scope.spawn(alone).join()).unwrap_or_else(|_| bail!("it fell over"))
}

/// Makes these files what they are in `tree`, and leaves the index as it is.
fn restore(folder: &Path, tree: &str, paths: &[String]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    // Windows takes no more than 32,767 characters as arguments, which some hundred files fill.
    let args = ["--literal-pathspecs", "restore", "--worktree", "--source", tree, "--pathspec-from-file=-", "--pathspec-file-nul"];
    let mut git = blocking_command(folder, &args)?.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
    let told = git.stdin.take().context("Git has no input")?.write_all(paths.join("\0").as_bytes());
    let done = git.wait_with_output()?;
    ensure!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr).trim());
    told.context("Git did not hear which files")
}

/// What was changed since `before`, apart from the files that stay when it is taken away.
struct Change<'a> {
    aside: Aside,
    before: &'a str,
    /// What there was before, to put in its place.
    without: Vec<String>,
    added: Vec<String>,
    note: PathBuf,
}

impl<'a> Change<'a> {
    async fn since(before: &'a str, folder: &Path, lane_id: &str, stays: impl Fn(&str) -> bool) -> Result<Option<Self>> {
        // A project can be a folder in its repository, and what was changed next to it belongs to the change.
        let top = top_level(folder).await;
        let with = current_tree(&top, true).await?;
        let raw = git_read(&top, &["diff", "--name-status", "--no-renames", "-z", before, &with]).await?;
        let mut parts = raw.split('\0');
        let (mut changed, mut added, mut deleted) = (Vec::new(), Vec::new(), Vec::new());
        while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
            match status {
                _ if stays(path) => {}
                "A" => added.push(path.to_string()),
                "D" => deleted.push(path.to_string()),
                _ => changed.push(path.to_string()),
            }
        }
        if changed.is_empty() && added.is_empty() && deleted.is_empty() {
            return Ok(None);
        }
        let without = [changed.clone(), deleted.clone()].concat();
        let taken_away = TakenAway { changed: [changed, added.clone()].concat(), deleted };
        let aside = Aside { folder: top, with, change: Some(taken_away) };
        Ok(Some(Self { aside, before, without, added, note: notes().join(format!("{lane_id}.json")) }))
    }

    /// Takes the change away until what this returns is dropped.
    fn put_aside(&self) -> Result<PutAside> {
        let top = &self.aside.folder;
        let put_aside = self.aside.clone().noted(self.note.clone())?;
        let newer: Vec<(&String, String)> = self
            .without
            .iter()
            .filter(|path| path.ends_with(".rs"))
            .filter_map(|path| Some((path, inside::read_to_string(&top.join(path)).ok()?)))
            .collect();
        restore(top, self.before, &self.without)?;
        for (path, newer) in &newer {
            keep_tests_in(&top.join(path), newer)?;
        }
        for path in &self.added {
            inside::remove_file(&top.join(path))?;
        }
        Ok(put_aside)
    }
}

/// How long the old code gets at least. A fault can be that something never ends, and nobody should wait long for that.
const LEAST_WAIT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 120 });

/// Runs `command` with the change since `before` and without it.
pub async fn show(command: &str, folder: &Path, sandbox: &SandboxPolicy, before: &str, lane_id: &str) -> Result<Shown> {
    let began = Instant::now();
    if let (false, said) = run_command(command, folder, sandbox).await {
        return Ok(Shown::StillFails(said));
    }
    let most = (began.elapsed() * 10).max(LEAST_WAIT).min(CHECK_TIMEOUT);
    let Some(change) = Change::since(before, folder, lane_id, is_test).await? else { return Ok(Shown::NothingToPutAside) };
    let put_aside = change.put_aside()?;
    let (passed, said) = run_for(most, command, folder, sandbox).await;
    drop(put_aside);
    Ok(match passed {
        true => Shown::PassedBefore,
        false if never_ran(&said) => Shown::NeverRan(said),
        false => Shown::Yes(said),
    })
}

/// Whether a command failed before it came to what it was to try: something in it can't be built or loaded.
fn never_ran(said: &str) -> bool {
    const SAYS_SO: [&str; 24] = [
        "error: could not compile",
        "error[E0",
        "error TS",
        "[build failed]",
        "[setup failed]",
        "COMPILATION ERROR",
        "Compilation failed",
        "cannot find symbol",
        "Cannot find module",
        "ERR_MODULE_NOT_FOUND",
        "does not provide an export named",
        "Failed to resolve import",
        "ModuleNotFoundError: No module named",
        "ImportError: cannot import name",
        "SyntaxError: invalid syntax",
        // The command or the script itself isn't there, which every shell says in its own way.
        "exit code 126",
        "exit code 127",
        ": cannot open ",
        "can't open file",
        "Missing script:",
        "No rule to make target",
        "no test target named",
        "No test files found",
        "No tests found",
    ];
    SAYS_SO.iter().any(|words| said.contains(words))
}

/// How long the same command took with the change and without it, in seconds.
#[derive(Debug, Default)]
pub struct Timed {
    pub with: Vec<f64>,
    pub without: Vec<f64>,
}

#[derive(Debug)]
pub enum Measured {
    Times(Timed),
    /// It has to work on both sides to be compared.
    Fails {
        with_the_change: bool,
        said: String,
    },
    /// Only tests and measurements were changed.
    NothingToPutAside,
    TakesTooLong,
}

/// How long one measurement may take, with all its runs.
pub const LONGEST_MEASUREMENT: Duration = Duration::from_secs(15 * 60);

/// Times `command` with the change since `before` and without it, in turns: a computer gets slower and faster while it
/// works on something else. `prepare` runs each time the files were swapped, and doesn't count. After `most` it is ended.
pub async fn measure(
    command: &str,
    prepare: Option<&str>,
    folder: &Path,
    sandbox: &SandboxPolicy,
    before: &str,
    lane_id: &str,
    most: Duration,
) -> Result<Measured> {
    let measured = tokio::time::timeout(most, both_sides(command, prepare, folder, sandbox, before, lane_id)).await;
    measured.unwrap_or(Ok(Measured::TakesTooLong))
}

async fn both_sides(
    command: &str,
    prepare: Option<&str>,
    folder: &Path,
    sandbox: &SandboxPolicy,
    before: &str,
    lane_id: &str,
) -> Result<Measured> {
    // A measurement can be new too, and is the same on both sides.
    let stays = |path: &str| is_test(path) || path.to_lowercase().contains("bench") || command.contains(path);
    let Some(change) = Change::since(before, folder, lane_id, stays).await? else { return Ok(Measured::NothingToPutAside) };
    in_turns(&mut Commands { command, prepare, folder, sandbox, change: &change, put_aside: None }).await
}

/// What is timed: the project with the change, or as it was before.
trait Sides {
    /// Gets one side ready, and says what failed when that doesn't work.
    async fn switch_to(&mut self, with_the_change: bool) -> Result<Result<(), String>>;
    async fn run(&mut self) -> Result<Duration, String>;
}

struct Commands<'a> {
    command: &'a str,
    prepare: Option<&'a str>,
    folder: &'a Path,
    sandbox: &'a SandboxPolicy,
    change: &'a Change<'a>,
    /// Brings the change back when it goes.
    put_aside: Option<PutAside>,
}

impl Sides for Commands<'_> {
    async fn switch_to(&mut self, with_the_change: bool) -> Result<Result<(), String>> {
        self.put_aside = None;
        if !with_the_change {
            self.put_aside = Some(self.change.put_aside()?);
        }
        Ok(match self.prepare {
            Some(prepare) => time(prepare, self.folder, self.sandbox).await.map(drop),
            None => Ok(()),
        })
    }

    async fn run(&mut self) -> Result<Duration, String> {
        time(self.command, self.folder, self.sandbox).await
    }
}

/// Times both sides in turns, three times at most.
async fn in_turns(sides: &mut impl Sides) -> Result<Measured> {
    const TURNS: usize = 3;
    let mut times = Timed::default();
    for turn in 0..TURNS {
        for with_the_change in [turn % 2 == 0, turn % 2 != 0] {
            let took = match sides.switch_to(with_the_change).await? {
                Ok(()) => several_runs(sides).await,
                Err(said) => Err(said),
            };
            match took {
                Ok(took) if with_the_change => times.with.extend(took),
                Ok(took) => times.without.extend(took),
                Err(said) => return Ok(Measured::Fails { with_the_change, said }),
            }
        }
        // One turn is not enough: something else can have begun on this computer between its two sides.
        if turn > 0 && times.is_obvious() {
            break;
        }
    }
    Ok(Measured::Times(times))
}

/// The first run after a swap never counts, because it fills caches and can build first. Each side runs as often as its own
/// time allows: what takes a second now can have taken minutes before.
async fn several_runs(side: &mut impl Sides) -> Result<Vec<f64>, String> {
    let more = match side.run().await?.as_secs() {
        0..2 => 3,
        2..10 => 2,
        _ => 1,
    };
    let mut took = Vec::new();
    for _ in 0..more {
        took.push(side.run().await?.as_secs_f64());
    }
    Ok(took)
}

/// How long a command takes, or what it said when it failed.
async fn time(command: &str, folder: &Path, sandbox: &SandboxPolicy) -> Result<Duration, String> {
    let began = Instant::now();
    let (passed, said) = run_command(command, folder, sandbox).await;
    if passed { Ok(began.elapsed()) } else { Err(said) }
}

impl Timed {
    /// How much less time it takes, and how much that varies by itself.
    pub fn gain(&self) -> (f64, f64) {
        (middle(&self.without) - middle(&self.with), spread(&self.with).max(spread(&self.without)))
    }

    /// A gain is one when it is more than what comes and goes without any change.
    pub fn is_faster(&self) -> bool {
        let (gain, varies) = self.gain();
        gain > varies
    }

    /// Whether every run with the change took less than half of the quickest one without it. Further turns would only repeat that.
    fn is_obvious(&self) -> bool {
        let (with, without) = (sorted(&self.with), sorted(&self.without));
        with[with.len() - 1] * 2.0 < without[0] && self.is_faster()
    }
}

impl std::fmt::Display for Timed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (without, with, (gain, varies)) = (middle(&self.without), middle(&self.with), self.gain());
        let percent = gain.abs() / without * 100.0;
        let how = match without / with {
            times if times >= 10.0 => format!("{times:.0} times as fast"),
            _ if gain >= 0.0 => format!("{percent:.0}% less time"),
            _ => format!("{percent:.0}% more time"),
        };
        let runs = match (self.without.len(), self.with.len()) {
            (before, now) if before == now => format!("{now} runs each"),
            (before, now) => format!("{before} runs before and {now} now"),
        };
        write!(
            f,
            "{} before, {} now: {how}. It varies by {} from run to run, over {runs}",
            seconds(without),
            seconds(with),
            seconds(varies),
        )
    }
}

fn seconds(time: f64) -> String {
    if time < 1.0 { format!("{:.0} ms", time * 1000.0) } else { format!("{time:.2} s") }
}

fn sorted(times: &[f64]) -> Vec<f64> {
    let mut times = times.to_vec();
    times.sort_by(f64::total_cmp);
    times
}

fn middle(times: &[f64]) -> f64 {
    let times = sorted(times);
    let half = times.len() / 2;
    if times.len().is_multiple_of(2) { (times[half - 1] + times[half]) / 2.0 } else { times[half] }
}

/// From the fastest to the slowest, without one at each end where there are enough: any run can be the unlucky one.
fn spread(times: &[f64]) -> f64 {
    let times = sorted(times);
    let left_out = usize::from(times.len() >= 8);
    times[times.len() - 1 - left_out] - times[left_out]
}

/// Rust keeps tests at the end of the file they test. Those of the change stay while the rest is put aside.
fn keep_tests_in(file: &Path, newer: &str) -> Result<()> {
    const TESTS: &str = "\n#[cfg(test)]\nmod ";
    if let Some((_, tests)) = newer.rsplit_once(TESTS) {
        let older = inside::read_to_string(file)?;
        let code = older.rsplit_once(TESTS).map_or(older.as_str(), |(code, _)| code);
        inside::write(file, format!("{code}{TESTS}{tests}").as_bytes())?;
    }
    Ok(())
}

fn is_test(path: &str) -> bool {
    let path = path.to_lowercase();
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", &path));
    let in_folder = folders.split('/').any(|folder| {
        matches!(folder, "test" | "tests" | "spec" | "specs" | "__tests__" | "e2e" | "testdata" | "fixtures" | "__snapshots__")
    });
    in_folder
        || name.starts_with("test_")
        || [".test.", ".spec.", ".check.", "_test.", "_tests.", "_spec.", "tests.rs"].iter().any(|part| name.contains(part))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_sandbox() -> SandboxPolicy {
        SandboxPolicy::new(nb_core::SandboxMode::Off, "/tmp".into())
    }

    fn git(folder: &Path, args: &[&str]) {
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        assert!(std::process::Command::new("git").args(identity).args(args).current_dir(folder).output().unwrap().status.success());
    }

    /// The command of a helper can put a link in the place of a folder.
    #[cfg(unix)]
    #[test]
    fn nothing_outside_goes_when_a_change_is_put_aside_or_comes_back() {
        let around = std::env::temp_dir().join(nb_core::new_id("nb-aside-links"));
        let (folder, keys) = (around.join("project"), around.join("keys"));
        for made in [&folder, &keys] {
            std::fs::create_dir_all(made).unwrap();
        }
        std::fs::write(keys.join("id"), "KEY-7781").unwrap();
        std::os::unix::fs::symlink(&keys, folder.join("src")).unwrap();
        crate::orchestrator::tests::sandboxed_agent_in(&folder);
        let aside = |deleted: &[&str]| Aside {
            folder: folder.clone(),
            with: String::new(),
            change: Some(TakenAway { changed: Vec::new(), deleted: deleted.iter().map(|path| path.to_string()).collect() }),
        };
        aside(&["src/id"]).bring_back().unwrap();
        assert!(keys.join("id").exists(), "it was not a file of the project");
        let note = notes().join(format!("{}.json", nb_core::new_id("links")));
        let change = Change { aside: aside(&[]), before: "", without: Vec::new(), added: vec!["src/id".into()], note };
        assert!(change.put_aside().is_err() && keys.join("id").exists());
        std::fs::remove_dir_all(around).unwrap();
    }

    #[tokio::test]
    async fn a_fix_counts_when_its_test_fails_without_it() {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-failed-first"));
        std::fs::create_dir_all(folder.join("tests")).unwrap();
        let write = |file: &str, text: &str| std::fs::write(folder.join(file), text).unwrap();
        let read = |file: &str| std::fs::read_to_string(folder.join(file)).unwrap();
        write("limit.txt", "1\n");
        write("old.txt", "old\n");
        git(&folder, &["init", "-q"]);
        git(&folder, &["config", "core.autocrlf", "false"]);
        git(&folder, &["add", "-A"]);
        git(&folder, &["commit", "-qm", "before"]);
        let before = current_tree(&folder, false).await.unwrap();

        write("tests/limit.sh", "test \"$(cat limit.txt)\" = 2 && test -f new.txt && test ! -f old.txt\n");
        assert_eq!(show("true", &folder, &no_sandbox(), &before, "lane").await.unwrap(), Shown::NothingToPutAside);
        assert!(matches!(show("sh tests/limit.sh", &folder, &no_sandbox(), &before, "lane").await.unwrap(), Shown::StillFails(_)));
        write("limit.txt", "2\n");
        write("new.txt", "new\n");
        std::fs::remove_file(folder.join("old.txt")).unwrap();
        assert!(matches!(show("sh tests/limit.sh", &folder, &no_sandbox(), &before, "lane").await.unwrap(), Shown::Yes(_)));
        assert_eq!(show("true", &folder, &no_sandbox(), &before, "lane").await.unwrap(), Shown::PassedBefore);
        let never_ends = show("test -f new.txt || sleep 60", &folder, &no_sandbox(), &before, "lane").await.unwrap();
        assert!(matches!(&never_ends, Shown::Yes(said) if said.starts_with("was still running")), "{never_ends:?}");
        assert!(read("limit.txt") == "2\n" && read("new.txt") == "new\n" && !folder.join("old.txt").exists(), "the fix is back");

        // The helper is stopped, or all of NB Code ends, while the change is put aside.
        let slow = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            show("test -f new.txt || sleep 60", &folder, &no_sandbox(), &before, "lane"),
        )
        .await;
        assert!(slow.is_err() && read("limit.txt") == "2\n" && !folder.join("old.txt").exists());
        let with = current_tree(&folder, true).await.unwrap();
        let change = TakenAway { changed: vec!["limit.txt".into(), "new.txt".into()], deleted: vec!["old.txt".into()] };
        for change in [Some(change), None] {
            // Not where the notes of other tests are.
            let notes = folder.with_extension("notes");
            std::fs::create_dir_all(&notes).unwrap();
            let aside = Aside { folder: folder.clone(), with: with.clone(), change };
            std::fs::write(notes.join("gone.json"), serde_json::to_vec(&aside).unwrap()).unwrap();
            write("limit.txt", "1\n");
            write("old.txt", "old\n");
            std::fs::remove_file(folder.join("new.txt")).unwrap();
            bring_back_from(&notes);
            assert!(read("limit.txt") == "2\n" && read("new.txt") == "new\n" && !folder.join("old.txt").exists());
            assert!(!notes.join("gone.json").exists());
            std::fs::remove_dir(&notes).unwrap();
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[tokio::test]
    async fn what_is_tried_in_a_folder_that_was_lent_does_not_stay() {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-lent"));
        std::fs::create_dir_all(&folder).unwrap();
        git(&folder, &["init", "-q"]);
        git(&folder, &["config", "core.autocrlf", "false"]);
        git(&folder, &["commit", "-qm", "before", "--allow-empty"]);
        std::fs::write(folder.join("work.txt"), "work\n").unwrap();
        let lent = lend(&folder, "lane-lent").await.unwrap();
        let note = notes().join("lane-lent.json");
        assert!(note.exists(), "NB Code can end while it is lent");
        std::fs::write(folder.join("work.txt"), "tried\n").unwrap();
        std::fs::write(folder.join("try.txt"), "1\n").unwrap();
        drop(lent);
        assert!(std::fs::read_to_string(folder.join("work.txt")).unwrap() == "work\n" && !folder.join("try.txt").exists());
        assert!(!note.exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[tokio::test]
    async fn a_project_can_be_a_folder_of_a_repository() {
        let top = std::env::temp_dir().join(nb_core::new_id("nb-failed-first"));
        let project = top.join("apps/web");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("limit.txt"), "1\n").unwrap();
        git(&top, &["init", "-q"]);
        git(&top, &["config", "core.autocrlf", "false"]);
        git(&top, &["add", "-A"]);
        git(&top, &["commit", "-qm", "before"]);
        let before = current_tree(&project, false).await.unwrap();
        std::fs::write(project.join("limit.txt"), "2\n").unwrap();
        std::fs::write(project.join("new.txt"), "new\n").unwrap();
        let shown = show("grep -q 2 limit.txt && test -f new.txt", &project, &no_sandbox(), &before, "lane-in-folder").await.unwrap();
        assert!(matches!(shown, Shown::Yes(_)));
        assert_eq!(std::fs::read_to_string(project.join("limit.txt")).unwrap(), "2\n");
        assert!(project.join("new.txt").exists());
        std::fs::remove_dir_all(&top).unwrap();
    }

    #[tokio::test]
    async fn what_never_ran_shows_nothing() {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-never-ran"));
        std::fs::create_dir_all(folder.join("tests")).unwrap();
        git(&folder, &["init", "-q"]);
        git(&folder, &["config", "core.autocrlf", "false"]);
        git(&folder, &["commit", "-qm", "before", "--allow-empty"]);
        let before = current_tree(&folder, false).await.unwrap();
        std::fs::write(folder.join("price.mjs"), "export const price = () => 1;\n").unwrap();
        let test = "test -f price.mjs || { echo \"Error: Cannot find module './price.mjs'\" >&2; exit 1; }\n";
        std::fs::write(folder.join("tests/price.sh"), test).unwrap();
        let shown = show("sh tests/price.sh", &folder, &no_sandbox(), &before, "lane-never").await.unwrap();
        assert!(matches!(&shown, Shown::NeverRan(said) if said.contains("Cannot find module")), "{shown:?}");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[tokio::test]
    async fn a_command_is_timed_with_the_change_and_without_it() {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-faster"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("wait.txt"), "0.4\n").unwrap();
        git(&folder, &["init", "-q"]);
        git(&folder, &["config", "core.autocrlf", "false"]);
        git(&folder, &["add", "-A"]);
        git(&folder, &["commit", "-qm", "before"]);
        let before = current_tree(&folder, false).await.unwrap();
        std::fs::write(folder.join("bench.sh"), "sleep $(cat made.txt)\n").unwrap();
        let timed = async |most| {
            let most = Duration::from_secs(most);
            measure("sh bench.sh", Some("cp wait.txt made.txt"), &folder, &no_sandbox(), &before, "lane-timed", most).await.unwrap()
        };
        assert!(matches!(timed(600).await, Measured::NothingToPutAside), "the measurement alone makes nothing faster");
        std::fs::write(folder.join("wait.txt"), "0.01\n").unwrap();
        let Measured::Times(times) = timed(600).await else { panic!("both sides work") };
        // How much faster it is, a busy computer can hide. The slow side can't take less than it sleeps.
        assert!(times.with.len() >= 2 && times.without.iter().all(|took| *took >= 0.4), "{times}");
        assert!(matches!(timed(1).await, Measured::TakesTooLong), "nobody waits for hours");
        assert_eq!(std::fs::read_to_string(folder.join("wait.txt")).unwrap(), "0.01\n", "the change is back");
        // Windows can still be ending the command that took too long.
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// What each side is said to take, run after run.
    struct Given<'a> {
        with: &'a [f64],
        without: &'a [f64],
        with_the_change: bool,
    }

    impl Sides for Given<'_> {
        async fn switch_to(&mut self, with_the_change: bool) -> Result<Result<(), String>> {
            self.with_the_change = with_the_change;
            Ok(Ok(()))
        }

        async fn run(&mut self) -> Result<Duration, String> {
            let runs = if self.with_the_change { &mut self.with } else { &mut self.without };
            Ok(Duration::from_secs_f64(*runs.split_off_first().expect("another run")))
        }
    }

    async fn when_it_takes(with: &[f64], without: &[f64]) -> Timed {
        let measured = in_turns(&mut Given { with, without, with_the_change: true }).await;
        let Measured::Times(times) = measured.unwrap() else { panic!("every run works") };
        times
    }

    #[tokio::test]
    async fn the_run_that_builds_first_never_counts() {
        // The change does nothing. It is built when the first turn begins, and has to be built again after each swap.
        let with = [1.0, 1.0, 1.0, 1.0, 12.0, 1.0, 1.0, 1.0, 1.0, 1.0];
        let times = when_it_takes(&with, &[12.0, 1.0, 12.0, 1.0, 12.0, 1.0]).await;
        assert!(!times.is_faster(), "{times}");
        assert_eq!((times.with, times.without), (vec![1.0; 7], vec![1.0; 3]));
    }

    #[tokio::test]
    async fn one_turn_is_never_enough() {
        // Something else begins after the runs with the change, and is over before the next turn.
        let without = [2.3, 2.3, 2.3, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0];
        let times = when_it_takes(&[1.0; 12], &without).await;
        assert!(!times.is_faster(), "{times}");
        // What takes minutes and then hardly anything is told after two.
        let times = when_it_takes(&[0.1; 8], &[73.0; 4]).await;
        assert_eq!((times.with.len(), times.without.len()), (6, 2));
        assert!(times.is_faster());
    }

    #[test]
    fn a_gain_has_to_be_more_than_what_comes_and_goes() {
        let noise = Timed { with: vec![1.0, 1.2, 0.9, 1.1, 1.0, 1.3], without: vec![1.1, 1.3, 1.0, 1.2, 1.1, 1.0] };
        assert!(!noise.is_faster(), "{noise}");
        let gain = Timed { with: vec![0.5, 0.52, 0.51], without: vec![1.0, 1.04, 1.02] };
        assert!(gain.is_faster());
        assert_eq!(gain.to_string(), "1.02 s before, 510 ms now: 50% less time. It varies by 40 ms from run to run, over 3 runs each");
        assert!(!gain.is_obvious(), "half the time can still be luck");
        let much = Timed { with: vec![0.1, 0.12, 0.11], without: vec![73.0, 71.0] };
        assert!(much.is_obvious() && !noise.is_obvious());
        assert_eq!(
            much.to_string(),
            "72.00 s before, 110 ms now: 655 times as fast. It varies by 2.00 s from run to run, over 2 runs before and 3 now"
        );
    }

    #[test]
    fn tests_are_told_from_what_they_test() {
        for test in ["tests/a.py", "src/a.test.ts", "pkg/a_test.go", "crates/x/src/crew_tests.rs", "app/__tests__/a.js", "test_a.py"] {
            assert!(is_test(test), "{test}");
        }
        for code in ["src/latest.ts", "src/contest/a.rs", "attest.py", "src/a.rs"] {
            assert!(!is_test(code), "{code}");
        }
        let file = std::env::temp_dir().join(nb_core::new_id("tests-in-file"));
        std::fs::write(&file, "fn old() {}\n\n#[cfg(test)]\nmod tests { old_ones }\n").unwrap();
        keep_tests_in(&file, "fn new() {}\n\n#[cfg(test)]\nmod tests { new_ones }\n").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "fn old() {}\n\n#[cfg(test)]\nmod tests { new_ones }\n");
        std::fs::remove_file(&file).unwrap();
    }
}
