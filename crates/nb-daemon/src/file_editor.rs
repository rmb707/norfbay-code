//! Reading a file to show or edit it, and saving what someone typed. A save changes only the text: line endings,
//! encoding and permissions stay, a version that changed meanwhile is never overwritten, and nothing outside the
//! project's folder can be written.

use crate::access::AgentBrowser;
use crate::api::{KEPT_FROM_AGENTS, fail, keep_keys, mime_for_path, normalize_path, resolve_git_target_root};
use crate::orchestrator::AppState;
use anyhow::{Context, Result, bail};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use nb_core::inside;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Larger files are for reading, and only their start is sent.
const MOST_EDITED: u64 = 5 * 1024 * 1024;
const START_SHOWN: usize = 1024 * 1024;

/// One save at a time, so that two windows can't both find the version they expect.
static SAVING: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Encoding {
    #[default]
    Utf8,
    Utf8Mark,
    Utf16Little,
    Utf16Big,
    Windows1252,
}

/// What Windows-1252 has where Latin-1 has control characters. The five unused places stand for themselves.
const WINDOWS_1252: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–',
    '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

impl Encoding {
    fn label(self) -> &'static str {
        match self {
            Self::Utf8 | Self::Utf8Mark => "UTF-8",
            Self::Utf16Little | Self::Utf16Big => "UTF-16",
            Self::Windows1252 => "Windows-1252",
        }
    }

    /// `None` when the bytes are not text.
    fn decode(bytes: &[u8]) -> Option<(Self, String)> {
        let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
            let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|pair| unit([pair[0], pair[1]])).collect();
            String::from_utf16(&units).ok().filter(|_| bytes.len().is_multiple_of(2))
        };
        if let Some(rest) = bytes.strip_prefix(b"\xff\xfe") {
            return Some((Self::Utf16Little, utf16(rest, u16::from_le_bytes)?));
        }
        if let Some(rest) = bytes.strip_prefix(b"\xfe\xff") {
            return Some((Self::Utf16Big, utf16(rest, u16::from_be_bytes)?));
        }
        if let Some(rest) = bytes.strip_prefix(b"\xef\xbb\xbf")
            && let Ok(text) = std::str::from_utf8(rest)
        {
            return Some((Self::Utf8Mark, text.to_string()));
        }
        let start = &bytes[..bytes.len().min(8000)];
        if start.contains(&0) {
            return None;
        }
        if let Ok(text) = std::str::from_utf8(bytes) {
            return Some((Self::Utf8, text.to_string()));
        }
        let odd = start.iter().filter(|byte| byte.is_ascii_control() && !matches!(byte, b'\t' | b'\n' | b'\r' | 0x0c | 0x1b)).count();
        if odd * 50 > start.len() {
            return None;
        }
        let letter = |&byte: &u8| if let 0x80..=0x9f = byte { WINDOWS_1252[usize::from(byte - 0x80)] } else { char::from(byte) };
        Some((Self::Windows1252, bytes.iter().map(letter).collect()))
    }

    /// Fails with the first character that this encoding does not have.
    fn encode(self, text: &str) -> std::result::Result<Vec<u8>, char> {
        Ok(match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Utf8Mark => [b"\xef\xbb\xbf", text.as_bytes()].concat(),
            Self::Utf16Little => [0xfeff].into_iter().chain(text.encode_utf16()).flat_map(u16::to_le_bytes).collect(),
            Self::Utf16Big => [0xfeff].into_iter().chain(text.encode_utf16()).flat_map(u16::to_be_bytes).collect(),
            Self::Windows1252 => text
                .chars()
                .map(|letter| match WINDOWS_1252.iter().position(|known| *known == letter) {
                    Some(at) => Ok(0x80 + at as u8),
                    None => u8::try_from(letter).ok().filter(|byte| !(0x80..0xa0).contains(byte)).ok_or(letter),
                })
                .collect::<std::result::Result<_, _>>()?,
        })
    }
}

