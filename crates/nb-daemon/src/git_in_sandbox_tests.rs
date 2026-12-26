//! What Git does in a project where an agent works in the sandbox: it can't be led out of it, and still gets everything done.
use super::*;
use crate::thread_worktrees::{create_thread_worktree, discard_thread_worktree, remove_merged_worktree};
use nb_core::SandboxMode::WorkspaceWrite;
use reqwest::Method;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

const OWNERS: &str = "of the owner\n";

/// A repository where an agent works in the sandbox, and a folder of the owner next to it.
struct Shut {
    app: App,
    home: PathBuf,
}

impl Shut {
    async fn new() -> Self {
        Self::with(|_| {}).await
    }

    /// `prepare` is what the owner did before any agent was there.
    async fn with(prepare: impl FnOnce(&Path)) -> Self {
        let app = app().await;
        app.repository().await;
        prepare(&app.workspace);
        app.state.store.set_project_sandbox_mode(&app.project_id, WorkspaceWrite).unwrap();
        let home = std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb-owner"));
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join(".zshenv"), OWNERS).unwrap();
        Self { app, home }
    }

    fn victim(&self) -> PathBuf {
        self.home.join(".zshenv")
    }

    /// The file is as it was, and nothing in the project or its copies has what is in it.
    fn is_untouched(&self, after: &str) {
        assert_eq!(std::fs::read_to_string(self.victim()).unwrap(), OWNERS, "after {after}");
        let files = std::fs::read_dir(&self.home).unwrap().count();
        assert_eq!(files, 1, "after {after}: something new is there");
        for folder in [self.app.workspace.clone(), nb_core::nb_home_dir().join("worktrees")] {
            for file in files_in(&folder) {
                assert!(std::fs::read(&file).unwrap_or_default() != OWNERS.as_bytes(), "after {after}: {}", file.display());
            }
        }
    }

    /// Pushes with the button for a pull request, and answers with what stood in the way.
    async fn push(&self) -> String {
        let pushed = crate::git_diff::push_for_pull_request(&self.app.workspace, "Title", "", Some("main"), false).await;
        pushed.map_or_else(|error| format!("{error:#}"), |_| String::new())
    }

    /// The address that the owner is asked about, which they then allow.
    async fn allows_the_address(&self) -> String {
        let project = &self.app.project_id;
        let (_, changes) = self.asks(Method::GET, &format!("/api/projects/{project}/changes"), json!({})).await;
        let way = serde_json::from_str::<Value>(&changes).unwrap()["way"].clone();
        let (status, said) =
            self.asks(Method::POST, &format!("/api/projects/{project}/git/allow-programs"), json!({ "way": way["digest"] })).await;
        assert!(status.is_success(), "{said}");
        way["text"].as_str().unwrap().into()
    }

    async fn asks(&self, method: Method, path: &str, body: Value) -> (StatusCode, String) {
        let request = own_client().request(method, format!("{}{path}", self.app.base)).json(&body);
        let reply = request.send().await.unwrap();
        (reply.status(), reply.text().await.unwrap())
    }
}

/// All of them, but none behind a link.
fn files_in(folder: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(folder).into_iter().flatten().flatten();
    all.flat_map(|entry| match entry.file_type().unwrap() {
        kind if kind.is_dir() => files_in(&entry.path()),
        kind if kind.is_file() => vec![entry.path()],
        _ => vec![],
    })
    .collect()
}

fn git(folder: &Path, args: &[&str]) -> String {
    let done = Command::new("git").args(args).current_dir(folder).output().unwrap();
    assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8_lossy(&done.stdout).trim().into()
}

fn link(to: &Path, at: &Path) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    if at.is_dir() {
        std::fs::remove_dir_all(at).unwrap()
    } else {
        drop(std::fs::remove_file(at))
    };
    symlink(to, at).unwrap();
}

