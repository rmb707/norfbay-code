use super::{Entry, only_files};
use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const TOO_MANY_LINKS: i32 = libc::ELOOP;
/// The name of a folder in itself.
pub const ITSELF: &str = ".";

/// Opens a folder only to go through it, which needs no right to list it.
#[cfg(any(target_os = "linux", target_os = "android"))]
const THROUGH: libc::c_int = libc::O_DIRECTORY | libc::O_PATH;
/// With `O_SEARCH`, which `libc` has no name for.
#[cfg(target_vendor = "apple")]
const THROUGH: libc::c_int = libc::O_DIRECTORY | 0x4000_0000;
#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
const THROUGH: libc::c_int = libc::O_DIRECTORY;

#[derive(Clone)]
pub struct Name {
    folder: Arc<File>,
    name: CString,
}

pub fn open_top(top: &Path) -> Result<File> {
    std::fs::OpenOptions::new().read(true).custom_flags(THROUGH | libc::O_NOFOLLOW).open(top)
}

fn done(result: libc::c_int) -> Result<()> {
    if result < 0 { Err(Error::last_os_error()) } else { Ok(()) }
}

// SAFETY, for all of these calls: the folder is open and the name ends with a zero for as long as they take.
impl Name {
    pub fn new(folder: &Arc<File>, name: &OsStr) -> Result<Self> {
        Ok(Self { folder: folder.clone(), name: CString::new(name.as_bytes())? })
    }

    #[cfg(target_os = "macos")]
    pub fn parts(&self) -> (libc::c_int, CString) {
        (self.folder.as_raw_fd(), self.name.clone())
    }

    pub fn beside(&self, name: &str) -> Result<Self> {
        Self::new(&self.folder, OsStr::new(name))
    }

    /// Never follows a link and never waits, as a pipe that someone put there meanwhile would make it.
    fn open(&self, how: libc::c_int) -> Result<File> {
        let how = how | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        let file = unsafe { libc::openat(self.folder.as_raw_fd(), self.name.as_ptr(), how, 0o666 as libc::c_uint) };
        done(file)?;
        // SAFETY: it was just opened, and nobody else has it.
        Ok(unsafe { File::from_raw_fd(file) })
    }

    pub fn open_to_read(&self) -> Result<File> {
        only_files(matches!(self.kind()?, libc::S_IFREG | libc::S_IFDIR))?;
        let file = self.open(libc::O_RDONLY)?;
        let meta = file.metadata()?;
        only_files(meta.is_file() || meta.is_dir()).map(|()| file)
    }

    pub fn open_to_write(&self) -> Result<File> {
        only_files(self.kind()? == libc::S_IFREG)?;
        let file = self.open(libc::O_WRONLY)?;
        only_files(file.metadata()?.is_file()).map(|()| file)
    }

    pub fn open_folder(&self) -> Result<File> {
        self.open(THROUGH)
    }

    pub fn create(&self) -> Result<File> {
        self.open(libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)
    }

    /// `walked` is how it was found, which is without links. Fails when nothing is there.
    pub fn real(&self, walked: PathBuf) -> Result<PathBuf> {
        self.kind().map(|_| walked)
    }

    /// `S_IFREG` for a file, and so on.
    fn kind(&self) -> Result<libc::mode_t> {
        let mut about = std::mem::MaybeUninit::<libc::stat>::uninit();
        done(unsafe { libc::fstatat(self.folder.as_raw_fd(), self.name.as_ptr(), about.as_mut_ptr(), libc::AT_SYMLINK_NOFOLLOW) })?;
        // SAFETY: the call filled it in, because it succeeded.
        Ok(unsafe { about.assume_init() }.st_mode & libc::S_IFMT)
    }

    pub fn is_folder(&self) -> Result<bool> {
        Ok(self.kind()? == libc::S_IFDIR)
    }

    /// Where it leads, if it is a link.
    pub fn link(&self) -> Result<Option<PathBuf>> {
        let mut to = vec![0u8; libc::PATH_MAX as usize];
        let length = unsafe { libc::readlinkat(self.folder.as_raw_fd(), self.name.as_ptr(), to.as_mut_ptr().cast(), to.len()) };
        let Ok(length) = usize::try_from(length) else {
            let error = Error::last_os_error();
            let is_no_link = error.raw_os_error() == Some(libc::EINVAL) || error.kind() == ErrorKind::NotFound;
            return if is_no_link { Ok(None) } else { Err(error) };
        };
        to.truncate(length);
        Ok(Some(OsString::from_vec(to).into()))
    }

    pub fn make_folder(&self) -> Result<()> {
        match done(unsafe { libc::mkdirat(self.folder.as_raw_fd(), self.name.as_ptr(), 0o777) }) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
            made => made,
        }
    }

    pub fn remove(&self, folder: bool) -> Result<()> {
        let how = if folder { libc::AT_REMOVEDIR } else { 0 };
        done(unsafe { libc::unlinkat(self.folder.as_raw_fd(), self.name.as_ptr(), how) })
    }

    pub fn rename_to(&self, to: &Self) -> Result<()> {
        let (from, into) = (self.folder.as_raw_fd(), to.folder.as_raw_fd());
        done(unsafe { libc::renameat(from, self.name.as_ptr(), into, to.name.as_ptr()) })
    }

    pub fn entries(&self) -> Result<Vec<Entry>> {
        let folder = Arc::new(self.open(libc::O_DIRECTORY)?);
        let list = folder.try_clone()?.into_raw_fd();
        let stream = unsafe { libc::fdopendir(list) };
        if stream.is_null() {
            let error = Error::last_os_error();
            // SAFETY: it is still ours, because nothing took it.
            drop(unsafe { File::from_raw_fd(list) });
            return Err(error);
        }
        let mut found = Vec::new();
        loop {
            // SAFETY: the stream is open until the end of this function, and an entry is read before the next one.
            let entry = unsafe { libc::readdir(stream) };
            if entry.is_null() {
                break;
            }
            let name = OsStr::from_bytes(unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes()).to_os_string();
            if name == "." || name == ".." {
                continue;
            }
            // Not every disk says it in the list.
            let kind = Self::new(&folder, &name)?.kind().unwrap_or(0);
            found.push(Entry { name, is_dir: kind == libc::S_IFDIR, is_file: kind == libc::S_IFREG });
        }
        unsafe { libc::closedir(stream) };
        Ok(found)
    }
}
