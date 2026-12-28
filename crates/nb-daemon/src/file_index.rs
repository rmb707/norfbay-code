//! Finding a project's files by name. The list of names stays in memory, so a repository of 100,000 files
//! answers while someone types.

use crate::api::{fail, normalize_local_fs_path};
use axum::Json;
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use nb_core::inside;
use serde::Deserialize;
use serde_json::json;
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// A list this old is read again. A small project's new list is waited for, a large one's comes with the next letter.
const FRESH: Duration = Duration::from_secs(2);
const PATIENCE: Duration = Duration::from_millis(150);
/// A list this old isn't shown at all.
const TOO_OLD: Duration = Duration::from_secs(300);
const PROJECTS_KEPT: usize = 64;
const MOST_WALKED: usize = 100_000;

type Names = Arc<Vec<String>>;

struct Listing {
    names: Option<(Names, Instant)>,
    reading: Option<Shared<BoxFuture<'static, Names>>>,
    used: Instant,
}

static LISTINGS: LazyLock<Mutex<HashMap<PathBuf, Listing>>> = LazyLock::new(Mutex::default);

/// Every file of the project, by its path from `root`.
pub async fn names(root: &Path) -> Names {
    let (known, reading) = {
        let mut listings = LISTINGS.lock().expect("file lists");
        if listings.len() >= PROJECTS_KEPT
            && !listings.contains_key(root)
            && let Some(oldest) = listings.iter().min_by_key(|(_, listing)| listing.used).map(|(root, _)| root.clone())
        {
            listings.remove(&oldest);
        }
        let now = Instant::now();
        let listing = listings.entry(root.to_path_buf()).or_insert(Listing { names: None, reading: None, used: now });
        listing.used = now;
        let known = listing.names.clone().filter(|(_, at)| at.elapsed() < TOO_OLD);
        if let Some((names, _)) = known.as_ref().filter(|(_, at)| at.elapsed() < FRESH) {
            return names.clone();
        }
        (known, listing.reading.get_or_insert_with(|| start_reading(root.to_path_buf())).clone())
    };
    match known {
        Some((old, _)) => tokio::time::timeout(PATIENCE, reading).await.unwrap_or(old),
        None => reading.await,
    }
}

/// Goes on when nobody waits for it any more.
fn start_reading(root: PathBuf) -> Shared<BoxFuture<'static, Names>> {
    let task = tokio::spawn(async move {
        let started = Instant::now();
        let names: Names = Arc::new(match crate::git_diff::project_files(&root).await {
            Some(tracked) => tracked,
            None => {
                let folder = root.clone();
                tokio::task::spawn_blocking(move || walk(&folder)).await.unwrap_or_default()
            }
        });
        if let Some(listing) = LISTINGS.lock().expect("file lists").get_mut(&root) {
            listing.names = Some((names.clone(), started));
            listing.reading = None;
        }
        names
    });
    task.map(Result::unwrap_or_default).boxed().shared()
}

