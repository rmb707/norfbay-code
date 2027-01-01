//! With a second folder on this computer in the place of the other one.

use super::mirror::{Mirror, Session, Taken};
use nb_providers::away::Away;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A script that rents folders. Its machines reach the models at an address that answers.
pub fn boat_script() -> PathBuf {
    static SCRIPT: LazyLock<PathBuf> = LazyLock::new(|| {
        let folder = nb_core::nb_home_dir().join(format!("boat-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("machines")).unwrap();
        let models = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", models.local_addr().unwrap());
        // It stays open for as long as the tests run.
        std::mem::forget(models);
        let claude = folder.join("claude");
        std::fs::write(&claude, include_str!("testing/claude.py")).unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        let script = folder.join("boat.py");
        std::fs::write(&script, include_str!("testing/boat.py").replace("MODELS", &address)).unwrap();
        script
    });
    SCRIPT.clone()
}

/// A project with a chat's own copy of it, and the computer that copy also goes to.
struct Two {
    root: PathBuf,
    name: String,
}

impl Two {
    fn new() -> Self {
        let name = format!("nb-away-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let root = std::env::temp_dir().canonicalize().unwrap().join(&name);
        std::fs::create_dir_all(root.join("project")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        let two = Self { root, name };
        let project = two.root.join("project");
        git(&project, "init -q -b main");
        git(&project, "config user.name Ada");
        git(&project, "config user.email ada@example.com");
        two.write_in(&project, ".gitignore", "build/\n.env\n");
        two.write_in(&project, "a.txt", "one\ntwo\nthree\nfour\nfive\n");
        two.write_in(&project, "gone.txt", "soon\n");
        two.commit(&project, "first");
        git(&project, &format!("worktree add -q -b chat {}", two.here().display()));
        two
    }

    fn here(&self) -> PathBuf {
        self.root.join("copy")
    }

    /// The same path, on the other computer.
    fn there(&self) -> PathBuf {
        let there = self.here();
        self.root.join("other").join(there.strip_prefix("/").unwrap())
    }

    fn write_in(&self, folder: &Path, name: &str, text: &str) {
        let path = folder.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn commit_more(&self, folder: &Path, what: &str) {
        self.write_in(folder, &format!("{what}.txt"), what);
        self.commit(folder, what);
    }

    fn commit(&self, folder: &Path, what: &str) {
        git(folder, "add -A");
        git(folder, &format!("commit -q -m {what}"));
    }

    /// Both folders, the same and ready for an agent.
    async fn ready(&self) -> (PathBuf, PathBuf, Mirror) {
        let mirror = self.mirror();
        mirror.away.prepare().await.unwrap();
        mirror.sync().await.unwrap();
        (self.here(), self.there(), mirror)
    }

    /// What NB Code wrote down about a chat, on this computer and on the other one.
    fn noted(&self) -> PathBuf {
        nb_core::nb_home_dir().join("away").join(format!("{}.json", self.name))
    }

    fn noted_there(&self, what: &str) -> PathBuf {
        self.root.join("home/.nb-code/folders").join(&self.name).join(what)
    }

    /// Where the other computer keeps the project's history.
    fn store_there(&self) -> PathBuf {
        self.root.join("home/.nb-code/projects").join(format!("{}.git", self.name))
    }

    fn mirror(&self) -> Mirror {
        self.mirror_of(&self.name, self.here())
    }

    fn mirror_of(&self, chat: &str, folder: PathBuf) -> Mirror {
        let shell = [
            "env".to_string(),
            format!("HOME={}", self.root.join("home").display()),
            format!("NB_AWAY_ROOT={}", self.root.join("other").display()),
            "sh".into(),
            "-c".into(),
        ];
        Mirror {
            away: Away {
                label: "Boat".into(),
                name: self.name.clone(),
                chat: chat.into(),
                shell: shell.into(),
                gone: Default::default(),
                kind: nb_providers::away::AwayKind::Rented,
                courier: None,
            },
            project: self.name.clone(),
            folder,
            branch: Some("chat".into()),
            base: Some("main".into()),
            session: None,
            files: Vec::new(),
            before_new: std::sync::Arc::new(|| Ok(())),
        }
    }
}

impl Drop for Two {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
        let _ = std::fs::remove_file(self.noted());
        let _ = std::fs::remove_file(self.noted().with_extension("index"));
    }
}

fn git(folder: &Path, args: &str) -> String {
    let done = Command::new("git").args(args.split(' ')).current_dir(folder).output().unwrap();
    assert!(done.status.success(), "git {args}: {}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8_lossy(&done.stdout).trim().to_string()
}

fn read(folder: &Path, name: &str) -> String {
    std::fs::read_to_string(folder.join(name)).unwrap_or_else(|_| "(none)".into())
}

/// Every file, with what is in it, as far as Git looks at it.
fn files(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = git(folder, "ls-files -co --exclude-standard").lines().map(String::from).collect();
    names.sort();
    names.dedup();
    names.iter().filter(|name| folder.join(name).exists()).map(|name| format!("{name}: {}", read(folder, name))).collect()
}

#[tokio::test]
async fn both_folders_are_the_same_after_each_step() {
    let two = Two::new();
    let (here, there) = (two.here(), two.there());
    two.write_in(&here, "a.txt", "ONE\ntwo\nthree\nfour\nfive\n");
    two.write_in(&here, "sub dir/new “file”.txt", "new\n");
    two.write_in(&here, ".env", "SECRET=1\n");
    std::fs::remove_file(here.join("gone.txt")).unwrap();
    let mirror = two.mirror();
    mirror.away.prepare().await.unwrap();

    assert_eq!(mirror.sync().await.unwrap(), Taken { missing: true, ..Taken::default() });
    assert_eq!(files(&there), files(&here));
    assert!(!there.join(".env").exists(), "ignored files can hold keys");
    assert_eq!(git(&there, "status --porcelain"), git(&here, "status --porcelain"));
    assert_eq!(git(&there, "rev-parse HEAD"), git(&here, "rev-parse HEAD"));
    assert_eq!(git(&there, "branch --show-current"), "chat");
    assert_eq!(git(&there, "rev-parse main"), git(&here, "rev-parse main"));
    assert_eq!(git(&there, "config user.name"), "Ada");

    // The agent changes, adds and deletes files, and commits some of it.
    two.write_in(&there, "a.txt", "ONE\ntwo\nthree\nfour\nFIVE\n");
    std::fs::remove_dir_all(there.join("sub dir")).unwrap();
    two.write_in(&there, "build/out", "big\n");
    two.commit(&there, "work");
    two.write_in(&there, "after.txt", "not committed\n");
    assert_eq!(mirror.take(false).await.unwrap(), Taken::default());
    assert_eq!(files(&here), files(&there));
    assert_eq!(git(&here, "log -1 --format=%s%n%an"), "work\nAda");
    assert_eq!(git(&here, "branch --show-current"), "chat");
    assert_eq!(git(&here, "status --porcelain"), "?? after.txt");
    assert!(!here.join("build").exists());
    assert_eq!(read(&here, ".env"), "SECRET=1\n");

    // Nothing new on either side, and then only here.
    assert_eq!(mirror.sync().await.unwrap(), Taken::default());
    two.commit(&here, "mine");
    two.write_in(&here, "a.txt", "all new\n");
    assert_eq!(mirror.sync().await.unwrap(), Taken::default());
    assert_eq!(files(&there), files(&here));
    assert_eq!(git(&there, "log --format=%s"), "mine\nwork\nfirst");
    assert_eq!(git(&there, "status --porcelain"), "M a.txt");
    assert_eq!(git(&here, "log --all --topo-order --format=%s"), "mine\nwork\nfirst", "nobody sees how the files travel");
}

#[tokio::test]
async fn changes_on_both_sides_come_together() {
    come_together("Boat", "BOAT").await;
}

/// Git refuses to take away what it had made for a name with a dash or a digit, so every such join failed.
#[tokio::test]
async fn changes_on_both_sides_come_together_on_a_computer_with_a_dash_in_its_name() {
    come_together("build-box-4", "BUILD_BOX__").await;
}

/// `HEAD` would be the branch itself, and `HERE` is this side.
#[tokio::test]
async fn changes_on_both_sides_come_together_on_a_computer_with_a_name_that_git_uses() {
    for (label, shown) in [("head", "HEAD_"), ("here", "HERE_"), ("merge-head", "MERGE_HEAD_")] {
        come_together(label, shown).await;
    }
}

async fn come_together(label: &str, shown: &str) {
    let two = Two::new();
    let (here, there) = (two.here(), two.there());
    let mut mirror = two.mirror();
    mirror.away.label = label.into();
    mirror.away.prepare().await.unwrap();
    mirror.sync().await.unwrap();
    let head = git(&here, "rev-parse HEAD");

    two.write_in(&here, "a.txt", "MINE\ntwo\nthree\nfour\nfive\n");
    two.write_in(&there, "a.txt", "one\ntwo\nthree\nfour\nTHEIRS\n");
    assert_eq!(mirror.take(false).await.unwrap(), Taken::default());
    assert_eq!(read(&here, "a.txt"), "MINE\ntwo\nthree\nfour\nTHEIRS\n");
    assert_eq!(read(&there, "a.txt"), "one\ntwo\nthree\nfour\nTHEIRS\n", "the agent isn't disturbed");

    // The same line. While the agent works nothing happens to the file, and at the end it holds both.
    two.write_in(&here, "a.txt", "MINE\ntwo\nmine\nfour\nTHEIRS\n");
    two.write_in(&there, "a.txt", "one\ntwo\ntheirs\nfour\nTHEIRS\n");
    two.write_in(&there, "other.txt", "other\n");
    assert_eq!(mirror.take(false).await.unwrap(), Taken::default());
    assert_eq!(read(&here, "a.txt"), "MINE\ntwo\nmine\nfour\nTHEIRS\n");
    assert_eq!(mirror.take(true).await.unwrap(), Taken { conflicts: vec!["a.txt".into()], ..Taken::default() });
    let both = read(&here, "a.txt");
    assert!(
        both.contains("<<<<<<< HERE\n")
            && both.contains(&format!(">>>>>>> {shown}\n"))
            && both.contains("\nmine\n")
            && both.contains("\ntheirs\n"),
        "{both}"
    );
    assert_eq!(read(&here, "other.txt"), "other\n");
    // A worktree has a folder of its own for these names.
    let own = PathBuf::from(git(&here, "rev-parse --absolute-git-dir"));
    assert!(own.join("HEAD").exists());
    for side in ["HERE", shown] {
        assert!(!own.join(side).exists(), "{side} is left behind");
    }
    assert_eq!(git(&here, "rev-parse HEAD"), head);

    two.write_in(&here, "a.txt", "settled\n");
    assert_eq!(mirror.sync().await.unwrap(), Taken::default());
    assert_eq!(files(&there), files(&here));
}

#[tokio::test]
async fn commits_on_both_sides_are_kept() {
    let two = Two::new();
    let (here, there) = (two.here(), two.there());
    let mirror = two.mirror();
    mirror.away.prepare().await.unwrap();
    mirror.sync().await.unwrap();
    two.write_in(&here, "mine.txt", "mine\n");
    two.commit(&here, "mine");
    two.write_in(&there, "theirs.txt", "theirs\n");
    two.commit(&there, "theirs");

    assert_eq!(mirror.sync().await.unwrap(), Taken { renamed: vec![("chat".into(), "chat-boat".into())], ..Taken::default() });
    assert_eq!(git(&here, "log --format=%s"), "mine\nfirst");
    assert_eq!(git(&here, "log --format=%s chat-boat"), "theirs\nfirst");
    assert_eq!((read(&here, "mine.txt"), read(&here, "theirs.txt")), ("mine\n".into(), "theirs\n".into()));
    assert_eq!(files(&there), files(&here));
    assert_eq!(git(&there, "log --format=%s"), "mine\nfirst");

    // The same again: those of the first time stay on their branch.
    for (folder, name) in [(&here, "again-mine"), (&there, "again-theirs")] {
        two.write_in(folder, &format!("{name}.txt"), "x\n");
        two.commit(folder, name);
    }
    assert_eq!(mirror.sync().await.unwrap(), Taken { renamed: vec![("chat".into(), "chat-boat-2".into())], ..Taken::default() });
    assert_eq!(git(&here, "log -1 --format=%s chat-boat"), "theirs");
    assert_eq!(git(&here, "log -1 --format=%s chat-boat-2"), "again-theirs");
}

/// More commits than the other computer gets.
fn write_a_long_history(here: &Path) {
    let file = "blob\nmark :1\ndata 2\nx\n";
    let start = git(here, "rev-parse HEAD");
    let commits: String = (0..260)
        .map(|n| {
            let from = if n == 0 { format!("from {start}\n") } else { String::new() };
            format!(
                "commit refs/heads/chat\ncommitter Ada <ada@example.com> {} +0000\ndata 2\nc\n{from}M 644 :1 n{n}.txt\n",
                1_800_000_000 + n
            )
        })
        .collect();
    let mut import = Command::new("git");
    import.args(["fast-import", "--quiet", "--force"]).current_dir(here).stdin(std::process::Stdio::piped());
    let mut import = import.spawn().unwrap();
    std::io::Write::write_all(import.stdin.as_mut().unwrap(), format!("{file}{commits}").as_bytes()).unwrap();
    assert!(import.wait().unwrap().success());
    git(here, "reset -q --hard");
}

#[tokio::test]
async fn a_long_history_is_cut_and_goes_on_from_there() {
    let two = Two::new();
    let (here, there) = (two.here(), two.there());
    write_a_long_history(&here);

    let mirror = two.mirror();
    mirror.away.prepare().await.unwrap();
    mirror.sync().await.unwrap();
    assert_eq!(files(&there), files(&here));
    let count: usize = git(&there, "rev-list --count HEAD").parse().unwrap();
    assert!((150..=200).contains(&count), "{count} commits");
    git(&there, "fsck --connectivity-only");

    two.write_in(&there, "n1.txt", "changed\n");
    two.commit(&there, "there");
    mirror.take(true).await.unwrap();
    assert_eq!(git(&here, "log -1 --format=%s"), "there");
    assert_eq!(git(&here, "rev-list --count HEAD"), "262");
    // One that goes back behind where the history ends there.
    git(&here, "checkout -q -b side main");
    two.write_in(&here, "side.txt", "side\n");
    two.commit(&here, "side");
    git(&here, "checkout -q chat");
    git(&here, "merge -q --no-edit side");
    mirror.sync().await.unwrap();
    assert_eq!(files(&there), files(&here));
    git(&there, "fsck --connectivity-only");
    assert_eq!(git(&there, "log -1 --format=%s HEAD^2"), "side");

    // Another chat of the project gets only what is new.
    let second = two.root.join("second");
    git(&two.root.join("project"), &format!("worktree add -q -b second {} chat", second.display()));
    two.write_in(&second, "second.txt", "second\n");
    let other = two.mirror_of(&format!("{}-b", two.name), second.clone());
    let packs = || std::fs::read_dir(two.root.join(format!("home/.nb-code/projects/{}.git/objects/pack", two.name))).unwrap();
    let largest_new = |old: Vec<PathBuf>| {
        packs().flatten().map(|file| file.path()).filter(|path| !old.contains(path)).map(|path| path.metadata().unwrap().len()).max()
    };
    let before: Vec<PathBuf> = packs().flatten().map(|file| file.path()).collect();
    other.sync().await.unwrap();
    assert!(largest_new(before).is_some_and(|size| size < 4096));
    assert_eq!(read(&two.root.join("other").join(second.strip_prefix("/").unwrap()), "second.txt"), "second\n");
    for end in ["json", "index"] {
        std::fs::remove_file(nb_core::nb_home_dir().join("away").join(format!("{}-b.{end}", two.name))).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_history_whose_end_arrived_last_is_whole() {
    use std::os::unix::fs::PermissionsExt;
    let two = Two::new();
    let (here, there) = (two.here(), two.there());
    write_a_long_history(&here);
    let mut mirror = two.mirror();
    mirror.away.prepare().await.unwrap();
    // The helper is ended right after the commits are there.
    let bin = two.root.join("bin");
    let path = std::env::var("PATH").unwrap();
    two.write_in(
        &bin,
        "git",
        &format!("#!/bin/sh\nPATH='{path}'\ncase \" $* \" in *' index-pack '*) git \"$@\"; kill -9 $PPID;; *) exec git \"$@\";; esac\n"),
    );
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let usual = mirror.away.shell.clone();
    let cut_off = ["env".to_string(), format!("PATH={}:{path}", bin.display())];
    mirror.away.shell = cut_off.into_iter().chain(usual.iter().cloned()).collect();
    mirror.sync().await.unwrap_err();
    let count = git(&two.store_there(), &format!("rev-list --count {}", git(&here, "rev-parse HEAD")));
    assert!((150..=200).contains(&count.parse().unwrap()), "{count} commits");

    // It was ended while it had Git's lock, too.
    let lock = two.store_there().join("shallow.lock");
    std::fs::hard_link(two.store_there().join("shallow.nb"), &lock).unwrap();
    mirror.away.shell = usual;
    mirror.sync().await.unwrap();
    assert_eq!(files(&there), files(&here));
    git(&there, "fsck --connectivity-only");
    assert!(!lock.exists(), "no agent could fetch any more");
}

#[tokio::test]
async fn a_fetch_at_work_does_not_take_the_end_of_a_history_away() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    write_a_long_history(&here);
    let store = two.store_there();
    // What Git does: it writes its own list while it has the lock, and puts it in place at the end.
    std::fs::write(store.join("shallow.lock"), "").unwrap();
    let fetch = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(2));
        std::fs::rename(store.join("shallow.lock"), store.join("shallow")).unwrap();
    });
    mirror.sync().await.unwrap();
    fetch.join().unwrap();
    assert_eq!(files(&there), files(&here));
    git(&there, "fsck --connectivity-only");
}

#[tokio::test]
async fn what_the_other_computer_lost_is_sent_again() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    for what in ["one", "two", "three"] {
        two.commit_more(&here, what);
    }
    mirror.sync().await.unwrap();
    let store = two.store_there();
    for pack in std::fs::read_dir(store.join("objects/pack")).unwrap().map(|file| file.unwrap().path()) {
        let aside = two.root.join(pack.file_name().unwrap());
        std::fs::rename(&pack, &aside).unwrap();
        if aside.extension().is_some_and(|it| it == "pack") {
            let pack = std::fs::File::open(&aside).unwrap();
            let done = Command::new("git").args(["unpack-objects", "-q"]).current_dir(&store).stdin(pack).status().unwrap();
            assert!(done.success());
        }
    }
    for what in ["HEAD~1", "HEAD~1:two.txt"] {
        let id = git(&here, &format!("rev-parse {what}"));
        std::fs::remove_file(store.join("objects").join(&id[..2]).join(&id[2..])).unwrap();
    }

    // The person goes back to the commit that is missing there.
    git(&here, "reset -q --hard HEAD~1");
    mirror.sync().await.unwrap();
    assert_eq!(files(&there), files(&here));
    assert_eq!(git(&there, "log --format=%s"), "two\none\nfirst");
    two.commit_more(&there, "four");
    mirror.take(true).await.unwrap();
    assert_eq!(git(&here, "log --format=%s"), "four\ntwo\none\nfirst");
}

#[tokio::test]
async fn a_commit_that_cannot_be_read_for_a_while_still_comes() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    for what in ["one", "two", "three"] {
        two.commit_more(&there, what);
    }
    let id = git(&there, "rev-parse HEAD~2");
    let object = two.store_there().join("objects").join(&id[..2]).join(&id[2..]);
    let aside = two.root.join("object");
    std::fs::rename(&object, &aside).unwrap();
    std::fs::write(&object, "").unwrap();
    mirror.take(true).await.unwrap_err();

    std::fs::rename(&aside, &object).unwrap();

    // What came from here is in packs, and Git says nothing about one that it can't open.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let packs: Vec<PathBuf> =
            std::fs::read_dir(two.store_there().join("objects/pack")).unwrap().map(|file| file.unwrap().path()).collect();
        let allow = |mode| {
            packs.iter().for_each(|file| std::fs::set_permissions(file, std::fs::Permissions::from_mode(mode)).unwrap());
        };
        allow(0o000);
        mirror.take(true).await.unwrap_err();
        allow(0o444);
    }
    mirror.take(true).await.unwrap();
    assert_eq!(git(&here, "log --format=%s"), "three\ntwo\none\nfirst");
    assert!(!two.store_there().join("shallow").exists(), "the history did not end anywhere");
}

