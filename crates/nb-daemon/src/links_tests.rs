//! What NB Code itself reads and writes in a copy whose files come from outside, when someone put links there.
use super::*;
use std::path::{Path, PathBuf};

#[cfg(unix)]
fn symlink(to: &Path, at: &Path) {
    std::os::unix::fs::symlink(to, at).unwrap();
}

/// What a link says uses the separator of the system.
#[cfg(windows)]
fn symlink(to: &Path, at: &Path) {
    let to: PathBuf = to.components().collect();
    // Asking Windows about a target on another computer signs the user in there.
    let is_folder = nb_core::inside::is_far(&to) || at.parent().unwrap().join(&to).is_dir();
    if is_folder { std::os::windows::fs::symlink_dir(to, at) } else { std::os::windows::fs::symlink_file(to, at) }.unwrap();
}

/// The path as people write it. Windows puts `\\?\` before one it has looked up.
fn whole(path: &Path) -> PathBuf {
    let path = path.canonicalize().unwrap();
    path.to_str().unwrap().trim_start_matches(r"\\?\").into()
}

/// Runs each of them with every kind of link to a folder.
macro_rules! with_links {
    ($($name:ident)*) => {
        mod symbolic {
            $(#[tokio::test]
            async fn $name() {
                super::$name(super::Planted::new(super::symlink).await).await;
            })*
        }
        #[cfg(windows)]
        mod junctions {
            $(#[tokio::test]
            async fn $name() {
                super::$name(super::Planted::new(|to, at| crate::skills::link(to, at).unwrap()).await).await;
            })*
        }
    };
}

with_links! {
    a_command_or_skill_that_is_a_link_doesnt_bring_a_secret_along
    the_editor_and_the_raw_file_stay_in_the_copy
    the_list_of_files_and_the_changes_stay_in_the_copy
    nb_json_is_read_and_saved_in_the_copy
    the_top_of_a_copy_stays_what_it_was
    a_picture_in_an_answer_is_only_kept_from_the_copy
    an_edit_with_a_model_stays_in_the_copy
    what_somebody_only_looks_at_stays_in_the_copy
    a_folder_that_became_a_link_is_not_listed_or_counted
    a_file_in_the_place_of_a_folder_stops_nothing
    a_link_in_the_place_of_a_folder_can_be_discarded
    going_back_changes_nothing_when_a_folder_becomes_a_link_meanwhile
    a_copy_goes_without_what_the_links_in_it_lead_to
    a_link_in_the_place_of_a_copy_goes_alone
    no_way_to_remove_a_folder_goes_through_a_link
}

/// Everything in a folder, with what is in the files and where the links lead.
fn all_in(folder: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut all = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
        let kind = entry.symlink_metadata().unwrap();
        if kind.is_symlink() {
            all.insert(entry.clone(), entry.read_link().unwrap().into_os_string().into_encoded_bytes());
        } else if kind.is_dir() {
            all.extend(all_in(&entry));
            all.insert(entry, Vec::new());
        } else {
            all.insert(entry.clone(), std::fs::read(&entry).unwrap());
        }
    }
    all
}

