//! One daemon per folder: a second one, on another port, would take the running work of the first for work that a crash
//! cut off.
use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use anyhow::Context;

/// The system gives the lock back when a daemon ends, however it ends. Some network drives have no locks.
pub(crate) fn home(home: &Path) -> anyhow::Result<File> {
    claim(home, File::try_lock)
}

fn claim(home: &Path, try_lock: impl Fn(&File) -> Result<(), TryLockError>) -> anyhow::Result<File> {
    let path = home.join("nbd.lock");
    let lock = File::create(&path).with_context(|| format!("could not create {}", path.display()))?;
    // The daemon before this one may still be ending its work.
    for _ in 0..50 {
        match try_lock(&lock) {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(100)),
            Err(TryLockError::Error(e)) if e.kind() == ErrorKind::Interrupted => {}
            Err(TryLockError::Error(e)) => anyhow::bail!(
                "The drive of the folder {} can't tell whether another NB Code uses it ({e}). Set NB_CODE_HOME to a folder on a drive of this computer.",
                home.display()
            ),
        }
    }
    anyhow::bail!("NB Code is already running with the folder {}. Quit it first, or set NB_CODE_HOME to another folder.", home.display())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Error;

    fn folder() -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-claim"));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// Some network drives can't lock. Two daemons there would each settle and restart the other's work.
    #[test]
    fn a_folder_that_cannot_tell_two_apart_is_refused() {
        let folder = folder();
        let refused = claim(&folder, |_| Err(TryLockError::Error(ErrorKind::Unsupported.into()))).unwrap_err().to_string();
        assert!(refused.contains(&folder.display().to_string()) && refused.contains("NB_CODE_HOME"), "{refused}");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_signal_in_between_does_not_keep_it_from_starting() {
        let (folder, interrupted) = (folder(), std::cell::Cell::new(false));
        let once = |lock: &File| {
            if interrupted.replace(true) { lock.try_lock() } else { Err(TryLockError::Error(Error::from(ErrorKind::Interrupted))) }
        };
        let _held = claim(&folder, once).unwrap();
        assert!(matches!(File::open(folder.join("nbd.lock")).unwrap().try_lock(), Err(TryLockError::WouldBlock)));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
