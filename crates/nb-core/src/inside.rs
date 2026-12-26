//! Reads and writes files of projects.
//!
//! Someone who works in a container or on another computer can put links into their copy of a project, even while NB Code
//! looks at it. So can an agent in the sandbox, and what NB Code does itself isn't in there. In a copy with files from
//! outside and in the folders of such an agent, links therefore lead only to other files of the same folder. Every folder
//! on the way is held open, so what was looked at is what is read or written. In all other folders links lead wherever
//! their owner wants.

use crate::outside;
use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;

/// The way to a file through folders that are held open. Nobody can put another folder in the place of those.
#[cfg_attr(unix, path = "inside/unix.rs")]
#[cfg_attr(windows, path = "inside/windows.rs")]
mod held;

/// As many as Linux follows.
const MOST_LINKS: usize = 40;

/// Where a file is or will be.
#[derive(Clone)]
pub struct Place {
    path: PathBuf,
    /// Where links lead nowhere else: the folder it is in, and its name there.
    held: Option<held::Name>,
}

/// What a folder holds. A link is neither a folder nor a file.
pub struct Entry {
    pub name: OsString,
    pub is_dir: bool,
    pub is_file: bool,
}

/// Follows links to where `path` leads. The file itself doesn't have to exist.
pub fn place(path: &Path) -> Result<Place> {
    find(path, true, false)
}

/// The same for a file to write. Makes the folders it needs.
pub fn place_to_write(path: &Path) -> Result<Place> {
    find(path, true, true)
}

/// Doesn't follow `path` itself when that is a link.
pub fn place_of_link(path: &Path) -> Result<Place> {
    find(path, false, false)
}

/// Whether `path` by itself, without any link, is on another computer or a device. Windows signs the user in on that computer
/// as soon as anyone looks there.
pub fn is_far(path: &Path) -> bool {
    far(path).is_some()
}

/// Which other computer or device that is.
pub(crate) fn far(path: &Path) -> Option<String> {
    let mut parts = path.components();
    match parts.next()? {
        Component::Prefix(at) => match at.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => None,
            Prefix::UNC(computer, share) | Prefix::VerbatimUNC(computer, share) => {
                Some(format!(r"{}\{}", computer.display(), share.display()).to_lowercase())
            }
            Prefix::DeviceNS(device) => {
                let is_drive = |name: &OsStr| matches!(name.as_encoded_bytes(), [letter, b':'] if letter.is_ascii_alphabetic());
                if is_drive(device) || device == "." && parts.next().is_some_and(|next| is_drive(next.as_os_str())) {
                    None
                } else {
                    Some(at.as_os_str().display().to_string())
                }
            }
            _ => Some(at.as_os_str().display().to_string()),
        },
        // The system's own way to write `\\?\`.
        Component::RootDir if cfg!(windows) => parts.next().filter(|name| name.as_os_str() == "??").map(|_| "??".into()),
        _ => None,
    }
}

/// `path` as someone else wrote it, from `folder`. Fails for another computer than the one `folder` is on.
pub fn join(folder: &Path, path: impl AsRef<Path>) -> Result<PathBuf> {
    let joined = folder.join(path);
    if is_far(&joined) && far(&joined) != far(folder) { Err(leads_far()) } else { Ok(joined) }
}

fn find(path: &Path, follow: bool, make: bool) -> Result<Place> {
    if let Some((top, inside)) = outside::shut_in(path) {
        return walk(&top, &inside, follow, make);
    }
    if make && let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    Ok(Place { path: path.into(), held: None })
}

/// The path without links. Fails when nothing is there.
pub fn real(path: &Path) -> Result<PathBuf> {
    let Some((top, _)) = outside::shut_in(path) else { return path.canonicalize() };
    let place = place(path)?;
    let Some(name) = &place.held else { return Ok(place.path) };
    let real = name.real(place.path)?;
    if real.starts_with(top) { Ok(real) } else { Err(leads_out()) }
}

pub fn open(path: &Path) -> Result<File> {
    place(path)?.open()
}

/// The place of a file in `folder`, which links don't lead out of here, whoever writes there. Makes the folders it needs.
pub fn place_to_write_in(folder: &Path, file: &Path) -> Result<Place> {
    walk(folder, file, true, true)
}

/// Opens a file there.
pub fn open_in(folder: &Path, file: &Path) -> Result<File> {
    walk(folder, file, true, false)?.open()
}

/// Opens the file at a path without links that somebody was allowed to open. Fails when it has links in it by now.
pub fn open_real(path: &Path) -> Result<File> {
    // On Windows it begins with a drive.
    let top = path.ancestors().last().unwrap_or(path);
    let found = walk(top, path.strip_prefix(top).unwrap_or(path), true, false)?;
    if found.path != path {
        return Err(Error::other("something else is in its place by now"));
    }
    found.open()
}

pub fn read(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open(path)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn read_to_string(path: &Path) -> Result<String> {
    let mut text = String::new();
    open(path)?.read_to_string(&mut text)?;
    Ok(text)
}

pub fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let place = place(path)?;
    let mut file = match place.open_to_write() {
        Err(e) if e.kind() == ErrorKind::NotFound => place.create()?,
        file => file?,
    };
    file.set_len(0)?;
    file.write_all(bytes)
}

