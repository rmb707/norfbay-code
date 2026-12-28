//! The JSON files the app keeps settings and lists in. They are private to the user, replaced in one
//! step, and what was there before is kept when it could not be read.
use anyhow::{Context, Result};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

/// A file or folder that goes with this value, also when the work that needed it is given up halfway.
pub struct Temporary(PathBuf);

impl Temporary {
    /// Removes what is still there from last time.
    pub fn at(path: PathBuf) -> Self {
        let it = Self(path);
        it.remove();
        it
    }

    /// The work is done, and it stays.
    pub fn keep(self) {
        std::mem::forget(self);
    }

    /// One that is there already, and empty or needed no longer than this.
    pub fn made(path: PathBuf) -> Self {
        Self(path)
    }

    fn remove(&self) {
        // The first removes folders, the second files.
        let _ = std::fs::remove_dir_all(&self.0).or_else(|_| std::fs::remove_file(&self.0));
    }
}

impl std::ops::Deref for Temporary {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        self.remove();
    }
}

/// A damaged file counts for whatever can still be read, a file that is not JSON for its previous version.
pub fn read<T: DeserializeOwned + Serialize + Default>(path: &Path) -> T {
    let parse = |path: &Path| serde_json::from_slice::<Value>(&std::fs::read(path)?).map_err(std::io::Error::from);
    let found = match parse(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return T::default(),
        Err(_) => parse(&previous(path)).ok(),
        Ok(found) => Some(found),
    };
    found.map(|found| T::deserialize(&found).unwrap_or_else(|_| salvage(found))).unwrap_or_default()
}

pub fn write<T: Serialize + DeserializeOwned>(path: &Path, value: &T) -> Result<()> {
    save(path, value, || keep_old::<T>(path))
}

/// Makes `at` lead to `to`, without the special rights that Windows wants for links of the usual kind.
#[cfg(unix)]
pub fn link(to: &Path, at: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(to, at)
}

#[cfg(windows)]
pub fn link(to: &Path, at: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    if !to.is_dir() {
        // The program it belongs to may have put another file in its place since.
        let _ = std::fs::remove_file(at);
        return std::fs::hard_link(to, at);
    }
    if at.exists() {
        return Err(std::io::ErrorKind::AlreadyExists.into());
    }
    let quoted = |path: &Path| format!("\"{}\"", path.display()).replace('/', "\\");
    let made = std::process::Command::new("cmd.exe")
        .raw_arg(format!("/d /c mklink /J {} {}", quoted(at), quoted(to)))
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .output()?;
    if made.status.success() { Ok(()) } else { Err(std::io::Error::other(String::from_utf8_lossy(&made.stderr).trim().to_string())) }
}

/// For secrets: one that was deleted must not live on in a copy of the older file.
pub fn write_without_copy<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    save(path, value, || Ok(()))
}

fn save<T: Serialize>(path: &Path, value: &T, before: impl FnOnce() -> std::io::Result<()>) -> Result<()> {
    let name = path.display();
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).with_context(|| format!("could not create {}", folder.display()))?;
    }
    let draft = path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4().simple()));
    let saved =
        write_draft(&draft, &serde_json::to_vec_pretty(value)?).and_then(|()| before()).and_then(|()| std::fs::rename(&draft, path));
    if saved.is_err() {
        let _ = std::fs::remove_file(&draft);
    }
    saved.map_err(|e| anyhow::anyhow!("could not save {name}: {e}"))
}

/// Puts a text that only this user may read in a file, whole or not at all.
pub fn write_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let draft = path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4().simple()));
    let written = write_draft(&draft, content).and_then(|()| std::fs::rename(&draft, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&draft);
    }
    written
}

fn write_draft(draft: &Path, content: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.write(true).create_new(true).open(draft)?;
    file.write_all(content)?;
    // Without this, a power cut can leave the new name on an empty file.
    file.sync_all()
}

