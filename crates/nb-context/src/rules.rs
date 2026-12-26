//! The rules a project has for agents, whatever tool they were written for, and which of them a piece of work needs.

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use walkdir::WalkDir;

const NB_RULES: &str = ".nb/rules";
const CURSOR_RULES: &str = ".cursor/rules";
const COPILOT: &str = ".github/copilot-instructions.md";
/// What is read for each message. A repository with copies of others can have thousands of such files, and nobody writes
/// rules this long: it is something else, or a mistake.
const MOST_RULES: usize = 200;
const MOST_BYTES: u64 = 64 * 1024;
const MOST_PATTERNS: usize = 50;
const MOST_PATTERN_CHARS: usize = 300;
/// How many files and folders are looked at in a folder for rules.
const MOST_LOOKED_AT: usize = 2000;
const LEFT_OUT: &str = "Too long to show here, so read them first: ";
/// Room to name what is left out.
const LEFT_OUT_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleSource {
    NbRule,
    CursorRule,
    AgentsMd,
    ClaudeMd,
    CopilotInstructions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleScope {
    Always,
    Glob,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredRule {
    pub id: String,
    pub source: RuleSource,
    pub path: String,
    pub title: String,
    pub description: Option<String>,
    pub always_apply: bool,
    pub globs: Vec<String>,
    pub scope: RuleScope,
    pub body: String,
    pub raw_content: String,
    pub editable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleMatch {
    pub rule: DiscoveredRule,
    pub reason: String,
    pub matched_files: Vec<String>,
}

/// A rule an agent was given, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivatedRule {
    pub path: String,
    pub reason: String,
    /// Otherwise the agent only heard where the rule is.
    pub in_full: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceCounts {
    pub nb_rule: usize,
    pub cursor_rule: usize,
    pub agents_md: usize,
    pub claude_md: usize,
    pub copilot_instructions: usize,
}

#[derive(Default)]
struct Frontmatter {
    description: Option<String>,
    always_apply: Option<bool>,
    globs: Vec<String>,
}

fn rule_id(rel_path: &str) -> String {
    let digest = Sha256::digest(rel_path.as_bytes());
    format!("rule_{}", &hex::encode(digest)[..12])
}

fn yaml_quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{}\"", value.replace('"', "\\\"")))
}

fn unquote_yaml(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        return serde_json::from_str::<String>(trimmed).unwrap_or_else(|_| trimmed[1..trimmed.len() - 1].to_string());
    }
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        return trimmed[1..trimmed.len() - 1].replace("''", "'");
    }
    trimmed.to_string()
}

fn split_globs(raw: &str) -> impl Iterator<Item = String> {
    nb_core::globs::split(raw).into_iter().map(|glob| unquote_yaml(&glob)).filter(|glob| !glob.is_empty())
}

fn parse_frontmatter(raw: &str) -> (Frontmatter, String) {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return (Frontmatter::default(), String::new());
    };
    if first.trim() != "---" {
        return (Frontmatter::default(), text.to_string());
    }

    let mut fm_lines = Vec::new();
    let mut body_lines = Vec::new();
    let mut found_end = false;
    for line in lines {
        if !found_end {
            if line.trim() == "---" {
                found_end = true;
            } else {
                fm_lines.push(line);
            }
        } else {
            body_lines.push(line);
        }
    }
    if !found_end {
        return (Frontmatter::default(), text.to_string());
    }

    let mut fm = Frontmatter::default();
    let mut in_globs_list = false;
    for line in fm_lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if in_globs_list {
            if let Some(item) = trimmed.strip_prefix("- ") {
                let value = unquote_yaml(item);
                if !value.is_empty() {
                    fm.globs.push(value);
                }
                continue;
            }
            in_globs_list = false;
        }
        let Some((key, raw_val)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let val = raw_val.trim();
        match key {
            "description" => {
                let desc = unquote_yaml(val);
                if !desc.is_empty() {
                    fm.description = Some(desc);
                }
            }
            "alwaysApply" | "always_apply" => {
                if val.eq_ignore_ascii_case("true") {
                    fm.always_apply = Some(true);
                } else if val.eq_ignore_ascii_case("false") {
                    fm.always_apply = Some(false);
                }
            }
            "globs" => {
                if val.is_empty() {
                    in_globs_list = true;
                } else if let Some(inner) = val.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                    fm.globs.extend(split_globs(inner));
                } else {
                    let unquoted = unquote_yaml(val);
                    fm.globs.extend(split_globs(&unquoted));
                }
            }
            _ => {}
        }
    }

    let body = body_lines.join("\n").trim_start_matches('\n').to_string();
    (fm, body)
}