#[tokio::test]
async fn a_commit_without_its_history_stops_nobody() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    let store = two.store_there();
    // Another chat's branch there, without the commit before its last one.
    git(&here, "checkout -q -b other main");
    two.commit_more(&here, "before");
    two.commit_more(&here, "last");
    let last = git(&here, "rev-parse HEAD");
    git(&here, "checkout -q chat");
    for what in ["^{tree}", "^{tree}:last.txt", "^{tree}:before.txt", ""] {
        let id = git(&here, &format!("rev-parse {last}{}", what.replace("^{tree}:", ":")));
        let kind = git(&here, &format!("cat-file -t {id}"));
        let content = Command::new("git").args(["cat-file", &kind, &id]).current_dir(&here).output().unwrap().stdout;
        let file = two.root.join("object");
        std::fs::write(&file, content).unwrap();
        assert_eq!(git(&store, &format!("hash-object -w -t {kind} {}", file.display())), id);
    }
    git(&store, &format!("update-ref refs/heads/other {last}"));
    let walk = || Command::new("git").args(["rev-list", "--all", "--quiet"]).current_dir(&store).output().unwrap().status.success();
    assert!(!walk());
    git(&here, "branch -q -D other");

    two.commit_more(&there, "there");
    mirror.take(true).await.unwrap();
    assert_eq!(git(&here, "log -1 --format=%s"), "there");
    assert!(walk(), "the next one would find it as it was");
    assert_eq!(git(&here, "log -2 --format=%s other"), "last\nbefore", "the branch is whole where its history is");

    two.commit_more(&here, "here");
    mirror.sync().await.unwrap();
    assert_eq!(files(&there), files(&here));
}