pub fn metadata(path: &Path) -> Result<Metadata> {
    place(path)?.metadata()
}

/// Whether something is there. A link out of a copy counts, and `real` then says what is wrong with it.
pub fn exists(path: &Path) -> bool {
    if outside::shut_in(path).is_none() {
        return path.exists();
    }
    !real(path).is_err_and(|e| says_nothing_is_there(&e))
}

fn says_nothing_is_there(error: &Error) -> bool {
    // The other three are for a file on the way instead of a folder, and for a name that no file can have.
    use ErrorKind::{InvalidFilename, InvalidInput, NotADirectory, NotFound};
    matches!(error.kind(), NotFound | NotADirectory | InvalidInput | InvalidFilename)
}

/// Whether links lead from a copy from outside to something else. Also when nobody can tell.
pub fn leads_elsewhere(path: &Path) -> bool {
    outside::shut_in(path).is_some() && exists(path) && real(path).is_err()
}

/// Whether a link in a copy from outside leads there. Windows signs the user in on that computer as soon as anyone looks.
pub fn leads_to_another_computer(path: &Path) -> bool {
    matches!(place(path), Err(e) if e.kind() == ErrorKind::HostUnreachable)
}

/// Whether something else than a folder is there. A link counts, wherever it leads. So does what nobody can look at, such as
/// in a folder of another user: whoever asks is about to replace it.
pub fn is_file_or_link(path: &Path) -> bool {
    match place_of_link(path).and_then(|place| place.is_folder()) {
        Ok(is_folder) => !is_folder,
        Err(e) => !says_nothing_is_there(&e),
    }
}

/// Those of `files` in `top` that are a junction. Git for Windows takes one for a folder, and empties the folder it leads to
/// when it has to write a file in its place.
#[cfg(windows)]
pub fn junctions<'a>(top: &Path, files: impl IntoIterator<Item = &'a Path>) -> Vec<&'a Path> {
    let mut by_folder = std::collections::BTreeMap::<_, Vec<_>>::new();
    for file in files {
        by_folder.entry(file.parent()).or_default().push(file);
    }
    let among = |(folder, files): (Option<&Path>, Vec<&'a Path>)| {
        // Asked once for the whole folder, because there can be many thousand files.
        let links = entries(&top.join(folder?)).ok()?.into_iter().filter(|entry| !entry.is_dir && !entry.is_file);
        let links: Vec<OsString> = links.map(|link| link.name.to_ascii_lowercase()).collect();
        let is_link = |file: &&Path| file.file_name().is_some_and(|name| links.contains(&name.to_ascii_lowercase()));
        Some(files.into_iter().filter(is_link).filter(|file| is_junction(&top.join(file)).unwrap_or(true)).collect::<Vec<_>>())
    };
    by_folder.into_iter().filter_map(among).flatten().collect()
}

#[cfg(windows)]
pub fn is_junction(path: &Path) -> Result<bool> {
    if let Some(name) = place_of_link(path)?.held {
        return name.is_junction();
    }
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else { return Ok(false) };
    held::Name::new(&Arc::new(held::open_top(&folder.canonicalize()?)?), name)?.is_junction()
}

pub fn is_file(path: &Path) -> bool {
    metadata(path).is_ok_and(|meta| meta.is_file())
}

pub fn is_dir(path: &Path) -> bool {
    metadata(path).is_ok_and(|meta| meta.is_dir())
}

pub fn entries(path: &Path) -> Result<Vec<Entry>> {
    place(path)?.entries()
}

/// Removes a file, or a link and not what it leads to.
pub fn remove_file(path: &Path) -> Result<()> {
    let place = place_of_link(path)?;
    if let Some(name) = &place.held {
        return name.remove(false);
    }
    std::fs::remove_file(&place.path)
}

/// Removes an empty folder.
pub fn remove_dir(path: &Path) -> Result<()> {
    let place = place_of_link(path)?;
    if let Some(name) = &place.held {
        return name.remove(true);
    }
    std::fs::remove_dir(&place.path)
}

/// Reading a pipe never ends, and a device can do anything.
fn only_files(is_file_or_folder: bool) -> Result<()> {
    if is_file_or_folder { Ok(()) } else { Err(Error::other("it is a device or pipe, not a file")) }
}

impl Place {
    /// Without links, where they lead nowhere else.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Another file in the same folder.
    pub fn beside(&self, name: &str) -> Result<Self> {
        Ok(Self { path: self.path.with_file_name(name), held: self.held.as_ref().map(|held| held.beside(name)).transpose()? })
    }

    /// Opens a file to read it. A folder can be opened too, to ask about it.
    pub fn open(&self) -> Result<File> {
        if let Some(name) = &self.held {
            return name.open_to_read();
        }
        let meta = std::fs::metadata(&self.path)?;
        only_files(meta.is_file() || meta.is_dir())?;
        File::open(&self.path)
    }