fn keep_old<T: DeserializeOwned>(path: &Path) -> std::io::Result<()> {
    let kept = match std::fs::read(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Ok(old) if serde_json::from_slice::<T>(&old).is_ok() => previous(path),
        _ => path.with_extension(format!("damaged-{}.json", chrono::Utc::now().format("%Y%m%d-%H%M%S%3f"))),
    };
    let _ = std::fs::remove_file(&kept);
    keep_as(path, &kept)
}

/// Gives a file a second name, so that something else can take its place in one step.
pub(crate) fn keep_as(path: &Path, kept: &Path) -> std::io::Result<()> {
    // Some file systems have no links.
    std::fs::hard_link(path, kept).or_else(|_| std::fs::copy(path, kept).map(|_| ()))
}

/// What `keep_old` put aside because it could not be read, newest first.
pub(crate) fn damaged(path: &Path) -> Vec<PathBuf> {
    let start = format!("{}.damaged-", path.file_stem().unwrap_or_default().to_string_lossy());
    let mut found: Vec<PathBuf> = std::fs::read_dir(path.parent().unwrap_or(Path::new(".")))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|file| file.file_name().to_string_lossy().starts_with(&start))
        .map(|file| file.path())
        .collect();
    found.sort_by(|a, b| b.cmp(a));
    found
}

fn previous(path: &Path) -> PathBuf {
    path.with_extension("previous.json")
}

/// Leaves out only the parts that do not fit: one unknown provider must not cost the user all settings.
fn salvage<T: DeserializeOwned + Serialize + Default>(found: Value) -> T {
    let fields = match found {
        Value::Object(fields) => fields,
        Value::Array(mut items) => {
            items.retain(|item| T::deserialize(json!([item])).is_ok());
            return serde_json::from_value(Value::Array(items)).unwrap_or_default();
        }
        _ => return T::default(),
    };
    let defaults = json!(T::default());
    let mut kept = Map::new();
    let mut keep = |name: &str, value: Value| {
        let before = kept.insert(name.to_string(), value);
        let fits = T::deserialize(Value::Object(kept.clone())).is_ok();
        if !fits {
            restore(&mut kept, name, before);
        }
        fits
    };
    for (name, value) in fields {
        if keep(&name, value.clone()) {
            continue;
        }
        match value {
            Value::Array(items) => {
                let mut good = Vec::new();
                for item in items {
                    good.push(item);
                    if !keep(&name, json!(good)) {
                        good.pop();
                    }
                }
            }
            Value::Object(parts) => {
                let mut good = defaults[&name].as_object().cloned().unwrap_or_default();
                for (part, value) in parts {
                    let before = good.insert(part.clone(), value);
                    if !keep(&name, json!(good)) {
                        restore(&mut good, &part, before);
                    }
                }
            }
            _ => {}
        }
    }
    serde_json::from_value(Value::Object(kept)).unwrap_or_default()
}

fn restore(map: &mut Map<String, Value>, name: &str, before: Option<Value>) {
    match before {
        Some(value) => map.insert(name.to_string(), value),
        None => map.remove(name),
    };
}

/// Makes sure that a file which was just written is on the disk.
pub(crate) fn sync_file(path: &Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new().read(true).write(cfg!(windows)).open(path)?.sync_all()
}

/// Where a path really leads. Windows puts a mark in front of the answer that Git and most other programs don't
/// understand.
pub fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    let real = path.canonicalize()?;
    #[cfg(windows)]
    if let Some(usual) = real.to_str().and_then(|path| path.strip_prefix(r"\\?\")).filter(|path| !path.starts_with("UNC")) {
        return Ok(usual.into());
    }
    Ok(real)
}

/// The disk a file is on, and its number there. `None` when it isn't there.
pub fn identity(path: &Path, follow_links: bool) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let found = if follow_links { path.metadata() } else { path.symlink_metadata() };
        found.ok().map(|it| (it.dev(), it.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, GetFileInformationByHandle,
        };
        let flags = FILE_FLAG_BACKUP_SEMANTICS | if follow_links { 0 } else { FILE_FLAG_OPEN_REPARSE_POINT };
        let file = std::fs::OpenOptions::new().access_mode(0).custom_flags(flags).open(path).ok()?;
        // SAFETY: the file is open and `info` has room for the answer.
        unsafe {
            let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
            let known = GetFileInformationByHandle(file.as_raw_handle(), &mut info) != 0;
            known.then(|| (info.dwVolumeSerialNumber.into(), u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow)))
        }
    }
}

