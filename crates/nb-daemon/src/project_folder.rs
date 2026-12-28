//! What becomes of a project's folder when the project is deleted: it stays, or goes to the Trash together with the
//! worktrees that NB Code made for its threads.
use crate::orchestrator::AppState;
use crate::thread_worktrees::{GIT_FAST_TIMEOUT_SECS, is_made_again, nul_separated, run_cmd, worktrees_base_dir};
use anyhow::{Result, bail};
use futures::StreamExt;
use nb_core::files::{identity, real_path};
use nb_core::{Project, Store};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// In a home folder these hold much more than one project.
#[cfg(windows)]
const FOR_EVERYTHING: [&str; 9] =
    ["AppData", "Desktop", "Documents", "Downloads", "Music", "OneDrive", "Pictures", "Saved Games", "Videos"];
#[cfg(unix)]
const FOR_EVERYTHING: [&str; 9] = ["Applications", "Desktop", "Documents", "Downloads", "Library", "Movies", "Music", "Pictures", "Public"];

/// For the question before a project is deleted.
#[derive(Serialize)]
pub struct OnDisk {
    /// Where the folder really is, also when the project names a link to it.
    folder: PathBuf,
    /// Why NB Code doesn't delete it.
    stays: Option<String>,
    /// Worktrees of the project's threads, which go with it.
    worktrees: usize,
    /// `None` when Git has nothing of the folder.
    git: Option<OnlyHere>,
}

/// What nobody gets back from a remote. A number is missing when Git gave no answer.
#[derive(Serialize, Default)]
struct OnlyHere {
    changes: Option<usize>,
    stashes: Option<usize>,
    commits: Option<usize>,
    /// What Git leaves out and no build makes again, such as `.env`.
    ignored: BTreeSet<String>,
    /// Worktrees in other places, which don't work without the folder.
    elsewhere: Vec<PathBuf>,
}

pub async fn look(state: &AppState, project: &Project) -> Result<OnDisk> {
    let folder = match may_go(state, project).await {
        Ok(folder) => folder,
        Err(why) => return Ok(OnDisk { folder: real(&project.workspace_root), stays: Some(why), worktrees: 0, git: None }),
    };
    let worktrees = worktrees_of(state, project)?;
    let copies = state.store.lanes_with_a_copy(None)?.into_iter().filter(|lane| lane.project_id == project.id);
    let gone: Vec<PathBuf> =
        worktrees.iter().cloned().chain(copies.filter_map(|lane| lane.worktree_path).map(|copy| real(&copy))).collect();
    let git = only_here(&folder, &worktrees, &gone).await;
    Ok(OnDisk { folder, stays: None, worktrees: worktrees.len(), git })
}

/// The project's folder, or why NB Code leaves it alone.
pub async fn may_go(state: &AppState, project: &Project) -> Result<PathBuf, String> {
    let (store, project) = (state.store.clone(), project.clone());
    let look = move || {
        if let Some(computer) = other_computer(&store, &project)? {
            bail!("The project is on {computer}. NB Code only deletes folders on this computer.");
        }
        let folder = match real_path(Path::new(&project.workspace_root)) {
            Ok(folder) if folder.is_dir() => folder,
            _ => bail!("There is no folder at {} on this computer.", project.workspace_root),
        };
        match reason_to_stay(&folder, &std::env::home_dir().unwrap_or_default(), &others(&store, &project)?) {
            Some(why) => bail!(why),
            None => Ok(folder),
        }
    };
    tokio::task::spawn_blocking(look).await.map_err(anyhow::Error::from).flatten().map_err(|e| e.to_string())
}

/// What people and agents call the computer that NB Code runs on.
pub fn is_this_computer(name: &str) -> bool {
    matches!(name.to_lowercase().as_str(), "mac" | "macos" | "local" | "localhost")
}

/// The computer a project is on when it isn't this one, where the same path can be a folder of something else.
fn other_computer(store: &Store, project: &Project) -> Result<Option<String>> {
    let mut on = store.list_project_checkouts(&project.id)?;
    on.retain(|it| it.role == "primary" && it.workspace_root == project.workspace_root);
    let here = on.iter().any(|it| is_this_computer(&it.host));
    Ok(on.into_iter().next().filter(|_| !here).map(|it| it.host))
}

