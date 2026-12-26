//! What is inside a .zip or .tar file, without unpacking it.

use crate::api::{fail, normalize_local_fs_path};
use anyhow::{Context, Result, bail};
use axum::Json;
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use flate2::read::MultiGzDecoder;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const MOST_LISTED: usize = 5_000;
/// A packed file can unpack to far more than its own size. Reading stops here.
const MOST_UNPACKED: u64 = 1024 * 1024 * 1024;
const MOST_DIRECTORY: u64 = 64 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq, Serialize)]
struct Entry {
    path: String,
    size: u64,
    folder: bool,
}

#[derive(Debug, Default, Serialize)]
struct Listing {
    entries: Vec<Entry>,
    /// There is more than `entries` shows.
    more: bool,
}

impl Listing {
    /// False when the list is full.
    fn add(&mut self, path: &[u8], size: u64) -> bool {
        // A Mac packs a file's extra attributes as a second file. Unpacking puts the two together again.
        let name = path.rsplit(|byte| *byte == b'/').find(|part| !part.is_empty()).unwrap_or_default();
        if name.starts_with(b"._") || path.starts_with(b"__MACOSX/") {
            return true;
        }
        self.more = self.entries.len() == MOST_LISTED;
        if !self.more {
            let path = String::from_utf8_lossy(path).into_owned();
            self.entries.push(Entry { folder: path.ends_with('/'), path, size });
        }
        !self.more
    }
}

fn is_named(path: &Path, endings: &[&str]) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    endings.iter().any(|ending| name.ends_with(ending))
}

const ZIPS: &[&str] = &[".zip", ".jar", ".whl", ".apk", ".ipa", ".vsix", ".nupkg", ".xpi", ".aar", ".war"];

pub fn can_list(path: &Path) -> bool {
    is_named(path, ZIPS) || is_named(path, &[".tar", ".tar.gz", ".tgz", ".crate"])
}

fn list(path: &Path) -> Result<Listing> {
    let file = nb_core::inside::open(path).with_context(|| format!("Could not read {}", path.display()))?;
    if is_named(path, ZIPS) {
        zip(file)
    } else if is_named(path, &[".tar"]) {
        tar(BufReader::new(file))
    } else {
        tar(BufReader::new(MultiGzDecoder::new(BufReader::new(file)).take(MOST_UNPACKED)))
    }
}

fn number(bytes: &[u8], at: usize, length: usize) -> Option<u64> {
    let part = bytes.get(at..at + length)?;
    Some(part.iter().rev().fold(0, |sum, byte| sum << 8 | u64::from(*byte)))
}

/// Reads the list that every .zip keeps at its end.
fn zip(mut file: File) -> Result<Listing> {
    const DAMAGED: &str = "This archive is damaged or not complete.";
    let length = file.metadata()?.len();
    // The closing record is 22 bytes, with a comment of up to 64 KB after it.
    let tail_at = length.saturating_sub(22 + 65_535 + 20);
    let mut tail = Vec::new();
    file.seek(SeekFrom::Start(tail_at))?;
    file.read_to_end(&mut tail)?;
    let end = tail.windows(4).rposition(|four| four == b"PK\x05\x06").context(DAMAGED)?;
    let (mut size, mut start) = (number(&tail, end + 12, 4).context(DAMAGED)?, number(&tail, end + 16, 4).context(DAMAGED)?);
    // Larger archives have the real numbers in a second record, which a small one in front of this points to.
    if (size == 0xffff_ffff || start == 0xffff_ffff)
        && let Some(locator) = end.checked_sub(20)
        && tail.get(locator..locator + 4) == Some(b"PK\x06\x07")
    {
        let mut record = [0; 56];
        file.seek(SeekFrom::Start(number(&tail, locator + 8, 8).context(DAMAGED)?))?;
        file.read_exact(&mut record).context(DAMAGED)?;
        (size, start) = (number(&record, 40, 8).context(DAMAGED)?, number(&record, 48, 8).context(DAMAGED)?);
    }
    let mut directory = Vec::new();
    file.seek(SeekFrom::Start(start))?;
    file.take(size.min(MOST_DIRECTORY)).read_to_end(&mut directory)?;
    let mut listing = Listing::default();
    let mut at = 0;
    while directory.get(at..at + 4) == Some(b"PK\x01\x02") {
        let field = |offset, length| number(&directory, at + offset, length).context(DAMAGED);
        let name_length = field(28, 2)? as usize;
        let extra = at + 46 + name_length;
        let after = extra + field(30, 2)? as usize;
        let name = directory.get(at + 46..extra).context(DAMAGED)?;
        let mut size = field(24, 4)?;
        if size == 0xffff_ffff {
            size = large_size(directory.get(extra..after).context(DAMAGED)?).unwrap_or(size);
        }
        if !listing.add(name, size) {
            break;
        }
        at = after + field(32, 2)? as usize;
    }
    if at == 0 && size > 0 {
        bail!(DAMAGED);
    }
    Ok(listing)
}