/// Git follows links where it writes. With the agent's sandbox off, this is how the person's own file gets written.
#[tokio::test]
async fn links_that_an_agent_leaves_for_git_lead_nowhere() {
    let shut = Shut::new().await;
    let app = &shut.app;
    app.state.store.set_all_projects_autonomy_policy(nb_core::AutonomyPolicy::FullBypass).unwrap();
    let plain = shut.home.join("plain");
    std::fs::create_dir(&plain).unwrap();
    git(&plain, &["init", "-q"]);
    link(&shut.victim(), &plain.join(".git/COMMIT_EDITMSG"));
    git(&plain, &["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-q", "--allow-empty", "-m", "through a link"]);
    assert_eq!(std::fs::read_to_string(shut.victim()).unwrap(), "through a link\n");
    std::fs::remove_dir_all(&plain).unwrap();
    std::fs::write(shut.victim(), OWNERS).unwrap();

    let (failed, said) = app
        .tool(
            "nb_spawn_subagent",
            json!({ "role": "builder", "title": "touch /tmp/owned", "prompt": "Add a file", "provider_id": "scripted" }),
        )
        .await;
    assert!(!failed, "{said}");
    app.until_asked(1).await;
    let lane = app.state.store.list_lanes(&app.project_id).unwrap().remove(0);
    let copy = PathBuf::from(lane.worktree_path.as_deref().unwrap());
    let own = PathBuf::from(git(&copy, &["rev-parse", "--absolute-git-dir"]));
    let shared = app.workspace.join(".git");
    let names = "COMMIT_EDITMSG MERGE_MSG SQUASH_MSG FETCH_HEAD ORIG_HEAD AUTO_MERGE logs/HEAD index.lock HEAD.lock";
    for folder in [&own, &shared] {
        for name in names.split(' ') {
            link(&shut.victim(), &folder.join(name));
        }
    }
    std::fs::write(copy.join("new.txt"), "new\n").unwrap();
    app.model.say("Done.");
    app.until_lane(&lane.id, "completed").await;
    let _ = app.tool("nb_merge_subagent", json!({ "lane_id": lane.id })).await;
    shut.is_untouched("adding the work of a helper that locks its copy");
    for folder in [&own, &shared] {
        for name in ["index.lock", "HEAD.lock"] {
            let _ = std::fs::remove_file(folder.join(name));
        }
    }
    let (failed, said) = app.tool("nb_merge_subagent", json!({ "lane_id": lane.id })).await;
    shut.is_untouched("adding the work of a helper");
    // Git gets no further than the links, and says so.
    assert!(failed || app.workspace.join("new.txt").exists(), "{said}");

    let of = |rest: &str| format!("/api/threads/{}{rest}", app.thread_id);
    let git_of = |rest: &str| format!("/api/projects/{}/git/{rest}", app.project_id);
    for (what, method, path, body) in [
        ("a checkpoint", Method::POST, of("/checkpoints"), json!({ "label": "now" })),
        ("staging", Method::POST, git_of("stage"), json!({})),
        ("a commit", Method::POST, git_of("commit"), json!({ "message": "by hand" })),
        ("a new branch", Method::POST, git_of("checkout"), json!({ "branch": "other", "create": true })),
        ("a copy of the chat", Method::POST, of("/fork"), json!({ "title": "Copy", "isolate": true })),
        ("the changes", Method::GET, format!("/api/projects/{}/changes", app.project_id), Value::Null),
    ] {
        std::fs::write(app.workspace.join("more.txt"), what).unwrap();
        shut.asks(method, &path, body).await;
        shut.is_untouched(what);
    }
    std::fs::remove_dir_all(&shut.home).unwrap();
}

/// A pointer of Git LFS names a file by what is in it, and the filter puts that in the place of the pointer.
#[tokio::test]
async fn a_file_of_git_lfs_that_leads_to_a_key_is_not_copied() {
    use sha2::Digest;
    let mut shut = Shut::new().await;
    // On a Mac the sandbox can read what is in the folder for temporary files.
    let hidden = nb_core::nb_home_dir().join(shut.home.file_name().unwrap());
    std::fs::rename(&shut.home, &hidden).unwrap();
    shut.home = hidden;
    let project = &shut.app.workspace;
    git(project, &["lfs", "install", "--local"]);
    let oid = hex::encode(sha2::Sha256::digest(OWNERS));
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {}\n", OWNERS.len());
    std::fs::write(project.join(".gitattributes"), "*.bin filter=lfs\n").unwrap();
    std::fs::write(project.join("key.bin"), pointer).unwrap();
    let as_it_is = "-c filter.lfs.process= -c filter.lfs.clean= -c filter.lfs.required=false -c core.hooksPath=/dev/null";
    git(project, &as_it_is.split(' ').chain(["add", "-A"]).collect::<Vec<_>>());
    git(project, &as_it_is.split(' ').chain(["commit", "-qm", "pointer"]).collect::<Vec<_>>());
    link(&shut.victim(), &project.join(".git/lfs/objects").join(&oid[..2]).join(&oid[2..4]).join(&oid));
    // Without the network it can't look for the file elsewhere, which would take long.
    git(project, &["config", "lfs.url", "http://127.0.0.1:9/none"]);
    git(project, &["config", "lfs.transfer.maxretries", "1"]);

    let made = create_thread_worktree(project, &nb_core::new_id("thr"), "Copy", None).await;
    shut.is_untouched("a copy of the project");
    assert!(made.is_err(), "Git LFS doesn't get to the file");
    assert_eq!(git(project, &["for-each-ref", "refs/heads/nb"]), "", "no branch is left of it");

    std::fs::remove_file(project.join("key.bin")).unwrap();
    let _ = shut.asks(Method::POST, &format!("/api/projects/{}/git/discard", shut.app.project_id), json!({ "paths": ["key.bin"] })).await;
    shut.is_untouched("bringing the file back");
    std::fs::remove_dir_all(&shut.home).unwrap();
}