fn infer_title(body: &str, description: Option<&str>, fallback: &str) -> String {
    if let Some(heading) = body.lines().map(str::trim).find_map(|line| line.strip_prefix("# ")) {
        let heading = heading.trim();
        if !heading.is_empty() {
            return heading.to_string();
        }
    }
    if let Some(desc) = description.map(str::trim).filter(|s| !s.is_empty()) {
        return desc.to_string();
    }
    fallback.to_string()
}

/// The rules of a project, and how many files are left out because there are too many or they are too long.
#[derive(Debug, Clone, Default)]
pub struct Discovered {
    pub rules: Vec<DiscoveredRule>,
    pub left_out: usize,
}

fn has_too_many_patterns(globs: &[String]) -> bool {
    globs.len() > MOST_PATTERNS || globs.iter().any(|glob| glob.chars().count() > MOST_PATTERN_CHARS)
}

fn build_frontmatter_rule(source: RuleSource, rel_path: &str, raw_content: String) -> DiscoveredRule {
    let (fm, body) = parse_frontmatter(&raw_content);
    let always_apply = fm.always_apply == Some(true);
    let scope = if always_apply {
        RuleScope::Always
    } else if !fm.globs.is_empty() {
        RuleScope::Glob
    } else {
        RuleScope::Manual
    };
    let stem = Path::new(rel_path).file_stem().and_then(|s| s.to_str()).unwrap_or(rel_path);
    let title = infer_title(&body, fm.description.as_deref(), stem);
    DiscoveredRule {
        id: rule_id(rel_path),
        source,
        path: rel_path.to_string(),
        title,
        description: fm.description,
        always_apply,
        globs: fm.globs,
        scope,
        body,
        raw_content,
        editable: source == RuleSource::NbRule,
    }
}

fn build_instruction_rule(source: RuleSource, rel_path: &str, raw_content: String, nested_dir: Option<&str>) -> DiscoveredRule {
    let (always_apply, globs, scope) = match nested_dir {
        Some(dir) if !dir.is_empty() => (false, vec![format!("{dir}/**")], RuleScope::Glob),
        _ => (true, Vec::new(), RuleScope::Always),
    };
    let body = raw_content.strip_prefix('\u{feff}').unwrap_or(&raw_content).to_string();
    let title = infer_title(&body, None, rel_path);
    DiscoveredRule {
        id: rule_id(rel_path),
        source,
        path: rel_path.to_string(),
        title,
        description: None,
        always_apply,
        globs,
        scope,
        body,
        raw_content,
        editable: false,
    }
}

/// Converts an absolute or relative path into a forward-slash path relative to `workspace_root`.
pub fn normalize_rel_path(workspace_root: Option<&Path>, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let slashed = trimmed.replace('\\', "/");
    let stripped = if let Some(root) = workspace_root {
        let root_clean = root.to_string_lossy().replace('\\', "/");
        let root_clean = root_clean.trim_end_matches('/');
        if root_clean.is_empty() {
            slashed.as_str()
        } else if slashed == root_clean {
            ""
        } else if let Some(rest) = slashed.strip_prefix(root_clean).and_then(|s| s.strip_prefix('/')) {
            rest
        } else {
            slashed.as_str()
        }
    } else {
        slashed.as_str()
    };
    let mut out = stripped;
    while let Some(rest) = out.strip_prefix("./") {
        out = rest;
    }
    out.trim().to_string()
}

fn source_of(path: &str) -> Option<RuleSource> {
    match path.rsplit('/').next()? {
        "AGENTS.md" => Some(RuleSource::AgentsMd),
        "CLAUDE.md" => Some(RuleSource::ClaudeMd),
        _ if path == COPILOT => Some(RuleSource::CopilotInstructions),
        _ if path.starts_with(NB_RULES) && path.ends_with(".md") => Some(RuleSource::NbRule),
        _ if path.starts_with(CURSOR_RULES) && path.ends_with(".mdc") => Some(RuleSource::CursorRule),
        _ => None,
    }
}