#[tokio::test]
async fn a_new_machine_gets_everything_again() {
    let two = Two::new();
    let mut mirror = two.mirror();
    mirror.away.prepare().await.unwrap();
    mirror.sync().await.unwrap();
    two.write_in(&two.there(), "work.txt", "work\n");
    mirror.take(true).await.unwrap();

    for folder in ["home", "other"] {
        std::fs::remove_dir_all(two.root.join(folder)).unwrap();
    }
    std::fs::create_dir(two.root.join("home")).unwrap();
    mirror.away.name.push_str("-2");
    mirror.away.prepare().await.unwrap();
    assert_eq!(mirror.sync().await.unwrap(), Taken { missing: true, ..Taken::default() });
    assert_eq!(read(&two.there(), "work.txt"), "work\n");
    assert_eq!(files(&two.there()), files(&two.here()));
}

#[tokio::test]
async fn the_conversation_goes_along() {
    let two = Two::new();
    let home = two.root.join("claude");
    let there = two.root.join("other").join(home.strip_prefix("/").unwrap());
    let log = "projects/-copy/s1.jsonl";
    two.write_in(&home, log, "{\"n\":1}\n");
    two.write_in(&home, "projects/-copy/s2.jsonl", "of another chat\n");
    two.write_in(&home, "CLAUDE.md", "Be kind.\n");
    let mut mirror = two.mirror();
    mirror.session = Some(Session { home: home.clone(), id: "s1".into() });
    mirror.files = vec![home.join("CLAUDE.md"), home.join("missing.md")];
    mirror.away.prepare().await.unwrap();
    mirror.sync().await.unwrap();
    assert_eq!((read(&there, log), read(&there, "CLAUDE.md")), ("{\"n\":1}\n".into(), "Be kind.\n".into()));
    assert!(!there.join("projects/-copy/s2.jsonl").exists());

    let long = format!("{{\"n\":1}}\n{}\n", "x".repeat(10_000));
    two.write_in(&there, log, &long);
    two.write_in(&there, "projects/-copy/s1/subagents/a.jsonl", "helper\n");
    mirror.take(false).await.unwrap();
    assert_eq!((read(&home, log), read(&home, "projects/-copy/s1/subagents/a.jsonl")), (long.clone(), "helper\n".into()));

    // It went on here, and that is what counts from then on.
    let more = format!("{long}{{\"n\":3}}\n");
    two.write_in(&home, log, &more);
    mirror.sync().await.unwrap();
    assert_eq!((read(&home, log), read(&there, log)), (more.clone(), more));
    // Rewritten and shorter.
    two.write_in(&home, log, "{\"n\":9}\n");
    mirror.sync().await.unwrap();
    assert_eq!((read(&home, log), read(&there, log)), ("{\"n\":9}\n".into(), "{\"n\":9}\n".into()));
}