pub(crate) fn all_projects(store: &Store) -> Result<Vec<Project>> {
    Ok([store.list_projects()?, store.list_hidden_projects()?].concat())
}

fn others(store: &Store, project: &Project) -> Result<Vec<Project>> {
    let mut others = all_projects(store)?;
    others.retain(|other| other.id != project.id);
    Ok(others)
}

/// Moves the folder to the Trash, then the worktrees, which are of no use without it. Returns those that did not go.
pub async fn move_to_trash(state: &AppState, project: &Project, folder: &Path) -> Result<Vec<PathBuf>> {
    let worktrees = worktrees_of(state, project)?;
    crate::trash::move_there(folder).await?;
    let link = Path::new(&project.workspace_root);
    if link.is_symlink() {
        let _ = std::fs::remove_file(link).or_else(|_| std::fs::remove_dir(link));
    }
    let mut left = Vec::new();
    for worktree in worktrees {
        if let Err(e) = crate::trash::move_there(&worktree).await {
            tracing::warn!("a worktree of a deleted project stays: {e:#}");
            left.push(worktree);
        }
    }
    Ok(left)
}

fn real(path: impl AsRef<Path>) -> PathBuf {
    real_path(path.as_ref()).unwrap_or_else(|_| path.as_ref().to_path_buf())
}

/// Only those NB Code made, and none that is another project. A thread can work in a part of one.
fn worktrees_of(state: &AppState, project: &Project) -> Result<BTreeSet<PathBuf>> {
    let made_in = real(worktrees_base_dir());
    let threads = state.store.list_threads(&project.id, true)?;
    let places = threads.iter().filter_map(|thread| real_path(Path::new(thread.worktree_path.as_ref()?)).ok());
    let others = others(&state.store, project)?;
    let free = |worktree: &PathBuf| !others.iter().any(|other| holds(worktree, Path::new(&other.workspace_root)));
    Ok(places.filter_map(|place| Some(made_in.join(place.strip_prefix(&made_in).ok()?.components().next()?))).filter(free).collect())
}

fn reason_to_stay(folder: &Path, home: &Path, others: &[Project]) -> Option<String> {
    let disk = |path: &Path| identity(path, true).map(|(disk, _)| disk);
    let Some(parent) = folder.parent().filter(|parent| parent.parent().is_some() && disk(parent) == disk(folder)) else {
        return Some("NB Code doesn't delete folders at the top of a disk.".into());
    };
    if holds(folder, home) {
        return Some("Your home folder is in it.".into());
    }
    if let Some(name) = FOR_EVERYTHING.iter().find(|name| holds(folder, &home.join(name))) {
        return Some(format!("{name} is there for all your files, not only for this project."));
    }
    let own = nb_core::nb_home_dir();
    if holds(folder, &own) || holds(&own, folder) || std::env::current_exe().is_ok_and(|program| holds(folder, &program)) {
        return Some("NB Code itself needs it.".into());
    }
    let inside: Vec<&str> =
        others.iter().filter(|other| holds(folder, Path::new(&other.workspace_root))).map(|it| it.title.as_str()).collect();
    if !inside.is_empty() {
        let more = inside.len().saturating_sub(3);
        let names = inside[..inside.len() - more].join(", ") + &if more > 0 { format!(" and {more} more") } else { String::new() };
        return Some(format!("Other projects are in it too: {names}. Delete those first."));
    }
    // Windows only says so when the folder is moved.
    #[cfg(windows)]
    let may_change = !parent.as_os_str().is_empty();
    #[cfg(unix)]
    let may_change = {
        let parent = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(parent.as_os_str())).ok()?;
        // SAFETY: `parent` is a valid string that ends in NUL and lives until the call is over.
        unsafe { libc::access(parent.as_ptr(), libc::W_OK) == 0 }
    };
    (!may_change).then(|| "NB Code may not change the folder it is in.".into())
}

/// Whether `place` is `folder` or below it, also when it is written with other capitals or through a link. A link in the
/// folder goes with it, wherever it leads.
pub(crate) fn holds(folder: &Path, place: &Path) -> bool {
    let id = |path: &Path| identity(path, true);
    let Some(wanted) = id(folder) else { return false };
    place.ancestors().chain(real(place).ancestors()).any(|above| id(above) == Some(wanted))
}