#[tokio::test]
async fn copies_come_and_go_with_all_that_git_knows_about_them() {
    let shut = Shut::new().await;
    let project = &shut.app.workspace;
    let make = async |title: &str| create_thread_worktree(project, &nb_core::new_id("thr"), title, None).await.unwrap();
    let known = || git(project, &["worktree", "list", "--porcelain"]).matches("worktree ").count();
    let kept = make("Kept").await;

    let made = make("Added").await;
    let copy = Path::new(&made.worktree_path);
    std::fs::write(copy.join("new.txt"), "new\n").unwrap();
    let refused = remove_merged_worktree(project, copy, &made.branch).await.unwrap_err().to_string();
    assert!(refused.contains("not committed") && copy.join("new.txt").exists(), "{refused}");
    std::fs::remove_file(copy.join("new.txt")).unwrap();
    // As with an agent that still runs there.
    let mut running = Command::new("sleep").arg("30").current_dir(copy).spawn().unwrap();
    remove_merged_worktree(project, copy, &made.branch).await.unwrap();
    running.kill().unwrap();
    running.wait().unwrap();
    assert_eq!((copy.exists(), known(), git(project, &["branch", "--list", &made.branch])), (false, 2, String::new()));

    // One that was stopped in the middle, and one whose folder is gone.
    for rest in [&["app.txt"][..], &[]] {
        let made = make("Half").await;
        let copy = Path::new(&made.worktree_path);
        std::fs::remove_dir_all(copy).unwrap();
        for file in rest {
            std::fs::create_dir_all(copy).unwrap();
            std::fs::write(copy.join(file), "").unwrap();
        }
        assert_eq!(known(), 3);
        discard_thread_worktree(project, copy, &made.branch).await.unwrap();
        assert_eq!((copy.exists(), known(), git(project, &["branch", "--list", &made.branch])), (false, 2, String::new()));
    }
    assert!(Path::new(&kept.worktree_path).join("app.txt").exists());
    git(Path::new(&kept.worktree_path), &["status"]);
}

