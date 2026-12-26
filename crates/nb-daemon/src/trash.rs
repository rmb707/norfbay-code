//! Moves a folder to the Trash, where the person can take it out again.
use anyhow::{Context, Result, bail};
use nb_core::files::identity;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// It only renames the folder, but a busy computer takes its time to start a program.
const PATIENCE: Duration = Duration::from_secs(120);

pub async fn move_there(folder: &Path) -> Result<()> {
    let which = identity(folder, false);
    if cfg!(target_os = "macos") && !nb_core::is_trial() {
        with_foundation(folder).await?;
    } else if cfg!(windows) && !nb_core::is_trial() {
        #[cfg(windows)]
        {
            let folder = folder.to_path_buf();
            tokio::task::spawn_blocking(move || {
                until_free(&folder);
                recycle(&folder)
            })
            .await??;
        }
    } else {
        let folder = folder.to_path_buf();
        tokio::task::spawn_blocking(move || {
            #[cfg(windows)]
            until_free(&folder);
            put_away(&folder, &home_trash())
        })
        .await??;
    }
    if still_there(folder, which) {
        bail!("{} may not be moved", folder.display());
    }
    Ok(())
}

/// Windows moves no folder in which a program works. NB Code's own Git, which looks for changes there, is soon done.
#[cfg(windows)]
fn until_free(folder: &Path) {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_FLAG_BACKUP_SEMANTICS};
    let mut to_move = OpenOptions::new();
    to_move.access_mode(DELETE).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    for _ in 0..50 {
        if to_move.open(folder).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The Recycle Bin. Windows deletes for good what is too large for it, and what is on a disk without one.
#[cfg(windows)]
fn recycle(folder: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
        SHQUERYRBINFO, SHQueryRecycleBinW,
    };
    let folder = nb_core::files::real_path(folder)?;
    let ends = |path: &Path, zeros: usize| path.as_os_str().encode_wide().chain(std::iter::repeat_n(0, zeros)).collect::<Vec<u16>>();
    let disk = ends(folder.ancestors().last().context("no disk")?, 1);
    let from = ends(&folder, 2);
    // SAFETY: both texts end the way Windows wants it and live until the calls are over.
    unsafe {
        let mut bin: SHQUERYRBINFO = std::mem::zeroed();
        bin.cbSize = size_of::<SHQUERYRBINFO>() as u32;
        if SHQueryRecycleBinW(disk.as_ptr(), &mut bin) != 0 {
            bail!("the disk of {} has no Recycle Bin", folder.display());
        }
        let mut wanted: SHFILEOPSTRUCTW = std::mem::zeroed();
        (wanted.wFunc, wanted.pFrom) = (FO_DELETE, from.as_ptr());
        // The last one makes Windows ask before it deletes something for good.
        wanted.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING) as u16;
        let failed = SHFileOperationW(&mut wanted);
        if failed != 0 || wanted.fAnyOperationsAborted != 0 {
            bail!("Windows could not move {} to the Recycle Bin (error {failed}). A program may still use it.", folder.display());
        }
    }
    Ok(())
}

/// For a folder that may not be moved, macOS puts a copy in the Trash and calls that done. A new folder in its place is
/// something else: a program that still runs makes one when it saves a file.
fn still_there(folder: &Path, which: Option<(u64, u64)>) -> bool {
    which.is_some() && identity(folder, false) == which
}

/// Foundation finds the Trash of the disk that the folder is on. The Finder would first ask the person whether NB Code may control it.
async fn with_foundation(folder: &Path) -> Result<()> {
    const SCRIPT: &str = "ObjC.import('Foundation'); function run([path]) {
        const error = $();
        const folder = $.NSURL.fileURLWithPathIsDirectory(path, true);
        return $.NSFileManager.defaultManager.trashItemAtURLResultingItemURLError(folder, null, error) ? '' : error.localizedDescription.js;
    }";
    let mut moves = tokio::process::Command::new("/usr/bin/osascript");
    moves.args(["-l", "JavaScript", "-e", SCRIPT]).arg(folder);
    let done = nb_core::running::output(&mut moves, PATIENCE).await.context("could not run osascript")?;
    let why = if done.status.success() { &done.stdout } else { &done.stderr };
    match String::from_utf8_lossy(why).trim() {
        "" if done.status.success() => Ok(()),
        why => bail!("{why}"),
    }
}

/// What is only tried out stays out of the person's own Trash.
fn home_trash() -> PathBuf {
    if nb_core::is_trial() {
        return nb_core::nb_home_dir().join("Trash");
    }
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|folder| folder.is_absolute());
    data.unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(".local/share")).join("Trash")
}

/// The Trash of Linux desktops: <https://specifications.freedesktop.org/trash-spec/latest/>
fn put_away(folder: &Path, trash: &Path) -> Result<()> {
    let moved = match put_in(folder, trash, folder) {
        #[cfg(unix)]
        Err(e) if e.kind() == ErrorKind::CrossesDevices => {
            let disk = top_of_disk(folder)?;
            // SAFETY: getuid has no preconditions and cannot fail.
            let own = disk.join(format!(".Trash-{}", unsafe { libc::getuid() }));
            put_in(folder, &own, folder.strip_prefix(&disk)?)
        }
        moved => moved,
    };
    moved.with_context(|| format!("could not move {} to the Trash", folder.display()))
}

