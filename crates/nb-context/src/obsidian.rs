use anyhow::{Context, Result, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MAX_CARD_CHARS: usize = 1800;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObsidianCard {
    pub path: String,
    pub thread_key: String,
    pub project: String,
    pub updated: String,
    pub markdown: String,
    pub exists: bool,
}

/// Notes for agents in the Obsidian folder `NB_OBSIDIAN_DIR`: one card per project (at most 1,800
/// characters: `## Now`, `## Decisions`, `## Files`, `## Next`, `## Leave closed`) and a daily log.
/// Never runs git there.
#[derive(Debug, Clone)]
pub struct ObsidianBridge {
    pub vault_root: PathBuf,
}

impl ObsidianBridge {
    pub fn discover() -> Option<Self> {
        let vault_root = PathBuf::from(std::env::var_os("NB_OBSIDIAN_DIR")?);
        vault_root.is_dir().then_some(Self { vault_root })
    }

    pub fn card_path(&self, thread_key: &str) -> PathBuf {
        let safe: String =
            thread_key.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
        let trimmed = safe.trim_matches(|c| c == '.' || c == '_');
        let name = if trimmed.is_empty() { "master" } else { trimmed };
        let capped = &name[..name.len().min(120)];
        self.vault_root.join("Threads").join(format!("{capped}.md"))
    }

    pub fn read_card(&self, thread_key: &str, project_title: &str) -> ObsidianCard {
        let path = self.card_path(thread_key);
        if let Ok(raw) = std::fs::read_to_string(&path) {
            let (updated, body) = split_frontmatter(&raw);
            return ObsidianCard {
                path: path.display().to_string(),
                thread_key: thread_key.to_string(),
                project: project_title.to_string(),
                updated,
                markdown: body.trim().to_string(),
                exists: true,
            };
        }
        ObsidianCard {
            path: path.display().to_string(),
            thread_key: thread_key.to_string(),
            project: project_title.to_string(),
            updated: String::new(),
            markdown: default_card_template(project_title),
            exists: false,
        }
    }

    /// Replaces the Master's card cleanly (never appends), enforcing the 1,800-char cap.
    pub fn write_card(&self, thread_key: &str, project_title: &str, body: &str) -> Result<ObsidianCard> {
        let clean = body.trim();
        if clean.chars().count() > MAX_CARD_CHARS {
            bail!("Obsidian card exceeds {} character cap (got {})", MAX_CARD_CHARS, clean.chars().count());
        }
        for required in ["## Now", "## Next", "## Leave closed"] {
            if !clean.contains(required) {
                bail!("Obsidian card missing required section `{required}`");
            }
        }
        let path = self.card_path(thread_key);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let updated = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
        let full = format!("---\nthread: {thread_key}\nproject: {project_title}\nupdated: {updated}\nsource: nb-code\n---\n\n{clean}\n");
        std::fs::write(&path, full).with_context(|| format!("failed writing Obsidian card {}", path.display()))?;
        Ok(ObsidianCard {
            path: path.display().to_string(),
            thread_key: thread_key.to_string(),
            project: project_title.to_string(),
            updated,
            markdown: clean.to_string(),
            exists: true,
        })
    }

    /// Appends one concise daily outcome line to `Daily/YYYY-MM-DD.md` (matching `vault-log.py`).
    pub fn append_daily_log(&self, project: &str, outcome: &str) -> Result<PathBuf> {
        let daily_dir = self.vault_root.join("Daily");
        std::fs::create_dir_all(&daily_dir)?;
        let date = Utc::now().format("%Y-%m-%d").to_string();
        let path = daily_dir.join(format!("{date}.md"));
        let line = format!("- {} [nb-code] [{}] {}\n", Utc::now().format("%H:%M"), project, nb_core::redact_text(outcome.trim()));
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
        file.write_all(line.as_bytes())?;
        Ok(path)
    }

    /// Looks up the opening section (<= 1,200 chars) of the matching project note from `Projects.md`.
    pub fn read_project_opening(&self, workspace_root: &str, title: &str) -> Option<String> {
        let index_path = self.vault_root.join("Projects.md");
        let index = std::fs::read_to_string(index_path).ok()?;
        let needle_root = workspace_root.to_lowercase();
        let needle_title = title.to_lowercase();
        for line in index.lines() {
            let lower = line.to_lowercase();
            if (lower.contains(&needle_root) || (!needle_title.is_empty() && lower.contains(&needle_title)))
                && let Some(start) = line.find("[[")
                && let Some(end) = line[start + 2..].find("]]")
            {
                let link = &line[start + 2..start + 2 + end];
                let note_rel = link.split('|').next().unwrap_or(link).trim();
                let candidate = self.vault_root.join(format!("{note_rel}.md"));
                if let Ok(note_text) = std::fs::read_to_string(&candidate) {
                    let clipped = nb_core::beginning(&note_text, 1200).0;
                    return Some(format!("Source: {}\n{}", candidate.display(), clipped.trim()));
                }
            }
        }
        None
    }

    /// Extracts bullet items under `## Next` from a card so Radar can track open commitments.
    pub fn extract_next_items(markdown: &str) -> Vec<String> {
        let mut grab = false;
        let mut out = Vec::new();
        for line in markdown.lines() {
            if line.starts_with("## ") {
                if grab {
                    break;
                }
                grab = line.trim() == "## Next";
                continue;
            }
            if grab {
                let trimmed = line.trim().trim_start_matches('-').trim_start_matches('*').trim();
                if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("none") {
                    out.push(trimmed.to_string());
                }
            }
        }
        out
    }

    pub fn search_vault_keyword(&self, query: &str, limit: usize) -> Vec<(PathBuf, String)> {
        let terms: Vec<String> = query.split_whitespace().filter(|w| w.len() >= 2).map(|w| w.to_lowercase()).collect();
        if terms.is_empty() {
            return Vec::new();
        }
        let mut scored: Vec<(usize, PathBuf, String)> = Vec::new();
        for entry in walkdir::WalkDir::new(&self.vault_root).max_depth(3).into_iter().filter_map(|e| e.ok()) {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("md") {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(path) {
                let lower = text.to_lowercase();
                let score: usize = terms.iter().map(|t| lower.matches(t.as_str()).count()).sum();
                if score > 0 {
                    let snippet = extract_snippet(&nb_core::redact_private_keys(&text), &terms[0], 280);
                    scored.push((score, path.to_path_buf(), snippet));
                }
            }
        }
        scored.sort_by_key(|(score, ..)| std::cmp::Reverse(*score));
        scored.into_iter().take(limit).map(|(_, p, s)| (p, s)).collect()
    }
}

fn split_frontmatter(raw: &str) -> (String, String) {
    if let Some(rest) = raw.strip_prefix("---")
        && let Some(idx) = rest.find("\n---")
    {
        let fm = &rest[..idx];
        let body = &rest[idx + 4..];
        let updated = fm.lines().find_map(|l| l.strip_prefix("updated:").map(|v| v.trim().to_string())).unwrap_or_default();
        return (updated, body.to_string());
    }
    (String::new(), raw.to_string())
}

fn default_card_template(project_title: &str) -> String {
    format!(
        "## Now\nActive NB Code Master initialized for {project_title}.\n\n## Decisions\n- Managed via rolling epochs in NB Code.\n\n## Files\n- Workspace root tracked live via Git Radar & Repowise.\n\n## Next\n- Run initial project sweep and verify build/tests.\n\n## Leave closed\n- None yet."
    )
}

fn extract_snippet(text: &str, term: &str, max_chars: usize) -> String {
    let lower = text.to_lowercase();
    if let Some(pos) = lower.find(term) {
        let start = pos.saturating_sub(80);
        let safe_start = text.floor_char_boundary(start);
        let slice = &text[safe_start..];
        let s: String = slice.chars().take(max_chars).collect();
        return s.replace('\n', " ").trim().to_string();
    }
    text.chars().take(max_chars).collect::<String>().replace('\n', " ")
}

pub fn thread_key_for_project(project_id: &str, workspace_root: &str) -> String {
    let base = Path::new(workspace_root).file_name().and_then(|s| s.to_str()).unwrap_or(project_id);
    format!("nb-master-{base}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_in_a_long_note_is_not_told_in_part() {
        let vault_root = std::env::temp_dir().join(nb_core::new_id("nb-notes"));
        std::fs::create_dir_all(&vault_root).unwrap();
        std::fs::write(vault_root.join("Projects.md"), "- Shop: [[Shop]]\n").unwrap();
        let key = format!("{{\"d\":\"{}\",\"kty\":\"RSA\"}}", "NotAKey9x".repeat(40));
        std::fs::write(vault_root.join("Shop.md"), format!("{} checkout {key} {}", "a ".repeat(500), "b ".repeat(500))).unwrap();
        let notes = ObsidianBridge { vault_root: vault_root.clone() };
        let opening = notes.read_project_opening("/work/shop", "Shop").unwrap();
        let found = notes.search_vault_keyword("checkout", 5).remove(0).1;
        std::fs::remove_dir_all(vault_root).unwrap();
        assert!(opening.contains("checkout") && found.contains("checkout"));
        assert!(!opening.contains("NotAKey9x"), "{opening}");
        assert!(!found.contains("NotAKey9x"), "{found}");
    }
}