async fn answer(place: &Path, args: &[&str]) -> Option<String> {
    run_cmd("git", place, args, GIT_FAST_TIMEOUT_SECS).await.ok().filter(|said| said.success).map(|said| said.stdout)
}

/// `gone` are all worktrees that are deleted along with the folder. Those of threads can hold work.
async fn only_here(folder: &Path, worktrees: &BTreeSet<PathBuf>, gone: &[PathBuf]) -> Option<OnlyHere> {
    let shared = match run_cmd("git", folder, &["rev-parse", "--path-format=absolute", "--git-common-dir"], GIT_FAST_TIMEOUT_SECS).await {
        Ok(said) if said.success => real(said.stdout.trim_end_matches('\n')),
        Ok(_) => return None,
        Err(_) => return Some(OnlyHere::default()),
    };
    // Those of a worktree, or of a part of a repository, are in another folder.
    let own = shared.starts_with(folder);
    // The repository around it can know nothing of the folder, or ignore it.
    if !own && answer(folder, &["ls-tree", "--name-only", "HEAD"]).await.is_none_or(|files| files.is_empty()) {
        return None;
    }
    let mut elsewhere = Vec::new();
    let mut places: BTreeSet<PathBuf> = std::iter::once(folder.to_path_buf()).chain(worktrees.iter().cloned()).collect();
    if own {
        let list = answer(folder, &["worktree", "list", "--porcelain"]).await.unwrap_or_default();
        let all = list.lines().filter_map(|line| real_path(Path::new(line.strip_prefix("worktree ")?)).ok());
        let (inside, outside): (Vec<_>, Vec<_>) = all.partition(|place| place.starts_with(folder));
        places.extend(inside);
        elsewhere = outside.into_iter().filter(|place| !gone.contains(place)).collect();
    }
    let all = &places;
    let look = |place: PathBuf| async move { unsaved(&place, all).await };
    let looks: Vec<_> = futures::stream::iter(places.iter().cloned().map(look)).buffer_unordered(4).collect().await;
    let changes = looks.iter().map(|look| look.as_ref().map(|(changes, _)| *changes)).sum();
    let ignored = looks.into_iter().flatten().flat_map(|(_, ignored)| ignored).collect();
    if !own {
        return Some(OnlyHere { changes, stashes: Some(0), commits: Some(0), ignored, elsewhere });
    }
    let stashes = answer(folder, &["stash", "list"]).await.map(|said| said.lines().count());
    let unsent = ["rev-list", "--count", "--ignore-missing", "--branches", "HEAD", "--not", "--remotes"];
    let commits = answer(folder, &unsent).await.and_then(|said| said.trim().parse().ok());
    Some(OnlyHere { changes, stashes, commits, ignored, elsewhere })
}