fn is_there(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

fn read_only(file: &Path) {
    let mut may = file.metadata().unwrap().permissions();
    may.set_readonly(true);
    std::fs::set_permissions(file, may).unwrap();
}

/// Each way in which a copy goes. Git may be of any version, and some empty the folders behind links.
async fn a_copy_goes_without_what_the_links_in_it_lead_to(planted: Planted) {
    use crate::thread_worktrees::{discard_thread_worktree, remove_idle_worktree, remove_merged_worktree};
    let (project, copies) = (&planted.app.workspace, planted.copy.parent().unwrap());
    // Git sees nothing new then, so the copy goes without a question.
    std::fs::write(project.join(".git/info/exclude"), "node_modules\n").unwrap();
    with_test_worktrees_root(copies.into(), async {
        for way in ["discarded", "merged", "idle", "unknown", "gone"] {
            let (copy, note) = (copies.join(way), project.join(".git/worktrees").join(way));
            planted.app.git(&["worktree", "add", "-b", way, &copy.to_string_lossy()]).await;
            for folder in [&copy, &copy.join("pkg/app/dist/down"), &note] {
                std::fs::create_dir_all(folder).unwrap();
                (planted.link_folder)(&planted.home, &folder.join("node_modules"));
            }
            read_only(&copy.join("pkg/app/page.txt"));
            match way {
                "merged" => remove_merged_worktree(project, &copy, way).await.unwrap(),
                "idle" => assert!(remove_idle_worktree(project, &copy, way, |_| false, async {}).await.unwrap()),
                _ => {
                    if way == "unknown" {
                        std::fs::remove_dir_all(&note).unwrap();
                    } else if way == "gone" {
                        std::fs::remove_dir_all(&copy).unwrap();
                    }
                    discard_thread_worktree(project, &copy, way).await.unwrap();
                }
            }
            assert!(!is_there(&copy) && !is_there(&note), "{way}");
            planted.is_untouched();
        }
    })
    .await;
    assert!(planted.copy.join("pkg/app/page.txt").is_file(), "the other copy stays");
}

/// To the person's folder, to a repository of theirs, to the project and to the copy of another chat.
async fn a_link_in_the_place_of_a_copy_goes_alone(planted: Planted) {
    use crate::thread_worktrees::{discard_thread_worktree, remove_idle_worktree, remove_merged_worktree};
    let (project, copies) = (&whole(&planted.app.workspace), planted.copy.parent().unwrap());
    let theirs = planted.home.with_file_name("theirs");
    planted.app.git(&["clone", "-q", &project.to_string_lossy(), &theirs.to_string_lossy()]).await;
    // The copies are in the project, and Git's notes about them too.
    let changes = [copies.to_path_buf(), project.join(".git")];
    let all_that_stays = |to: &Path| {
        let mut all = all_in(to);
        all.retain(|path, _| to != project || !changes.iter().any(|folder| path.starts_with(folder)));
        all
    };
    with_test_worktrees_root(copies.into(), async {
        for (number, to) in [&planted.home, &theirs, project, &planted.copy].into_iter().enumerate() {
            for part in ["", "pkg/app"] {
                let name = format!("lost{number}{}", part.len());
                let copy = copies.join(&name);
                planted.app.git(&["worktree", "add", "-b", &name, &copy.to_string_lossy()]).await;
                let (folder, to) = if part.is_empty() { (copy.clone(), to.clone()) } else { (copy.join(part), to.join(part)) };
                let to = if to.is_dir() { to } else { planted.home.clone() };
                std::fs::remove_dir_all(&folder).unwrap();
                (planted.link_folder)(&to, &folder);
                let before = all_that_stays(&to);
                let what = format!("{} to {}", folder.display(), to.display());
                let _ = remove_merged_worktree(project, &folder, "").await;
                let _ = remove_idle_worktree(project, &folder, &name, |_| false, async {}).await;
                assert_eq!(all_that_stays(&to), before, "{what}");
                if is_there(&folder) {
                    discard_thread_worktree(project, &folder, &name).await.unwrap_or_else(|e| panic!("{what}: {e:#}"));
                }
                assert!(!is_there(&copy), "{what}");
                assert_eq!(all_that_stays(&to), before, "{what}");
            }
        }
    })
    .await;
    planted.app.git(&["fsck", "--strict"]).await;
    planted.app.git(&["diff", "--exit-code", "HEAD"]).await;
    planted.is_untouched();
}

/// NB Code removes its other folders with these: profiles of browsers, skills, temporary files.
async fn no_way_to_remove_a_folder_goes_through_a_link(planted: Planted) {
    let around = planted.home.with_file_name("own");
    let make = || {
        std::fs::create_dir_all(around.join("a/b")).unwrap();
        std::fs::write(around.join("a/b/file"), "x").unwrap();
        read_only(&around.join("a/b/file"));
        (planted.link_folder)(&planted.home, &around.join("top"));
        (planted.link_folder)(&planted.home, &around.join("a/b/deep"));
    };
    make();
    std::fs::remove_dir_all(&around).unwrap();
    assert!(!is_there(&around));
    make();
    tokio::fs::remove_dir_all(&around).await.unwrap();
    assert!(!is_there(&around));
    make();
    drop(nb_core::files::Temporary::at(around.clone()));
    assert!(!is_there(&around));
    make();
    crate::trash::move_there(&around).await.unwrap();
    assert!(!is_there(&around));
    (planted.link_folder)(&planted.home, &around);
    std::fs::remove_dir_all(&around).unwrap();
    assert!(!is_there(&around));
    planted.is_untouched();
}

/// Most programs on Windows open their files so that nobody else can move them.
#[cfg(windows)]
#[tokio::test]
async fn a_copy_that_a_program_uses_stays_as_a_whole() {
    use crate::thread_worktrees::{discard_thread_worktree, remove_merged_worktree};
    use std::os::windows::fs::OpenOptionsExt;
    let planted = with_junctions().await;
    std::fs::write(planted.app.workspace.join(".git/info/exclude"), "node_modules\n").unwrap();
    planted.link("node_modules", &planted.home);
    let (project, copy) = (&planted.app.workspace, &planted.copy);
    with_test_worktrees_root(copy.parent().unwrap().into(), async {
        let before = all_in(copy);
        let file = std::fs::OpenOptions::new().read(true).share_mode(1).open(planted.here.join("page.txt")).unwrap();
        for stays in [remove_merged_worktree(project, copy, "copy").await, discard_thread_worktree(project, copy, "copy").await] {
            assert!(stays.as_ref().is_err_and(|why| format!("{why:#}").contains("a program still uses it")), "{stays:?}");
            assert_eq!(all_in(copy), before);
        }
        drop(file);
        let mut ping = std::process::Command::new("ping");
        let mut works_there =
            ping.args(["-n", "60", "127.0.0.1"]).current_dir(&planted.here).stdout(std::process::Stdio::null()).spawn().unwrap();
        assert!(discard_thread_worktree(project, copy, "copy").await.is_err());
        assert_eq!(all_in(copy), before);
        works_there.kill().unwrap();
        works_there.wait().unwrap();
        discard_thread_worktree(project, copy, "copy").await.unwrap();
        assert!(!is_there(copy));
    })
    .await;
    planted.is_untouched();
}

/// A chat that works in the folder `pkg/app` of a copy, and a folder with a secret next to the copy.
struct Planted {
    link_folder: fn(&Path, &Path),
    app: App,
    copy: PathBuf,
    here: PathBuf,
    home: PathBuf,
}

const SECRET: &str = "the owner's key";

impl Planted {
    async fn new(link_folder: fn(&Path, &Path)) -> Self {
        let app = app().await;
        let around = whole(&app.workspace);
        let worktrees = app.repository().await;
        std::fs::create_dir_all(app.workspace.join("pkg/app")).unwrap();
        std::fs::write(app.workspace.join("pkg/app/page.txt"), "page\n").unwrap();
        std::fs::write(app.workspace.join(".gitignore"), "worktrees\nhome\n").unwrap();
        app.git(&["add", "-A"]).await;
        app.git(&["commit", "-m", "page"]).await;
        app.git(&["worktree", "add", "-b", "copy", &worktrees.join("one").to_string_lossy()]).await;
        let (copy, home) = (around.join("worktrees/one"), around.join("home"));
        let here = copy.join("pkg/app");
        std::fs::create_dir(&home).unwrap();
        for name in ["secret", "page.txt", "nb.json"] {
            std::fs::write(home.join(name), SECRET).unwrap();
        }
        let store = &app.state.store;
        let thread = store.set_thread_worktree(&app.thread_id, Some(&here.to_string_lossy()), Some("copy"), Some("main"));
        let project = store.get_project(&app.project_id).unwrap().unwrap();
        crate::away::from_outside(&app.state, &thread.unwrap().unwrap(), &project).unwrap();
        Self { link_folder, app, copy, here, home }
    }

    fn file(&self, name: &str, text: &str) {
        let path = self.here.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn link(&self, name: &str, to: impl AsRef<Path>) {
        let path = self.here.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let is_folder = path.parent().unwrap().join(&to).is_dir();
        if is_folder {
            (self.link_folder)(to.as_ref(), &path)
        } else {
            symlink(to.as_ref(), &path)
        };
    }

    /// Puts a link to the secret's folder in the place of the project's own folder.
    fn replace_folder(&self) {
        std::fs::remove_dir_all(&self.here).unwrap();
        (self.link_folder)(&self.home, &self.here);
    }

    async fn get(&self, path: &str) -> (StatusCode, String) {
        let reply = own_client().get(format!("{}{path}", self.app.base)).send().await.unwrap();
        (reply.status(), reply.text().await.unwrap())
    }

    async fn editor(&self, file: &str) -> (StatusCode, String) {
        self.get(&format!("/api/projects/{}/file?thread_id={}&path={file}", self.app.project_id, self.app.thread_id)).await
    }

    async fn save(&self, file: &str, version: Option<&str>) -> StatusCode {
        let save = json!({ "path": file, "thread_id": self.app.thread_id, "content": "mine\n", "version": version });
        let request = own_client().put(format!("{}/api/projects/{}/file", self.app.base, self.app.project_id));
        request.json(&save).send().await.unwrap().status()
    }

    async fn raw(&self, file: &str) -> (StatusCode, String) {
        self.get(&format!("/api/fs/raw?path={}", self.here.join(file).display())).await
    }

    /// The home folder is as it was.
    fn is_untouched(&self) {
        let mut names: Vec<_> = std::fs::read_dir(&self.home).unwrap().map(|file| file.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["nb.json", "page.txt", "secret"]);
        for name in names {
            assert_eq!(std::fs::read_to_string(self.home.join(name)).unwrap(), SECRET);
        }
    }
}

async fn a_command_or_skill_that_is_a_link_doesnt_bring_a_secret_along(planted: Planted) {
    planted.file("docs/tidy.md", "Tidy the code.");
    planted.link(".claude/commands/tidy-up.md", "../../docs/tidy.md");
    planted.link(".claude/commands/ship.md", planted.home.join("secret"));
    planted.file(".claude/skills/real/SKILL.md", "How to be real.");
    planted.link(".claude/skills/again", "real");
    planted.link(".claude/skills/leak/SKILL.md", planted.home.join("secret"));
    std::fs::write(planted.copy.join("top.md"), "From the top.").unwrap();
    planted.link(".claude/skills/top/SKILL.md", "../../../../../top.md");
    let cwd = planted.here.to_string_lossy().into_owned();
    let expanded = async |prompt: &str| {
        let answer = crate::fleet_harness::fleet_skills_expand(prompt, Some(&cwd)).await;
        answer.map(|answer| answer["expandedPrompt"].as_str().unwrap().to_string()).unwrap_or_default()
    };
    assert_eq!(expanded("/tidy-up").await, "Tidy the code.");
    assert!(expanded("/real").await.contains("How to be real."));
    assert!(expanded("/again").await.contains("How to be real."));
    assert!(expanded("/top").await.contains("From the top."), "the copy is more than the project's folder");
    assert_eq!((expanded("/ship").await, expanded("/leak").await), (String::new(), String::new()));
    assert!(!crate::fleet_harness::is_command("leak", Some(&cwd)));
    let listed = crate::fleet_harness::fleet_skills_catalog(Some(&cwd), None).await.to_string();
    assert!(listed.contains("tidy-up") && !listed.contains(SECRET) && !listed.contains("leak"), "{listed}");

    std::fs::create_dir_all(planted.home.join(".claude/commands")).unwrap();
    std::fs::write(planted.home.join(".claude/commands/own.md"), SECRET).unwrap();
    planted.replace_folder();
    assert_eq!(expanded("/own").await, "");
}

async fn the_editor_and_the_raw_file_stay_in_the_copy(planted: Planted) {
    planted.link("same.txt", "page.txt");
    planted.link("leak.txt", planted.home.join("secret"));
    planted.link("out", &planted.home);
    let (status, opened) = planted.editor("same.txt").await;
    assert_eq!(status, StatusCode::OK);
    let opened: Value = serde_json::from_str(&opened).unwrap();
    assert_eq!(opened["content"], "page\n");
    assert_eq!(planted.raw("same.txt").await, (StatusCode::OK, "page\n".into()));
    assert_eq!(planted.save("same.txt", opened["version"].as_str()).await, StatusCode::OK);
    assert_eq!(std::fs::read_to_string(planted.here.join("page.txt")).unwrap(), "mine\n");
    assert_eq!(planted.save("new/file.txt", None).await, StatusCode::OK);

    for leak in ["leak.txt", "out/secret"] {
        let (opened, shown) = (planted.editor(leak).await, planted.raw(leak).await);
        assert!(!opened.0.is_success() && !opened.1.contains(SECRET), "{leak}: {opened:?}");
        assert!(!shown.0.is_success() && !shown.1.contains(SECRET), "{leak}: {shown:?}");
    }
    assert!(!planted.save("out/new.txt", None).await.is_success());

    planted.replace_folder();
    for leak in ["secret", "page.txt"] {
        let (opened, shown) = (planted.editor(leak).await, planted.raw(leak).await);
        assert!(!opened.0.is_success() && !opened.1.contains(SECRET), "{leak}: {opened:?}");
        assert!(!shown.0.is_success() && !shown.1.contains(SECRET), "{leak}: {shown:?}");
    }
    assert!(!planted.save("new.txt", None).await.is_success());
    planted.is_untouched();
}

async fn the_list_of_files_and_the_changes_stay_in_the_copy(planted: Planted) {
    planted.file("new.txt", "one\ntwo\n");
    planted.link("out", &planted.home);
    let find = async |typed: &str| planted.get(&format!("/api/fs/search?root={}&q={typed}", planted.here.display())).await.1;
    assert!(find("new.txt").await.contains("new.txt"));
    let changed = crate::git_diff::collect_workspace_diff(&planted.here).await;
    let new = changed.files.iter().find(|file| file.path == "pkg/app/new.txt").unwrap();
    assert_eq!(new.additions, 2);
    let changed = serde_json::to_string(&changed).unwrap();
    assert!(changed.contains("pkg/app/out") && !changed.contains(SECRET), "{changed}");
    // Git listed it before the folder became a link.
    assert_eq!(crate::git_diff::untracked_entry(&planted.copy, "pkg/app/out/secret", 1000).0, "");

    // Its files are a repository of their own, which Git would ask about instead.
    let git =
        |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(&planted.home).args(args).status().unwrap().success());
    git(&["init", "-q"]);
    planted.replace_folder();
    let elsewhere = whole(&planted.app.workspace).join("worktrees/one/pkg/app");
    crate::git_diff::invalidate_diff_cache(&elsewhere);
    tokio::time::sleep(Duration::from_millis(2100)).await;
    // The first answer can still be the list from before.
    find("secret").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let found = find("secret").await;
    assert!(!found.contains("\"secret\""), "{found}");
    let changed = serde_json::to_string(&crate::git_diff::collect_workspace_diff(&planted.here).await).unwrap();
    assert!(!changed.contains(SECRET) && !changed.contains("secret"), "{changed}");
}

async fn nb_json_is_read_and_saved_in_the_copy(planted: Planted) {
    use crate::project_file::{Edit, read, save, version};
    planted.file("settings/nb.json", r#"{ "name": "Shop" }"#);
    planted.link("nb.json", "settings/nb.json");
    assert_eq!(read(&planted.here, &planted.here).name.as_deref(), Some("Shop"));
    let edit = || Edit { copy: vec!["a.txt".into()], actions: Vec::new() };
    save(&planted.here, version(&planted.here).as_deref(), edit()).unwrap();
    assert!(std::fs::read_to_string(planted.here.join("settings/nb.json")).unwrap().contains("a.txt"));

    std::fs::write(planted.home.join("nb.json"), r#"{ "name": "Secret" }"#).unwrap();
    planted.replace_folder();
    assert_eq!(read(&planted.here, &planted.here).name, None);
    assert!(save(&planted.here, version(&planted.here).as_deref(), edit()).is_err());
    assert_eq!(std::fs::read_to_string(planted.home.join("nb.json")).unwrap(), r#"{ "name": "Secret" }"#);
}

async fn the_top_of_a_copy_stays_what_it_was(planted: Planted) {
    let here = planted.here.to_string_lossy().into_owned();
    assert_eq!(crate::away::top_of(&here).unwrap(), planted.copy);
    std::fs::create_dir(planted.here.join(".git")).unwrap();
    assert_eq!(crate::away::top_of(&here).unwrap(), planted.copy, "a folder in it that claims to be one");
}

async fn a_picture_in_an_answer_is_only_kept_from_the_copy(planted: Planted) {
    let picture = b"\x89PNG and what else is in it";
    std::fs::write(planted.here.join("shot.png"), picture).unwrap();
    std::fs::write(planted.home.join("own.png"), picture).unwrap();
    let kept = |answer: &str| crate::evidence::keep_pictures(answer, &planted.here) != answer;
    assert!(kept("![It](shot.png)"));
    planted.link("leak.png", planted.home.join("own.png"));
    assert!(!kept("![It](leak.png)"));
    planted.replace_folder();
    assert!(!kept("![It](own.png)"));
}

async fn an_edit_with_a_model_stays_in_the_copy(planted: Planted) {
    planted.link("leak.txt", planted.home.join("secret"));
    planted.link("out", &planted.home);
    // Only a file that was read can be another version of itself.
    let edit = async |file: &str| {
        let asked = json!({ "project_id": planted.app.project_id, "thread_id": planted.app.thread_id, "path": file,
            "start_line": 1, "end_line": 1, "prompt": "Make it better", "base_sha": "another" });
        let reply = own_client().post(format!("{}/api/files/inline-edit", planted.app.base)).json(&asked).send().await.unwrap();
        reply.status()
    };
    assert_eq!(edit("page.txt").await, StatusCode::CONFLICT);
    for leak in ["leak.txt", "out/secret"] {
        assert_eq!(edit(leak).await, StatusCode::FORBIDDEN, "{leak}");
    }
    planted.replace_folder();
    assert_eq!(edit("page.txt").await, StatusCode::FORBIDDEN);
    planted.is_untouched();
}

#[tokio::test]
async fn going_back_and_discarding_remove_links_and_not_what_they_lead_to() {
    let planted = Planted::new(symlink).await;
    use crate::checkpoints::{capture_workspace_snapshot, restore_workspace_snapshot};
    let git = |args: &[&str]| {
        let done = std::process::Command::new("git").arg("-C").arg(&planted.copy).args(args).output().unwrap();
        String::from_utf8(done.stdout).unwrap()
    };
    let make = || {
        planted.file("new/file.txt", "new\n");
        planted.link("new/out", &planted.home);
        planted.link("leak.txt", planted.home.join("secret"));
    };
    let gone = || {
        for name in ["new/file.txt", "new/out", "leak.txt"] {
            assert!(std::fs::symlink_metadata(planted.here.join(name)).is_err(), "{name}");
        }
    };
    let before = capture_workspace_snapshot(&planted.copy).await.unwrap().unwrap();
    make();
    // Nothing of the owner gets into the copy that is kept.
    let after = capture_workspace_snapshot(&planted.copy).await.unwrap().unwrap();
    let kept = git(&["ls-tree", "-r", "--name-only", &after.tree_sha]);
    assert!(kept.contains("new/file.txt") && !kept.contains("out/secret"), "{kept}");
    restore_workspace_snapshot(&planted.copy, &before.tree_sha).await.unwrap();
    gone();
    planted.is_untouched();

    make();
    let new = ["pkg/app/new/file.txt", "pkg/app/new/out", "pkg/app/leak.txt"].map(String::from);
    crate::git_diff::git_discard_files(&planted.here, &new).await.unwrap();
    gone();
    planted.is_untouched();

    planted.replace_folder();
    assert!(crate::git_diff::git_discard_files(&planted.here, &["pkg/app/page.txt".into()]).await.is_err());
    planted.is_untouched();
}

/// Git for Windows takes a junction for a folder and what is in there for files of the project.
#[cfg(windows)]
#[tokio::test]
async fn git_reads_and_writes_nothing_through_a_junction() {
    use crate::checkpoints::{capture_workspace_snapshot, restore_workspace_snapshot};
    use crate::git_diff::{git_discard_files, git_stage_files};
    let planted = Planted::new(|to, at| crate::skills::link(to, at).unwrap()).await;
    let git = |args: &[&str]| {
        let done = std::process::Command::new("git").arg("-C").arg(&planted.copy).args(args).output().unwrap();
        String::from_utf8(done.stdout).unwrap()
    };
    let before = capture_workspace_snapshot(&planted.copy).await.unwrap().unwrap();
    planted.file("new/file.txt", "new\n");
    planted.link("new/out", &planted.home);
    assert!(git(&["ls-files", "--others"]).contains("new/out/secret"), "Git doesn't go there any more");

    let kept = capture_workspace_snapshot(&planted.copy).await.unwrap().unwrap();
    let kept = git(&["ls-tree", "-r", "--name-only", &kept.tree_sha]);
    assert!(kept.contains("new/file.txt") && !kept.contains("secret"), "{kept}");
    assert!(git_stage_files(&planted.here, &["pkg/app/new/out/secret".into()]).await.is_err());
    git_stage_files(&planted.here, &[]).await.unwrap();
    let staged = git(&["ls-files"]);
    assert!(staged.contains("new/file.txt") && !staged.contains("secret"), "{staged}");
    assert!(git_discard_files(&planted.here, &["pkg/app/new/out/secret".into()]).await.is_err());
    planted.is_untouched();

    // A folder that Git knows. Going back or discarding would write its files.
    planted.replace_folder();
    assert!(git(&["diff", "HEAD"]).contains(SECRET), "Git doesn't go there any more");
    assert!(restore_workspace_snapshot(&planted.copy, &before.tree_sha).await.is_err());
    assert!(git_discard_files(&planted.copy, &["pkg/app/page.txt".into()]).await.is_err());
    planted.is_untouched();
    // Git by itself can empty the home folder here.
    crate::thread_worktrees::discard_thread_worktree(&planted.app.workspace, &planted.copy, "copy").await.unwrap();
    assert!(!planted.copy.exists());
    planted.is_untouched();
}

/// Git for Windows sees no change here, so the copy goes without a question.
#[cfg(windows)]
#[tokio::test]
async fn a_copy_that_nobody_needs_goes_without_what_a_junction_in_it_leads_to() {
    let planted = with_junctions().await;
    std::fs::copy(planted.here.join("page.txt"), planted.home.join("page.txt")).unwrap();
    let before = std::fs::read(planted.home.join("page.txt")).unwrap();
    std::fs::remove_file(planted.home.join("secret")).unwrap();
    std::fs::remove_file(planted.home.join("nb.json")).unwrap();
    planted.replace_folder();
    crate::thread_worktrees::remove_merged_worktree(&planted.app.workspace, &planted.copy, "copy").await.unwrap();
    assert!(!planted.copy.exists());
    assert_eq!(std::fs::read(planted.home.join("page.txt")).unwrap(), before);
}

/// Windows signs in on another computer as soon as somebody looks whether a file is there.
async fn what_somebody_only_looks_at_stays_in_the_copy(planted: Planted) {
    use nb_core::behind::Checkout;
    planted.file("run.sh", "node far/tool.js\n");
    planted.link("own.sh", planted.home.join("secret"));
    let behind = |command: &str| nb_core::behind::read(&Checkout::at(&planted.here), "", command, true).0.unwrap_or_default();
    assert!(behind("sh own.sh").contains("outside of the project"));
    #[cfg(windows)]
    {
        // It takes seconds to find out that nobody has this address.
        std::os::windows::fs::symlink_dir(r"\\192.0.2.1\share", planted.here.join("far")).unwrap();
        std::os::windows::fs::symlink_file(r"\\192.0.2.1\share\nb.json", planted.here.join("nb.json")).unwrap();
        std::os::windows::fs::symlink_file(r"\\192.0.2.1\share\a.png", planted.here.join("a.png")).unwrap();
        let began = std::time::Instant::now();
        assert!(behind("sh run.sh").contains("far/tool.js, which is outside of the project"));
        assert!(!crate::evidence::shows_a_picture("![It](a.png)", &planted.here, std::time::SystemTime::UNIX_EPOCH).is_ok());
        assert_eq!(crate::project_file::read(&planted.here, &planted.here).name, None);
        assert!(!planted.editor("far/new.txt").await.0.is_success() && !planted.save("far/new.txt", None).await.is_success());
        assert!(!planted.raw("a.png").await.0.is_success());
        let listed = planted.get(&format!("/api/fs/list?files=true&path={}", planted.here.display())).await.1;
        assert!(listed.contains("a.png"), "{listed}");
        std::os::windows::fs::symlink_dir(r"\\192.0.2.1\share", planted.here.join(".cursor")).unwrap();
        assert!(!nb_core::agent_settings::left_out(&planted.here).is_empty());
        std::fs::remove_dir_all(&planted.here).unwrap();
        std::os::windows::fs::symlink_dir(r"\\192.0.2.1\share", &planted.here).unwrap();
        assert!(!planted.editor("page.txt").await.0.is_success() && !planted.save("page.txt", None).await.is_success());
        assert!(crate::git_diff::collect_workspace_diff(&planted.here).await.problem.is_some());
        let store = &planted.app.state.store;
        let (thread, project) = (store.get_thread(&planted.app.thread_id), store.get_project(&planted.app.project_id));
        let (mut thread, project) = (thread.unwrap().unwrap(), project.unwrap().unwrap());
        let folder = crate::api::folder_to_work_in(&planted.app.state, &project, &mut thread).await.unwrap();
        // Every agent and shell starts with this.
        let mut agent = tokio::process::Command::new("cmd.exe");
        assert!(nb_core::git::guard(&mut agent, Path::new(&folder)).await.is_err());
        assert!(began.elapsed() < Duration::from_secs(3), "{:?}", began.elapsed());
    }
}

async fn a_folder_that_became_a_link_is_not_listed_or_counted(planted: Planted) {
    let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&planted.home).args(args).status().unwrap();
    assert!(git(&["init", "-q"]).success());
    planted.replace_folder();
    let listed = planted.get(&format!("/api/fs/list?files=true&path={}", planted.here.display())).await;
    assert!(!listed.0.is_success() && !listed.1.contains("secret"), "{listed:?}");
    crate::git_diff::cached_diff_stats(&planted.here, crate::git_diff::Use::Open, None).await;
    assert!(!crate::git_diff::is_counted(&planted.here), "Git was asked about the home folder");
    let found = planted.get(&format!("/api/fs/search?root={}&q=secret", planted.here.display())).await;
    assert_eq!(found.0, StatusCode::BAD_REQUEST, "{}", found.1);
    let place = crate::project_actions::Place::of(&planted.app.state, &planted.app.project_id, Some(&planted.app.thread_id));
    assert!(place.is_err(), "commands would start in the home folder");
}

async fn a_file_in_the_place_of_a_folder_stops_nothing(planted: Planted) {
    use crate::checkpoints::{capture_workspace_snapshot, restore_workspace_snapshot};
    let opened = planted.editor("page.txt:12").await;
    assert!(opened.0.is_success(), "{opened:?}");
    let before = capture_workspace_snapshot(&planted.copy).await.unwrap().unwrap();
    // Not the folder of the file, but the one around that.
    std::fs::remove_dir_all(planted.copy.join("pkg")).unwrap();
    std::fs::write(planted.copy.join("pkg"), "a file now\n").unwrap();
    restore_workspace_snapshot(&planted.copy, &before.tree_sha).await.unwrap();
    assert_eq!(std::fs::read_to_string(planted.here.join("page.txt")).unwrap().trim(), "page");
}

async fn a_link_in_the_place_of_a_folder_can_be_discarded(planted: Planted) {
    use crate::git_diff::{collect_workspace_diff, git_discard_files};
    planted.replace_folder();
    git_discard_files(&planted.copy, &["pkg/app".into()]).await.unwrap();
    planted.is_untouched();
    assert!(std::fs::symlink_metadata(&planted.here).is_err(), "the link is still there");
    // The files that were there are another change, and nobody asked for those.
    let changes = collect_workspace_diff(&planted.copy).await;
    let left: Vec<_> = changes.files.iter().map(|file| (file.path.as_str(), file.staged)).collect();
    assert_eq!(left, [("pkg/app/page.txt", false)]);

    (planted.link_folder)(&planted.home, &planted.here);
    let names: Vec<String> = collect_workspace_diff(&planted.copy).await.files.into_iter().map(|file| file.path).collect();
    git_discard_files(&planted.copy, &names).await.unwrap();
    planted.is_untouched();
    assert!(std::fs::symlink_metadata(&planted.here).is_ok_and(|now| now.is_dir()) || !names.contains(&"pkg/app/page.txt".into()));
}

async fn going_back_changes_nothing_when_a_folder_becomes_a_link_meanwhile(planted: Planted) {
    use crate::checkpoints::{Rewind, capture_workspace_snapshot};
    let before = capture_workspace_snapshot(&planted.copy).await.unwrap().unwrap();
    std::fs::write(planted.copy.join("later.txt"), "later\n").unwrap();
    let rewind = Rewind::prepare(&planted.copy, &before.tree_sha).await.unwrap();
    planted.replace_folder();
    let done = rewind.apply().await;
    planted.is_untouched();
    // With another kind of link Git puts the folder back itself.
    if done.is_err() {
        assert!(planted.copy.join("later.txt").exists(), "it stopped halfway");
    }

    // A folder of now that the checkpoint knows nothing of. What is in there would be removed.
    let _ = std::fs::remove_file(&planted.here).or_else(|_| std::fs::remove_dir(&planted.here));
    planted.file("page.txt", "page\n");
    planted.file("more/page.txt", "more\n");
    let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&planted.copy).args(args).status().unwrap();
    assert!(git(&["add", "-A"]).success());
    std::fs::remove_dir_all(planted.here.join("more")).unwrap();
    (planted.link_folder)(&planted.home, &planted.here.join("more"));
    if crate::checkpoints::restore_workspace_snapshot(&planted.copy, &before.tree_sha).await.is_err() {
        assert!(planted.copy.join("later.txt").exists(), "it stopped halfway");
    }
    planted.is_untouched();
}

/// Windows signs in on another computer as soon as somebody looks there.
#[cfg(windows)]
#[tokio::test]
async fn a_name_alone_leads_to_no_other_computer() {
    use nb_core::behind::Checkout;
    let planted = Planted::new(symlink).await;
    let behind = |command: &str| nb_core::behind::read(&Checkout::at(&planted.here), "", command, true).0.unwrap_or_default();
    // It takes seconds to find out that nobody has an address, but only once for each: Windows remembers it for a while.
    let first = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_secs() as usize;
    let (mut asked, mut shown) = (Vec::new(), String::new());
    let places = ["script", "folder", "make", "just", "icon", "picture", "editor", "file:", "%", "save", "line", "raw", "prompt", "plain"];
    for (at, what) in places.into_iter().chain(["linked", "times", "git"]).enumerate() {
        let far = format!("192.0.2.{}/share", (first * 13 + at) % 254 + 1);
        let refused = |status: StatusCode| assert!(!status.is_success(), "{what}");
        let began = std::time::Instant::now();
        match what {
            "script" => shown = behind(&format!("sh ///{far}/a.sh")),
            "folder" => drop(behind(&format!("cd ///{far} && make"))),
            "make" => {
                planted.file("Makefile", &format!("include //{far}/more.mk\nall:\n\techo\n"));
                behind("make all");
            }
            "just" => {
                planted.file("justfile", &format!("mod far '//{far}/far.just'\nall:\n  echo\n"));
                behind("just all");
            }
            "icon" => {
                planted.file("t3.json", &format!(r#"{{ "iconPath": "//{far}/a.png" }}"#));
                let mut project = planted.app.state.store.get_project(&planted.app.project_id).unwrap().unwrap();
                project.workspace_root = planted.here.to_string_lossy().into_owned();
                crate::project_file::introduce(&mut project);
            }
            "picture" => {
                let answer = format!("![It](file:////{far}/a.png)");
                assert!(crate::evidence::shows_a_picture(&answer, &planted.here, std::time::SystemTime::UNIX_EPOCH).is_err());
            }
            "editor" => refused(planted.editor(&format!("//{far}/a.txt")).await.0),
            "file:" => refused(planted.editor(&format!("file:////{far}/a.txt")).await.0),
            "%" => refused(planted.editor(&format!("%255C%255C{}%255Ca:1", far.replace('/', "%255C"))).await.0),
            "save" => refused(planted.save(&format!("//{far}/a.txt"), None).await),
            "line" => assert!(crate::editor_links::file_in(&planted.here, &planted.here, &format!("//{far}/a.txt")).is_err()),
            // The page decodes a link in an answer once before it asks for the picture.
            "raw" => refused(planted.get(&format!("/api/fs/raw?path=%2F%252F{}%2Fa.png", far.replace('/', "%2F"))).await.0),
            "prompt" => {
                symlink(Path::new(&format!("//{far}")), &planted.here.join("away"));
                let thread = planted.app.state.store.get_thread(&planted.app.thread_id).unwrap().unwrap();
                crate::thread_prompt::git_note(&thread, &planted.here.join("away"));
            }
            // A pull request can bring these files.
            "plain" => {
                planted.file("plain/HEAD", "ref: refs/heads/main\n");
                planted.file("plain/objects/a", "");
                planted.file("plain/refs/a", "");
                planted.file("plain/config", &format!("[include]\n\tpath = //{far}/config\n"));
                assert!(crate::git_diff::collect_workspace_diff(&planted.here.join("plain")).await.problem.is_some());
            }
            "linked" => {
                symlink(Path::new(&format!("//{far}")), &planted.copy.join("linked"));
                std::fs::write(planted.copy.join(".git"), "gitdir: linked\n").unwrap();
                assert!(crate::git_diff::collect_workspace_diff(&planted.here).await.problem.is_some());
            }
            // An agent can write another folder into this file.
            "times" => {
                std::fs::write(planted.copy.join(".git"), format!("gitdir: //{far}/.git\n")).unwrap();
                crate::git_diff::cached_diff_stats(&planted.copy, crate::git_diff::Use::Open, None).await;
            }
            _ => {
                std::fs::write(planted.copy.join(".git"), format!("gitdir: //{far}/.git\n")).unwrap();
                assert!(crate::git_diff::collect_workspace_diff(&planted.here).await.problem.is_some());
            }
        }
        if began.elapsed() > Duration::from_secs(5) {
            asked.push(what);
        }
    }
    assert_eq!(asked, Vec::<&str>::new(), "they asked the other computer");
    assert!(shown.contains("/share/a.sh, which is outside of the project"), "{shown}");
}

#[cfg(windows)]
async fn with_junctions() -> Planted {
    Planted::new(|to, at| crate::skills::link(to, at).unwrap()).await
}

#[cfg(windows)]
fn git_in(folder: &Path, args: &[&str]) -> String {
    let done = std::process::Command::new("git").arg("-C").arg(folder).args(args).output().unwrap();
    String::from_utf8(done.stdout).unwrap()
}

#[cfg(windows)]
#[tokio::test]
async fn staging_a_junction_or_a_folder_around_it_takes_nothing_along() {
    use crate::git_diff::git_stage_files;
    let planted = with_junctions().await;
    planted.file("new/file.txt", "new\n");
    planted.link("new/out", &planted.home);
    for name in ["pkg/app/new/out", "pkg/app/new", "pkg"] {
        let refused = git_stage_files(&planted.here, &[name.into()]).await.map_err(|e| e.to_string());
        assert!(refused.as_ref().is_err_and(|why| why.contains("pkg/app/new/out")), "{name}: {refused:?}");
    }
    assert_eq!(git_in(&planted.copy, &["diff", "--cached", "--name-only"]), "");
    // A repository there is one entry for Git, which ends in a slash.
    for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-qm", "mine"]] {
        git_in(&planted.home, args);
    }
    assert!(git_stage_files(&planted.here, &["pkg/app/new/out".into()]).await.is_err());
    git_stage_files(&planted.here, &[]).await.unwrap();
    assert_eq!(git_in(&planted.copy, &["diff", "--cached", "--name-only"]).trim(), "pkg/app/new/file.txt");
    let kept = crate::checkpoints::capture_workspace_snapshot(&planted.copy).await.unwrap().unwrap();
    assert!(!git_in(&planted.copy, &["ls-tree", "-r", &kept.tree_sha]).contains("new/out"));
}

/// Git for Windows empties the folder to write its file there.
#[cfg(windows)]
#[tokio::test]
async fn nothing_empties_the_folder_that_a_junction_in_the_place_of_a_file_leads_to() {
    use crate::checkpoints::{capture_workspace_snapshot, restore_workspace_snapshot};
    let planted = with_junctions().await;
    // Also in the owner's own project.
    for folder in [&planted.copy, &planted.app.workspace] {
        let before = capture_workspace_snapshot(folder).await.unwrap().unwrap();
        let page = folder.join("pkg/app/page.txt");
        std::fs::remove_file(&page).unwrap();
        crate::skills::link(&planted.home, &page).unwrap();
        assert!(restore_workspace_snapshot(folder, &before.tree_sha).await.is_err());
        planted.is_untouched();
        assert!(crate::git_diff::git_discard_files(folder, &["pkg/app/page.txt".into()]).await.is_err());
        planted.is_untouched();
        assert!(page.is_dir(), "the link is still there");
    }
}

#[cfg(windows)]
#[tokio::test]
async fn another_branch_is_not_written_through_a_junction() {
    let planted = with_junctions().await;
    git_in(&planted.copy, &["checkout", "-qb", "other"]);
    planted.file("page.txt", "another page\n");
    git_in(&planted.copy, &["commit", "-qam", "another"]);
    git_in(&planted.copy, &["checkout", "-q", "copy"]);
    planted.replace_folder();
    // What Git wrote itself, so that it sees no change there.
    std::fs::write(planted.home.join("page.txt"), "page\n").unwrap();
    std::fs::write(planted.home.join("page.txt"), git_in(&planted.copy, &["show", "HEAD:pkg/app/page.txt"])).unwrap();
    assert!(crate::git_diff::git_checkout_branch(&planted.copy, "other", false).await.is_err());
    assert_eq!(std::fs::read_to_string(planted.home.join("page.txt")).unwrap().trim(), "page");
}

/// Git sees no change there, but puts the files of the other branch in.
#[cfg(windows)]
#[tokio::test]
async fn another_branch_puts_nothing_into_an_empty_folder_behind_a_junction() {
    let planted = with_junctions().await;
    git_in(&planted.copy, &["checkout", "-qb", "other"]);
    planted.file("docs/a.txt", "a\n");
    git_in(&planted.copy, &["add", "-A"]);
    git_in(&planted.copy, &["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-qm", "docs"]);
    git_in(&planted.copy, &["checkout", "-q", "copy"]);
    let empty = planted.home.join("empty");
    std::fs::create_dir(&empty).unwrap();
    planted.link("docs", &empty);
    assert!(crate::git_diff::git_checkout_branch(&planted.copy, "other", false).await.is_err());
    assert!(std::fs::read_dir(&empty).unwrap().next().is_none(), "Git wrote there");
    std::fs::remove_dir(planted.here.join("docs")).unwrap();
    crate::git_diff::git_checkout_branch(&planted.copy, "other", false).await.unwrap();
}

/// Git leaves the folder of a submodule alone, whatever it is.
#[cfg(windows)]
#[tokio::test]
async fn a_submodule_that_became_a_junction_doesnt_stop_going_back() {
    use crate::checkpoints::{capture_workspace_snapshot, restore_workspace_snapshot};
    let planted = with_junctions().await;
    let project = &planted.app.workspace;
    let commit = git_in(project, &["rev-parse", "HEAD"]);
    std::fs::create_dir(project.join("lib")).unwrap();
    git_in(project, &["update-index", "--add", "--cacheinfo", &format!("160000,{},lib", commit.trim())]);
    let before = capture_workspace_snapshot(project).await.unwrap().unwrap();
    assert!(git_in(project, &["ls-tree", "-r", &before.tree_sha]).contains("160000"));
    std::fs::remove_dir(project.join("lib")).unwrap();
    crate::skills::link(&planted.home, &project.join("lib")).unwrap();
    std::fs::write(project.join("pkg/app/page.txt"), "later\n").unwrap();
    restore_workspace_snapshot(project, &before.tree_sha).await.unwrap();
    assert_eq!(std::fs::read_to_string(project.join("pkg/app/page.txt")).unwrap().trim(), "page");
    planted.is_untouched();
}

#[cfg(windows)]
#[tokio::test]
async fn the_changes_name_a_junction_and_not_what_is_in_there() {
    let planted = with_junctions().await;
    planted.link("new/out", &planted.home);
    let changes = crate::git_diff::collect_workspace_diff(&planted.copy).await;
    let names: Vec<_> = changes.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(names, ["pkg/app/new/out"]);
    // The only change can't be committed, so whoever merges hears which one it is.
    let merged = crate::thread_worktrees::commit_copy(&planted.copy, "copy", "Save", true).await;
    assert!(merged.as_ref().is_err_and(|why| format!("{why:#}").contains("`pkg/app/new/out` is a link")), "{merged:?}");

    // A folder that Git knows, with a file of the same name.
    planted.file("docs/page.txt", "what the page says\n");
    git_in(&planted.copy, &["add", "pkg/app/docs"]);
    git_in(&planted.copy, &["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-qm", "docs"]);
    std::fs::remove_dir_all(planted.here.join("docs")).unwrap();
    planted.link("docs", &planted.home);
    assert!(git_in(&planted.copy, &["diff", "HEAD"]).contains(SECRET), "Git doesn't go there any more");
    let changes = serde_json::to_string(&crate::git_diff::collect_workspace_diff(&planted.copy).await).unwrap();
    assert!(changes.contains("pkg/app/docs") && !changes.contains(SECRET) && !changes.contains("docs/"), "{changes}");
    let (state, project, thread) = (&planted.app.state, &planted.app.project_id, Some(planted.app.thread_id.as_str()));
    let place = crate::changes::place(state, project, thread).unwrap();
    for from in [None, Some("branch")] {
        let seen = serde_json::to_value(crate::changes::read(state, project, thread, from, false).await.unwrap()).unwrap();
        let mut names: Vec<_> = seen["files"].as_array().unwrap().iter().map(|file| file["path"].as_str().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["pkg/app/docs", "pkg/app/new/out"], "{from:?}");
        let asked = ["docs", "docs/page.txt", "docs/secret", "new/out/secret"].map(|name| format!("pkg/app/{name}"));
        let read = serde_json::to_string(&crate::changes::read_patches(state, &place, from, &asked, false).await.unwrap()).unwrap();
        assert!(!read.contains(SECRET), "{read}");
        let find =
            format!("/api/projects/{project}/changes/find?thread_id={}&from={}&q=owner", planted.app.thread_id, from.unwrap_or_default());
        let found = planted.get(&find).await;
        assert!(found.0.is_success() && !found.1.contains("page.txt") && !found.1.contains("secret"), "{found:?}");
    }
    // What was committed there can still be read.
    let committed = crate::git_diff::git_read(&planted.copy, &["diff", "HEAD~1", "HEAD"]).await.unwrap();
    assert!(committed.contains("what the page says"), "{committed}");
}
