//! Which folder, chat and helper the programs belong to that NB Code starts. An agent's work can go on in a program that
//! lost its parent, and macOS tells nobody what its own programs were started with. So NB Code writes it into their
//! environment and also remembers it.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use tokio::process::{Child, Command};

/// The folder a program was started in, wherever it goes from there.
pub const FOLDER: &str = "NB_CODE_STARTED_IN";
/// The chat a command belongs to. Unlike `THREAD` it gives NB Code's tools nobody to act for.
pub const CHAT: &str = "NB_CODE_STARTED_FOR";
pub const THREAD: &str = "NB_CODE_THREAD_ID";
pub const LANE: &str = "NB_CODE_LANE_ID";

/// For whom a program works, as far as that is known.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Started {
    pub thread: Option<String>,
    pub lane: Option<String>,
    pub folder: Option<PathBuf>,
}

impl Started {
    /// Reads one of the variables above, and leaves out any other.
    pub fn read(&mut self, name: &str, value: &str) {
        match name {
            THREAD | CHAT => self.thread = Some(value.into()),
            LANE => self.lane = Some(value.into()),
            FOLDER => self.folder = Some(value.into()),
            _ => {}
        }
    }

    pub fn is_unknown(&self) -> bool {
        *self == Self::default()
    }
}

/// By the number of the program, which is also that of its group when it has one of its own.
static PROGRAMS: Mutex<BTreeMap<u32, Started>> = Mutex::new(BTreeMap::new());

fn programs() -> MutexGuard<'static, BTreeMap<u32, Started>> {
    PROGRAMS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts a program and remembers for whom. The one that `command` names in `FOLDER` counts before the folder it runs in.
pub fn start(command: &mut Command) -> std::io::Result<Child> {
    let mut started = Started { folder: command.as_std().get_current_dir().map(Into::into), ..Started::default() };
    for (name, value) in command.as_std().get_envs() {
        if let (Some(name), Some(value)) = (name.to_str(), value.and_then(OsStr::to_str)) {
            started.read(name, value);
        }
    }
    if let Some(folder) = &started.folder {
        command.env(FOLDER, folder);
    }
    let child = command.spawn()?;
    child.id().into_iter().for_each(|id| remember(id, started.clone()));
    Ok(child)
}

pub fn remember(program: u32, started: Started) {
    let mut programs = programs();
    programs.retain(|&program, _| is_there(program));
    programs.insert(program, started);
}

/// For whom NB Code started this program, or the one that leads its group.
pub fn known(program: i32) -> Option<Started> {
    let programs = programs();
    let find = |id: i32| programs.get(&u32::try_from(id).ok()?).cloned();
    find(program).or_else(|| find(group_of(program)?))
}

#[cfg(unix)]
fn group_of(program: i32) -> Option<i32> {
    // SAFETY: only reads a number.
    Some(unsafe { libc::getpgid(program) }).filter(|group| *group > 0)
}

#[cfg(not(unix))]
fn group_of(_: i32) -> Option<i32> {
    None
}

/// Whether the program or something in its group is still there.
#[cfg(unix)]
fn is_there(program: u32) -> bool {
    let id = program as i32;
    // SAFETY: signal 0 only asks whether there is anybody.
    unsafe { libc::kill(id, 0) == 0 || libc::kill(-id, 0) == 0 }
}

#[cfg(not(unix))]
fn is_there(_: u32) -> bool {
    // Nobody asks there: Windows doesn't say which program opened a connection.
    false
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn what_leaves_its_parent_is_still_known_by_its_group() {
        let folder = std::env::temp_dir().canonicalize().unwrap().join(crate::new_id("nb-started"));
        std::fs::create_dir_all(&folder).unwrap();
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", "echo \"$NB_CODE_STARTED_IN\" > folder; env -i sleep 30 & echo $! > left"]).current_dir(&folder);
        start(shell.env(CHAT, "thr_1").process_group(0)).unwrap().wait().await.unwrap();
        let said = |file: &str| std::fs::read_to_string(folder.join(file)).unwrap().trim().to_string();
        assert_eq!(said("folder"), folder.to_string_lossy());
        let left: i32 = said("left").parse().unwrap();
        let started = Started { thread: Some("thr_1".into()), lane: None, folder: Some(folder.clone()) };
        assert_eq!(known(left), Some(started));
        // SAFETY: only sends a signal to the program above.
        unsafe { libc::kill(left, libc::SIGKILL) };
        assert_eq!(known(std::process::id() as i32), None);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
