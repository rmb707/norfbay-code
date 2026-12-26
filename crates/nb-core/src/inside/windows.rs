use super::{Entry, leads_out, only_files};
use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io::{Error, ErrorKind, Result};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem as nt;
use windows_sys::Win32::Foundation::{
    ERROR_CANT_RESOLVE_FILENAME, ERROR_NO_MORE_FILES, NTSTATUS, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, RtlNtStatusToDosError,
    UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FULL_DIR_INFO, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FileFullDirectoryInfo, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
    MAXIMUM_REPARSE_DATA_BUFFER_SIZE, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::{DeviceIoControl, IO_STATUS_BLOCK};
use windows_sys::Win32::System::Ioctl::FSCTL_GET_REPARSE_POINT;
use windows_sys::Win32::System::SystemServices::{IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK};

pub const TOO_MANY_LINKS: i32 = ERROR_CANT_RESOLVE_FILENAME as i32;
/// The name of a folder in itself.
pub const ITSELF: &str = "";

#[derive(Clone)]
pub struct Name {
    folder: Arc<File>,
    name: Vec<u16>,
}

pub fn open_top(top: &Path) -> Result<File> {
    let how = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    no_link(std::fs::OpenOptions::new().read(true).custom_flags(how).open(top)?)
}

/// A link, or something else that other programs than Windows itself give a meaning.
fn is_link(meta: &Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn is_folder(meta: &Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 && !is_link(meta)
}

fn no_link(file: File) -> Result<File> {
    if is_link(&file.metadata()?) { Err(leads_out()) } else { Ok(file) }
}

fn done(result: NTSTATUS) -> Result<()> {
    // SAFETY: it only looks a number up.
    if result < 0 { Err(Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(result) } as i32)) } else { Ok(()) }
}

fn number(bytes: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?).into())
}

/// Where a link leads. What it says begins at different places for the two kinds.
fn target(link: &[u8]) -> Option<PathBuf> {
    let names = match u32::from_le_bytes(link.get(..4)?.try_into().ok()?) {
        IO_REPARSE_TAG_SYMLINK => 20,
        IO_REPARSE_TAG_MOUNT_POINT => 16,
        _ => return None,
    };
    let from = names + number(link, 8)?;
    let name = link.get(from..from + number(link, 10)?)?;
    let name: Vec<u16> = name.as_chunks().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    // The system's own way to write `\\?\`.
    let own: Vec<u16> = r"\??\".encode_utf16().collect();
    let name = match name.strip_prefix(&own[..]) {
        Some(rest) => r"\\?\".encode_utf16().chain(rest.iter().copied()).collect(),
        None => name,
    };
    Some(OsString::from_wide(&name).into())
}

impl Name {
    /// A colon would lead to a second content of a file, or make a folder look like a file.
    pub fn new(folder: &Arc<File>, name: &OsStr) -> Result<Self> {
        let name: Vec<u16> = name.encode_wide().collect();
        if name.len() > usize::from(u16::MAX / 2) || name.iter().any(|c| [0, b':'.into(), b'/'.into(), b'\\'.into()].contains(c)) {
            return Err(Error::new(ErrorKind::InvalidInput, "Windows has no files with such a name"));
        }
        Ok(Self { folder: folder.clone(), name })
    }

    pub fn beside(&self, name: &str) -> Result<Self> {
        Self::new(&self.folder, OsStr::new(name))
    }