/// The lines of a text and what ends each of them. The last line has no ending.
fn lines_and_endings(text: &str) -> (Vec<&str>, Vec<&str>) {
    let (mut lines, mut endings) = (Vec::new(), Vec::new());
    let (bytes, mut start, mut at) = (text.as_bytes(), 0, 0);
    while at < bytes.len() {
        let length = match bytes[at] {
            b'\r' if bytes.get(at + 1) == Some(&b'\n') => 2,
            b'\r' | b'\n' => 1,
            _ => {
                at += 1;
                continue;
            }
        };
        lines.push(&text[start..at]);
        endings.push(&text[at..at + length]);
        at += length;
        start = at;
    }
    lines.push(&text[start..]);
    (lines, endings)
}

/// What most lines of a file end with.
fn usual_ending(endings: &[&str]) -> &'static str {
    ["\r", "\r\n", "\n"].into_iter().max_by_key(|ending| endings.iter().filter(|end| *end == ending).count()).unwrap_or("\n")
}

/// `new`, whose lines all end in `\n`, with the line endings of `old`: lines nobody touched keep their own, and
/// changed ones get what most of the file uses.
fn with_endings_of(old: &str, new: &str) -> String {
    let (old_lines, old_ends) = lines_and_endings(old);
    let new_lines: Vec<&str> = new.split('\n').collect();
    let usual = usual_ending(&old_ends);
    let same = |(a, b): &(&&str, &&str)| a == b;
    let before = old_lines.iter().zip(&new_lines).take_while(same).count();
    let after = old_lines.iter().rev().zip(new_lines.iter().rev()).take_while(same).count().min(new_lines.len() - before);
    let mut out = String::with_capacity(new.len() + new_lines.len());
    for (at, line) in new_lines.iter().enumerate() {
        out.push_str(line);
        let to_end = new_lines.len() - 1 - at;
        if to_end == 0 {
            break;
        }
        let own = if at < before {
            old_ends.get(at)
        } else if to_end <= after {
            old_ends.len().checked_sub(to_end).and_then(|at| old_ends.get(at))
        } else {
            None
        };
        out.push_str(own.unwrap_or(&usual));
    }
    out
}

pub(crate) fn version_of(bytes: &[u8]) -> String {
    hex::encode(&Sha256::digest(bytes)[..12])
}

/// The real place of a file in the project, or why it can't be changed from here.
pub(crate) fn place_inside(root: &Path, path: &Path) -> std::result::Result<PathBuf, String> {
    let is_link = || inside::place_of_link(path).is_ok_and(|place| place.link().is_some());
    let outside = || {
        if is_link() && path.starts_with(root) {
            "This is a link to a file outside the project, so you can only read it here.".to_string()
        } else {
            "This file is outside the project, so you can only read it here.".to_string()
        }
    };
    let real_root = inside::real(root).map_err(|_| "The project's folder doesn't exist anymore.".to_string())?;
    let real = match inside::real(path) {
        Ok(real) => real,
        // A new file: the nearest folder that exists decides, and the rest must be plain names.
        Err(error) if error.kind() == ErrorKind::NotFound && !is_link() => {
            let folder = path.ancestors().skip(1).find(|folder| inside::exists(folder)).ok_or_else(outside)?;
            let rest = path.strip_prefix(folder).map_err(|_| outside())?;
            if !rest.components().all(|part| matches!(part, Component::Normal(_))) {
                return Err(outside());
            }
            inside::real(folder).map_err(|_| outside())?.join(rest)
        }
        Err(_) => return Err(outside()),
    };
    let inside = real.strip_prefix(&real_root).map_err(|_| outside())?;
    if inside.components().any(|part| part.as_os_str().eq_ignore_ascii_case(".git")) {
        return Err("Git keeps its own records here. Changing them by hand can break the repository.".into());
    }
    Ok(real)
}

/// What a file is like besides its text, so that one that was deleted can come back the same.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Format {
    encoding: Encoding,
    ending: String,
    /// Who may do what with it. Windows has nothing like it.
    mode: Option<u32>,
}

#[cfg(unix)]
fn mode_of(meta: &std::fs::Metadata) -> Option<u32> {
    Some(std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777)
}

#[cfg(not(unix))]
fn mode_of(_: &std::fs::Metadata) -> Option<u32> {
    None
}