/// The rules of a project. `files` are its files, by their paths from `root`: they say which subfolders have instructions
/// of their own. The usual places are looked at in any case, also when Git ignores them. Links aren't followed.
pub fn discover_rules(root: &Path, files: &[String]) -> Discovered {
    // The most important first, for when there are too many.
    let mut paths: Vec<String> = ["AGENTS.md", "CLAUDE.md", COPILOT].map(String::from).into();
    for folder in [NB_RULES, CURSOR_RULES] {
        if !nb_core::globs::without_links(root, &Path::new(folder).join("rule")) {
            continue;
        }
        let entries = WalkDir::new(root.join(folder)).max_depth(5).sort_by_file_name().into_iter().take(MOST_LOOKED_AT).flatten();
        let files = entries.filter(|entry| entry.file_type().is_file());
        paths.extend(files.filter_map(|entry| Some(normalize_rel_path(None, entry.path().strip_prefix(root).ok()?.to_str()?))));
    }
    let nested = files.iter().filter(|file| file.contains('/'));
    paths.extend(nested.filter(|file| matches!(source_of(file), Some(RuleSource::AgentsMd | RuleSource::ClaudeMd))).cloned());

    let mut found = Discovered::default();
    for path in paths {
        let (Some(source), file) = (source_of(&path), root.join(&path)) else { continue };
        let Some(meta) = std::fs::symlink_metadata(&file).ok().filter(std::fs::Metadata::is_file) else { continue };
        if found.rules.len() >= MOST_RULES || meta.len() > MOST_BYTES {
            found.left_out += 1;
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&file) else {
            found.left_out += 1;
            continue;
        };
        let rule = match source {
            RuleSource::NbRule | RuleSource::CursorRule => build_frontmatter_rule(source, &path, raw),
            RuleSource::CopilotInstructions => build_instruction_rule(source, &path, raw, None),
            RuleSource::AgentsMd | RuleSource::ClaudeMd => {
                build_instruction_rule(source, &path, raw, path.rsplit_once('/').map(|(folder, _)| folder))
            }
        };
        if has_too_many_patterns(&rule.globs) {
            found.left_out += 1;
        } else {
            found.rules.push(rule);
        }
    }
    found.rules.sort_by(|a, b| b.always_apply.cmp(&a.always_apply).then_with(|| a.path.cmp(&b.path)));
    found
}

/// The rules for work on these files, and why each of them counts.
pub fn evaluate_rules(rules: &[DiscoveredRule], active_files: &[String]) -> Vec<RuleMatch> {
    let normalized_files: Vec<String> = active_files.iter().map(|f| normalize_rel_path(None, f)).filter(|f| !f.is_empty()).collect();
    let mut matches: Vec<RuleMatch> = Vec::new();
    for rule in rules {
        // Many projects keep the same text for each tool.
        if matches.iter().any(|m| m.rule.body.trim() == rule.body.trim()) {
            continue;
        }
        if rule.always_apply {
            matches.push(RuleMatch { rule: rule.clone(), reason: "Always applied".into(), matched_files: Vec::new() });
            continue;
        }
        if rule.scope == RuleScope::Manual || rule.globs.is_empty() {
            continue;
        }
        let mut matched_files = Vec::new();
        let mut first_match: Option<(String, String)> = None;
        for glob in &rule.globs {
            let Ok(re) = nb_core::globs::compile_anywhere(glob) else {
                continue;
            };
            for file in &normalized_files {
                if re.is_match(file) {
                    if first_match.is_none() {
                        first_match = Some((file.clone(), glob.clone()));
                    }
                    if !matched_files.contains(file) {
                        matched_files.push(file.clone());
                    }
                }
            }
        }
        if let Some((file, glob)) = first_match {
            let reason = if matched_files.len() == 1 {
                format!("Matched {file} via {glob}")
            } else {
                format!("Matched {file} and {} more via {glob}", matched_files.len() - 1)
            };
            matches.push(RuleMatch { rule: rule.clone(), reason, matched_files });
        }
    }
    matches
}