    /// Never follows a link: neither the last one, which it opens itself, nor one that a folder on the way became. Names such
    /// as `NUL` are files here, because the system's own call doesn't know them as devices.
    fn open(&self, access: u32, disposition: u32, options: u32) -> Result<File> {
        let length = (self.name.len() * 2) as u16;
        let name = UNICODE_STRING { Length: length, MaximumLength: length, Buffer: self.name.as_ptr().cast_mut() };
        let what = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: self.folder.as_raw_handle(),
            ObjectName: &name,
            Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
            ..Default::default()
        };
        let access = access | SYNCHRONIZE | FILE_READ_ATTRIBUTES;
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let options = options | nt::FILE_OPEN_REPARSE_POINT | nt::FILE_OPEN_FOR_BACKUP_INTENT | nt::FILE_SYNCHRONOUS_IO_NONALERT;
        let (mut file, mut status) = (std::ptr::null_mut(), IO_STATUS_BLOCK::default());
        // SAFETY: the folder is open, and everything it points to lives until it returns.
        done(unsafe {
            nt::NtCreateFile(
                &mut file,
                access,
                &what,
                &mut status,
                std::ptr::null(),
                FILE_ATTRIBUTE_NORMAL,
                share,
                disposition,
                options,
                std::ptr::null(),
                0,
            )
        })?;
        // SAFETY: it was just opened, and nobody else has it.
        Ok(unsafe { File::from_raw_handle(file) })
    }

    pub fn open_to_read(&self) -> Result<File> {
        no_link(self.open(FILE_GENERIC_READ, nt::FILE_OPEN, 0)?)
    }

    pub fn open_to_write(&self) -> Result<File> {
        let file = no_link(self.open(FILE_GENERIC_WRITE, nt::FILE_OPEN, 0)?)?;
        only_files(file.metadata()?.is_file()).map(|()| file)
    }

    pub fn open_folder(&self) -> Result<File> {
        no_link(self.open(FILE_GENERIC_READ, nt::FILE_OPEN, nt::FILE_DIRECTORY_FILE)?)
    }

    pub fn create(&self) -> Result<File> {
        self.open(FILE_GENERIC_WRITE, nt::FILE_CREATE, nt::FILE_NON_DIRECTORY_FILE)
    }

    /// As Windows itself writes it: with long names, and capitals as they are on the disk. Fails when nothing is there.
    pub fn real(&self, _walked: PathBuf) -> Result<PathBuf> {
        let file = no_link(self.open(0, nt::FILE_OPEN, 0)?)?;
        let mut path = vec![0u16; 512];
        loop {
            // SAFETY: it writes at most as much as there is room for.
            let length = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), path.as_mut_ptr(), path.len() as u32, 0) } as usize;
            if length == 0 {
                return Err(Error::last_os_error());
            }
            if length < path.len() {
                return Ok(OsString::from_wide(&path[..length]).into());
            }
            path.resize(length, 0);
        }
    }

    /// Asks for nothing that a program which has the file open could refuse.
    pub fn is_folder(&self) -> Result<bool> {
        Ok(is_folder(&self.open(0, nt::FILE_OPEN, 0)?.metadata()?))
    }

    /// Where it leads, if it is a link.
    pub fn link(&self) -> Result<Option<PathBuf>> {
        self.link_data()?.map(|link| target(&link).ok_or_else(leads_out)).transpose()
    }

    /// The other kind of link to a folder, which anyone may make.
    pub fn is_junction(&self) -> Result<bool> {
        Ok(self.link_data()?.is_some_and(|link| link.starts_with(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes())))
    }

    /// What the disk keeps for a link.
    fn link_data(&self) -> Result<Option<Vec<u8>>> {
        let file = match self.open(0, nt::FILE_OPEN, 0) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            file => file?,
        };
        if !is_link(&file.metadata()?) {
            return Ok(None);
        }
        let mut link = vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
        let mut length = 0;
        // SAFETY: it writes at most as much as there is room for.
        let read = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_GET_REPARSE_POINT,
                std::ptr::null(),
                0,
                link.as_mut_ptr().cast(),
                link.len() as u32,
                &mut length,
                std::ptr::null_mut(),
            )
        };
        if read == 0 {
            return Err(Error::last_os_error());
        }
        link.truncate(length as usize);
        Ok(Some(link))
    }

    pub fn make_folder(&self) -> Result<()> {
        match self.open(0, nt::FILE_CREATE, nt::FILE_DIRECTORY_FILE) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
            made => made.map(drop),
        }
    }

    pub fn remove(&self, folder: bool) -> Result<()> {
        let file = self.open(DELETE, nt::FILE_OPEN, 0)?;
        let meta = file.metadata()?;
        if folder != is_folder(&meta) {
            return Err(if folder { ErrorKind::NotADirectory } else { ErrorKind::IsADirectory }.into());
        }
        let how = nt::FILE_DISPOSITION_DELETE | nt::FILE_DISPOSITION_POSIX_SEMANTICS | nt::FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE;
        set(&file, nt::FileDispositionInformationEx, &how.to_le_bytes())
    }

    /// Both are in the same folder, so the name alone says where.
    pub fn rename_to(&self, to: &Self) -> Result<()> {
        let file = self.open(DELETE, nt::FILE_OPEN, 0)?;
        let name = std::mem::offset_of!(nt::FILE_RENAME_INFORMATION, FileName);
        // Whole numbers, because the beginning of the structure needs their alignment.
        let mut new = vec![0u64; (name + to.name.len() * 2).div_ceil(8).max(size_of::<nt::FILE_RENAME_INFORMATION>().div_ceil(8))];
        let about = new.as_mut_ptr().cast::<nt::FILE_RENAME_INFORMATION>();
        // SAFETY: there is room for the structure and the whole name after it.
        let new = unsafe {
            (*about).Anonymous.Flags = nt::FILE_RENAME_REPLACE_IF_EXISTS | nt::FILE_RENAME_POSIX_SEMANTICS;
            (*about).FileNameLength = (to.name.len() * 2) as u32;
            std::ptr::copy_nonoverlapping(to.name.as_ptr(), about.cast::<u8>().add(name).cast(), to.name.len());
            std::slice::from_raw_parts(new.as_ptr().cast::<u8>(), new.len() * 8)
        };
        set(&file, nt::FileRenameInformationEx, new)
    }

    pub fn entries(&self) -> Result<Vec<Entry>> {
        let folder = self.open_folder()?;
        let mut found = Vec::new();
        // Whole numbers, because each entry begins at a multiple of 8.
        let mut list = vec![0u64; 8 * 1024];
        loop {
            let size = (list.len() * 8) as u32;
            // SAFETY: it writes at most as much as there is room for.
            let read =
                unsafe { GetFileInformationByHandleEx(folder.as_raw_handle(), FileFullDirectoryInfo, list.as_mut_ptr().cast(), size) };
            if read == 0 {
                let error = Error::last_os_error();
                return if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) { Ok(found) } else { Err(error) };
            }
            let mut at = 0;
            loop {
                // SAFETY: Windows filled the list in, and says itself where the next entry begins and how long a name is.
                let (next, attributes, name) = unsafe {
                    let one = list.as_ptr().cast::<u8>().add(at).cast::<FILE_FULL_DIR_INFO>();
                    let name = std::slice::from_raw_parts((&raw const (*one).FileName).cast(), (*one).FileNameLength as usize / 2);
                    ((*one).NextEntryOffset as usize, (*one).FileAttributes, OsString::from_wide(name))
                };
                if name != "." && name != ".." {
                    let is_link = attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                    let is_dir = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
                    found.push(Entry { name, is_dir: is_dir && !is_link, is_file: !is_dir && !is_link });
                }
                if next == 0 {
                    break;
                }
                at += next;
            }
        }
    }
}

fn set(file: &File, what: i32, value: &[u8]) -> Result<()> {
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: the file is open and the value is as long as it says.
    done(unsafe { nt::NtSetInformationFile(file.as_raw_handle(), &mut status, value.as_ptr().cast(), value.len() as u32, what) })
}