#[derive(Debug, Serialize)]
pub struct OpenedFile {
    path: String,
    /// The path from the project's folder, when it is in there.
    pub(crate) rel_path: Option<String>,
    pub(crate) name: String,
    ext: String,
    mime: &'static str,
    pub(crate) kind: &'static str,
    size_bytes: u64,
    /// Changes with every byte. A save names the one it is based on.
    pub(crate) version: String,
    /// Text with `\n` at the end of every line, whatever the file has.
    pub(crate) content: Option<String>,
    pub(crate) truncated: bool,
    format: Format,
    /// Why it can't be edited here.
    pub(crate) read_only: Option<String>,
}

fn kind_of(path: &Path, mime: &str) -> &'static str {
    match mime.split('/').next() {
        Some("image") => "image",
        Some("video") => "video",
        Some("audio") => "audio",
        _ if mime == "application/pdf" => "pdf",
        _ if crate::archives::can_list(path) => "archive",
        _ => "text",
    }
}

/// `real` is the same place without links. It was found before someone was allowed to open it, and nothing else is opened.
pub(crate) fn open(root: &Path, path: &Path, real: &Path) -> Result<OpenedFile> {
    let (meta, file) = match inside::open_real(real).and_then(|file| Ok((file.metadata()?, file))) {
        Ok(opened) => opened,
        Err(error) if error.kind() == ErrorKind::NotFound => bail!("There is no file at {}.", path.display()),
        Err(error) if error.kind() == ErrorKind::PermissionDenied => bail!("NB Code has no permission to read {}.", path.display()),
        Err(error) => return Err(error).with_context(|| format!("Could not read {}", path.display())),
    };
    let place = place_inside(root, path);
    let mime = mime_for_path(path);
    let mut opened = OpenedFile {
        path: path.display().to_string(),
        rel_path: path.strip_prefix(root).ok().map(|rel| rel.to_string_lossy().replace('\\', "/")),
        name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        ext: path.extension().unwrap_or_default().to_string_lossy().to_lowercase(),
        mime,
        kind: if meta.is_dir() { "folder" } else { kind_of(path, mime) },
        size_bytes: meta.len(),
        version: String::new(),
        content: None,
        truncated: false,
        format: Format::default(),
        read_only: place.err(),
    };
    // An SVG is a picture that people also edit.
    if opened.kind != "text" && opened.ext != "svg" {
        let changed = meta.modified().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).unwrap_or_default();
        opened.version = format!("{}-{}", changed.as_millis(), meta.len());
        return Ok(opened);
    }
    let too_large = meta.len() > MOST_EDITED;
    let mut bytes = Vec::new();
    let most = if too_large { START_SHOWN as u64 } else { MOST_EDITED + 1 };
    file.take(most).read_to_end(&mut bytes).with_context(|| format!("Could not read {}", path.display()))?;
    opened.version = if too_large { format!("{}-{}", version_of(&bytes), meta.len()) } else { version_of(&bytes) };
    if too_large {
        // Not in the middle of a letter, nor of a line if there is one that ends.
        let end = bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or_else(|| bytes.utf8_chunks().next().map_or(0, |part| part.valid().len()), |at| at + 1);
        bytes.truncate(end);
        opened.truncated = true;
        opened.read_only = Some("This file is too large to edit here.".into());
    }
    let Some((encoding, text)) = Encoding::decode(&bytes) else {
        if opened.kind == "text" {
            opened.kind = "binary";
        }
        opened.truncated = false;
        return Ok(opened);
    };
    if opened.read_only.is_none() && meta.permissions().readonly() {
        opened.read_only = Some("This file is write-protected.".into());
    }
    let (content, ending) = if text.contains('\r') {
        let (lines, endings) = lines_and_endings(&text);
        (lines.join("\n"), usual_ending(&endings))
    } else {
        (text, "\n")
    };
    opened.format = Format { encoding, ending: ending.into(), mode: mode_of(&meta) };
    opened.content = Some(content);
    Ok(opened)
}