/// The text of these rules within `max_chars`. One that doesn't fit is named, and the agent reads it itself: half a rule
/// can say the opposite of the whole one.
pub fn format_activated_rules(matches: &[RuleMatch], max_chars: usize) -> (String, Vec<ActivatedRule>) {
    let entries: Vec<(&RuleMatch, String)> = matches
        .iter()
        .filter(|m| !m.rule.body.trim().is_empty())
        .map(|m| (m, format!("### {} ({})\n{}", m.rule.path, m.reason, m.rule.body.trim())))
        .collect();
    let chars = |text: &str| text.chars().count() + 2;
    let all_fit = entries.iter().map(|(_, entry)| chars(entry)).sum::<usize>() <= max_chars;
    let mut room = if all_fit { max_chars } else { max_chars.saturating_sub(LEFT_OUT_CHARS) };
    let (mut parts, mut left_out, mut activated) = (Vec::new(), Vec::new(), Vec::new());
    for (m, entry) in entries {
        let in_full = chars(&entry) <= room;
        if in_full {
            room -= chars(&entry);
            parts.push(entry);
        } else {
            left_out.push(format!("`{}`", m.rule.path));
        }
        activated.push(ActivatedRule { path: m.rule.path.clone(), reason: m.reason.clone(), in_full });
    }
    if !left_out.is_empty() {
        let mut names = String::from(LEFT_OUT);
        for (at, name) in left_out.iter().enumerate() {
            let more = format!("{}{name}", if at == 0 { "" } else { ", " });
            if chars(&names) + chars(&more) > LEFT_OUT_CHARS.min(max_chars) {
                activated.retain(|rule| rule.in_full || names.contains(&format!("`{}`", rule.path)));
                break;
            }
            names.push_str(&more);
        }
        if names != LEFT_OUT {
            parts.push(names);
        }
    }
    (parts.join("\n\n"), activated)
}

/// Rules that don't count yet, but may once the agent gets to other files.
pub fn format_other_rules(rules: &[DiscoveredRule], active: &[RuleMatch], max_chars: usize) -> String {
    let mut text = String::new();
    for rule in rules {
        // Instructions in a subfolder are named with the facts about the project.
        let has_header = matches!(rule.source, RuleSource::NbRule | RuleSource::CursorRule);
        if !has_header || rule.always_apply || active.iter().any(|m| m.rule.id == rule.id) {
            continue;
        }
        let about: Vec<&str> = rule.description.as_deref().into_iter().chain(rule.globs.iter().map(String::as_str)).collect();
        if about.is_empty() {
            continue;
        }
        let line = format!("- `{}`: {}\n", rule.path, about.join(", "));
        if text.chars().count() + line.chars().count() > max_chars {
            break;
        }
        text.push_str(&line);
    }
    text.trim_end().into()
}

pub fn count_sources(rules: &[DiscoveredRule]) -> SourceCounts {
    let mut counts = SourceCounts::default();
    for rule in rules {
        match rule.source {
            RuleSource::NbRule => counts.nb_rule += 1,
            RuleSource::CursorRule => counts.cursor_rule += 1,
            RuleSource::AgentsMd => counts.agents_md += 1,
            RuleSource::ClaudeMd => counts.claude_md += 1,
            RuleSource::CopilotInstructions => counts.copilot_instructions += 1,
        }
    }
    counts
}

