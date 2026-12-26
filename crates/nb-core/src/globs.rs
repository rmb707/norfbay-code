//! Patterns for files, such as `src/**/*.ts` or `config/*.local.json`.

use anyhow::{Result, bail};
use regex::Regex;
use std::path::{Component, Path, PathBuf};

/// Folders that hold what tools made. They are huge, and nobody means them with `**`.
const MADE_BY_TOOLS: &[&str] = &[".git", "node_modules", "target", "dist", "build", ".venv", "__pycache__"];
/// How many files and folders a pattern may look at.
const MOST_LOOKED_AT: usize = 50_000;

/// A pattern names files inside the project, relative to it. `*` and `?` stay inside one folder, `**` crosses
/// folders, `{a,b}` is either. A folder means everything in it.
pub fn compile(pattern: &str) -> Result<Regex> {
    let pattern = pattern.trim().trim_start_matches("./").trim_end_matches('/');
    if pattern.is_empty() {
        bail!("Name a file or a pattern such as `src/**/*.ts`.");
    }
    if !stays_inside(Path::new(pattern)) {
        bail!("`{pattern}` has to be inside the project, without `..` or a leading `/`.");
    }
    let mut regex = String::from("^");
    let mut alternatives = 0;
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.next_if_eq(&'*').is_some() => {
                regex.push_str(if chars.next_if_eq(&'/').is_some() { "(?:.*/)?" } else { ".*" });
            }
            '*' => regex.push_str("[^/]*"),
            '?' => regex.push_str("[^/]"),
            '{' => {
                alternatives += 1;
                regex.push_str("(?:");
            }
            ',' if alternatives > 0 => regex.push('|'),
            '}' if alternatives > 0 => {
                alternatives -= 1;
                regex.push(')');
            }
            _ => regex.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    if alternatives > 0 {
        bail!("`{pattern}` opens a `{{` that it doesn't close.");
    }
    regex.push_str("(?:/.*)?$");
    Ok(Regex::new(&regex)?)
}