    /// Opens a file that is there to change it.
    pub fn open_to_write(&self) -> Result<File> {
        if let Some(name) = &self.held {
            return name.open_to_write();
        }
        std::fs::OpenOptions::new().write(true).open(&self.path)
    }

    /// Makes a new file. Fails when there is something already.
    pub fn create(&self) -> Result<File> {
        if let Some(name) = &self.held {
            return name.create();
        }
        File::create_new(&self.path)
    }

    /// Not for a link to one. Doesn't open it, because a file can be locked or belong to another user.
    fn is_folder(&self) -> Result<bool> {
        if let Some(name) = &self.held {
            return name.is_folder();
        }
        Ok(std::fs::symlink_metadata(&self.path)?.is_dir())
    }

    pub fn metadata(&self) -> Result<Metadata> {
        if self.held.is_some() {
            return self.open()?.metadata();
        }
        std::fs::metadata(&self.path)
    }

    pub fn entries(&self) -> Result<Vec<Entry>> {
        if let Some(name) = &self.held {
            return name.entries();
        }
        let entries = std::fs::read_dir(&self.path)?.flatten().filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            Some(Entry { name: entry.file_name(), is_dir: kind.is_dir(), is_file: kind.is_file() })
        });
        Ok(entries.collect())
    }

    /// Where a link leads, as it says itself. `None` for anything else.
    pub fn link(&self) -> Option<PathBuf> {
        if let Some(name) = &self.held {
            return name.link().ok()?;
        }
        std::fs::read_link(&self.path).ok()
    }

    /// Copies a file with its permissions to a place where nothing is yet.
    pub fn copy_to(&self, to: &Self) -> Result<()> {
        if self.held.is_some() || to.held.is_some() {
            let mut from = self.open()?;
            let mut new = to.create()?;
            std::io::copy(&mut from, &mut new)?;
            return new.set_permissions(from.metadata()?.permissions());
        }
        // Keeps the tags and access lists of a Mac.
        std::fs::copy(&self.path, &to.path).map(|_| ())
    }

    /// Puts `bytes` in the file in one step, so a crash or a full disk never leaves half of it. Writes nothing and answers
    /// `false` when it isn't `unchanged` any more: writing the draft takes a while.
    pub fn write(&self, bytes: &[u8], unchanged: impl Fn() -> bool) -> Result<bool> {
        // A link stays, and what it leads to gets the new content.
        let real = self.held.is_none().then(|| self.path.canonicalize().ok()).flatten();
        let place = real.map_or_else(|| self.clone(), |path| Self { path, ..self.clone() });
        // Says no for a file that can't be written, which a new one in its place would hide.
        let old = match place.open_to_write() {
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            old => Some(old?),
        };
        let draft = place.beside(&format!(".{}.tmp", crate::new_id("nb")))?;
        let made = match &old {
            // Another name for the same file would go on having the old content.
            Some(old) if has_other_names(old)? => None,
            Some(old) => draft.create().and_then(|new| make_alike(old, &new).map(|()| new)).ok(),
            None => Some(draft.create()?),
        };
        let done = match (made, old) {
            (Some(mut new), _) => new.write_all(bytes).and_then(|()| new.sync_all()).and_then(|()| {
                // Windows moves no file that is open.
                drop(new);
                if unchanged() { draft.rename_to(&place).map(|()| true) } else { Ok(false) }
            }),
            (None, Some(mut old)) if unchanged() => {
                old.write_all(bytes).and_then(|()| old.set_len(bytes.len() as u64)).and_then(|()| old.sync_all()).map(|()| true)
            }
            _ => Ok(false),
        };
        // It is still there unless it took the place of the file.
        let _ = draft.remove();
        done
    }

    /// Makes a copy of the folder here that takes no space until one of them changes.
    #[cfg(target_os = "macos")]
    pub fn clone_folder_to(&self, to: &Self) -> Result<()> {
        use std::os::fd::AsRawFd;
        use std::os::unix::ffi::OsStrExt;
        let from = self.open()?;
        let (folder, name) = match &to.held {
            Some(held) => held.parts(),
            None => (libc::AT_FDCWD, std::ffi::CString::new(to.path.as_os_str().as_bytes())?),
        };
        // SAFETY: the folders are open and the name ends with a zero for as long as this takes.
        let done = unsafe { libc::fclonefileat(from.as_raw_fd(), folder, name.as_ptr(), 0) };
        if done == 0 { Ok(()) } else { Err(Error::last_os_error()) }
    }

    /// Takes the place of whatever is at `to`, which is in the same folder.
    pub fn rename_to(&self, to: &Self) -> Result<()> {
        if let (Some(from), Some(to)) = (&self.held, &to.held) {
            return from.rename_to(to);
        }
        std::fs::rename(&self.path, &to.path)
    }

    pub fn remove(&self) -> Result<()> {
        if let Some(name) = &self.held {
            return name.remove(false);
        }
        std::fs::remove_file(&self.path)
    }
}

/// Whether a new file in its place would break something: another name for the same file, or another owner.
#[cfg(unix)]
fn has_other_names(file: &File) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    // SAFETY: only reads this process's user id.
    Ok(meta.nlink() > 1 || meta.uid() != unsafe { libc::geteuid() })
}