/// The files of a folder outside Git, without the folders that tools fill.
fn walk(root: &Path) -> Vec<String> {
    const IGNORED: &[&str] = &[
        ".git",
        "node_modules",
        "target",
        "dist",
        "build",
        ".next",
        ".turbo",
        ".cache",
        "__pycache__",
        ".venv",
        "venv",
        "vendor",
        ".svelte-kit",
        ".nuxt",
        "coverage",
    ];
    let mut found = Vec::new();
    let mut folders = VecDeque::from([root.to_path_buf()]);
    let mut visited = 0;
    while let Some(folder) = folders.pop_front() {
        for entry in inside::entries(&folder).into_iter().flatten() {
            visited += 1;
            if visited > MOST_WALKED {
                return found;
            }
            let path = folder.join(&entry.name);
            let name = entry.name.to_string_lossy();
            if name == ".DS_Store" || IGNORED.contains(&&*name) {
                continue;
            }
            if entry.is_dir && (!name.starts_with('.') || name == ".github") {
                folders.push_back(path);
            } else if entry.is_file
                && let Ok(path) = path.strip_prefix(root)
            {
                found.push(path.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    found
}

fn starts_word(path: &[u8], at: usize) -> bool {
    at == 0 || !path[at - 1].is_ascii_alphanumeric() || (path[at].is_ascii_uppercase() && path[at - 1].is_ascii_lowercase())
}

/// Where `word` stands in `text` without regard to case, preferring the start of a word.
fn find_in(text: &[u8], word: &[u8]) -> Option<usize> {
    let mut places = (0..(text.len() + 1).saturating_sub(word.len())).filter(|&at| text[at..at + word.len()].eq_ignore_ascii_case(word));
    let first = places.next()?;
    Some(if starts_word(text, first) { first } else { places.find(|&at| starts_word(text, at)).unwrap_or(first) })
}

/// The letters of `word` in order, with others between them. Higher when they start words or stand together.
fn scattered(text: &[u8], word: &[u8]) -> Option<i32> {
    // Forward for the first place it ends, then back for the shortest stretch that ends there.
    let mut wanted = word.iter();
    let mut next = wanted.next()?;
    let mut end = None;
    for (at, letter) in text.iter().enumerate() {
        if letter.eq_ignore_ascii_case(next) {
            match wanted.next() {
                Some(after) => next = after,
                None => {
                    end = Some(at);
                    break;
                }
            }
        }
    }
    let end = end?;
    let (mut at, mut left, mut score, mut last) = (end, word.len(), 0, usize::MAX);
    loop {
        if text[at].eq_ignore_ascii_case(&word[left - 1]) {
            score += if starts_word(text, at) { 16 } else { 0 } + if last == at + 1 { 12 } else { 0 };
            (last, left) = (at, left - 1);
            if left == 0 {
                break;
            }
        }
        at -= 1;
    }
    Some(score - (end - at) as i32)
}

/// How well one typed word fits a path. The file's own name counts more than its folders.
fn fit(path: &[u8], name_at: usize, word: &[u8]) -> Option<i32> {
    let name = &path[name_at..];
    if !word.contains(&b'/') {
        if let Some(at) = find_in(name, word) {
            let stem_ends = matches!(name.get(word.len()), None | Some(b'.' | b'/'));
            return Some(match at {
                0 if matches!(name.get(word.len()..), Some([] | [b'/'])) => 1000,
                0 if stem_ends => 950,
                0 => 850,
                _ if starts_word(name, at) => 750,
                _ => 600,
            });
        }
        if let Some(score) = scattered(name, word).filter(|score| *score > 0) {
            return Some(300 + score.min(200));
        }
    }
    if let Some(at) = find_in(path, word) {
        let whole_end = at + word.len() == path.len();
        return Some(if whole_end {
            900
        } else if starts_word(path, at) {
            500
        } else {
            400
        });
    }
    scattered(path, word).map(|score| 100 + score.clamp(-100, 150))
}

/// The best places in `names` for what was typed, best first, and how many fit. Files in `recent` win from others like them.
pub fn search<'a>(names: impl IntoIterator<Item = &'a String>, typed: &str, recent: &[&str], most: usize) -> (Vec<&'a str>, usize) {
    let typed = typed.trim().replace('\\', "/");
    let words: Vec<&[u8]> = typed.split_whitespace().map(str::as_bytes).collect();
    let recent: HashMap<&str, i32> = recent.iter().enumerate().map(|(at, path)| (*path, 220 - at as i32 * 6)).collect();
    let mut found: Vec<(Reverse<i32>, usize, &str)> = Vec::new();
    for path in names {
        let bytes = path.as_bytes();
        let name_at = path.trim_end_matches('/').rfind('/').map_or(0, |at| at + 1);
        let Some(score) = words.iter().map(|word| fit(bytes, name_at, word)).sum::<Option<i32>>() else { continue };
        let boost = recent.get(path.as_str()).copied().unwrap_or(0);
        found.push((Reverse(score / words.len().max(1) as i32 + boost), path.len(), path));
    }
    let total = found.len();
    if total > most && most > 0 {
        found.select_nth_unstable(most - 1);
        found.truncate(most);
    }
    found.sort_unstable();
    (found.into_iter().map(|(_, _, path)| path).collect(), total)
}

/// Every folder with a file in it, written with a slash at the end.
fn folders_of(names: &[String]) -> BTreeSet<String> {
    names
        .iter()
        .flat_map(|name| name.match_indices('/').map(|(at, _)| &name[..=at]))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(String::from)
        .collect()
}

#[derive(Deserialize)]
pub struct SearchQuery {
    root: String,
    #[serde(default)]
    q: String,
    limit: Option<usize>,
    /// Paths from the root the person opened lately, newest first, one per line.
    #[serde(default)]
    recent: String,
    /// Finds folders as well.
    #[serde(default)]
    folders: bool,
}

pub async fn search_api(Query(query): Query<SearchQuery>) -> Response {
    let root = normalize_local_fs_path(&query.root);
    if !inside::is_dir(&root) {
        return fail(StatusCode::BAD_REQUEST, format!("There is no folder at {}.", root.display()));
    }
    let names = names(&root).await;
    let most = query.limit.unwrap_or(24).clamp(1, 200);
    let folder = root.clone();
    let answer = tokio::task::spawn_blocking(move || {
        let recent: Vec<&str> = query.recent.lines().take(30).collect();
        // Git still lists files that were deleted without telling it, so a few more than asked for.
        let folders = if query.folders { folders_of(&names) } else { BTreeSet::new() };
        let (found, total) = search(names.iter().chain(&folders), &query.q, &recent, most + 20);
        let files: Vec<_> = found
            .into_iter()
            .map(|path| (path, folder.join(path)))
            .filter(|(path, full)| if path.ends_with('/') { inside::is_dir(full) } else { inside::is_file(full) })
            .take(most)
            .map(|(path, full)| {
                let bare = path.trim_end_matches('/');
                let (dir, name) = bare.rsplit_once('/').unwrap_or(("", bare));
                json!({ "name": name, "rel_path": path, "abs_path": full.display().to_string(), "dir": dir })
            })
            .collect();
        (files, total)
    });
    let (files, total) = answer.await.unwrap_or_default();
    Json(json!({ "ok": true, "root": root.display().to_string(), "files": files, "total": total })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn best<'a>(names: &'a [String], typed: &str) -> Vec<&'a str> {
        search(names, typed, &[], 5).0
    }

    fn names_of(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| path.to_string()).collect()
    }

    #[test]
    fn the_name_someone_means_comes_first() {
        let names = names_of(&[
            "apps/web/src/components/FilePreviewModal.tsx",
            "apps/web/src/components/FilesPanel.tsx",
            "crates/nb-daemon/src/api.rs",
            "apps/web/src/api.ts",
            "docs/capital.md",
            "src/form/panel/model.ts",
            "README.md",
        ]);
        assert_eq!(best(&names, "api.ts")[0], "apps/web/src/api.ts");
        assert_eq!(best(&names, "api")[..2], ["apps/web/src/api.ts", "crates/nb-daemon/src/api.rs"]);
        assert_eq!(best(&names, "fpm")[0], "apps/web/src/components/FilePreviewModal.tsx");
        assert_eq!(best(&names, "daemon api")[0], "crates/nb-daemon/src/api.rs");
        assert_eq!(best(&names, "src/api")[0], "apps/web/src/api.ts");
        assert_eq!(best(&names, "readme"), ["README.md"]);
        assert!(best(&names, "zzz").is_empty());
    }

    #[test]
    fn files_opened_lately_win_from_others_like_them() {
        let names = names_of(&["a/index.ts", "b/deep/index.ts", "c/other.ts"]);
        assert_eq!(best(&names, "index")[0], "a/index.ts");
        assert_eq!(search(&names, "index", &["b/deep/index.ts"], 5).0[0], "b/deep/index.ts");
        assert_eq!(search(&names, "", &["c/other.ts"], 5).0[0], "c/other.ts");
        assert_eq!(search(&names, "other", &["a/index.ts"], 5).0, ["c/other.ts"]);
    }

    #[test]
    fn a_hundred_thousand_files_are_searched_at_once() {
        let names: Vec<String> =
            (0..100_000).map(|n| format!("packages/module-{}/src/feature{}/Component{n}.tsx", n % 300, n % 50)).collect();
        let started = Instant::now();
        let (found, total) = search(&names, "component 99999", &[], 50);
        assert_eq!(found[0].rsplit('/').next(), Some("Component99999.tsx"));
        assert!(total >= found.len());
        // Ten times what it takes without optimisation, for a busy computer.
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    }

    #[tokio::test]
    async fn every_file_is_found_and_new_ones_soon() {
        let root = std::env::temp_dir().join(nb_core::new_id("nb-file-index"));
        for folder in ["node_modules", "src/part", "zz/deep/er"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for file in 0..6000 {
            std::fs::write(root.join(format!("src/part/file-{file}.txt")), "").unwrap();
        }
        std::fs::write(root.join("node_modules/file-skipped.js"), "").unwrap();
        std::fs::write(root.join("zz/deep/er/needle.txt"), "").unwrap();
        let find = |typed: &'static str| {
            let root = root.clone();
            async move {
                let found = names(&root).await;
                let (best, total) = search(found.iter(), typed, &[], 10);
                (best.first().map(|path| path.to_string()), total)
            }
        };
        assert_eq!(find("needle").await, (Some("zz/deep/er/needle.txt".into()), 1));
        assert_eq!(find("file-").await.1, 6000);
        let query =
            |folders| SearchQuery { root: root.display().to_string(), q: "deep".into(), limit: None, recent: String::new(), folders };
        let answer = async |folders| {
            let body = search_api(Query(query(folders))).await.into_body();
            serde_json::from_slice::<serde_json::Value>(&axum::body::to_bytes(body, usize::MAX).await.unwrap()).unwrap()
        };
        assert_eq!(answer(false).await["files"].as_array().unwrap().iter().map(|file| &file["name"]).collect::<Vec<_>>(), ["needle.txt"]);
        let folder = &answer(true).await["files"][0];
        assert_eq!([&folder["name"], &folder["rel_path"], &folder["dir"]], ["deep", "zz/deep/", "zz"]);

        // In a repository, .gitignore decides what is left out.
        assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&root).status().unwrap().success());
        std::fs::write(root.join(".gitignore"), "src/\nnode_modules/\n").unwrap();
        std::fs::write(root.join("needle-two.txt"), "").unwrap();
        tokio::time::sleep(FRESH).await;
        // A busy computer may answer with the list it had, and with the new one a moment later.
        for _ in 0..300 {
            if find("needle").await.1 == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!((find("needle").await.1, find("file-").await.1), (2, 0));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