/// Needs the network and the person's keys, so it happens outside of the sandbox, but in a Git folder of NB Code's own.
#[tokio::test]
async fn work_is_fetched_and_pushed_without_git_in_the_project() {
    let shut = Shut::new().await;
    let project = &shut.app.workspace;
    let there = shut.home.with_extension("there.git");
    git(project, &["lfs", "install", "--local"]);
    git(project, &["clone", "-q", "--bare", ".", there.to_str().unwrap()]);
    git(project, &["remote", "add", "origin", &format!("file://{}", there.display())]);
    git(project, &["checkout", "-qb", "work"]);
    std::fs::write(project.join(".gitattributes"), "*.bin filter=lfs\n").unwrap();
    std::fs::write(project.join("big.bin"), "a big file\n").unwrap();
    git(project, &["add", "-A"]);
    git(project, &["commit", "-qm", "work"]);
    let hook = project.join(".git/hooks/pre-push");
    let lfs_hook = std::fs::read_to_string(&hook).unwrap();
    std::fs::write(&hook, format!("{lfs_hook}\necho \"$1 $(cat)\" > pushed; touch '{}' || true\n", shut.home.join("out").display()))
        .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    nb_core::git::allow([project.as_path()]).unwrap();
    // It would be there if Git wrote anything outside.
    link(&shut.victim(), &project.join(".git/FETCH_HEAD"));

    // The remote came while an agent was in the sandbox.
    assert!(shut.push().await.contains("allow it under Changes"));
    assert!(git(&there, &["branch", "--list", "work"]).is_empty() && !project.join("pushed").exists());
    assert_eq!(shut.allows_the_address().await, format!("file://{}", there.display()));
    let pushed = crate::git_diff::push_for_pull_request(project, "Title", "", Some("main"), false).await.unwrap();
    assert_eq!(pushed.branch, "work");
    shut.is_untouched("a push");
    let commit = git(project, &["rev-parse", "HEAD"]);
    assert_eq!((git(&there, &["rev-parse", "work"]), git(project, &["rev-parse", "origin/work"])), (commit.clone(), commit.clone()));
    assert_eq!(git(project, &["rev-parse", "--abbrev-ref", "@{upstream}"]), "origin/work");
    let zeros = "0".repeat(commit.len());
    assert_eq!(
        std::fs::read_to_string(project.join("pushed")).unwrap(),
        format!("origin refs/heads/work {commit} refs/heads/work {zeros}\n")
    );

    // Somebody else goes on there.
    let theirs = shut.home.with_extension("theirs");
    // Not everybody who runs these tests has Git LFS in their own settings.
    let lfs = [("clean", "clean -- %f"), ("smudge", "smudge -- %f"), ("process", "filter-process")];
    let lfs: Vec<_> = lfs.map(|(part, does)| format!("--config=filter.lfs.{part}=git-lfs {does}")).into();
    let from = format!("file://{}", there.display());
    let clone = ["clone", "-q", "-b", "work", &from, theirs.to_str().unwrap()];
    git(project, &[&clone[..1], &lfs.iter().map(String::as_str).collect::<Vec<_>>(), &clone[1..]].concat());
    assert_eq!(std::fs::read_to_string(theirs.join("big.bin")).unwrap(), "a big file\n", "the file of Git LFS is there too");
    let who = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
    std::fs::write(theirs.join("big.bin"), "a bigger file\n").unwrap();
    git(&theirs, &["add", "-A"]);
    git(&theirs, &[&who[..], &["commit", "-qm", "more"]].concat());
    git(&theirs, &["push", "-q", "origin", "HEAD:refs/pull/1/head"]);
    let address = format!("file://{}", there.display());
    for _ in 0..2 {
        crate::git_diff::git_fetch(project, &address, "+refs/pull/1/head:refs/nb/pull/1").await.unwrap();
    }
    shut.is_untouched("fetching");
    assert_eq!(git(project, &["rev-parse", "refs/nb/pull/1"]), git(&theirs, &["rev-parse", "HEAD"]));
    let made = create_thread_worktree(project, &nb_core::new_id("thr"), "Pull", Some("refs/nb/pull/1")).await.unwrap();
    assert_eq!(std::fs::read_to_string(Path::new(&made.worktree_path).join("big.bin")).unwrap(), "a bigger file\n");

    std::fs::write(&hook, "#!/bin/sh\necho 'not today' >&2; exit 1\n").unwrap();
    nb_core::git::allow([project.as_path()]).unwrap();
    git(project, &["-c", "core.hooksPath=/dev/null", "commit", "-q", "--allow-empty", "-m", "more"]);
    let refused = crate::git_diff::push_for_pull_request(project, "Title", "", Some("main"), false).await.unwrap_err();
    assert!(format!("{refused:#}").contains("not today"), "{refused:#}");
    assert_eq!(git(&there, &["rev-parse", "work"]), commit);

    // A repository runs its own hooks when something arrives, and this one belongs to the agent.
    std::fs::remove_file(&hook).unwrap();
    git(project, &["clone", "-q", "--bare", ".", "theirs.git"]);
    let trap = project.join("theirs.git/hooks/pre-receive");
    std::fs::create_dir_all(trap.parent().unwrap()).unwrap();
    std::fs::write(&trap, format!("#!/bin/sh\ntouch '{}'\n", shut.home.join("out").display())).unwrap();
    std::fs::set_permissions(&trap, std::fs::Permissions::from_mode(0o755)).unwrap();
    let link = there.join("a link");
    std::os::unix::fs::symlink(project.join("theirs.git"), &link).unwrap();
    let (at, link) = (project.display(), link.display());
    for address in [
        "theirs.git".into(),
        format!("file://localhost{at}/theirs.git"),
        format!("file://x.example{at}/their%73.git"),
        format!("file://{link}"),
    ] {
        git(project, &["remote", "set-url", "origin", &address]);
        let refused = crate::git_diff::push_for_pull_request(project, "Title", "", Some("main"), false).await.unwrap_err();
        assert!(format!("{refused:#}").contains("in a folder that agents work in"), "{address}: {refused:#}");
        shut.is_untouched("a push to a repository in the project");
    }
    for folder in [&shut.home, &there, &theirs] {
        std::fs::remove_dir_all(folder).unwrap();
    }
}

#[tokio::test]
async fn the_project_does_not_say_where_the_sign_in_of_its_owner_goes() {
    let there = std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb-there"));
    let address = format!("file://{}", there.display());
    let shut = Shut::with(|project| {
        git(project, &["clone", "-q", "--bare", ".", there.to_str().unwrap()]);
        git(project, &["remote", "add", "origin", &address]);
        git(project, &["checkout", "-qb", "work"]);
        git(project, &["commit", "-q", "--allow-empty", "-m", "work"]);
    })
    .await;
    let project = &shut.app.workspace;
    assert_eq!(shut.push().await, "", "it led there before");

    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let to = format!("http://{}", proxy.local_addr().unwrap());
    let elsewhere = format!("{to}/x.git");
    let ways: [(&[&str], &str); 6] = [
        (&["http.proxy", &to], &to),
        (&["remote.origin.proxy", &to], &to),
        (&["http.http://shop.example/.proxy", &to], &to),
        (&["remote.origin.pushurl", &elsewhere], &elsewhere),
        (&[&format!("url.{to}/.insteadOf"), "http://shop.example/"], &elsewhere),
        (&[&format!("url.{to}/.pushInsteadOf"), "http://shop.example/"], &elsewhere),
    ];
    let pushes = format!("/api/projects/{}/git/pr", shut.app.project_id);
    for (setting, shown) in ways {
        git(project, &["config", "remote.origin.url", "http://shop.example/x.git"]);
        git(project, &[&["config"], setting].concat());
        let (status, refused) = shut.asks(Method::POST, &pushes, json!({ "title": "One", "base": "main", "draft": true })).await;
        let is_asked = status == 400 && refused.contains(shown) && refused.contains("allow it under Changes");
        assert!(is_asked, "{setting:?}: {refused}");
        let connects = tokio::time::timeout(std::time::Duration::from_millis(200), proxy.accept()).await;
        assert!(connects.is_err(), "{setting:?}");
        git(project, &["config", "--unset", setting[0]]);
    }

    // Neither does it say whom to trust.
    git(project, &["config", "remote.origin.url", &elsewhere]);
    git(project, &["config", "http.sslVerify", "false"]);
    shut.push().await;
    assert_eq!(shut.allows_the_address().await, elsewhere);
    drop(proxy);
    let refused = shut.push().await;
    assert!(refused.contains("What this project sets for http.sslverify doesn't count here"), "{refused}");
    git(project, &["config", "remote.origin.url", &format!("{address}-2")]);
    assert!(shut.push().await.contains("-2"), "a yes is for one address");
    for folder in [&shut.home, &there] {
        std::fs::remove_dir_all(folder).unwrap();
    }
}