#[cfg(unix)]
fn top_of_disk(folder: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let disk = folder.metadata()?.dev();
    let same = folder.ancestors().take_while(|it| it.metadata().is_ok_and(|it| it.dev() == disk));
    Ok(same.last().unwrap_or(folder).to_path_buf())
}

/// `from` is what the Trash remembers as its place.
fn put_in(folder: &Path, trash: &Path, from: &Path) -> io::Result<()> {
    let (files, notes) = (trash.join("files"), trash.join("info"));
    for part in [&files, &notes] {
        nb_core::files::private_folder(part)?;
    }
    let name = folder.file_name().ok_or(ErrorKind::InvalidInput)?.to_string_lossy();
    let (name, note, mut file) = free_name(&name, &files, &notes)?;
    let written = write!(
        file,
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        from.to_string_lossy().split('/').map(crate::nb_mcp::percent_encode).collect::<Vec<_>>().join("/"),
        chrono::Local::now().format("%Y-%m-%dT%H:%M:%S")
    );
    written.and_then(|()| fs::rename(folder, files.join(name))).inspect_err(|_| {
        let _ = fs::remove_file(note);
    })
}

/// Several projects can have folders of the same name. Whoever makes the note has the name.
fn free_name(name: &str, files: &Path, notes: &Path) -> io::Result<(String, PathBuf, File)> {
    for n in 1.. {
        let name = if n == 1 { name.to_string() } else { format!("{name}.{n}") };
        if files.join(&name).symlink_metadata().is_ok() {
            continue;
        }
        let note = notes.join(format!("{name}.trashinfo"));
        match OpenOptions::new().write(true).create_new(true).open(&note) {
            Ok(file) => return Ok((name, note, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    unreachable!("numbers don't run out")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Self {
            let folder = std::env::temp_dir().join(nb_core::new_id("nb-trash"));
            fs::create_dir_all(&folder).unwrap();
            Self(folder.canonicalize().unwrap())
        }

        fn project(&self, parent: &str) -> PathBuf {
            let folder = self.0.join(parent).join("my shop é");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("from.txt"), parent).unwrap();
            folder
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // The note is for the desktops of Linux.
    #[cfg(unix)]
    #[test]
    fn folders_of_the_same_name_can_all_be_taken_out_again() {
        let folder = Folder::new();
        let trash = folder.0.join("Trash");
        for parent in ["a", "b"] {
            let project = folder.project(parent);
            put_away(&project, &trash).unwrap();
            assert!(!project.exists());
        }
        for (name, parent) in [("my shop é", "a"), ("my shop é.2", "b")] {
            assert_eq!(fs::read_to_string(trash.join("files").join(name).join("from.txt")).unwrap(), parent);
            let note = fs::read_to_string(trash.join("info").join(format!("{name}.trashinfo"))).unwrap();
            assert!(
                note.starts_with("[Trash Info]\nPath=/") && note.contains(&format!("/{parent}/my%20shop%20%C3%A9\nDeletionDate=")),
                "{note}"
            );
        }
    }

    #[test]
    fn a_folder_that_cannot_be_moved_leaves_no_note() {
        let folder = Folder::new();
        let trash = folder.0.join("Trash");
        assert!(put_away(&folder.0.join("gone"), &trash).is_err());
        assert_eq!(fs::read_dir(trash.join("info")).unwrap().count(), 0);
    }

    #[test]
    fn a_new_folder_in_its_place_is_not_the_one_that_went() {
        let folder = Folder::new();
        let project = folder.project("a");
        let which = identity(&project, false);
        assert!(still_there(&project, which));
        put_away(&project, &folder.0.join("Trash")).unwrap();
        assert!(!still_there(&project, which));
        folder.project("a");
        assert!(!still_there(&project, which));
    }

    /// What happens to a folder that can go is not tried here, because that would fill the person's own Recycle Bin.
    #[cfg(windows)]
    #[test]
    fn a_folder_that_a_program_uses_stays_whole() {
        let folder = Folder::new();
        let project = folder.project("a");
        let used = std::os::windows::fs::OpenOptionsExt::share_mode(fs::OpenOptions::new().read(true), 0).open(project.join("from.txt"));
        assert!(recycle(&project).is_err());
        drop(used);
        assert_eq!(fs::read_to_string(project.join("from.txt")).unwrap(), "a");
    }

    /// The reason has to come out of the script as a sentence. What the script does with a folder that is there is not
    /// tried here, because that would fill the person's own Trash.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_says_why_a_folder_does_not_go() {
        let folder = Folder::new();
        let error = with_foundation(&folder.0.join("gone")).await.unwrap_err().to_string();
        assert!(error.contains("gone"), "{error}");
    }
}