/// The size of a file over 4 GB, which stands in its extra fields.
fn large_size(extra: &[u8]) -> Option<u64> {
    let mut at = 0;
    loop {
        let (kind, length) = (number(extra, at, 2)?, number(extra, at + 2, 2)? as usize);
        if kind == 1 {
            return number(extra, at + 4, 8);
        }
        at += 4 + length;
    }
}

fn tar(mut from: impl Read) -> Result<Listing> {
    let mut listing = Listing::default();
    let mut long_name: Option<Vec<u8>> = None;
    let mut header = [0; 512];
    let mut begun = false;
    loop {
        match from.read_exact(&mut header) {
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                listing.more = begun;
                break;
            }
            read => read.context("This archive could not be unpacked")?,
        }
        begun = true;
        if header.iter().all(|byte| *byte == 0) {
            break;
        }
        let sum: u64 = header.iter().enumerate().map(|(at, byte)| if (148..156).contains(&at) { 32 } else { u64::from(*byte) }).sum();
        if octal(&header[148..156]) != Some(sum) {
            bail!("This archive is damaged or not complete.");
        }
        let size = octal(&header[124..136]).unwrap_or(0);
        let padded = size.next_multiple_of(512);
        match header[156] {
            // The next file's name, when it is longer than a header has room for.
            kind @ (b'L' | b'x') if size <= 1024 * 1024 => {
                let mut bytes = vec![0; padded as usize];
                from.read_exact(&mut bytes).context("This archive is not complete")?;
                bytes.truncate(size as usize);
                let name = if kind == b'L' { Some(until_zero(&bytes).to_vec()) } else { path_record(&bytes) };
                long_name = name.or(long_name);
                continue;
            }
            b'g' | b'K' => {}
            _ => {
                let name = long_name.take().unwrap_or_else(|| {
                    let (name, prefix) = (until_zero(&header[..100]), until_zero(&header[345..500]));
                    let posix = &header[257..263] == b"ustar\0" && !prefix.is_empty();
                    if posix { [prefix, b"/", name].concat() } else { name.to_vec() }
                });
                if !listing.add(&name, size) {
                    break;
                }
            }
        }
        std::io::copy(&mut from.by_ref().take(padded), &mut std::io::sink())?;
    }
    Ok(listing)
}

fn until_zero(bytes: &[u8]) -> &[u8] {
    bytes.split(|byte| *byte == 0).next().unwrap_or_default()
}

fn octal(field: &[u8]) -> Option<u64> {
    // Sizes over 8 GB are written as a plain number, marked by the first bit.
    if field[0] & 0x80 != 0 {
        return Some(field[field.len() - 8..].iter().fold(0, |sum, byte| sum << 8 | u64::from(*byte)));
    }
    let text = std::str::from_utf8(until_zero(field)).ok()?.trim();
    u64::from_str_radix(if text.is_empty() { "0" } else { text }, 8).ok()
}