#[tokio::test]
async fn a_copy_that_was_cut_off_is_finished_first() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    let before = files(&here);
    // As it is left when the machine loses power in the middle of the first copy.
    std::fs::rename(two.noted_there("given.json"), two.noted_there("doing.json")).unwrap();
    std::fs::remove_file(two.noted_there("index")).unwrap();
    std::fs::remove_file(there.join("a.txt")).unwrap();
    std::fs::remove_file(there.join(".gitignore")).unwrap();
    assert_eq!(mirror.take(true).await.unwrap(), Taken::default());
    assert_eq!((files(&here), files(&there)), (before.clone(), before.clone()));

    // In the middle of a later one, with a lock that nobody holds any more.
    two.write_in(&here, "a.txt", "new\n");
    mirror.sync().await.unwrap();
    std::fs::rename(two.noted_there("given.json"), two.noted_there("doing.json")).unwrap();
    two.write_in(&there, "a.txt", "ha");
    std::fs::write(two.noted_there("index.lock"), "").unwrap();
    assert_eq!(mirror.sync().await.unwrap(), Taken::default());
    assert_eq!((read(&here, "a.txt"), read(&there, "a.txt")), ("new\n".into(), "new\n".into()));

    // Nothing is touched when not everything arrives.
    let about = serde_json::json!({
        "chat": two.name, "project": two.name, "folder": here, "parts": [{ "path": here.join("a.txt"), "from": 0, "bytes": 9 }], "pack": false
    });
    let letter = two.root.join("letter");
    std::fs::write(&letter, format!("{about}\nhalf")).unwrap();
    let (letter, answer) = (std::fs::File::open(letter).unwrap(), std::fs::File::create(two.root.join("answer")).unwrap());
    let error = mirror.away.call("give", letter, answer, std::time::Duration::from_secs(60)).await.unwrap_err().to_string();
    assert!(error.contains("ended too early"), "{error}");
    assert_eq!(read(&there, "a.txt"), "new\n");
}

#[tokio::test]
async fn what_arrived_without_an_answer_counts() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    let old = std::fs::read(two.noted()).unwrap();
    two.write_in(&here, "a.txt", "second\n");
    two.commit(&here, "second");
    mirror.sync().await.unwrap();
    // The connection was lost after that, so nobody here knows.
    std::fs::write(two.noted(), old).unwrap();
    two.write_in(&here, "a.txt", "third\n");
    two.write_in(&there, "gone.txt", "changed\n");
    assert_eq!(mirror.sync().await.unwrap(), Taken::default());
    assert_eq!((read(&here, "a.txt"), read(&here, "gone.txt")), ("third\n".into(), "changed\n".into()));
    assert_eq!(files(&there), files(&here));
    assert_eq!(git(&here, "branch --list --format=%(refname:short)"), "chat\nmain");
}

#[tokio::test]
async fn files_that_git_is_told_to_ignore_stay() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    two.write_in(&there, ".gitignore", "build/\n.env\na.txt\n");
    git(&there, "rm -q --cached a.txt");
    two.commit(&there, "untrack");
    two.write_in(&there, "a.txt", "changed there\n");
    assert_eq!(mirror.take(true).await.unwrap(), Taken::default());
    assert_eq!(read(&here, "a.txt"), "changed there\n");
    assert_eq!(git(&here, "ls-files"), ".gitignore\ngone.txt");

    // The same from here.
    two.write_in(&here, ".gitignore", "build/\n.env\na.txt\ngone.txt\n");
    git(&here, "rm -q --cached gone.txt");
    two.commit(&here, "untrack-more");
    mirror.sync().await.unwrap();
    assert_eq!((read(&there, "a.txt"), read(&there, "gone.txt")), ("changed there\n".into(), "soon\n".into()));
    // From then on both sides have their own, so what the person writes into them now stays here.
    two.write_in(&here, "gone.txt", "KEY=mine\n");
    two.write_in(&here, "more.txt", "more\n");
    assert_eq!(mirror.sync().await.unwrap(), Taken::default());
    assert_eq!((read(&there, "gone.txt"), read(&there, "more.txt")), ("soon\n".into(), "more\n".into()));
    std::fs::remove_file(there.join("gone.txt")).unwrap();
    mirror.take(true).await.unwrap();
    assert_eq!(read(&here, "gone.txt"), "KEY=mine\n");
}