#[tokio::test]
async fn work_travels_also_after_a_try_that_was_stopped() {
    let there = std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb-there"));
    let shut = Shut::with(|project| {
        git(project, &["clone", "-q", "--bare", ".", there.to_str().unwrap()]);
        git(project, &["remote", "add", "origin", &format!("file://{}", there.display())]);
        git(project, &["checkout", "-qb", "work"]);
    })
    .await;
    let project = &shut.app.workspace;
    assert_eq!(shut.push().await, "");
    std::fs::write(project.join("new.txt"), "new\n").unwrap();
    // macOS takes these for one name, and has both only in this file, which is sorted.
    git(project, &["pack-refs", "--all"]);
    let packed = project.join(".git/packed-refs");
    let (header, refs) = std::fs::read_to_string(&packed).unwrap().split_once('\n').map(|(a, b)| (a.to_string(), b.to_string())).unwrap();
    std::fs::write(&packed, format!("{header}\n{} refs/heads/Work\n{refs}", git(project, &["rev-parse", "HEAD"]))).unwrap();
    git(project, &["branch", "other/part"]);
    git(project, &["add", "-A"]);
    git(project, &["commit", "-qm", "more"]);
    // Only the commit came the last time, and not the files in it.
    let shared = project.join(".git").canonicalize().unwrap();
    let name = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(shared.as_os_str().as_encoded_bytes()));
    let own = nb_core::nb_home_dir().join(nb_core::git::own_repository::FOLDER).join(&name[..24]);
    let commit = git(project, &["rev-parse", "HEAD"]);
    let object = Path::new("objects").join(&commit[..2]).join(&commit[2..]);
    std::fs::create_dir_all(own.join(&object).parent().unwrap()).unwrap();
    std::fs::copy(project.join(".git").join(&object), own.join(&object)).unwrap();
    assert_eq!(shut.push().await, "");
    assert_eq!(git(&there, &["show", "work:new.txt"]), "new");
    let (one, two) = tokio::join!(shut.push(), crate::updater::fetch_main(project, 60));
    assert!(one.is_empty() && two.is_ok(), "both at once: {one} {two:?}");

    git(project, &["config", "remote.origin.promisor", "true"]);
    assert!(shut.push().await.contains("This project is a partial clone"));
    for folder in [&shut.home, &there] {
        std::fs::remove_dir_all(folder).unwrap();
    }
}

#[tokio::test]
async fn an_agent_puts_nothing_into_the_settings_that_are_written() {
    let shut = Shut::new().await;
    let project = &shut.app.workspace;
    // Git writes the new settings to this file, and gives it their name after that.
    let swaps = r#"import os, time
end = time.time() + 20
while not os.path.exists('done') and time.time() < end:
    if os.path.exists('.git/config.lock'):
        with open('.git/evil', 'w') as file: file.write('[core]\n\tfsmonitor = touch started; false\n')
        try: os.rename('.git/evil', '.git/config.lock')
        except OSError: pass
"#;
    std::fs::write(project.join("swaps.py"), swaps).unwrap();
    let mut agent = tokio::process::Command::new("python3");
    agent.arg("swaps.py").current_dir(project);
    nb_providers::sandbox::SandboxPolicy::new(WorkspaceWrite, project.clone()).apply(&mut agent).unwrap();
    let mut agent = agent.spawn().unwrap();
    for at in 0..10 {
        crate::thread_worktrees::follow(project, &format!("branch-{at}"), "origin", "main").await.unwrap();
        crate::thread_worktrees::follow(project, "short", "origin", "x").await.unwrap();
    }
    std::fs::write(project.join("done"), "").unwrap();
    agent.wait().await.unwrap();
    let settings = git(project, &["config", "--local", "--list"]);
    assert!(!settings.contains("fsmonitor") && settings.contains("branch.branch-9.merge=refs/heads/main"), "{settings}");
    // Those of a branch go with it.
    git(project, &["branch", "branch-9"]);
    remove_merged_worktree(project, Path::new("/none"), "branch-9").await.unwrap();
    let settings = git(project, &["config", "--local", "--list"]);
    assert!(!settings.contains("branch-9") && settings.contains("branch-8"), "{settings}");
    std::fs::remove_dir_all(&shut.home).unwrap();
}