#[cfg(not(unix))]
fn has_other_names(_: &File) -> Result<bool> {
    Ok(false)
}

/// Gives a new file who may do what with the old one, and on a Mac its tags and access lists too.
#[cfg(target_vendor = "apple")]
fn make_alike(old: &File, new: &File) -> Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: both are open files, and without a state the call keeps nothing.
    let done = unsafe { libc::fcopyfile(old.as_raw_fd(), new.as_raw_fd(), std::ptr::null_mut(), libc::COPYFILE_METADATA) };
    if done == 0 { Ok(()) } else { Err(Error::last_os_error()) }
}

#[cfg(not(target_vendor = "apple"))]
fn make_alike(old: &File, new: &File) -> Result<()> {
    new.set_permissions(old.metadata()?.permissions())
}

fn leads_out() -> Error {
    Error::other("it leads out of the project")
}

fn leads_far() -> Error {
    Error::new(ErrorKind::HostUnreachable, "it leads to another computer or a device")
}

/// The parts of `path`, last one first.
fn parts(path: &Path) -> impl Iterator<Item = OsString> {
    let parts = path.components().rev().filter(|part| matches!(part, Component::Normal(_) | Component::ParentDir));
    parts.map(|part| part.as_os_str().to_os_string())
}

/// On Windows a path can also begin in the current folder of a drive, at the top of the current drive, or on another computer.
fn check_start(to: &Path) -> Result<()> {
    if is_far(to) {
        return Err(leads_far());
    }
    if to.is_absolute() { Ok(()) } else { Err(leads_out()) }
}