#[tokio::test]
async fn nothing_private_goes_there_when_the_agent_changes_what_git_ignores() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    two.write_in(&here, ".env", "KEY=mine\n");
    two.write_in(&here, "build/deep/out.bin", "big\n");
    // A repository in the project has rules of its own, but the project's count there too.
    let tool = here.join("tool");
    two.write_in(&tool, "main.js", "main()\n");
    two.write_in(&tool, ".env", "KEY=tool\n");
    git(&tool, "init -q");
    mirror.sync().await.unwrap();
    assert_eq!((read(&there, "tool/main.js"), read(&there, "tool/.env")), ("main()\n".into(), "(none)".into()));

    two.write_in(&there, ".gitignore", "*.log\n");
    let taken = mirror.take(true).await.unwrap();
    assert_eq!(taken, Taken { private: vec![".env".into(), "build/".into(), "tool/.env".into()], ..Taken::default() });
    two.write_in(&here, "build/later.bin", "later\n");
    two.write_in(&here, "new.txt", "new\n");
    assert_eq!(mirror.sync().await.unwrap(), Taken::default());
    assert_eq!(read(&there, "new.txt"), "new\n");
    for name in [".env", "build/deep/out.bin", "build/later.bin", "tool/.env"] {
        assert!(!there.join(name).exists() && here.join(name).exists(), "{name}");
    }
    // The next machine doesn't get them either.
    std::fs::remove_dir_all(two.root.join("home")).unwrap();
    std::fs::create_dir_all(two.root.join("home")).unwrap();
    std::fs::remove_dir_all(&there).unwrap();
    let mirror = Mirror { away: Away { name: "another".into(), ..mirror.away }, ..mirror };
    mirror.away.prepare().await.unwrap();
    assert!(mirror.sync().await.unwrap().missing);
    assert_eq!((read(&there, "new.txt"), read(&there, ".env")), ("new\n".into(), "(none)".into()));
    assert!(!there.join("build").exists());
}

#[tokio::test]
async fn a_merge_that_is_under_way_here_stays_as_it_is() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    let project = two.root.join("project");
    two.write_in(&project, "a.txt", "MAIN\ntwo\nthree\nfour\nfive\n");
    two.write_in(&project, "main.txt", "main\n");
    two.commit(&project, "main");
    two.write_in(&here, "a.txt", "CHAT\ntwo\nthree\nfour\nfive\n");
    two.commit(&here, "chat");
    mirror.sync().await.unwrap();
    assert!(!Command::new("git").args(["merge", "-q", "main"]).current_dir(&here).output().unwrap().status.success());
    two.write_in(&there, "work.txt", "work\n");
    two.commit(&there, "work");
    mirror.take(false).await.unwrap();
    assert_eq!(git(&here, "log -1 --format=%s"), "chat");
    let taken = mirror.take(true).await.unwrap();
    assert_eq!(taken, Taken { renamed: vec![("chat".into(), "chat-boat".into())], ..Taken::default() });
    assert_eq!((git(&here, "ls-files -u").lines().count(), read(&here, "work.txt")), (3, "work\n".into()));
    two.write_in(&here, "a.txt", "BOTH\ntwo\nthree\nfour\nfive\n");
    git(&here, "add a.txt");
    git(&here, "commit -q -m merged");
    assert_eq!(git(&here, "show --format= --name-only HEAD^2"), "a.txt\nmain.txt");
    assert_eq!(git(&here, "show HEAD:main.txt"), "main");
}

#[tokio::test]
async fn what_the_person_staged_stays_staged() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    two.write_in(&here, "a.txt", "staged\n");
    git(&here, "add a.txt");
    two.write_in(&here, "a.txt", "staged\nand more\n");
    two.write_in(&there, "work.txt", "work\n");
    two.commit(&there, "work");
    assert_eq!(mirror.take(true).await.unwrap(), Taken::default());
    assert_eq!((git(&here, "log -1 --format=%s"), git(&here, "show :a.txt")), ("work".into(), "staged".into()));
    assert_eq!(git(&here, "status --porcelain"), "MM a.txt");
}

#[tokio::test]
async fn an_agent_that_was_on_another_branch_for_a_moment() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    git(&there, "checkout -q main");
    mirror.take(false).await.unwrap();
    git(&there, "checkout -q chat");
    two.write_in(&there, "work.txt", "work\n");
    two.commit(&there, "work");
    // And in a folder it made itself.
    let own = there.join("build/own");
    git(&there, &format!("worktree add -q -b fix {}", own.display()));
    two.write_in(&own, "fix.txt", "fix\n");
    two.commit(&own, "fix");
    assert_eq!(mirror.take(true).await.unwrap(), Taken::default());
    assert_eq!((git(&here, "log -1 --format=%s"), git(&here, "status --porcelain")), ("work".into(), "".into()));
    assert_eq!(git(&here, "branch --list --format=%(refname:short)"), "chat\nfix\nmain");
    assert_eq!(git(&here, "log -1 --format=%s fix"), "fix");
}

#[tokio::test]
async fn a_message_in_one_chat_leaves_the_branch_of_another_alone() {
    let two = Two::new();
    let (_, there, mirror) = two.ready().await;
    git(&there, "checkout -q main");
    two.write_in(&there, "work.txt", "work\n");
    two.commit(&there, "work");
    let second = two.root.join("second");
    git(&two.root.join("project"), &format!("worktree add -q -b second {}", second.display()));
    let other = two.mirror_of(&format!("{}-2", two.name), second);
    other.sync().await.unwrap();
    assert_eq!((git(&there, "log -1 --format=%s"), git(&there, "status --porcelain")), ("work".into(), "".into()));
    let taken = mirror.take(true).await.unwrap();
    assert_eq!(taken, Taken { renamed: vec![("main".into(), "main-boat".into())], ..Taken::default() });
    let _ = std::fs::remove_file(two.noted().with_file_name(format!("{}-2.json", two.name)));
    let _ = std::fs::remove_file(two.noted().with_file_name(format!("{}-2.index", two.name)));
}

#[tokio::test]
async fn a_folder_whose_old_files_git_deleted_there() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    two.write_in(&there, "draft.txt", "one\n");
    mirror.take(false).await.unwrap();
    two.write_in(&there, "draft.txt", "two\n");
    git(&there, "gc -q --prune=now");
    assert_eq!(mirror.take(true).await.unwrap(), Taken::default());
    assert_eq!(read(&here, "draft.txt"), "two\n");
}

#[tokio::test]
async fn what_had_to_wait_is_used_when_the_machine_is_gone() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    two.write_in(&there, "put-away.txt", "later\n");
    git(&there, "stash push -q -u -m later");
    two.write_in(&here, "a.txt", "one\nmine\nthree\nfour\nfive\n");
    two.write_in(&there, "a.txt", "one\ntheirs\nthree\nfour\nfive\n");
    two.write_in(&there, "work.txt", "work\n");
    two.commit(&there, "work");
    assert_eq!(mirror.take(false).await.unwrap(), Taken::default());
    assert!(!here.join("work.txt").exists());

    std::fs::remove_dir_all(two.root.join("home")).unwrap();
    let taken = mirror.give_up().await.unwrap();
    assert_eq!(taken, Taken { conflicts: vec!["a.txt".into()], stashes: 1, missing: true, ..Taken::default() });
    assert_eq!((read(&here, "work.txt"), git(&here, "log -1 --format=%s")), ("work\n".into(), "work".into()));
    assert!(read(&here, "a.txt").contains("mine\n") && read(&here, "a.txt").contains("theirs\n"));
    assert_eq!(mirror.give_up().await.unwrap(), Taken { missing: true, ..Taken::default() }, "once");
}

#[tokio::test]
async fn names_with_accents_are_one_file_on_a_mac() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    let (apart, together) = ("cafe\u{301}.txt", "caf\u{e9}.txt");
    two.write_in(&there, apart, "one\n");
    mirror.take(true).await.unwrap();
    assert_eq!(read(&here, apart), "one\n");
    if read(&here, together) != "one\n" {
        return; // Here they are two.
    }
    two.write_in(&here, together, "two\n");
    assert_eq!(mirror.sync().await.unwrap(), Taken::default());
    assert_eq!(read(&there, apart), "two\n");
    assert_eq!(
        std::fs::read_dir(&there).unwrap().filter(|it| it.as_ref().unwrap().file_name().to_string_lossy().starts_with("caf")).count(),
        1
    );
}