/// Writes a rule to `.nb/rules/`. A `new` one never takes the place of another.
pub fn save_nb_rule(
    workspace_root: &Path,
    new: bool,
    filename: &str,
    description: Option<&str>,
    always_apply: bool,
    globs: &str,
    body: &str,
) -> Result<DiscoveredRule> {
    let raw_name = filename.trim().replace('\\', "/");
    if raw_name.is_empty() || raw_name.ends_with('/') {
        bail!("Rule filename `{filename}` must name a markdown file.");
    }
    // Check before adding `.md` so a bare `..` cannot turn into `...md`.
    if !nb_core::globs::stays_inside(Path::new(&raw_name)) {
        bail!("Rule filename `{filename}` must stay inside .nb/rules/.");
    }
    let rel_name = if raw_name.ends_with(".md") { raw_name } else { format!("{raw_name}.md") };
    let rel_path = Path::new(&rel_name);
    if !nb_core::globs::stays_inside(rel_path) || rel_path.file_name().is_none() {
        bail!("Rule filename `{filename}` must stay inside .nb/rules/.");
    }

    let target_rel = Path::new(NB_RULES).join(rel_path);
    if !nb_core::globs::without_links(workspace_root, &target_rel) {
        bail!("Rule path `{filename}` must not traverse symbolic links.");
    }
    let full_path = workspace_root.join(&target_rel);
    if full_path.is_symlink() {
        bail!("Rule path `{filename}` must not be a symbolic link.");
    }
    if new && full_path.exists() {
        bail!("There is already a rule named `{rel_name}`. Edit that one, or choose another name.");
    }

    let cleaned_globs = nb_core::globs::split(globs);
    for g in &cleaned_globs {
        nb_core::globs::compile_anywhere(g)?;
    }
    if has_too_many_patterns(&cleaned_globs) {
        bail!("These are too many file patterns. Name a folder instead, such as `src/api/**`.");
    }
    if !always_apply && cleaned_globs.is_empty() && description.is_none_or(|text| text.trim().is_empty()) {
        bail!("Say when this rule counts: always, for some files, or in a description that agents go by.");
    }

    let mut raw = String::from("---\n");
    if let Some(desc) = description.map(str::trim).filter(|s| !s.is_empty()) {
        raw.push_str(&format!("description: {}\n", yaml_quote(desc)));
    }
    raw.push_str(&format!("alwaysApply: {always_apply}\n"));
    if !cleaned_globs.is_empty() {
        let quoted: Vec<String> = cleaned_globs.iter().map(|g| yaml_quote(g)).collect();
        raw.push_str(&format!("globs: [{}]\n", quoted.join(", ")));
    }
    raw.push_str("---\n\n");
    raw.push_str(body.trim_end());
    raw.push('\n');
    if raw.len() as u64 > MOST_BYTES {
        bail!("This rule is too long. Agents follow short ones best.");
    }

    if let Some(parent) = full_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp_path = full_path.with_extension(format!("md.tmp.{}", nb_core::new_id("rule")));
    std::fs::write(&tmp_path, raw.as_bytes())?;
    if let Err(err) = std::fs::rename(&tmp_path, &full_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    let normalized_rel = normalize_rel_path(None, &target_rel.to_string_lossy());
    Ok(build_frontmatter_rule(RuleSource::NbRule, &normalized_rel, raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let dir = std::env::temp_dir().join(nb_core::new_id(prefix));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, rel: &str, content: &str) {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn discovers_all_rule_sources_and_parses_frontmatter_formats() {
        let dir = TempDir::new("nb-rules-discover");
        dir.write(
            ".nb/rules/sql.md",
            "---\ndescription: SQL safety\nalwaysApply: false\nglobs: [\"**/*.sql\", \"migrations/**\"]\n---\n\n# SQL Rule\nKeep migrations additive.\n",
        );
        dir.write(".nb/rules/manual.md", "---\ndescription: Release checklist\nalways_apply: false\n---\n\nVerify release notes.\n");
        dir.write(
            ".cursor/rules/ui.mdc",
            "---\ndescription: UI components\nglobs:\n  - apps/web/src/**/*.{ts,tsx}\n  - apps/web/styles/*.css\n---\n\nUse semantic tokens.\n",
        );
        dir.write(
            ".cursor/rules/global.mdc",
            "---\ndescription: Repo baseline\nalwaysApply: true\nglobs: src/**/*.ts, src/**/*.js\n---\n\nRun checks before commit.\n",
        );
        dir.write("AGENTS.md", "# Root Agents\nStay focused.\n");
        dir.write("packages/api/AGENTS.md", "Validate request bodies.\n");
        dir.write("CLAUDE.md", "Use repository conventions.\n");
        dir.write("crates/core/CLAUDE.md", "Avoid panics.\n");
        dir.write(".github/copilot-instructions.md", "Keep diffs minimal.\n");
        dir.write("outside.md", "Not a rule.\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.0.join("outside.md"), dir.0.join(".nb/rules/link.md")).unwrap();

        let files = ["packages/api/AGENTS.md", "crates/core/CLAUDE.md", "docs/readme.md"].map(String::from);
        let rules = discover_rules(&dir.0, &files).rules;
        let counts = count_sources(&rules);
        assert_eq!(counts, SourceCounts { nb_rule: 2, cursor_rule: 2, agents_md: 2, claude_md: 2, copilot_instructions: 1 });

        let sql = rules.iter().find(|r| r.path == ".nb/rules/sql.md").unwrap();
        assert_eq!((sql.scope, sql.editable, sql.title.as_str()), (RuleScope::Glob, true, "SQL Rule"));
        assert_eq!(sql.globs, vec!["**/*.sql", "migrations/**"]);

        let manual = rules.iter().find(|r| r.path == ".nb/rules/manual.md").unwrap();
        assert_eq!((manual.scope, manual.always_apply), (RuleScope::Manual, false));

        let ui = rules.iter().find(|r| r.path == ".cursor/rules/ui.mdc").unwrap();
        assert!(!ui.editable);
        assert_eq!(ui.globs, vec!["apps/web/src/**/*.{ts,tsx}", "apps/web/styles/*.css"]);

        let global = rules.iter().find(|r| r.path == ".cursor/rules/global.mdc").unwrap();
        assert_eq!((global.scope, global.always_apply), (RuleScope::Always, true));
        assert_eq!(global.globs, vec!["src/**/*.ts", "src/**/*.js"]);

        let nested_agents = rules.iter().find(|r| r.path == "packages/api/AGENTS.md").unwrap();
        assert_eq!((nested_agents.scope, nested_agents.globs.as_slice()), (RuleScope::Glob, ["packages/api/**".to_string()].as_slice()));

        assert!(rules.iter().all(|r| !r.path.contains("link")));
    }

    #[test]
    fn evaluates_globs_nested_agents_and_budget_caps() {
        let dir = TempDir::new("nb-rules-eval");
        dir.write(".nb/rules/sql.md", "---\nglobs: [\"**/*.sql\"]\n---\n\nAlways index foreign keys.\n");
        dir.write(".nb/rules/manual.md", "---\ndescription: Manual only\n---\n\nDo not auto-inject.\n");
        dir.write("packages/api/AGENTS.md", "Return structured errors.\n");
        dir.write("AGENTS.md", "Write direct code.\n");

        let rules = discover_rules(&dir.0, &["packages/api/AGENTS.md".into()]).rules;
        let rel_sql = normalize_rel_path(Some(&dir.0), &dir.0.join("migrations/001.sql").to_string_lossy());
        let sql_matches = evaluate_rules(&rules, &[rel_sql, "migrations/001.sql".into()]);
        let sql_paths: Vec<&str> = sql_matches.iter().map(|m| m.rule.path.as_str()).collect();
        assert_eq!(sql_paths, vec!["AGENTS.md", ".nb/rules/sql.md"]);
        assert_eq!(sql_matches[1].matched_files, vec!["migrations/001.sql"]);
        assert_eq!(sql_matches[1].reason, "Matched migrations/001.sql via **/*.sql");

        let api_matches = evaluate_rules(&rules, &["./packages/api/routes.ts".into()]);
        let api_paths: Vec<&str> = api_matches.iter().map(|m| m.rule.path.as_str()).collect();
        assert_eq!(api_paths, vec!["AGENTS.md", "packages/api/AGENTS.md"]);

        let ts_matches = evaluate_rules(&rules, &["src/app.ts".into()]);
        let ts_paths: Vec<&str> = ts_matches.iter().map(|m| m.rule.path.as_str()).collect();
        assert_eq!(ts_paths, vec!["AGENTS.md"]);

        let (text, active) = format_activated_rules(&sql_matches, 4000);
        assert!(text.contains("Write direct code.") && text.contains("Always index foreign keys."));
        assert!(active.iter().all(|rule| rule.in_full) && active.len() == 2);
        // The first file was no SQL, but the next one may be.
        assert_eq!(format_other_rules(&rules, &ts_matches, 500), "- `.nb/rules/manual.md`: Manual only\n- `.nb/rules/sql.md`: **/*.sql");
        assert_eq!(format_other_rules(&rules, &sql_matches, 500), "- `.nb/rules/manual.md`: Manual only");
        assert!(format_other_rules(&rules, &ts_matches, 45).chars().count() <= 45);
    }

    #[test]
    fn a_rule_that_does_not_fit_is_named_and_the_others_still_count() {
        let dir = TempDir::new("nb-rules-long");
        dir.write(".nb/rules/a-long.md", &format!("---\nalwaysApply: true\n---\n{}", "Long. ".repeat(500)));
        dir.write(".nb/rules/b-short.md", "---\nalwaysApply: true\n---\nBe brief.\n");
        dir.write("AGENTS.md", "Be brief.\n");
        dir.write("CLAUDE.md", &"x".repeat(MOST_BYTES as usize + 1));
        let matches = evaluate_rules(&discover_rules(&dir.0, &[]).rules, &[]);
        assert_eq!(matches.len(), 2, "the same words count once, and a huge file is no rule");
        let (text, active) = format_activated_rules(&matches, 1000);
        assert!(text.contains("Be brief.") && text.ends_with("read them first: `.nb/rules/a-long.md`"), "{text}");
        assert_eq!(active.iter().map(|rule| rule.in_full).collect::<Vec<_>>(), [false, true]);
        for most in [0, 10, 60, 100, 450, 1000, 4000] {
            let (text, _) = format_activated_rules(&matches, most);
            assert!(text.chars().count() <= most, "{} of {most}", text.chars().count());
        }
    }

    #[test]
    fn save_nb_rule_round_trips_and_rejects_path_traversal() {
        let dir = TempDir::new("nb-rules-save");
        let saved = save_nb_rule(
            &dir.0,
            true,
            "api/auth",
            Some("Auth checks"),
            false,
            "src/api/**/*.{ts,tsx}, *.sql",
            "# Auth\nVerify session tokens on every route.",
        )
        .unwrap();
        assert_eq!(saved.path, ".nb/rules/api/auth.md");
        assert_eq!(saved.scope, RuleScope::Glob);
        assert_eq!(saved.globs, vec!["src/api/**/*.{ts,tsx}", "*.sql"]);
        assert!(saved.editable);

        let discovered = discover_rules(&dir.0, &[]).rules;
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].id, saved.id);
        assert_eq!(discovered[0].globs, saved.globs);
        assert_eq!(evaluate_rules(&discovered, &["db/a.sql".into()]).len(), 1);

        let again = |new| save_nb_rule(&dir.0, new, "api/auth.md", None, true, "", "Changed.");
        assert!(again(true).unwrap_err().to_string().contains("already a rule"));
        assert_eq!(again(false).unwrap().scope, RuleScope::Always);

        for bad in ["../escape.md", "/etc/passwd.md", "sub/../../escape", "..", ""] {
            assert!(save_nb_rule(&dir.0, true, bad, None, true, "", "nope").is_err(), "{bad}");
        }
        assert!(save_nb_rule(&dir.0, true, "never.md", Some(" "), false, "", "nope").is_err(), "it would never count");
        assert!(save_nb_rule(&dir.0, true, "bad-glob.md", None, false, "../secret", "nope").is_err());
    }

    #[test]
    fn what_is_too_much_is_left_out_and_counted() {
        let dir = TempDir::new("nb-rules-many");
        dir.write("AGENTS.md", "Be brief.");
        dir.write(".nb/rules/long.md", &"word ".repeat(20_000));
        dir.write(".nb/rules/patterns.md", &format!("---\nglobs: {}\n---\nX", vec!["*.a"; MOST_PATTERNS + 1].join(", ")));
        for at in 0..MOST_RULES + 3 {
            dir.write(&format!(".cursor/rules/{at:03}.mdc"), "---\nalwaysApply: true\n---\nX");
        }
        dir.write("web/AGENTS.md", "Last.");
        let found = discover_rules(&dir.0, &["web/AGENTS.md".into()]);
        assert_eq!((found.rules.len(), found.left_out), (MOST_RULES, 7));
        assert!(found.rules.iter().any(|rule| rule.path == "AGENTS.md"), "the project's own come first");
        assert!(save_nb_rule(&dir.0, true, "new", None, true, "", &"word ".repeat(20_000)).is_err(), "nobody would read it");
    }
}