fn walk(top: &Path, inside: &Path, follow: bool, make: bool) -> Result<Place> {
    let mut folders = vec![(Arc::new(held::open_top(top)?), top.to_path_buf())];
    let mut ahead: Vec<OsString> = parts(inside).collect();
    let mut links = 0;
    while let Some(part) = ahead.pop() {
        if part == ".." {
            folders.pop();
            if folders.is_empty() {
                return Err(leads_out());
            }
            continue;
        }
        let Some((folder, path)) = folders.last() else { return Err(leads_out()) };
        let name = held::Name::new(folder, &part)?;
        let path = path.join(&part);
        let is_last = ahead.is_empty();
        if let Some(to) = name.link()?.filter(|_| follow || !is_last) {
            links += 1;
            if links > MOST_LINKS {
                return Err(Error::from_raw_os_error(held::TOO_MANY_LINKS));
            }
            if !matches!(to.components().next(), Some(Component::Prefix(_) | Component::RootDir)) {
                ahead.extend(parts(&to));
            } else {
                check_start(&to)?;
                let (_, inside) = outside::shut_in(&to).filter(|(of, _)| of == top).ok_or_else(leads_out)?;
                folders.truncate(1);
                ahead.extend(parts(&inside));
            }
        } else if is_last {
            return Ok(Place { path, held: Some(name) });
        } else {
            let next = match name.open_folder() {
                Err(e) if make && e.kind() == ErrorKind::NotFound => {
                    name.make_folder()?;
                    name.open_folder()
                }
                next => next,
            };
            folders.push((Arc::new(next?), path));
        }
    }
    // It ended at a folder that is open already.
    let (folder, path) = folders.pop().ok_or_else(leads_out)?;
    Ok(Place { path, held: Some(held::Name::new(&folder, OsStr::new(held::ITSELF))?) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[cfg(windows)]
    #[test]
    fn a_name_alone_leads_to_no_other_computer() {
        for folder in [r"C:\work", r"\\?\C:\work", r"\\nas\work\shop"] {
            for name in
                ["//evil/share/a", r"\\evil\share\a", r"/\evil\share\a", r"\\?\UNC\evil\share\a", r"\\.\pipe\a", r"\\?\GLOBALROOT\a"]
            {
                assert_eq!(join(Path::new(folder), name).unwrap_err().kind(), ErrorKind::HostUnreachable, "{folder} {name}");
            }
            assert!(join(Path::new(folder), "a/b").is_ok() && join(Path::new(folder), "C:/a").is_ok());
        }
        assert!(join(Path::new(r"\\?\UNC\nas\work\shop"), "//NAS/work/a.png").is_ok(), "the project is there itself");
        assert!(is_far(Path::new(r"\??\UNC\evil\share")) && is_far(Path::new("/??/UNC/evil/share")));
        assert!(!is_far(Path::new(r"\work")) && !is_far(Path::new("C:/work")));
    }

    #[cfg(windows)]
    #[test]
    fn device_paths_to_a_drive_still_refuse_links_out_of_a_copy() {
        let root = std::env::temp_dir().join(crate::new_id("nb-inside-dev"));
        let (copy, owner) = (root.join("copy"), root.join("owner"));
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::create_dir_all(&owner).unwrap();
        std::fs::write(owner.join("secret"), b"secret").unwrap();
        outside::remember(None, [(&*copy.to_string_lossy(), "")]);
        let link = copy.join("link");
        symlink(owner.join("secret"), &link).unwrap();
        let copy_real = copy.canonicalize().unwrap();
        let short = copy_real.join("link").to_string_lossy().trim_start_matches(r"\\?\").to_string();
        let back = format!(r"\\.\{short}");
        let slash = format!("//./{}", short.replace('\\', "/"));
        assert!(!is_far(Path::new(&back)), "drive device path: {back}");
        assert!(!is_far(Path::new(&slash)), "drive device path: {slash}");
        assert!(read(Path::new(&back)).is_err(), "should refuse {back}");
        assert!(read(Path::new(&slash)).is_err(), "should refuse {slash}");
        assert!(is_far(Path::new(r"\\.\pipe\a")) && is_far(Path::new(r"\\.\PhysicalDrive0")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    /// Windows has two kinds of links, and what a link says uses its own separator.
    #[cfg(windows)]
    fn symlink(to: impl AsRef<Path>, at: impl AsRef<Path>) -> Result<()> {
        let to: PathBuf = to.as_ref().components().collect();
        if at.as_ref().parent().unwrap().join(&to).is_dir() {
            std::os::windows::fs::symlink_dir(to, at)
        } else {
            std::os::windows::fs::symlink_file(to, at)
        }
    }

    /// Makes an empty folder lead to another one, while it may be open.
    #[cfg(windows)]
    fn turn_into_junction(folder: &Path, to: &Path) {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        let to: Vec<u8> = to.to_str().unwrap().replace(r"\\?\", r"\??\").encode_utf16().flat_map(u16::to_le_bytes).collect();
        let length = to.len() as u16;
        let mut link = 0xA000_0003u32.to_le_bytes().to_vec();
        for number in [length + 12, 0, 0, length, length + 2, 0] {
            link.extend(number.to_le_bytes());
        }
        link.extend(to);
        link.extend([0; 4]);
        // Opens a folder, and the link itself.
        let folder = std::fs::OpenOptions::new().write(true).custom_flags(0x0220_0000).open(folder).unwrap();
        let (set, mut length) = (windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT, 0);
        // SAFETY: the folder is open and the link is as long as it says.
        let made = unsafe {
            let (link, size) = (link.as_ptr().cast(), link.len() as u32);
            let (nothing, none) = (std::ptr::null_mut(), std::ptr::null_mut());
            windows_sys::Win32::System::IO::DeviceIoControl(folder.as_raw_handle(), set, link, size, nothing, 0, &mut length, none)
        };
        assert_ne!(made, 0, "{}", Error::last_os_error());
    }

    /// Every kind of link to a folder that there is.
    fn links_to_folders() -> Vec<fn(&Path, &Path)> {
        vec![
            |to, at| symlink(to, at).unwrap(),
            #[cfg(windows)]
            |to, at| {
                std::fs::create_dir(at).unwrap();
                turn_into_junction(at, to);
            },
        ]
    }

    /// A copy from outside with a project in `pkg/app`, and a secret next to it.
    fn copy() -> PathBuf {
        let around = std::env::temp_dir().canonicalize().unwrap().join(crate::new_id("nb-inside"));
        std::fs::create_dir_all(around.join("copy/pkg/app")).unwrap();
        std::fs::create_dir_all(around.join("owner")).unwrap();
        std::fs::write(around.join("owner/secret"), "secret").unwrap();
        std::fs::write(around.join("copy/pkg/app/file"), "file").unwrap();
        let copy = around.join("copy");
        outside::remember(None, [(&*copy.to_string_lossy(), "")]);
        copy
    }

    #[test]
    fn links_lead_to_files_of_the_copy_and_nowhere_else() {
        links_to_folders().into_iter().for_each(only_in_the_copy);
    }

    fn only_in_the_copy(link_folder: fn(&Path, &Path)) {
        let copy = copy();
        let owner = copy.parent().unwrap().join("owner");
        let app = copy.join("pkg/app");
        for (name, to) in [
            ("same", PathBuf::from("file")),
            ("up", "../../pkg/./app/file".into()),
            ("whole", app.join("file")),
            ("folder", "..".into()),
            ("twice", "folder/app/same".into()),
        ] {
            symlink(to, app.join(name)).unwrap();
        }
        // Joined as text, because on Windows a whole path takes in the dots by itself.
        let written = |name: &str| PathBuf::from(format!("{}/{name}", app.to_str().unwrap().trim_start_matches(r"\\?\")));
        for good in ["file", "same", "up", "whole", "folder/app/file", "twice", "../app/file"] {
            assert_eq!(read(&written(good)).unwrap(), b"file", "{good}");
            assert_eq!(real(&written(good)).unwrap(), app.join("file"), "{good}");
        }
        write(&app.join("twice"), b"new").unwrap();
        assert_eq!(std::fs::read(app.join("file")).unwrap(), b"new");
        assert!(app.join("twice").is_symlink());

        symlink(owner.join("secret"), app.join("out")).unwrap();
        symlink("../../../owner/secret", app.join("out-too")).unwrap();
        symlink(copy.join("../owner/secret"), app.join("around")).unwrap();
        link_folder(&owner, &app.join("owner"));
        link_folder(&copy.join("pkg"), &app.join("whole-folder"));
        assert_eq!(read(&app.join("whole-folder/app/file")).unwrap(), b"new");
        symlink(owner.join("new"), app.join("dangling")).unwrap();
        symlink("loop", app.join("loop")).unwrap();
        for bad in
            ["out", "out-too", "around", "owner/secret", "owner", "owner/new", "owner/new/er", "dangling", "loop", "../../../owner/secret"]
        {
            let path = written(bad);
            assert!(read(&path).is_err() && real(&path).is_err() && metadata(&path).is_err(), "{bad}");
            assert!(write(&path, b"x").is_err() && place_to_write(&path).is_err() && entries(&path).is_err(), "{bad}");
        }
        assert!(exists(&app.join("out")) && !exists(&app.join("nothing")) && !exists(&app.join("nothing/in/it")));
        assert!(remove_file(&app.join("owner/secret")).is_err());
        assert_eq!(std::fs::read(owner.join("secret")).unwrap(), b"secret");
        assert_eq!(std::fs::read_dir(&owner).unwrap().count(), 1);
        for name in ["out", "owner"] {
            remove_file(&app.join(name)).unwrap();
            assert!(std::fs::symlink_metadata(app.join(name)).is_err() && owner.join("secret").exists(), "only the link goes");
        }

        // The project's own folder becomes a link.
        std::fs::remove_dir_all(&app).unwrap();
        link_folder(&owner, &app);
        assert!(read(&app.join("secret")).is_err() && entries(&app).is_err() && real(&app).is_err());
        assert!(place_to_write(&app.join("a/b")).is_err());
        assert_eq!(outside::copy_of(&app), Some(copy.clone()), "it still counts as this copy");
        std::fs::remove_dir_all(copy.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_folder_of_the_owner_follows_links_as_before() {
        let copy = copy();
        let owner = copy.parent().unwrap().join("owner");
        symlink(owner.join("secret"), owner.join("link")).unwrap();
        assert_eq!(read(&owner.join("link")).unwrap(), b"secret");
        assert_eq!(real(&owner.join("link")).unwrap(), owner.join("secret"));
        // One that leads into a copy doesn't lead further.
        symlink(&copy, owner.join("copy")).unwrap();
        symlink(owner.join("secret"), copy.join("out")).unwrap();
        assert_eq!(read(&owner.join("copy/pkg/app/file")).unwrap(), b"file");
        assert!(read(&owner.join("copy/out")).is_err());
        std::fs::remove_dir_all(copy.parent().unwrap()).unwrap();
    }

    #[test]
    fn files_are_made_replaced_and_listed_in_the_copy() {
        let copy = copy();
        let new = place_to_write(&copy.join("a/b/new")).unwrap();
        assert_eq!(new.path(), copy.join("a/b/new"));
        let draft = new.beside("draft").unwrap();
        draft.create().unwrap().write_all(b"draft").unwrap();
        draft.rename_to(&new).unwrap();
        new.copy_to(&draft).unwrap();
        assert!(new.copy_to(&draft).is_err(), "there is something already");
        symlink("new", copy.join("a/b/link")).unwrap();
        let mut found = entries(&copy.join("a/b")).unwrap();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        let found: Vec<_> = found.iter().map(|one| (one.name.to_str().unwrap(), one.is_dir, one.is_file)).collect();
        assert_eq!(found, [("draft", false, true), ("link", false, false), ("new", false, true)]);
        assert_eq!(entries(&copy).unwrap().iter().filter(|one| one.is_dir).count(), 2);
        assert_eq!(place_of_link(&copy.join("a/b/link")).unwrap().link(), Some("new".into()));
        assert!(remove_dir(&copy.join("a/b")).is_err());
        for name in ["draft", "link", "new"] {
            remove_file(&copy.join("a/b").join(name)).unwrap();
        }
        remove_dir(&copy.join("a/b")).unwrap();
        std::fs::remove_dir_all(copy.parent().unwrap()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_keeps_nobody_waiting() {
        let copy = copy();
        let owner = copy.parent().unwrap().join("owner");
        for folder in [&copy, &owner] {
            assert!(std::process::Command::new("mkfifo").arg(folder.join("pipe")).status().unwrap().success());
            assert!(read(&folder.join("pipe")).is_err());
        }
        assert!(write(&copy.join("pipe"), b"x").is_err());
        std::fs::remove_dir_all(copy.parent().unwrap()).unwrap();
    }

    #[test]
    fn someone_who_changes_a_folder_meanwhile_gains_nothing() {
        links_to_folders().into_iter().for_each(changed_meanwhile);
    }

    fn changed_meanwhile(link_folder: fn(&Path, &Path)) {
        let copy = copy();
        let owner = copy.parent().unwrap().join("owner");
        std::fs::write(owner.join("file"), "secret").unwrap();
        let (app, aside, link) = (copy.join("pkg/app"), copy.join("aside"), copy.join("link"));
        link_folder(&owner, &link);
        let ended = AtomicBool::new(false);
        // Windows moves no folder while a file in it is open.
        let rename = |from: &Path, to: &Path| {
            while let Err(error) = std::fs::rename(from, to) {
                if cfg!(unix) {
                    panic!("{error}");
                }
                std::thread::yield_now();
            }
        };
        std::thread::scope(|scope| {
            let swapped = scope.spawn(|| {
                let mut swapped = 0;
                while !ended.load(Ordering::Relaxed) {
                    rename(&app, &aside);
                    rename(&link, &app);
                    rename(&app, &link);
                    rename(&aside, &app);
                    swapped += 1;
                }
                swapped
            });
            let (mut read_it, mut got_out) = (0, 0);
            let began = std::time::Instant::now();
            // On Windows opening a file takes longer.
            for _ in (0..20_000).take_while(|_| began.elapsed().as_secs() < 5) {
                if let Ok(text) = read(&app.join("file")) {
                    read_it += 1;
                    got_out += usize::from(text == b"secret");
                }
                let _ = write(&app.join("mine"), b"x");
            }
            ended.store(true, Ordering::Relaxed);
            assert_eq!(got_out, 0);
            assert!(read_it > 0 && swapped.join().unwrap() > 0);
        });
        assert!(!owner.join("mine").exists());
        std::fs::remove_dir_all(copy.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_folder_that_becomes_a_link_after_it_was_looked_at_leads_nowhere() {
        for link_folder in links_to_folders() {
            let copy = copy();
            let owner = copy.parent().unwrap().join("owner");
            let new = place_to_write(&copy.join("a/new")).unwrap();
            let secret = new.beside("secret").unwrap();
            std::fs::remove_dir(copy.join("a")).unwrap();
            link_folder(&owner, &copy.join("a"));
            assert!(new.create().is_err() && secret.open().is_err() && secret.open_to_write().is_err() && secret.remove().is_err());
            assert_eq!((std::fs::read(owner.join("secret")).unwrap(), std::fs::read_dir(&owner).unwrap().count()), (b"secret".to_vec(), 1));
            std::fs::remove_dir_all(copy.parent().unwrap()).unwrap();
        }
    }

    /// The same folder, open all the time.
    #[cfg(windows)]
    #[test]
    fn a_folder_that_is_turned_into_a_junction_while_it_is_open_leads_nowhere() {
        let copy = copy();
        let owner = copy.parent().unwrap().join("owner");
        let new = place_to_write(&copy.join("a/new")).unwrap();
        let secret = new.beside("secret").unwrap();
        turn_into_junction(&copy.join("a"), &owner);
        assert_eq!(std::fs::read(copy.join("a/secret")).unwrap(), b"secret", "it is one now");
        assert!(secret.open().is_err() && secret.open_to_write().is_err() && secret.remove().is_err() && secret.entries().is_err());
        let _ = new.create();
        assert_eq!((std::fs::read(owner.join("secret")).unwrap(), std::fs::read_dir(&owner).unwrap().count()), (b"secret".to_vec(), 1));
        std::fs::remove_dir_all(copy.parent().unwrap()).unwrap();
    }

    /// The other ways to write a path that Windows knows.
    #[cfg(windows)]
    #[test]
    fn a_link_is_one_however_its_path_is_written() {
        let copy = copy();
        let owner = copy.parent().unwrap().join("owner");
        let app = copy.join("pkg/app");
        std::fs::write(app.join("a long file name.txt"), "file").unwrap();
        symlink(&owner, app.join("a long link name")).unwrap();
        symlink(owner.join("secret"), app.join("leak.txt")).unwrap();
        let short = app.to_str().unwrap().strip_prefix(r"\\?\").unwrap().to_string();
        for app in [app.to_str().unwrap().to_string(), short.clone(), short.to_uppercase(), short.to_lowercase(), short.replace('\\', "/")]
        {
            let app = PathBuf::from(app);
            assert_eq!(read(&app.join("file")).unwrap(), b"file", "{app:?}");
            assert_eq!(real(&app.join("FILE")).unwrap(), copy.join("pkg/app/file"), "{app:?}");
            for bad in ["leak.txt", "LEAK.TXT", "leak.txt::$DATA", "a long link name/secret", "ALONGL~1/secret", "ALONGL~2/secret"] {
                assert!(read(&app.join(bad)).is_err() && write(&app.join(bad), b"x").is_err(), "{bad} in {app:?}");
            }
            for bad in ["file:more", "file::$DATA", "new:more"] {
                assert!(place_to_write(&app.join(bad)).is_err() && write(&app.join(bad), b"x").is_err(), "{bad}");
            }
        }
        // A file with the name of a device is a file.
        write(&app.join("NUL"), b"kept").unwrap();
        assert_eq!(read(&app.join("nul")).unwrap(), b"kept");
        remove_file(&app.join("NUL")).unwrap();
        // A drive's current folder, the root of the current drive, a drive as a device, another computer and a volume.
        let elsewhere = [r"\\localhost\C$\secret", r"\\?\GLOBALROOT\x"];
        for (at, to) in [r"C:secret", r"\owner\secret", r"\\.\C:\x"].iter().chain(&elsewhere).enumerate() {
            let at = app.join(at.to_string());
            std::os::windows::fs::symlink_file(to, &at).unwrap();
            assert!(read(&at).is_err() && real(&at).is_err() && exists(&at), "{to}");
            assert_eq!(leads_to_another_computer(&at), elsewhere.contains(to), "{to}");
        }
        assert_eq!(std::fs::read(owner.join("secret")).unwrap(), b"secret");
        std::fs::remove_dir_all(copy.parent().unwrap()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn links_of_an_agent_in_the_sandbox_lead_nowhere_either() {
        use crate::SandboxMode::{Off, WorkspaceWrite};
        let around = std::env::temp_dir().canonicalize().unwrap().join(crate::new_id("nb-inside"));
        let [project, worktree, keys] = ["project", "worktree", "keys"].map(|name| around.join(name));
        for folder in [&project, &worktree, &keys] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("id"), folder.file_name().unwrap().as_encoded_bytes()).unwrap();
        }
        let sandbox = |mode| {
            let sandbox = outside::Sandbox { folder: project.clone(), mode, ports: Vec::new() };
            outside::sandboxed([(sandbox, vec![worktree.clone()])]).unwrap();
        };
        for folder in [&project, &worktree] {
            symlink(&keys, folder.join("out")).unwrap();
            symlink("id", folder.join("same")).unwrap();
            assert_eq!(read(&folder.join("out/id")).unwrap(), b"keys", "links are the owner's own without a sandbox");
        }
        sandbox(WorkspaceWrite);
        for folder in [&project, &worktree] {
            let out = folder.join("out/id");
            assert!(read(&out).is_err() && write(&out, b"x").is_err() && real(&out).is_err() && remove_file(&out).is_err());
            assert!(place_to_write(&folder.join("out/new")).is_err());
            assert_eq!(read(&folder.join("same")).unwrap(), folder.file_name().unwrap().as_encoded_bytes());
            assert!(outside::copy_of(folder).is_none(), "the files are still the owner's");
            assert!(outside::is_apart(folder));
        }
        assert_eq!(read(&keys.join("id")).unwrap(), b"keys");
        sandbox(Off);
        assert_eq!(read(&project.join("out/id")).unwrap(), b"keys");
        assert!(!outside::is_apart(&worktree));
        std::fs::remove_dir_all(around).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_file_is_replaced_in_one_step_and_stays_who_it_was() {
        use std::os::unix::fs::PermissionsExt;
        let copy = copy();
        let owner = copy.parent().unwrap().join("owner");
        for folder in [&copy, &owner] {
            let file = folder.join("run.sh");
            assert!(place_to_write(&file).unwrap().write(b"one", || true).unwrap());
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o750)).unwrap();
            symlink("run.sh", folder.join("link")).unwrap();
            let link = place(&folder.join("link")).unwrap();
            assert!(!link.write(b"two", || false).unwrap());
            assert_eq!(read(&file).unwrap(), b"one");
            assert!(link.write(b"two", || true).unwrap());
            assert_eq!((read(&file).unwrap(), metadata(&file).unwrap().permissions().mode() & 0o777), (b"two".to_vec(), 0o750));
            assert!(folder.join("link").is_symlink());

            std::fs::hard_link(&file, folder.join("same")).unwrap();
            assert!(link.write(b"3", || true).unwrap());
            assert_eq!(read(&folder.join("same")).unwrap(), b"3", "it is still the same file");
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o440)).unwrap();
            assert_eq!(link.write(b"4", || true).unwrap_err().kind(), ErrorKind::PermissionDenied);
            assert!(entries(folder).unwrap().iter().all(|one| !one.name.to_string_lossy().ends_with(".tmp")), "no draft is left");
        }
        std::fs::remove_dir_all(copy.parent().unwrap()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_and_a_path_that_are_named_hold_whoever_writes_there() {
        let around = copy().parent().unwrap().to_path_buf();
        let owner = around.join("owner");
        std::fs::create_dir(owner.join("home")).unwrap();
        std::fs::write(owner.join("home/file"), "file").unwrap();
        let home = owner.join("home");
        symlink("../secret", home.join("out")).unwrap();
        symlink(owner.join("secret"), home.join("whole")).unwrap();
        symlink("file", home.join("same")).unwrap();
        for (name, is_fine) in [("file", true), ("same", true), ("out", false), ("whole", false), ("../secret", false)] {
            assert_eq!(open_in(&home, Path::new(name)).is_ok(), is_fine, "{name}");
            assert_eq!(place_to_write_in(&home, Path::new(name)).is_ok(), is_fine, "{name}");
        }
        open_real(&home.join("file")).unwrap();
        assert!(open_real(&home.join("same")).is_err() && open_real(&home.join("out")).is_err());
        // Somebody puts a link in the place of a folder that was looked at.
        std::fs::rename(&home, owner.join("was")).unwrap();
        symlink(owner.join("was"), &home).unwrap();
        assert!(open_real(&home.join("file")).is_err());
        std::fs::remove_dir_all(around).unwrap();
    }
}