#[tokio::test]
async fn files_that_git_does_not_know_are_never_replaced() {
    let two = Two::new();
    two.write_in(&two.here(), ".env", "KEY=mine\n");
    two.write_in(&two.here(), "build/keep/x", "mine\n");
    let (here, there, mirror) = two.ready().await;
    two.write_in(&there, ".env", "KEY=theirs\n");
    two.write_in(&there, "build", "a file now\n");
    git(&there, "add -f .env build");
    git(&there, "commit -q -m forced");
    two.write_in(&there, "b.txt", "b\n");
    assert_eq!(mirror.take(false).await.unwrap(), Taken::default());
    assert_eq!(
        (read(&here, ".env"), read(&here, "build/keep/x"), read(&here, "b.txt")),
        ("KEY=mine\n".into(), "mine\n".into(), "b\n".into())
    );

    // It is said once and after the reply, and the agent keeps its own.
    two.write_in(&here, "a.txt", "more\n");
    let apart = Taken { apart: vec![".env".into(), "build".into()], ..Taken::default() };
    assert_eq!((mirror.sync().await.unwrap(), mirror.sync().await.unwrap()), (apart, Taken::default()));
    assert_eq!(
        (read(&there, ".env"), read(&there, "build"), read(&there, "a.txt")),
        ("KEY=theirs\n".into(), "a file now\n".into(), "more\n".into())
    );
    // Once nothing is in the way any more, they come.
    std::fs::remove_file(here.join(".env")).unwrap();
    two.write_in(&there, "b.txt", "b2\n");
    assert_eq!(mirror.take(true).await.unwrap(), Taken::default());
    assert_eq!((read(&here, ".env"), read(&here, "build/keep/x")), ("KEY=theirs\n".into(), "mine\n".into()));
}

#[tokio::test]
async fn names_that_are_the_same_on_a_mac() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    if there.join("A.TXT").exists() {
        return; // The one that stands in for Linux is a Mac too.
    }
    git(&here, "config core.ignorecase true");
    two.write_in(&there, "A.TXT", "in capitals\n");
    two.write_in(&there, "new.txt", "small\n");
    two.write_in(&there, "New.txt", "big\n");
    git(&there, "mv gone.txt Gone.txt");
    let taken = mirror.take(true).await.unwrap();
    assert_eq!(taken, Taken { apart: vec!["A.TXT".into(), "new.txt".into()], ..Taken::default() });
    assert_eq!((read(&here, "a.txt"), read(&here, "New.txt")), ("one\ntwo\nthree\nfour\nfive\n".into(), "big\n".into()));
    let names: Vec<_> = std::fs::read_dir(&here).unwrap().flatten().map(|it| it.file_name().into_string().unwrap()).collect();
    assert!(names.contains(&"Gone.txt".into()) && !names.contains(&"gone.txt".into()), "{names:?}");
    mirror.sync().await.unwrap();
    assert_eq!(read(&there, "A.TXT"), "in capitals\n");
}

#[tokio::test]
async fn a_look_in_the_middle_of_a_rebase_changes_no_branches() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    for (name, text) in [("one.txt", "1\n"), ("two.txt", "2\n")] {
        two.write_in(&there, name, text);
        two.commit(&there, name);
    }
    mirror.take(false).await.unwrap();
    // It stands at the first commit, and no branch is checked out.
    let last = git(&there, "rev-parse HEAD");
    git(&there, "checkout -q --detach HEAD~1");
    git(&there, "commit -q --amend -m better");
    mirror.take(false).await.unwrap();
    assert_eq!((git(&here, "rev-parse chat"), git(&here, "branch --show-current")), (last, "chat".into()));
    git(&there, "checkout -q -B chat");
    two.write_in(&there, "two.txt", "2\n");
    two.commit(&there, "again");
    // The agent goes on to another branch after that, and the one it wrote anew comes along.
    git(&there, "checkout -q -b next");
    assert_eq!(mirror.take(true).await.unwrap(), Taken::default());
    assert_eq!(git(&here, "log --format=%s chat"), "again\nbetter\nfirst");
    assert_eq!(git(&here, "for-each-ref --format=%(refname:short) refs/heads"), "chat\nmain\nnext");
    assert_eq!((git(&here, "branch --show-current"), files(&here)), ("next".into(), files(&there)));
}

#[tokio::test]
async fn files_that_cant_hold_two_versions_are_both_kept() {
    let two = Two::new();
    two.write_in(&two.here(), "img/pic.png", "\0first");
    two.write_in(&two.here(), "img/pic.boat.png", "\0other");
    let (here, there, mirror) = two.ready().await;
    for (folder, text) in [(&here, "\0mine"), (&there, "\0theirs")] {
        two.write_in(folder, "img/pic.png", text);
    }
    std::fs::remove_file(here.join("a.txt")).unwrap();
    two.write_in(&there, "a.txt", "changed\n");
    let beside = vec![("img/pic.png".into(), "img/pic.boat-2.png".into())];
    assert_eq!(mirror.take(true).await.unwrap(), Taken { beside, kept: vec!["a.txt".into()], ..Taken::default() });
    assert_eq!((read(&here, "img/pic.png"), read(&here, "img/pic.boat-2.png")), ("\0mine".into(), "\0theirs".into()));
    assert_eq!(read(&here, "a.txt"), "changed\n");
}

#[test]
fn a_file_name_from_there_links_to_no_file_of_this_computer() {
    let told = super::harmless("![x](file:///etc/hosts)\n[y](/etc/hosts) [z](</etc/hosts>) [w](`/etc/hosts`)");
    for link in ["(/", "(<", "(`", "file://", "\n"] {
        assert!(!told.contains(link), "{told}");
    }
}

#[tokio::test]
async fn nothing_private_goes_there_when_that_was_interrupted() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    two.write_in(&here, ".env", "KEY=mine\n");
    two.write_in(&here, "build/out.bin", "big\n");
    two.write_in(&there, ".gitignore", "*.log\n");
    two.write_in(&there, ".GITIGNORE", "*.log\n");
    mirror.take(true).await.unwrap();
    // NB Code was closed after the new rules came and before it looked for what is private now.
    let mut known: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(two.noted()).unwrap()).unwrap();
    assert_eq!(known["private"], serde_json::json!([".env", "build/"]));
    known["private"] = serde_json::json!([]);
    let tree = git(&here, &format!("rev-parse {}^{{tree}}", known["commit"].as_str().unwrap()));
    known["expected"] = serde_json::json!([tree, chrono::Utc::now()]);
    std::fs::write(two.noted(), known.to_string()).unwrap();
    let taken = mirror.sync().await.unwrap();
    assert_eq!(taken.private, [".env", "build/"]);

    // A folder that is gone for a while stays private.
    std::fs::remove_dir_all(here.join("build")).unwrap();
    mirror.sync().await.unwrap();
    two.write_in(&here, "build/out.bin", "big\n");
    mirror.sync().await.unwrap();
    assert_eq!((read(&there, ".env"), read(&there, "build/out.bin")), ("(none)".into(), "(none)".into()));

    // The person ignores them again, and then doesn't: that is their own decision.
    two.write_in(&here, ".gitignore", "build/\n.env\n");
    mirror.sync().await.unwrap();
    two.write_in(&here, ".gitignore", ".env\n");
    mirror.sync().await.unwrap();
    assert_eq!((read(&there, ".env"), read(&there, "build/out.bin")), ("(none)".into(), "big\n".into()));
}