/// `path` from records such as `27 path=folder/name.txt\n`.
fn path_record(mut records: &[u8]) -> Option<Vec<u8>> {
    loop {
        let space = records.iter().position(|byte| *byte == b' ')?;
        let length: usize = std::str::from_utf8(&records[..space]).ok()?.parse().ok()?;
        let record = records.get(space + 1..length.checked_sub(1)?)?;
        if let Some(path) = record.strip_prefix(b"path=") {
            return Some(path.to_vec());
        }
        records = records.get(length..)?;
    }
}

#[derive(Deserialize)]
pub struct ArchiveQuery {
    path: String,
}

pub async fn list_api(Query(query): Query<ArchiveQuery>) -> Response {
    let path = normalize_local_fs_path(&query.path);
    match tokio::task::spawn_blocking(move || list(&path)).await {
        Ok(Ok(listing)) => Json(listing).into_response(),
        Ok(Err(error)) => fail(StatusCode::BAD_REQUEST, format!("{error:#}")),
        Err(error) => fail(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use std::path::PathBuf;
    use std::process::Command;

    fn folder() -> PathBuf {
        let root = std::env::temp_dir().join(nb_core::new_id("nb-archives"));
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::write(root.join("src/a.txt"), "hello").unwrap();
        std::fs::write(root.join("src/deep").join("n".repeat(140)), "x".repeat(700)).unwrap();
        root
    }

    #[test]
    fn lists_what_tar_packed() {
        let root = folder();
        for (name, how) in [("a.tar", "-cf"), ("a.tar.gz", "-czf")] {
            assert!(Command::new("tar").current_dir(&root).args([how, name, "src"]).status().unwrap().success());
            let listing = list(&root.join(name)).unwrap();
            let mut files: Vec<_> =
                listing.entries.iter().filter(|entry| !entry.folder).map(|entry| (entry.path.len(), entry.size)).collect();
            files.sort();
            assert_eq!(files, [("src/a.txt".len(), 5), ("src/deep/".len() + 140, 700)], "{name}");
            assert!(!listing.more);
        }
        let whole = std::fs::read(root.join("a.tar")).unwrap();
        std::fs::write(root.join("cut.tar"), &whole[..700]).unwrap();
        assert!(list(&root.join("cut.tar")).unwrap().more);
        std::fs::write(root.join("not.tar"), "x".repeat(2000)).unwrap();
        assert!(list(&root.join("not.tar")).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn lists_a_zip_from_its_directory() {
        // Python's zipfile, given a folder "docs" with "docs/read me.txt" (12 bytes).
        const ZIP: &str = "UEsDBBQAAAAAAAAAIQAAAAAAAAAAAAAAAAAFAAAAZG9jcy9QSwMEFAAAAAAAAAAhAC07CK8MAAAADAAAABAAAABkb2NzL3JlYWQgbWUudHh0aGVsbG8gd29ybGQKUEsBAhQDFAAAAAAAAAAhAAAAAAAAAAAAAAAAAAUAAAAAAAAAAAAAAIABAAAAAGRvY3MvUEsBAhQDFAAAAAAAAAAhAC07CK8MAAAADAAAABAAAAAAAAAAAAAAAIABIwAAAGRvY3MvcmVhZCBtZS50eHRQSwUGAAAAAAIAAgBxAAAAXQAAAAAA";
        let root = folder();
        let bytes = base64::engine::general_purpose::STANDARD.decode(ZIP).unwrap();
        std::fs::write(root.join("a.zip"), &bytes).unwrap();
        let listing = list(&root.join("a.zip")).unwrap();
        assert_eq!(
            listing.entries.iter().map(|entry| (entry.path.as_str(), entry.size, entry.folder)).collect::<Vec<_>>(),
            [("docs/", 0, true), ("docs/read me.txt", 12, false),]
        );
        std::fs::write(root.join("cut.zip"), &bytes[..bytes.len() - 30]).unwrap();
        assert!(list(&root.join("cut.zip")).unwrap_err().to_string().contains("damaged"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