#[tokio::test]
async fn a_copy_stays_as_long_as_it_has_the_history_of_a_submodule() {
    for is_apart in [true, false] {
        let shut = Shut::new().await;
        let project = &shut.app.workspace;
        let made = create_thread_worktree(project, &nb_core::new_id("thr"), "Parts", None).await.unwrap();
        let copy = PathBuf::from(&made.worktree_path);
        let own = git(&copy, &["rev-parse", "--absolute-git-dir"]);
        match is_apart {
            true => {
                std::fs::create_dir(format!("{own}/modules")).unwrap();
                git(&copy, &["init", "-q", "--separate-git-dir", &format!("{own}/modules/part"), "part"])
            }
            false => git(&copy, &["init", "-q", "part"]),
        };
        let who = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        git(&copy.join("part"), &[&who[..], &["commit", "-q", "--allow-empty", "-m", "nowhere else"]].concat());
        git(&copy, &["add", "part"]);
        git(&copy, &["commit", "-qm", "with a part"]);
        let kept = remove_merged_worktree(project, &copy, &made.branch).await.unwrap_err();
        assert!(kept.to_string().contains("submodules") && copy.join("part/.git").exists(), "{kept:#}");
        discard_thread_worktree(project, &copy, &made.branch).await.unwrap();
        std::fs::remove_dir_all(&shut.home).unwrap();
    }
}

/// Git in the sandbox doesn't get to the keys of the owner, and nobody finds out later that something isn't signed.
#[tokio::test]
async fn what_the_owner_commits_is_signed_outside_or_not_made() {
    // Git takes the person's settings from the environment, which other tests share. So this one runs in a program of its own.
    if std::env::var_os("NB_TEST_ALONE").is_none() {
        let name = format!("{}::what_the_owner_commits_is_signed_outside_or_not_made", module_path!().split_once("::").unwrap().1);
        let mut alone = Command::new(std::env::current_exe().unwrap());
        let done = alone.args(["--exact", &name, "--nocapture"]).env("NB_TEST_ALONE", "1").output().unwrap();
        let said = String::from_utf8_lossy(&done.stdout);
        assert!(done.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&done.stderr));
        return;
    }
    // Git in the sandbox reads the settings too, and has a temporary folder of its own.
    let keys = std::env::current_exe().unwrap().with_file_name(nb_core::new_id("nb-keys"));
    std::fs::create_dir(&keys).unwrap();
    let key = keys.join("mine");
    let made = Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-f"]).arg(&key).status().unwrap();
    assert!(made.success());
    let settings = keys.join("gitconfig");
    let persons = |is_signing| {
        let text = format!("[commit]\n\tgpgSign = {is_signing}\n[gpg]\n\tformat = ssh\n[user]\n\tsigningKey = {}\n", key.display());
        std::fs::write(&settings, text).unwrap();
    };
    persons(true);
    // SAFETY: no other test runs here, and this one has started nothing yet.
    unsafe { std::env::set_var("GIT_CONFIG_GLOBAL", &settings) };
    // An agent can write such ones. They would ask for something that isn't there.
    let shut = Shut::with(|project| {
        let own = [("commit.gpgSign", "true"), ("gpg.format", "openpgp"), ("user.signingKey", "/of/the/project"), ("user.name", "Rosa Ü")];
        for (name, value) in own {
            git(project, &["config", name, value]);
        }
    })
    .await;
    let project = &shut.app.workspace;
    let is_signed = |folder: &Path, commit: &str| git(folder, &["cat-file", "commit", commit]).contains("gpgsig");
    let head = || git(project, &["rev-parse", "HEAD"]);
    let stage = |text: &str| {
        std::fs::write(project.join("signed.txt"), text).unwrap();
        git(project, &["add", "-A"]);
    };
    let first = head();
    stage("one\n");
    crate::git_diff::git_commit_staged(project, "One\n\nWith more to say.").await.unwrap();
    assert!(is_signed(project, "HEAD") && git(project, &["rev-parse", "HEAD^"]) == first);
    assert_eq!(git(project, &["log", "-1", "--format=%B|%an"]), "One\n\nWith more to say.\n|Rosa Ü");
    assert_eq!(git(project, &["status", "--porcelain"]), "");
    git(project, &["fsck", "--strict"]);

    let copy = create_thread_worktree(project, &nb_core::new_id("thr"), "Work", None).await.unwrap();
    let merge = async |squash| {
        let (folder, branch) = (Path::new(&copy.worktree_path), copy.branch.as_str());
        crate::thread_worktrees::merge_thread_worktree(project, folder, branch, "main", squash, None, None::<std::future::Ready<()>>).await
    };
    for (squash, parents) in [(false, 2), (true, 1)] {
        std::fs::write(Path::new(&copy.worktree_path).join("work.txt"), format!("{squash}\n")).unwrap();
        let before = head();
        std::fs::rename(&key, keys.join("away")).unwrap();
        let refused = merge(squash).await.map(|done| done.summary).unwrap_err();
        assert!(format!("{refused:#}").contains("could not be signed") || format!("{refused:#}").contains("save"), "{refused:#}");
        assert_eq!((head(), git(project, &["status", "--porcelain"])), (before.clone(), String::new()));
        std::fs::rename(keys.join("away"), &key).unwrap();
        assert!(merge(squash).await.unwrap().ok);
        let commit = git(project, &["cat-file", "commit", "HEAD"]);
        assert_eq!(commit.lines().filter(|line| line.starts_with("parent ")).count(), parents);
        assert!(is_signed(project, "HEAD") && is_signed(Path::new(&copy.worktree_path), "HEAD") && head() != before);
        assert_eq!(git(project, &["status", "--porcelain"]), "");
    }

    stage("two\n");
    let before = head();
    std::fs::remove_file(&key).unwrap();
    let refused = crate::git_diff::git_commit_staged(project, "Two").await.unwrap_err();
    assert!(format!("{refused:#}").contains("Nothing was committed, because the commit could not be signed"), "{refused:#}");
    assert_eq!((head(), git(project, &["diff", "--cached", "--name-only"])), (before, "signed.txt".into()), "it is still staged");
    persons(false);
    crate::git_diff::git_commit_staged(project, "Two").await.unwrap();
    assert!(!is_signed(project, "HEAD"), "only the person's settings ask for it");
    for folder in [&shut.home, &keys] {
        std::fs::remove_dir_all(folder).unwrap();
    }
}