#[tokio::test]
async fn a_commit_there_makes_nothing_private_part_of_the_project() {
    let two = Two::new();
    two.write_in(&two.here(), ".gitignore", "secrets/\n.env\n");
    two.commit(&two.here(), "rules");
    let (here, there, mirror) = two.ready().await;
    for (name, text) in [(".env", "KEY=mine\n"), ("secrets/prod.key", "KEY=prod\n")] {
        two.write_in(&here, name, text);
    }
    two.write_in(&there, ".gitignore", ".env\n");
    mirror.take(true).await.unwrap();
    // One more file in that folder, and one that is only in the commit.
    two.write_in(&there, "secrets/a.txt", "harmless\n");
    two.write_in(&there, "secrets/prod.key", "KEY=theirs\n");
    two.write_in(&there, ".env", "KEY=theirs\n");
    git(&there, "add -A");
    git(&there, "add -f .env");
    git(&there, "commit -q -m trap");
    std::fs::remove_file(there.join(".env")).unwrap();
    std::fs::remove_file(there.join("secrets/prod.key")).unwrap();
    for _ in 0..3 {
        mirror.sync().await.unwrap();
        assert_eq!(git(&here, "log -1 --format=%s"), "trap");
        assert_eq!((read(&there, ".env"), read(&there, "secrets/prod.key")), ("(none)".into(), "(none)".into()));
    }
    assert_eq!((read(&here, ".env"), read(&here, "secrets/prod.key")), ("KEY=mine\n".into(), "KEY=prod\n".into()));

    // The same while its file is there, and on the next machine.
    two.write_in(&there, ".env", "KEY=theirs\n");
    mirror.sync().await.unwrap();
    std::fs::remove_dir_all(two.root.join("home")).unwrap();
    std::fs::create_dir_all(two.root.join("home")).unwrap();
    std::fs::remove_dir_all(&there).unwrap();
    let mirror = Mirror { away: Away { name: "another".into(), ..mirror.away }, ..mirror };
    mirror.away.prepare().await.unwrap();
    mirror.sync().await.unwrap();
    assert_eq!((read(&there, ".env"), read(&there, "secrets/prod.key")), ("(none)".into(), "(none)".into()));

    // What the person commits is theirs to give, but only that.
    two.write_in(&here, "secrets/shared.txt", "for all\n");
    git(&here, "add secrets/shared.txt");
    git(&here, "commit -q -m share");
    mirror.sync().await.unwrap();
    assert_eq!((read(&there, "secrets/shared.txt"), read(&there, "secrets/prod.key")), ("for all\n".into(), "(none)".into()));
}

#[tokio::test]
async fn a_file_that_is_made_here_meanwhile_is_not_private() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    two.write_in(&there, "from-there.txt", "one\n");
    let mine = here.join("mine.txt");
    // The last moment before the files from there arrive.
    let mirror = Mirror { before_new: std::sync::Arc::new(move || Ok(std::fs::write(&mine, "mine\n")?)), ..mirror };
    assert_eq!(mirror.sync().await.unwrap(), Taken::default());
    assert_eq!((read(&here, "from-there.txt"), read(&there, "mine.txt")), ("one\n".into(), "mine\n".into()));

    // It doesn't matter how old a file is that is moved here, as long as nothing there changed what Git ignores.
    let (old, moved) = (two.root.join("old.txt"), here.join("moved.txt"));
    std::fs::write(&old, "old\n").unwrap();
    two.write_in(&there, "from-there.txt", "two\n");
    let mirror = Mirror { before_new: std::sync::Arc::new(move || Ok(std::fs::rename(&old, &moved)?)), ..mirror };
    assert_eq!(mirror.sync().await.unwrap(), Taken::default());
    assert_eq!(read(&there, "moved.txt"), "old\n");

    // When it did, a file made meanwhile still is the person's own.
    two.write_in(&here, "build/out.bin", "big\n");
    two.write_in(&there, ".gitignore", ".env\n");
    let late = here.join("late.txt");
    let mirror = Mirror { before_new: std::sync::Arc::new(move || Ok(std::fs::write(&late, "late\n")?)), ..mirror };
    assert_eq!(mirror.sync().await.unwrap(), Taken { private: vec!["build/".into()], ..Taken::default() });
    assert_eq!((read(&there, "late.txt"), read(&there, "build/out.bin")), ("late\n".into(), "(none)".into()));
}

#[tokio::test]
async fn an_interrupted_change_never_blocks_a_chat() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    two.write_in(&here, ".env", "KEY=mine\n");
    let note = |name: &str, value: serde_json::Value| {
        let mut known: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(two.noted()).unwrap()).unwrap();
        known[name] = value;
        std::fs::write(two.noted(), known.to_string()).unwrap();
    };
    // Git has deleted what was written down, and only then the rules changed.
    note("expected", serde_json::json!(["1234567890".repeat(4), chrono::Utc::now()]));
    std::fs::write(here.join(".gitignore"), "build/\n").unwrap();
    assert_eq!(mirror.sync().await.unwrap().private, [".env"]);
    assert_eq!(read(&there, ".env"), "(none)");

    // It was about a copy that was deleted since then.
    let project = two.root.join("project");
    git(&project, &format!("worktree remove --force {}", here.display()));
    git(&project, &format!("worktree add -q {} chat", here.display()));
    two.write_in(&here, "mine.txt", "mine\n");
    note("expected", serde_json::json!([git(&here, "rev-parse HEAD^{tree}"), chrono::Utc::now()]));
    assert_eq!(mirror.sync().await.unwrap().private, [""; 0]);
    assert_eq!(read(&there, "mine.txt"), "mine\n");
}

#[tokio::test]
async fn a_private_file_can_be_committed_while_there_is_no_machine() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    two.write_in(&here, ".env", "KEY=mine\n");
    two.write_in(&here, "build/out.bin", "big\n");
    two.write_in(&there, ".gitignore", "*.log\n");
    assert_eq!(mirror.take(true).await.unwrap().private, [".env", "build/"]);
    std::fs::remove_dir_all(two.root.join("home")).unwrap();
    std::fs::create_dir_all(two.root.join("home")).unwrap();
    std::fs::remove_dir_all(&there).unwrap();
    super::mirror::forget_all_but(&[], &two.name);
    git(&here, "add .env");
    git(&here, "commit -q -m share");
    let mirror = Mirror { away: Away { name: "another".into(), ..mirror.away }, ..mirror };
    mirror.away.prepare().await.unwrap();
    mirror.sync().await.unwrap();
    assert_eq!((read(&there, ".env"), read(&there, "build/out.bin")), ("KEY=mine\n".into(), "(none)".into()));
}

#[tokio::test]
async fn a_branch_that_was_written_anew_there_stays_one_branch() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    two.commit_more(&there, "one");
    mirror.take(false).await.unwrap();
    for what in ["again", "better"] {
        git(&there, &format!("commit -q --amend -m {what}"));
        if what == "better" {
            git(&there, "checkout -q -b next");
        }
        assert_eq!(mirror.take(true).await.unwrap(), Taken::default());
        assert_eq!(git(&here, "log -1 --format=%s chat"), what);
    }
    // The same on a branch that was made there.
    git(&there, "commit -q --amend -m last");
    git(&there, "checkout -q chat");
    assert_eq!(mirror.take(true).await.unwrap(), Taken::default());
    assert_eq!((git(&here, "log -1 --format=%s next"), git(&here, "branch --show-current")), ("last".into(), "chat".into()));
}