enum Saved {
    /// The new version and size.
    Done(String, usize),
    /// Somebody else changed or deleted it. Nothing was written.
    Changed,
    /// A character the file's encoding doesn't have.
    Unknown(char, &'static str),
}

/// What a new text is based on.
enum Base {
    Version(String),
    /// Nothing: the file doesn't exist. One that was deleted comes back in this format.
    New(Format),
}

fn save(root: &Path, path: &Path, content: &str, base: &Base, as_utf8: bool, by_agent: bool) -> Result<Saved> {
    let place = place_inside(root, path).map_err(anyhow::Error::msg)?;
    let _one_at_a_time = SAVING.lock().unwrap_or_else(|broken| broken.into_inner());
    let version = match base {
        Base::Version(version) => version,
        Base::New(format) => return create(&place, content, format, as_utf8),
    };
    let old = match inside::read(&place) {
        Ok(old) => old,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Saved::Changed),
        Err(error) => return Err(error).with_context(|| format!("Could not read {}", path.display())),
    };
    if version_of(&old) != *version {
        return Ok(Saved::Changed);
    }
    let Some((encoding, old_text)) = Encoding::decode(&old) else { bail!("This file is not text.") };
    if by_agent && !nb_core::keeps_private_keys(&old_text, content) {
        bail!(
            "This file has a private key, which you were shown as [PRIVATE_KEY]. This would remove a part of it, so nothing was saved. Change its other lines with a tool that edits single lines."
        );
    }
    let encoding = if as_utf8 { Encoding::Utf8 } else { encoding };
    let bytes = match encoding.encode(&with_endings_of(&old_text, content)) {
        Ok(bytes) => bytes,
        Err(letter) => return Ok(Saved::Unknown(letter, encoding.label())),
    };
    if bytes != old && !replace(&place, &old, &bytes).with_context(|| format!("Could not save {}", path.display()))? {
        return Ok(Saved::Changed);
    }
    Ok(Saved::Done(version_of(&bytes), bytes.len()))
}

fn create(path: &Path, content: &str, format: &Format, as_utf8: bool) -> Result<Saved> {
    let encoding = if as_utf8 { Encoding::Utf8 } else { format.encoding };
    let bytes = match encoding.encode(&with_endings_of(&format.ending, content)) {
        Ok(bytes) => bytes,
        Err(letter) => return Ok(Saved::Unknown(letter, encoding.label())),
    };
    let made = inside::place_to_write(path).and_then(|place| place.create()).and_then(|mut file| {
        #[cfg(unix)]
        if let Some(mode) = format.mode {
            file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode & 0o777))?;
        }
        file.write_all(&bytes)
    });
    match made {
        Ok(()) => Ok(Saved::Done(version_of(&bytes), bytes.len())),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(Saved::Changed),
        Err(error) => Err(error).with_context(|| format!("Could not create {}", path.display())),
    }
}

/// Puts new contents in a file. Writes nothing and answers `false` when the file doesn't hold `old` anymore.
fn replace(path: &Path, old: &[u8], bytes: &[u8]) -> std::io::Result<bool> {
    inside::place(path)?.write(bytes, || inside::read(path).is_ok_and(|now| now == old))
}

#[derive(Deserialize)]
pub struct FileQuery {
    path: String,
    thread_id: Option<String>,
    /// The version the page has. An unchanged file isn't sent again.
    known: Option<String>,
    #[serde(default)]
    for_agent: bool,
}

/// Why an agent's tool may not open this file. Its own file tools stay in the project and away from keys too, and Git's
/// records can hold the password of a server.
fn closed_to_agents(root: &Path, path: &Path) -> Option<&'static str> {
    match place_inside(root, path) {
        Err(_) => Some("Agents can only open the project's own files here, and none of Git's records."),
        Ok(real) if nb_providers::shell_policy::is_secret_store(&real.to_string_lossy()) => Some(KEPT_FROM_AGENTS),
        Ok(_) => None,
    }
}