/// The patterns in a list such as `src/**/*.{ts,tsx}, docs`, by comma or by line.
pub fn split(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut brace_depth = 0usize;
    for ch in raw.chars() {
        match ch {
            '{' => {
                brace_depth += 1;
                current.push(ch);
            }
            '}' => {
                brace_depth = brace_depth.saturating_sub(1);
                current.push(ch);
            }
            ',' if brace_depth == 0 => {
                let item = current.trim();
                if !item.is_empty() {
                    out.push(item.to_string());
                }
                current.clear();
            }
            '\n' | '\r' => {
                brace_depth = 0;
                let item = current.trim();
                if !item.is_empty() {
                    out.push(item.to_string());
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    let tail = current.trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

/// For patterns people know from other tools: `*.sql` means those files in every folder, and `/src` starts at the project.
pub fn compile_anywhere(pattern: &str) -> Result<Regex> {
    let pattern = pattern.trim();
    if pattern.is_empty() || pattern.trim_end_matches('/').contains('/') {
        compile(pattern.trim_start_matches('/'))
    } else {
        compile(&format!("**/{pattern}"))
    }
}

/// Whether a path can only lead to something below where it starts, links aside.
pub fn stays_inside(path: &Path) -> bool {
    path.components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

/// Whether the folders on the way to a file are real ones. A link among them could lead out of `root`.
pub fn without_links(root: &Path, file: &Path) -> bool {
    let mut at = root.to_path_buf();
    file.parent().into_iter().flat_map(Path::components).all(|part| {
        at.push(part);
        !at.is_symlink()
    })
}

/// The files a pattern names below `root`, relative to it and in order. Links aren't followed.
pub fn files(root: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    let matches = compile(pattern)?;
    // Only below the part without wildcards, so a plain file name doesn't read the whole project.
    let fixed: PathBuf = Path::new(pattern.trim().trim_start_matches("./"))
        .components()
        .take_while(|part| !part.as_os_str().to_string_lossy().contains(['*', '?', '{']))
        .collect();
    let mut found = Vec::new();
    let mut open = if crate::inside::join(root, &fixed).is_ok() && without_links(root, &fixed) { vec![fixed] } else { Vec::new() };
    let mut looked_at = 0;
    while let Some(at) = open.pop() {
        looked_at += 1;
        if looked_at > MOST_LOOKED_AT {
            bail!("`{pattern}` looks through more than {MOST_LOOKED_AT} files. Name a folder first, such as `config/**`.");
        }
        let Ok(meta) = std::fs::symlink_metadata(root.join(&at)) else { continue };
        if meta.is_dir() {
            let entries = std::fs::read_dir(root.join(&at))?.flatten();
            open.extend(entries.filter_map(|entry| {
                let made = MADE_BY_TOOLS.iter().any(|name| entry.file_name() == *name);
                let inside = at.join(entry.file_name());
                // Someone who names such a folder means it.
                (!made || pattern.contains(&*entry.file_name().to_string_lossy())).then_some(inside)
            }));
        } else if meta.is_file()
            // Patterns have slashes on every system.
            && let Some(path) = at.to_str().map(|path| path.replace(std::path::MAIN_SEPARATOR, "/"))
            && matches.is_match(&path)
        {
            found.push(path.into());
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_as_people_expect() {
        let hits = |pattern: &str, path: &str| compile(pattern).unwrap().is_match(path);
        assert!(hits("src/**/*.ts", "src/a.ts") && hits("src/**/*.ts", "src/deep/er/a.ts"));
        assert!(!hits("src/**/*.ts", "src/a.tsx") && !hits("src/**/*.ts", "lib/src/a.ts"));
        assert!(hits("*.md", "README.md") && !hits("*.md", "docs/a.md") && hits("**/*.md", "README.md"));
        assert!(hits("docs", "docs/a/b.md") && hits("docs/", "docs/a.md") && !hits("docs", "docs2/a.md"));
        assert!(hits("a.{ts,tsx}", "a.tsx") && !hits("a.{ts,tsx}", "a.js") && hits(".env.?", ".env.1"));
        assert!(hits("a+b (1).txt", "a+b (1).txt") && !hits("a.b", "axb"));
    }

    #[test]
    fn a_list_keeps_alternatives_together_and_a_bare_name_is_found_in_every_folder() {
        assert_eq!(split("src/**/*.{ts,tsx}, docs/*.md\n*.sql"), ["src/**/*.{ts,tsx}", "docs/*.md", "*.sql"]);
        let hits = |pattern: &str, path: &str| compile_anywhere(pattern).unwrap().is_match(path);
        assert!(hits("*.sql", "db/a.sql") && hits("*.sql", "a.sql") && hits("/src/**", "src/a.ts") && hits("docs/", "docs/a.md"));
        assert!(!hits("*.sql", "db/a.sqlx") && !hits("/src/**", "lib/src/a.ts"));
        assert!(compile_anywhere("../x").is_err() && compile_anywhere("").is_err());
    }

    #[test]
    fn a_pattern_never_leaves_the_project() {
        for outside in ["../x", "/etc/passwd", "a/../../x", "", "  ", "{a"] {
            assert!(compile(outside).is_err(), "{outside}");
        }
    }

    #[test]
    fn files_are_found_without_following_links_or_reading_what_tools_made() {
        let dir = std::env::temp_dir().join(crate::new_id("globs"));
        for path in [".env", "config/a.local.json", "config/a.json", "node_modules/x/.env", "deep/er/.env"] {
            std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
            std::fs::write(dir.join(path), "x").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc", dir.join("config/etc")).unwrap();
        let found = |pattern: &str| files(&dir, pattern).unwrap().iter().map(|p| p.display().to_string()).collect::<Vec<_>>();
        assert_eq!(found(".env"), [".env"]);
        assert_eq!(found("**/.env"), [".env", "deep/er/.env"]);
        assert_eq!(found("config/*.local.json"), ["config/a.local.json"]);
        assert_eq!(found("config"), ["config/a.json", "config/a.local.json"]);
        assert_eq!(found("node_modules/x"), ["node_modules/x/.env"]);
        assert!(found("config/etc/passwd").is_empty() && found("config/etc/pass*").is_empty());
        assert!(found("missing").is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