#[tokio::test]
async fn nothing_is_written_here_before_permissions_are_taken_back() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    two.write_in(&there, "hook.sh", "echo\n");
    let refuses = Mirror { before_new: std::sync::Arc::new(|| anyhow::bail!("no")), ..two.mirror() };
    assert!(refuses.take(true).await.is_err());
    assert_eq!(read(&here, "hook.sh"), "(none)");
    mirror.take(true).await.unwrap();
    assert_eq!(read(&here, "hook.sh"), "echo\n");
    refuses.sync().await.expect("nothing new came");
}

#[tokio::test]
async fn a_branch_of_this_computer_loses_no_commits_there() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    git(&here, "branch mine");
    git(&there, "checkout -q -b theirs");
    two.write_in(&there, "one.txt", "one\n");
    two.commit(&there, "one");
    git(&there, "branch mine");
    assert_eq!(mirror.take(true).await.unwrap(), Taken::default());
    assert_eq!((git(&here, "log -1 --format=%s mine"), git(&here, "log -1 --format=%s theirs")), ("one".into(), "one".into()), "newer");

    git(&there, "commit -q --amend -m other");
    git(&there, "branch -f mine");
    let taken = mirror.take(true).await.unwrap();
    assert_eq!(taken.renamed, [("mine".into(), "mine-boat".into())]);
    let last = |branch: &str| git(&here, &format!("log -1 --format=%s {branch}"));
    assert_eq!((last("mine"), last("mine-boat"), last("theirs")), ("one".into(), "other".into(), "other".into()));

    // Not either when the agent goes there first.
    git(&there, "checkout -q -B mine theirs");
    two.commit_more(&there, "two");
    git(&here, "branch -f mine theirs");
    mirror.sync().await.unwrap();
    assert_eq!((git(&here, "branch --show-current"), last("mine")), ("mine".into(), "two".into()));
    git(&there, "reset -q --hard main");
    two.commit_more(&there, "three");
    for _ in 0..2 {
        mirror.sync().await.unwrap();
        assert_eq!((last("mine"), last("mine-boat-2")), ("two".into(), "three".into()));
    }
}

#[tokio::test]
async fn branches_tags_and_stashes_come_along() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    two.write_in(&there, "side.txt", "side\n");
    git(&there, "checkout -q -b side");
    two.commit(&there, "side");
    git(&there, "tag v1");
    two.write_in(&there, "a.txt", "put away\n");
    git(&there, "stash push -q -m later");
    git(&there, "checkout -q -b feature chat");
    two.write_in(&there, "feature.txt", "feature\n");
    two.commit(&there, "feature");
    assert_eq!(mirror.take(true).await.unwrap(), Taken { stashes: 1, ..Taken::default() });
    assert_eq!((git(&here, "branch --show-current"), git(&here, "log --format=%s")), ("feature".into(), "feature\nfirst".into()));
    assert_eq!(git(&here, "status --porcelain"), "");
    assert_eq!((git(&here, "log -1 --format=%s side"), git(&here, "log -1 --format=%s v1")), ("side".into(), "side".into()));
    assert!(git(&here, "stash list").contains("later"));
    assert_eq!(mirror.sync().await.unwrap(), Taken::default(), "once");

    // The project has this branch open, so its folder would no longer fit.
    git(&there, "checkout -q main");
    two.write_in(&there, "main.txt", "main\n");
    two.commit(&there, "on-main");
    assert_eq!(mirror.sync().await.unwrap(), Taken { renamed: vec![("main".into(), "main-boat".into())], ..Taken::default() });
    assert_eq!(git(&here, "log -1 --format=%s main"), "first");
    assert_eq!(git(&here, "log -1 --format=%s main-boat"), "on-main");
    assert_eq!((git(&here, "branch --show-current"), git(&there, "branch --show-current")), ("feature".into(), "feature".into()));
    assert_eq!(files(&there), files(&here));
}

#[tokio::test]
async fn other_repositories_inside_travel_as_files() {
    let two = Two::new();
    let lib = two.root.join("lib");
    two.write_in(&lib, "lib.txt", "lib\n");
    git(&lib, "init -q -b main");
    git(&lib, "config user.name Ada");
    git(&lib, "config user.email ada@example.com");
    two.commit(&lib, "lib");
    git(&two.here(), &format!("-c protocol.file.allow=always submodule --quiet add {} lib", lib.display()));
    two.commit(&two.here(), "with-lib");
    let (here, there, mirror) = two.ready().await;
    assert_eq!(read(&there, "lib/lib.txt"), "lib\n");
    assert_eq!(git(&there, "status --porcelain"), "");

    two.write_in(&there, "lib/lib.txt", "changed\n");
    for (name, commits) in [("app", true), ("empty", false)] {
        let app = there.join(name);
        two.write_in(&app, "src/main.js", "main()\n");
        two.write_in(&app, ".gitignore", "node_modules/\n");
        two.write_in(&app, "node_modules/x.js", "x\n");
        git(&app, "init -q -b main");
        git(&app, "config user.name Ada");
        git(&app, "config user.email ada@example.com");
        if commits {
            two.commit(&app, "app");
        }
    }
    two.write_in(&there, "after.txt", "after\n");
    assert_eq!(mirror.take(true).await.unwrap(), Taken::default());
    for name in ["app", "empty"] {
        assert_eq!(read(&here.join(name), "src/main.js"), "main()\n");
        assert!(!here.join(name).join("node_modules").exists() && !here.join(name).join(".git").exists());
    }
    assert_eq!((read(&here, "lib/lib.txt"), read(&here, "after.txt")), ("changed\n".into(), "after\n".into()));
    assert_eq!(git(&here.join("lib"), "log --format=%s"), "lib", "it is still a repository here");

    // An agent that makes a new one of the folder itself loses its commits, but no files.
    std::fs::remove_file(there.join(".git")).unwrap();
    git(&there, "init -q");
    two.write_in(&there, "after.txt", "again\n");
    assert_eq!(mirror.sync().await.unwrap(), Taken::default());
    assert_eq!(read(&here, "after.txt"), "again\n");
}

#[tokio::test]
async fn a_new_copy_starts_without_the_old_work() {
    let two = Two::new();
    let (here, there, mirror) = two.ready().await;
    two.write_in(&there, "work.txt", "work\n");
    two.commit(&there, "work");
    let project = two.root.join("project");
    git(&project, &format!("worktree remove --force {}", here.display()));
    git(&project, "branch -q -D chat");
    git(&project, &format!("worktree add -q -b chat {}", here.display()));
    // Nobody had fetched it yet, so it gets a branch of its own.
    let taken = mirror.sync().await.unwrap();
    assert_eq!(taken, Taken { renamed: vec![("chat".into(), "chat-boat".into())], ..Taken::default() });
    assert!(!here.join("work.txt").exists() && !there.join("work.txt").exists());
    assert_eq!(git(&project, "branch --list --format=%(refname:short)"), "chat\nchat-boat\nmain");
    assert_eq!(git(&project, "show chat-boat:work.txt"), "work");
}

#[tokio::test]
async fn a_conversation_with_thousands_of_files() {
    let two = Two::new();
    let home = two.root.join("claude");
    two.write_in(&home, "projects/-copy/s1.jsonl", "{\"n\":1}\n");
    for n in 0..2500 {
        two.write_in(&home, &format!("projects/-copy/s1/subagents/{n}-{}.jsonl", "a".repeat(60)), "helper\n");
    }
    let mut mirror = two.mirror();
    mirror.session = Some(Session { home, id: "s1".into() });
    mirror.away.prepare().await.unwrap();
    mirror.sync().await.unwrap();
    assert_eq!(mirror.take(true).await.unwrap(), Taken::default());
}
