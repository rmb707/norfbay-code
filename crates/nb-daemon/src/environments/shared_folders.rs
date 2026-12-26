//! Which folders of this computer a container may change. The owner said yes to the folder, and nobody expects that to
//! cover what runs on this computer because of a file in it.

use crate::project_folder::holds;
use nb_core::Project;
use std::path::Path;
use walkdir::WalkDir;

/// How much to look through for repositories. A message waits for it.
const MOST: usize = 50_000;
/// Where programs, what starts them and their settings are, next to everything in the home folder that starts with a dot.
const OF_THE_COMPUTER: [&str; 17] = [
    "/Applications",
    "/Library",
    "/System",
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/lib",
    "/lib64",
    "/opt",
    "/proc",
    "/root",
    "/run",
    "/sbin",
    "/sys",
    "/usr",
    "/var/spool",
];
const OF_THE_PERSON: [&str; 2] = ["Applications", "Library"];

/// Git starts programs that the settings and hooks in there name, and writes through links.
fn is_repository(folder: &Path) -> bool {
    folder.join(".git").symlink_metadata().is_ok() || is_git_folder(folder)
}

fn is_git_folder(folder: &Path) -> bool {
    ["HEAD", "objects", "refs"].iter().all(|part| folder.join(part).symlink_metadata().is_ok())
}

/// Why a container may only read `folder`, which is a path without links in it.
pub fn why_only_read(folder: &Path, projects: &[Project]) -> Option<String> {
    let home = std::env::home_dir().unwrap_or_default();
    let hidden = std::fs::read_dir(&home).into_iter().flatten().flatten().map(|entry| entry.path());
    let hidden = hidden.filter(|path| path.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(b".")));
    let searched = std::env::var_os("PATH").unwrap_or_default();
    let searched = std::env::split_paths(&searched).filter(|path| path.is_absolute());
    let usual = OF_THE_COMPUTER.iter().map(|path| path.into()).chain(OF_THE_PERSON.iter().map(|name| home.join(name)));
    let touches = |place: &Path| holds(folder, place) || holds(place, folder);
    if let Some(place) = usual.chain(hidden).chain(searched).find(|place| touches(place)) {
        return Some(format!("programs of this computer or their settings are in `{}`", place.display()));
    }
    if let Some(top) = folder.ancestors().find(|above| is_repository(above)) {
        return Some(format!("it belongs to the Git repository `{}`", top.display()));
    }
    if let Some(project) = projects.iter().find(|project| touches(Path::new(&project.workspace_root))) {
        return Some(format!("it shares files with the project {} in `{}`", project.title, project.workspace_root));
    }
    for (seen, entry) in WalkDir::new(folder).min_depth(1).into_iter().enumerate() {
        let Ok(entry) = entry else { return Some("some of it can't be searched for Git repositories".into()) };
        if seen == MOST {
            return Some("there is too much in it to search it for Git repositories".into());
        }
        let above = entry.path().parent().unwrap_or(folder);
        let name = entry.file_name();
        if name.eq_ignore_ascii_case(".git") || (name == "HEAD" && is_git_folder(above)) {
            return Some(format!("the Git repository `{}` is in it", above.display()));
        }
    }
    None
}