/// The project's folder, or the thread's own copy of it, and the file someone means with `path`. Nobody looks for one on
/// another computer.
pub(crate) fn locate(state: &AppState, project_id: &str, thread_id: Option<&str>, path: &str) -> Option<(PathBuf, PathBuf)> {
    let project = state.store.get_project(project_id).ok()??;
    let root = resolve_git_target_root(state, &project, thread_id);
    // As it is first: a file may really have `#` or `:12` in its name.
    let whole = inside::join(&root, path).ok()?;
    let exists = |path: &Path| inside::join(&root, path).is_ok_and(|path| inside::exists(&path));
    let file = if inside::exists(&whole) { whole } else { inside::join(&root, normalize_path(path, exists)).ok()? };
    Some((root, file))
}

/// Who asks for a file. An agent uses its tools, or this page in its browser.
pub(crate) fn check_agent(by_agent: Option<Extension<AgentBrowser>>, for_agent: bool, root: &Path, path: &Path) -> Result<(), Response> {
    if for_agent && let Some(reason) = closed_to_agents(root, path) {
        return Err(fail(StatusCode::FORBIDDEN, reason));
    }
    keep_keys(by_agent, path)
}

pub async fn read_api(
    State(state): State<Arc<AppState>>,
    by_agent: Option<Extension<AgentBrowser>>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<FileQuery>,
) -> Response {
    let Some((root, path)) = locate(&state, &id, query.thread_id.as_deref(), &query.path) else {
        return fail(StatusCode::NOT_FOUND, "This project doesn't exist anymore.");
    };
    let real = inside::real(&path).unwrap_or_else(|_| path.clone());
    if let Err(refused) = check_agent(by_agent, query.for_agent, &root, &real) {
        return refused;
    }
    let opened = tokio::task::spawn_blocking(move || open(&root, &path, &real)).await;
    match opened {
        Ok(Ok(file)) if query.known.as_deref() == Some(&file.version) => Json(json!({ "unchanged": true })).into_response(),
        Ok(Ok(file)) => Json(file).into_response(),
        Ok(Err(error)) => fail(StatusCode::NOT_FOUND, format!("{error:#}")),
        Err(error) => fail(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

#[derive(Deserialize)]
pub struct SaveReq {
    path: String,
    thread_id: Option<String>,
    content: String,
    /// The version the text was based on. Left out to create a file.
    version: Option<String>,
    /// What the file was like before it was deleted.
    format: Option<Format>,
    #[serde(default)]
    as_utf8: bool,
    #[serde(default)]
    for_agent: bool,
}

pub async fn save_api(
    State(state): State<Arc<AppState>>,
    by_agent: Option<Extension<AgentBrowser>>,
    UrlPath(id): UrlPath<String>,
    Json(req): Json<SaveReq>,
) -> Response {
    let Some((root, path)) = locate(&state, &id, req.thread_id.as_deref(), &req.path) else {
        return fail(StatusCode::NOT_FOUND, "This project doesn't exist anymore.");
    };
    let agents = req.for_agent || by_agent.is_some();
    if let Err(refused) = check_agent(by_agent, req.for_agent, &root, &path) {
        return refused;
    }
    let base = req.version.map_or_else(|| Base::New(req.format.unwrap_or_default()), Base::Version);
    let folder = root.clone();
    let place = path.clone();
    let saved = tokio::task::spawn_blocking(move || save(&folder, &place, &req.content, &base, req.as_utf8, agents)).await;
    match saved {
        Ok(Ok(Saved::Done(version, size))) => {
            crate::git_diff::invalidate_diff_cache(&root);
            nb_context::shared_code_index().changed(&root);
            Json(json!({ "path": path.display().to_string(), "version": version, "size_bytes": size })).into_response()
        }
        Ok(Ok(Saved::Changed)) => {
            let (exists, message) = if inside::exists(&path) {
                (true, "The file changed since you opened it.")
            } else {
                (false, "The file was deleted since you opened it.")
            };
            (StatusCode::CONFLICT, Json(json!({ "error": message, "changed": true, "exists": exists }))).into_response()
        }
        Ok(Ok(Saved::Unknown(letter, encoding))) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "error": format!("This file is saved as {encoding}, which has no “{letter}”. Remove it, or save the file as UTF-8."),
                "needs_utf8": true,
            })),
        )
            .into_response(),
        Ok(Err(error)) => fail(StatusCode::FORBIDDEN, format!("{error:#}")),
        Err(error) => fail(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(root: &Path, path: &Path) -> Result<OpenedFile> {
        super::open(root, path, &inside::real(path).unwrap_or_else(|_| path.into()))
    }

    fn at(version: &str) -> Base {
        Base::Version(version.into())
    }

    fn new() -> Base {
        Base::New(Format::default())
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Self {
            let path = std::env::temp_dir().join(nb_core::new_id("nb-editor"));
            std::fs::create_dir_all(path.join("project")).unwrap();
            // macOS has its temporary folder behind a link.
            Self(path.canonicalize().unwrap())
        }

        fn root(&self) -> PathBuf {
            self.0.join("project")
        }

        fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.root().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        }

        /// Opens a file, changes its text and saves it.
        fn edit(&self, path: &Path, change: impl Fn(&str) -> String) -> Vec<u8> {
            let opened = open(&self.root(), path).unwrap();
            let text = change(opened.content.as_deref().unwrap());
            assert!(matches!(save(&self.root(), path, &text, &Base::Version(opened.version), false, false).unwrap(), Saved::Done(..)));
            std::fs::read(path).unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_save_changes_nothing_but_the_text() {
        let folder = Folder::new();
        let fix = |text: &str| text.replace("teh", "the");
        for (name, before, after) in [
            ("unix.txt", "one\nteh\n", "one\nthe\n"),
            ("windows.txt", "one\r\nteh\r\nend", "one\r\nthe\r\nend"),
            ("old-mac.txt", "one\rteh\r", "one\rthe\r"),
            // Lines nobody touched keep their own ending. The new one follows the rest of the file.
            ("mixed.txt", "a\r\nb\nteh\r\nc\r\nd\n", "a\r\nb\nthe\r\nc\r\nd\n"),
            ("empty-lines.txt", "\n\nteh\n\n\n", "\n\nthe\n\n\n"),
        ] {
            let path = folder.file(name, before.as_bytes());
            assert_eq!(String::from_utf8(folder.edit(&path, fix)).unwrap(), after, "{name}");
        }
        let path = folder.file("added.txt", b"a\r\nb\r\nc\n");
        assert_eq!(folder.edit(&path, |text| text.replace("b\n", "b\nnew\n")), b"a\r\nb\r\nnew\r\nc\n");
        assert_eq!(folder.edit(&path, |_| String::new()), b"");
        assert_eq!(folder.edit(&path, |_| "x\ny\n".into()), b"x\ny\n");
    }

    #[test]
    fn a_save_keeps_the_encoding() {
        let folder = Folder::new();
        let mark = folder.file("mark.txt", b"\xef\xbb\xbfcaf\xc3\xa9");
        assert_eq!(folder.edit(&mark, |text| format!("{text}!")), b"\xef\xbb\xbfcaf\xc3\xa9!");
        let wide = folder.file("wide.txt", b"\xff\xfea\0\r\0\n\0");
        assert_eq!(folder.edit(&wide, |text| format!("{text}é")), b"\xff\xfea\0\r\0\n\0\xe9\0");
        let old = folder.file("old.txt", b"caf\xe9 \x80 5\r\n");
        assert_eq!(open(&folder.root(), &old).unwrap().content.unwrap(), "café € 5\n");
        assert_eq!(folder.edit(&old, |text| text.replace('5', "“6”")), b"caf\xe9 \x80 \x936\x94\r\n");

        let version = open(&folder.root(), &old).unwrap().version;
        assert!(matches!(save(&folder.root(), &old, "→", &at(&version), false, false).unwrap(), Saved::Unknown('→', "Windows-1252")));
        assert!(matches!(save(&folder.root(), &old, "→", &at(&version), true, false).unwrap(), Saved::Done(..)));
        assert_eq!(std::fs::read(&old).unwrap(), "→".as_bytes());
    }

    #[test]
    fn an_agent_does_not_save_over_a_key_it_was_not_shown() {
        let folder = Folder::new();
        let key = crate::orchestrator::tests::made_up_key();
        let text = format!("port: 1\n{key}\nend\n");
        let wide: Vec<u8> = [0xff, 0xfe].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        for bytes in [text.clone().into_bytes(), text.replace('\n', "\r\n").into_bytes(), wide] {
            let path = folder.file("app.yaml", &bytes);
            let version = open(&folder.root(), &path).unwrap().version;
            let save = |content: &str, by_agent| save(&folder.root(), &path, content, &at(&version), false, by_agent);
            let shown = nb_core::redact_private_keys(&text);
            for back in [shown.replace("port: 1", "port: 2"), String::new(), "port: 2\n".into()] {
                let Err(refused) = save(&back, true) else { panic!("saved {back}") };
                assert!(refused.to_string().contains("nothing was saved"), "{refused}");
                assert_eq!(std::fs::read(&path).unwrap(), bytes);
            }
            assert!(matches!(save(&text.replace("port: 1", "port: 2"), true).unwrap(), Saved::Done(..)));
            assert_eq!(open(&folder.root(), &path).unwrap().content.unwrap(), text.replace("port: 1", "port: 2"));
        }
        // The owner may take a key out.
        let path = folder.file("app.yaml", text.as_bytes());
        folder.edit(&path, |_| "port: 2\n".into());
        assert_eq!(std::fs::read(&path).unwrap(), b"port: 2\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_save_keeps_permissions_and_other_names() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let folder = Folder::new();
        let script = folder.file("run.sh", b"echo teh\n");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o751)).unwrap();
        folder.edit(&script, |text| text.replace("teh", "the"));
        assert_eq!(std::fs::metadata(&script).unwrap().permissions().mode() & 0o777, 0o751);

        let other = folder.root().join("same.sh");
        std::fs::hard_link(&script, &other).unwrap();
        folder.edit(&script, |_| "short\n".into());
        assert_eq!(std::fs::read(&other).unwrap(), b"short\n");
        assert_eq!(std::fs::metadata(&other).unwrap().nlink(), 2);
        let left: Vec<_> = std::fs::read_dir(folder.root()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left.len(), 2, "{left:?}");

        // Root may write anything, and some computers that run tests are root.
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o444)).unwrap();
        assert_eq!(open(&folder.root(), &script).unwrap().read_only.as_deref(), Some("This file is write-protected."));
    }

    #[test]
    fn a_file_that_changed_meanwhile_is_not_overwritten() {
        let folder = Folder::new();
        let path = folder.file("shared.txt", b"one\n");
        let version = open(&folder.root(), &path).unwrap().version;
        std::fs::write(&path, "from the agent\n").unwrap();
        assert!(matches!(save(&folder.root(), &path, "mine\n", &at(&version), false, false).unwrap(), Saved::Changed));
        assert_eq!(std::fs::read(&path).unwrap(), b"from the agent\n");
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(save(&folder.root(), &path, "mine\n", &at(&version), false, false).unwrap(), Saved::Changed));
        assert!(!path.exists());
        // Without a version it is a new file, and only that.
        assert!(matches!(save(&folder.root(), &path, "new\n", &new(), false, false).unwrap(), Saved::Done(..)));
        assert!(matches!(save(&folder.root(), &path, "again\n", &new(), false, false).unwrap(), Saved::Changed));
        assert!(matches!(save(&folder.root(), &folder.root().join("a/b/c.txt"), "deep\n", &new(), false, false).unwrap(), Saved::Done(..)));
    }

    #[test]
    fn an_edit_that_arrives_while_a_save_is_written_is_kept() {
        let folder = Folder::new();
        let path = folder.file("shared.txt", b"from the agent\n");
        assert!(!replace(&path, b"what the save has read\n", b"mine\n").unwrap());
        std::fs::hard_link(&path, folder.root().join("same.txt")).unwrap();
        assert!(!replace(&path, b"what the save has read\n", b"mine\n").unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"from the agent\n");
        assert_eq!(std::fs::read_dir(folder.root()).unwrap().count(), 2, "no draft is left behind");
    }

    #[test]
    fn a_deleted_file_comes_back_as_it_was() {
        let folder = Folder::new();
        let path = folder.file("run.sh", b"caf\xe9\r\nend\r\n");
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o751)).unwrap();
        let opened = open(&folder.root(), &path).unwrap();
        // The page gets the format and sends it back.
        let format = || Base::New(serde_json::from_value(json!(opened.format)).unwrap());
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(save(&folder.root(), &path, "→", &format(), false, false).unwrap(), Saved::Unknown('→', "Windows-1252")));
        assert!(!path.exists());
        assert!(matches!(save(&folder.root(), &path, "café\nend\nnew\n", &format(), false, false).unwrap(), Saved::Done(..)));
        assert_eq!(std::fs::read(&path).unwrap(), b"caf\xe9\r\nend\r\nnew\r\n");
        assert_eq!(mode_of(&std::fs::metadata(&path).unwrap()), opened.format.mode);
    }

    #[cfg(unix)]
    #[test]
    fn nothing_outside_the_project_can_be_written() {
        use std::os::unix::fs::symlink;
        let folder = Folder::new();
        let secret = folder.0.join("secret.txt");
        std::fs::write(&secret, "keep\n").unwrap();
        std::fs::create_dir_all(folder.0.join("project-two")).unwrap();
        folder.file(".git/config", b"[core]\n");
        symlink(&secret, folder.root().join("link.txt")).unwrap();
        symlink(&folder.0, folder.root().join("up")).unwrap();
        symlink(folder.0.join("nowhere"), folder.root().join("broken.txt")).unwrap();
        let version = version_of(b"keep\n");
        for path in ["link.txt", "up/secret.txt", "../secret.txt", ".git/config"] {
            assert!(save(&folder.root(), &folder.root().join(path), "x", &at(&version), false, false).is_err(), "{path}");
            assert!(open(&folder.root(), &folder.root().join(path)).unwrap().read_only.is_some(), "{path}");
        }
        for path in ["up/new.txt", "../project-two/new.txt", "missing/../../new.txt", ".git/hooks/post-commit", ".GIT/x", "broken.txt"] {
            assert!(save(&folder.root(), &folder.root().join(path), "x", &new(), false, false).is_err(), "{path}");
        }
        assert!(save(&folder.root(), &secret, "x", &at(&version), false, false).is_err());
        assert_eq!(std::fs::read(&secret).unwrap(), b"keep\n");
        assert!(!folder.0.join("new.txt").exists() && !folder.0.join("nowhere").exists());
        // A link that stays inside is one more name for a file of the project.
        let real = folder.file("real.txt", b"one\n");
        symlink(&real, folder.root().join("inside.txt")).unwrap();
        folder.edit(&folder.root().join("inside.txt"), |_| "two\n".into());
        assert_eq!(std::fs::read(&real).unwrap(), b"two\n");
        assert!(std::fs::symlink_metadata(folder.root().join("inside.txt")).unwrap().is_symlink());
    }

    #[test]
    fn large_and_binary_files_say_what_they_are() {
        let folder = Folder::new();
        let large = folder.file("large.log", "a line of text\n".repeat(400_000).as_bytes());
        let opened = open(&folder.root(), &large).unwrap();
        assert!(opened.truncated && opened.read_only.is_some() && opened.kind == "text");
        let text = opened.content.unwrap();
        assert!(text.len() <= START_SHOWN && text.ends_with("text\n"));

        let one_line = folder.file("large.min.js", "é".repeat(3_000_000).as_bytes());
        assert!(open(&folder.root(), &one_line).unwrap().content.unwrap().ends_with('é'));

        for (name, bytes) in [("a.bin", &b"\x7fELF\0\0"[..]), ("b.dat", &[0x81, 1, 2, 3, 0xff, 4, 5, 6][..])] {
            let opened = open(&folder.root(), &folder.file(name, bytes)).unwrap();
            assert_eq!((opened.kind, opened.content), ("binary", None), "{name}");
        }
        assert_eq!(open(&folder.root(), &folder.file("empty.txt", b"")).unwrap().content.as_deref(), Some(""));
        assert!(open(&folder.root(), &folder.root().join("gone")).unwrap_err().to_string().starts_with("There is no file"));
    }
}