/// Makes a folder that only this user can open.
pub fn private_folder(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::PersistedUserSettings;
    use crate::store::tests::Folder;

    fn files(folder: &Folder) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&folder.0).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    fn settings() -> PersistedUserSettings {
        let mut settings = PersistedUserSettings::default();
        settings.harness.max_concurrent_lanes = 3;
        settings.manual_peers = vec!["http://studio:7337".into()];
        settings.custom_providers = serde_json::from_value(json!([{
            "id": "mine", "display_name": "Mine", "driver": "open_ai_compat", "enabled": true, "is_open_weight": true,
            "default_model": "m", "allowed_models": ["m"]
        }]))
        .unwrap();
        settings
    }

    #[test]
    fn one_bad_part_costs_only_itself() {
        let folder = Folder::new();
        let path = folder.0.join("settings.json");
        let mut newer = json!(settings());
        newer["custom_providers"].as_array_mut().unwrap().push(json!({ "id": "x", "driver": "from_the_future" }));
        newer["team"]["collision_policy"] = json!("from_the_future");
        newer["team"]["member_name"] = json!("Sam");
        newer["privacy"].as_object_mut().unwrap().remove("rclone_remote");
        newer["privacy"]["local_training_capture"] = json!(true);
        newer["onboarding_completed"] = json!("yes");
        newer["harness"]["max_concurrent_lanes"] = json!(-1);
        newer["harness"]["default_effort"] = json!("low");
        std::fs::write(&path, newer.to_string()).unwrap();

        let read: PersistedUserSettings = read(&path);
        assert_eq!(read.custom_providers.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["mine"]);
        assert_eq!(read.manual_peers, ["http://studio:7337"]);
        assert_eq!(read.team.member_name, "Sam");
        assert!(read.privacy.local_training_capture);
        let usual = PersistedUserSettings::default().harness.max_concurrent_lanes;
        assert_eq!((read.harness.max_concurrent_lanes, read.harness.default_effort.as_str()), (usual, "low"));

        // Saving keeps the file with the parts this version did not understand.
        write(&path, &read).unwrap();
        let names = files(&folder);
        assert_eq!(names.len(), 2, "{names:?}");
        assert_eq!(damaged(&path), [folder.0.join(&names[0])]);
        assert_eq!(std::fs::read_to_string(folder.0.join(&names[0])).unwrap(), newer.to_string());
    }

    #[test]
    fn a_file_that_is_not_json_gives_the_previous_version() {
        let folder = Folder::new();
        let path = folder.0.join("settings.json");
        write(&path, &settings()).unwrap();
        write(&path, &settings()).unwrap();
        assert_eq!(files(&folder), ["settings.json", "settings.previous.json"]);
        for damage in ["", "{\"harness\": {", "\0\0\0\0"] {
            std::fs::write(&path, damage).unwrap();
            assert_eq!(read::<PersistedUserSettings>(&path).harness.max_concurrent_lanes, 3);
        }
        // The previous version stays good, whatever is saved over the damage.
        write(&path, &settings()).unwrap();
        std::fs::write(&path, "").unwrap();
        assert_eq!(read::<PersistedUserSettings>(&path).harness.max_concurrent_lanes, 3);
    }

    #[test]
    fn a_list_keeps_its_good_entries() {
        let folder = Folder::new();
        let path = folder.0.join("list.json");
        assert_eq!(read::<Vec<u8>>(&path), Vec::<u8>::new());
        std::fs::write(&path, "[1, \"two\", 3, 400]").unwrap();
        assert_eq!(read::<Vec<u8>>(&path), [1, 3]);
    }

    #[cfg(unix)]
    #[test]
    fn saved_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new();
        let path = folder.0.join("settings.json");
        std::fs::write(&path, "{}").unwrap();
        write(&path, &settings()).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