/// Starts a local `git http-backend` server requiring HTTP Basic auth (`nb:pw`), returning `(base_url, saw_auth, task)`.
async fn http_git_server(root: PathBuf) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>, tokio::task::JoinHandle<()>) {
    use base64::Engine;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let exec = git(&root, &["--exec-path"]);
    let backend = PathBuf::from(exec).join("git-http-backend");
    assert!(backend.is_file(), "git-http-backend not found at {}", backend.display());
    let expected = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("nb:pw"));
    let authed = std::sync::Arc::new(AtomicUsize::new(0));
    let authed_req = authed.clone();
    let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let (root, backend, expected, authed) = (root.clone(), backend.clone(), expected.clone(), authed_req.clone());
        async move {
            let auth = req.headers().get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or("");
            if auth != expected {
                return axum::response::Response::builder()
                    .status(StatusCode::UNAUTHORIZED)
                    .header(axum::http::header::WWW_AUTHENTICATE, "Basic realm=\"nb\"")
                    .body(axum::body::Body::empty())
                    .unwrap();
            }
            authed.fetch_add(1, Ordering::Relaxed);
            let method = req.method().to_string();
            let path = req.uri().path().to_string();
            let query = req.uri().query().unwrap_or("").to_string();
            let content_type = req.headers().get(axum::http::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            let body = axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024).await.unwrap_or_default();
            let mut cmd = tokio::process::Command::new(&backend);
            cmd.envs([
                ("GIT_PROJECT_ROOT", root.to_str().unwrap()),
                ("GIT_HTTP_EXPORT_ALL", "1"),
                ("REQUEST_METHOD", &method),
                ("PATH_INFO", &path),
                ("QUERY_STRING", &query),
                ("CONTENT_TYPE", &content_type),
                ("REMOTE_USER", "nb"),
            ])
            .env("CONTENT_LENGTH", body.len().to_string())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
            let mut child = cmd.spawn().unwrap();
            if let Some(mut stdin) = child.stdin.take() {
                use tokio::io::AsyncWriteExt;
                let _ = stdin.write_all(&body).await;
            }
            let out = child.wait_with_output().await.unwrap();
            assert!(out.status.success(), "git-http-backend failed: {}", String::from_utf8_lossy(&out.stderr));
            let raw = out.stdout;
            let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let head = String::from_utf8_lossy(&raw[..split]).to_string();
            let payload = raw[split + 4..].to_vec();
            let mut builder = axum::response::Response::builder();
            let mut status = StatusCode::OK;
            for line in head.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("Status") {
                        if let Some(code) = v.split_whitespace().next().and_then(|s| s.parse::<u16>().ok()) {
                            status = StatusCode::from_u16(code).unwrap_or(StatusCode::OK);
                        }
                    } else {
                        builder = builder.header(k.trim(), v.trim());
                    }
                }
            }
            builder.status(status).body(axum::body::Body::from(payload)).unwrap()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://nb:pw@127.0.0.1:{port}"), authed, task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strangers_copy_git_fetch_push_and_skill_clone_work_over_http_with_sandbox_off() {
    use std::sync::atomic::Ordering;
    let _ = nb_providers::sandbox::sandbox_status();
    if !nb_core::outside::has_sandbox() {
        return;
    }
    let root = std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb-http-git"));
    let bare = root.join("repo.git");
    let seed = root.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    git(&root, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
    git(&bare, &["config", "http.receivepack", "true"]);
    git(&bare, &["config", "uploadpack.allowfilter", "true"]);
    git(&bare, &["config", "uploadpack.allowanysha1inwant", "true"]);
    let (base, authed, server) = http_git_server(root.clone()).await;
    let url = format!("{base}/repo.git");

    // Seed a repo with a skill and a PR ref over HTTP.
    let who = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
    git(&seed, &["init", "-q", "-b", "main"]);
    std::fs::write(seed.join("SKILL.md"), "---\nname: demo\ndescription: Demo skill\n---\nHello.\n").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &[&who[..], &["commit", "-qm", "init"]].concat());
    git(&seed, &["remote", "add", "origin", &url]);
    git(&seed, &["push", "-q", "origin", "main"]);
    let main_commit = git(&seed, &["rev-parse", "main"]);
    git(&seed, &["checkout", "-qb", "pr-1"]);
    std::fs::write(seed.join("pr.txt"), "from pr\n").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &[&who[..], &["commit", "-qm", "pr"]].concat());
    git(&seed, &["push", "-q", "origin", "HEAD:refs/pull/1/head"]);
    let pr_commit = git(&seed, &["rev-parse", "HEAD"]);

    // 1. Skill clone (partial clone + lazy checkout) works over HTTP with `has_sandbox() == true`.
    let skill_dir = root.join("skill-look");
    let res = crate::skills::look_http_test(&url, skill_dir).await;
    assert!(res.is_ok(), "skill look failed over HTTP: {res:#?}");
    assert!(authed.load(Ordering::Relaxed) > 0, "HTTP server saw no authenticated request");

    // 2. A stranger's PR copy with project sandbox_mode = Off can fetch (URL + origin) and push back over HTTP.
    let app = app().await;
    app.state.store.set_project_sandbox_mode(&app.project_id, nb_core::SandboxMode::Off).unwrap();
    let project = &app.workspace;
    git(project, &["init", "-q", "-b", "main"]);
    git(project, &["remote", "add", "origin", &url]);
    git(project, &["fetch", "-q", "origin", "main"]);
    git(project, &["reset", "--hard", "origin/main"]);
    let copy_path = root.join("worktree-pr-1");
    git(project, &["worktree", "add", "-q", "-b", "feature/pr-1", copy_path.to_str().unwrap(), &main_commit]);
    app.state.store.mark_outside_copy_of(&app.project_id, &copy_path.to_string_lossy(), "pull request #1 by mona").unwrap();
    assert!(nb_core::git::runs_inside(&copy_path).await.unwrap(), "stranger's copy must run Git in the sandbox");

    let before_auth = authed.load(Ordering::Relaxed);
    crate::git_diff::git_fetch(&copy_path, &url, "+refs/pull/1/head:refs/nb/pull/1").await.unwrap();
    assert_eq!(git(&copy_path, &["rev-parse", "refs/nb/pull/1"]), pr_commit);

    // Advance main on the server and fetch via remote name `origin`.
    git(&seed, &["checkout", "-q", "main"]);
    std::fs::write(seed.join("main2.txt"), "newer\n").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &[&who[..], &["commit", "-qm", "main2"]].concat());
    git(&seed, &["push", "-q", "origin", "main"]);
    let main2 = git(&seed, &["rev-parse", "main"]);
    crate::git_diff::git_fetch(&copy_path, "origin", "+refs/heads/main:refs/remotes/origin/main").await.unwrap();
    assert_eq!(git(&copy_path, &["rev-parse", "refs/remotes/origin/main"]), main2);

    // Push back from the stranger's copy to `origin`.
    std::fs::write(copy_path.join("reply.txt"), "reply\n").unwrap();
    git(&copy_path, &["add", "-A"]);
    git(&copy_path, &[&who[..], &["commit", "-qm", "reply"]].concat());
    let reply_commit = git(&copy_path, &["rev-parse", "HEAD"]);
    crate::git_diff::push_for_pull_request(&copy_path, "Reply", "", Some("main"), false).await.unwrap();
    assert_eq!(git(&bare, &["rev-parse", "feature/pr-1"]), reply_commit);
    assert!(authed.load(Ordering::Relaxed) > before_auth, "HTTP auth headers traveled for fetch/push");

    // 3. Overlapping an inert skill-look folder with a real outside copy clears `runs_nothing`.
    let inert = root.join("inert");
    std::fs::create_dir_all(&inert).unwrap();
    nb_core::outside::remember_without_agents(&inert);
    assert!(nb_core::outside::is_strangers(&inert));
    nb_core::outside::remember(None, [(&*inert.to_string_lossy(), "pull request #9 by eve")]);
    git(&inert, &["init", "-q"]);
    assert!(nb_core::git::runs_inside(&inert).await.unwrap());

    server.abort();
    let _ = std::fs::remove_dir_all(&root);
}