/// How many files in `place` are not committed, and what Git ignores there. `places` are looked at on their own.
async fn unsaved(place: &Path, places: &BTreeSet<PathBuf>) -> Option<(usize, Vec<String>)> {
    let said = answer(place, &["status", "--porcelain=v1", "-z", "-unormal", "--ignored", "--", "."]).await?;
    let (mut changes, mut ignored) = (0, Vec::new());
    let mut entries = nul_separated(&said);
    while let Some(entry) = entries.next() {
        let Some((status, path)) = entry.split_at_checked(3) else { continue };
        let on_the_way = place.join(path);
        if places.iter().any(|other| other != place && other.starts_with(&on_the_way)) {
            continue;
        }
        if status == "!! " {
            ignored.extend((!is_made_again(path)).then(|| path.to_string()));
            continue;
        }
        changes += 1;
        if status.contains(['R', 'C']) {
            entries.next(); // the old name
        }
    }
    Some((changes, ignored))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::tests::make_test_state;
    use std::fs;
    use std::sync::Arc;

    struct Disk {
        folder: PathBuf,
        state: Arc<AppState>,
        any: Project,
    }

    impl Disk {
        fn new() -> Self {
            let folder = std::env::temp_dir().join(nb_core::new_id("nb-project-folder"));
            fs::create_dir_all(&folder).unwrap();
            let (state, any, _) = make_test_state();
            Self { folder: real_path(&folder).unwrap(), state, any }
        }

        fn project(&self, title: &str, root: &Path) -> Project {
            let project = Project {
                id: nb_core::new_id("proj"),
                title: title.into(),
                workspace_root: root.display().to_string(),
                ..self.any.clone()
            };
            self.state.store.upsert_project(&project).unwrap()
        }

        fn repository(&self, name: &str) -> PathBuf {
            let folder = self.folder.join(name);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("a.txt"), "a").unwrap();
            git(&folder, &["init", "-qb", "main"]);
            git(&folder, &["add", "."]);
            git(&folder, &["commit", "-qm", "one"]);
            folder
        }
    }

    impl Drop for Disk {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }

    fn git(folder: &Path, args: &[&str]) {
        let own = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
        let done = std::process::Command::new("git").arg("-C").arg(folder).args(own).args(args).output().unwrap();
        assert!(done.status.success(), "{args:?}: {}", String::from_utf8_lossy(&done.stderr));
    }

    #[tokio::test]
    async fn folders_that_hold_more_than_the_project_stay() {
        let disk = Disk::new();
        let refused = async |root: &Path| may_go(&disk.state, &disk.project("Mine", root)).await.unwrap_err();
        let home = std::env::home_dir().unwrap();
        assert!(refused(Path::new("/")).await.contains("top of a disk"));
        // The one below the disk itself, such as `/home`. A home folder can lie further down.
        assert!(refused(home.ancestors().collect::<Vec<_>>().iter().rev().nth(1).unwrap()).await.contains("top of a disk"));
        assert!(refused(&home).await.contains("home folder"));
        assert!(refused(std::env::current_exe().unwrap().parent().unwrap()).await.contains("NB Code itself"));
        assert!(refused(&disk.folder.join("gone")).await.contains("no folder at"));
    }

    #[test]
    fn folders_for_everything_stay_and_so_do_those_that_may_not_change() {
        let disk = Disk::new();
        let home = disk.folder.join("me");
        let shop = home.join("Documents/shop");
        fs::create_dir_all(&shop).unwrap();
        let why = |folder: &Path| reason_to_stay(folder, &home, &[]).unwrap_or_default();
        assert_eq!(why(&home), "Your home folder is in it.");
        assert_eq!(why(&home.join("Documents")), "Documents is there for all your files, not only for this project.");
        assert_eq!(why(&shop), "");
        #[cfg(unix)]
        {
            let may = |mode| fs::set_permissions(home.join("Documents"), std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
            may(0o500);
            let refused = why(&shop);
            may(0o700);
            // Root may change everything.
            if std::os::unix::fs::MetadataExt::uid(&home.metadata().unwrap()) != 0 {
                assert_eq!(refused, "NB Code may not change the folder it is in.");
            }
        }
    }

    #[tokio::test]
    async fn the_folder_of_a_project_on_another_computer_stays() {
        let disk = Disk::new();
        let project = disk.project("Shop", &disk.repository("shop"));
        let on = |host: &str| {
            let place = nb_core::ProjectCheckout {
                id: nb_core::new_id("chk"),
                project_id: project.id.clone(),
                host: host.into(),
                workspace_root: project.workspace_root.clone(),
                role: "primary".into(),
                git_remote: None,
                branch: None,
                dirty_files: 0,
                last_commit_ago: None,
                last_seen_at: String::new(),
            };
            disk.state.store.upsert_project_checkout(&place).unwrap();
        };
        on("workshop");
        assert!(may_go(&disk.state, &project).await.unwrap_err().contains("is on workshop"));
        on("mac");
        assert!(may_go(&disk.state, &project).await.is_ok());
    }

    #[tokio::test]
    async fn a_folder_with_another_project_in_it_stays_also_when_that_one_is_hidden() {
        let disk = Disk::new();
        let (work, shop) = (disk.folder.join("work"), disk.repository("work/shop"));
        let (all, inner) = (disk.project("All", &work), disk.project("Shop", &shop));
        disk.state.store.set_project_archived(&inner.id, true).unwrap();
        assert_eq!(may_go(&disk.state, &all).await.unwrap_err(), "Other projects are in it too: Shop. Delete those first.");
        // The one inside can go, and the other way in changes nothing.
        assert_eq!(may_go(&disk.state, &inner).await.unwrap(), shop);
        let link = disk.folder.join("link");
        crate::skills::link(&work, &link).unwrap();
        assert!(may_go(&disk.state, &disk.project("Link", &link)).await.unwrap_err().contains("Shop"));
        // A link in the folder would go too, wherever it leads.
        let (away, out) = (disk.repository("away"), work.join("out"));
        crate::skills::link(&away, &out).unwrap();
        let away = disk.project("Away", &out);
        assert!(may_go(&disk.state, &all).await.unwrap_err().contains("Away"));
        disk.state.store.delete_project(&away.id).unwrap();
        disk.state.store.delete_project(&inner.id).unwrap();
        disk.state.store.delete_project(&all.id).unwrap();
        assert_eq!(may_go(&disk.state, &disk.project("Again", &shop)).await.unwrap(), shop);
    }

    #[tokio::test]
    async fn it_says_what_nobody_has_elsewhere() {
        let disk = Disk::new();
        let shop = disk.repository("shop");
        let project = disk.project("Shop", &shop);
        let only_here = async || look(&disk.state, &project).await.unwrap().git.unwrap();
        let numbers = |it: &OnlyHere| (it.changes, it.commits, it.elsewhere.len());
        let ignored = |it: &OnlyHere| it.ignored.iter().cloned().collect::<Vec<_>>().join(" ");
        assert_eq!(numbers(&only_here().await), (Some(0), Some(1), 0));

        let remote = disk.folder.join("remote.git");
        git(&disk.folder, &["init", "-q", "--bare", "remote.git"]);
        git(&shop, &["remote", "add", "origin", &remote.display().to_string()]);
        git(&shop, &["push", "-q", "origin", "main"]);
        assert_eq!(numbers(&only_here().await), (Some(0), Some(0), 0));

        fs::write(shop.join("a.txt"), "changed").unwrap();
        fs::write(shop.join("new.txt"), "new").unwrap();
        git(&shop, &["worktree", "add", "-q", "../beside"]);
        git(&disk.folder.join("beside"), &["commit", "-q", "--allow-empty", "-m", "two"]);
        assert_eq!(numbers(&only_here().await), (Some(2), Some(1), 1));

        // The worktree on its own: what is committed there stays in the repository.
        let beside = disk.project("Beside", &disk.folder.join("beside"));
        assert_eq!(numbers(&look(&disk.state, &beside).await.unwrap().git.unwrap()), (Some(0), Some(0), 0));

        // Put aside, left out, and in a worktree that Git ignores. What an install makes again is not worth a word.
        git(&shop, &["stash", "-q"]);
        fs::write(shop.join(".git/info/exclude"), ".env\nnode_modules\n.worktrees\n").unwrap();
        fs::create_dir(shop.join("node_modules")).unwrap();
        for file in [".env", "node_modules/a.js"] {
            fs::write(shop.join(file), "a").unwrap();
        }
        git(&shop, &["worktree", "add", "-q", ".worktrees/lane"]);
        fs::write(shop.join(".worktrees/lane/idea.txt"), "an idea").unwrap();
        git(&shop, &["mv", "a.txt", "b.txt"]);
        let found = only_here().await;
        // `new.txt`, the renamed file and the idea.
        assert_eq!((numbers(&found), found.stashes, ignored(&found)), ((Some(3), Some(1), 1), Some(1), ".env".into()));

        // Folders that Git has nothing of, also when there is a repository around them.
        fs::create_dir(disk.folder.join("plain")).unwrap();
        for (title, folder) in [("Plain", disk.folder.join("plain")), ("Ignored", shop.join("node_modules"))] {
            assert!(look(&disk.state, &disk.project(title, &folder)).await.unwrap().git.is_none(), "{title}");
        }
    }

    #[tokio::test]
    async fn the_real_folder_goes_and_so_does_the_link_to_it() {
        let disk = Disk::new();
        let (shop, link) = (disk.repository("shop"), disk.folder.join("link"));
        crate::skills::link(&shop, &link).unwrap();
        let project = disk.project("Shop", &link);
        let folder = may_go(&disk.state, &project).await.unwrap();
        assert_eq!(folder, shop);
        assert!(move_to_trash(&disk.state, &project, &folder).await.unwrap().is_empty());
        assert!(!shop.exists() && !link.is_symlink());
    }
}
