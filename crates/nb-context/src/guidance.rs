//! What an agent is told about how the person and the project want things done: their memories and the project's rules.
//!
//! What always counts goes where every request starts the same, so that models can keep it in their cache. What only
//! counts for some files goes with the message.

use crate::rules::{ActivatedRule, DiscoveredRule, RuleSource, evaluate_rules, format_activated_rules, format_other_rules};
use nb_core::Memory;
use nb_core::memory::select_memories;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const PINNED_CHARS: usize = 2000;
const FITTING_CHARS: usize = 2400;
const MOST_FITTING: usize = 8;
const ALWAYS_RULES_CHARS: usize = 4000;
const FILE_RULES_CHARS: usize = 4000;
const OTHER_RULES_CHARS: usize = 1200;

#[derive(Debug, Clone, Default)]
pub struct Guidance {
    /// The same for every message, until a memory or a rule changes.
    pub always: String,
    /// For this message.
    pub now: String,
    pub rules: Vec<ActivatedRule>,
    pub memories: Vec<Memory>,
}

impl Guidance {
    /// `reads_itself` are the files that the agent's own program gives it already.
    pub fn new(mut rules: Vec<DiscoveredRule>, reads_itself: &[RuleSource], memories: &[Memory], files: &[String], message: &str) -> Self {
        let (known, mut unknown): (Vec<_>, Vec<_>) = rules.drain(..).partition(|rule| reads_itself.contains(&rule.source));
        unknown.retain(|rule| !known.iter().any(|known| known.body.trim() == rule.body.trim()));
        let active = evaluate_rules(&unknown, files);
        let (always, by_file): (Vec<_>, Vec<_>) = active.iter().cloned().partition(|m| m.rule.always_apply);
        let (always_text, mut told) = format_activated_rules(&always, ALWAYS_RULES_CHARS);
        let (file_text, for_files) = format_activated_rules(&by_file, FILE_RULES_CHARS);
        told.extend(for_files);
        let (pinned, fitting) = select_memories(memories, files, message, PINNED_CHARS, FITTING_CHARS, MOST_FITTING);
        // By all rules with a pattern, not only those that don't count now: this text must not change with the files.
        let others = format_other_rules(&unknown, &always, OTHER_RULES_CHARS);
        Self {
            always: sections([
                ("What the person wants you to remember", lines(&pinned)),
                ("Rules of this project", always_text),
                ("Rules for some files", with_intro("Read one before you change files it is for:", others)),
            ]),
            now: sections([
                ("Remembered from earlier work, and may matter here", lines(&fitting)),
                ("Rules for the files this is about", file_text),
            ]),
            rules: told,
            memories: [pinned, fitting].concat(),
        }
    }

    fn mark(&self) -> String {
        hex::encode(Sha256::digest(self.always.as_bytes()))[..12].to_string()
    }

    /// What goes with the message. An agent that goes on with its own conversation doesn't read its instructions again,
    /// so it hears here when they changed. `last_reply` is what `record` returned for the reply before.
    pub fn with_message(&self, goes_on: bool, last_reply: Option<&Value>) -> String {
        // A reply from before there were any says nothing about them.
        if !goes_on || last_reply.map_or(self.always.is_empty(), |told| told["always"] == self.mark()) {
            return self.now.clone();
        }
        let changed = if self.always.is_empty() { "There are no memories and rules for every message any more." } else { &self.always };
        format!("[This takes the place of the memories and rules you got before.]\n\n{changed}\n\n{}", self.now).trim_end().into()
    }

    /// For the reply: what its agent was given, so that the person can see it.
    pub fn record(&self) -> Value {
        let memories: Vec<Value> = self.memories.iter().map(|memory| json!({ "id": memory.id, "title": memory.title })).collect();
        json!({ "always": self.mark(), "rules": self.rules, "memories": memories })
    }
}

fn lines(memories: &[Memory]) -> String {
    memories.iter().map(Memory::line).collect::<Vec<_>>().join("\n")
}

fn with_intro(intro: &str, text: String) -> String {
    if text.is_empty() { text } else { format!("{intro}\n{text}") }
}

fn sections<const N: usize>(all: [(&str, String); N]) -> String {
    let filled = all.iter().filter(|(_, text)| !text.is_empty());
    filled.map(|(title, text)| format!("## {title}\n{text}")).collect::<Vec<_>>().join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::discover_rules;
    use nb_core::memory::{MemoryKind, MemoryScope, MemoryStatus};

    fn memory(id: &str, content: &str, globs: Option<&str>, pinned: bool) -> Memory {
        let now = chrono::Utc::now();
        Memory {
            id: id.into(),
            scope: MemoryScope::Project,
            project_id: Some("p".into()),
            kind: MemoryKind::Convention,
            title: id.into(),
            content: content.into(),
            globs: globs.map(String::from),
            source_thread_id: None,
            pinned,
            status: MemoryStatus::Active,
            helped_count: 0,
            created_at: now,
            updated_at: now,
            by_agent: false,
        }
    }

    fn project(files: &[(&str, &str)]) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(nb_core::new_id("nb-guidance"));
        for (file, text) in files {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), text).unwrap();
        }
        root
    }

    #[test]
    fn only_what_fits_the_files_changes_from_message_to_message() {
        let root = project(&[
            (".nb/rules/always.md", "---\nalwaysApply: true\n---\nKeep changes small."),
            (".cursor/rules/sql.mdc", "---\nglobs: *.sql\n---\nOnly add columns."),
        ]);
        let memories =
            [memory("brief", "Lead with the outcome.", None, true), memory("keys", "Declare foreign keys.", Some("*.sql"), false)];
        let told = |file: &str| Guidance::new(discover_rules(&root, &[]).rules, &[], &memories, &[file.into()], "Go on");
        let (sql, page) = (told("db/001.sql"), told("src/app.ts"));
        std::fs::remove_dir_all(&root).unwrap();

        assert_eq!(sql.always, page.always);
        for part in ["Lead with the outcome.", "Keep changes small.", "`.cursor/rules/sql.mdc`: *.sql"] {
            assert!(sql.always.contains(part), "{part} is missing in {}", sql.always);
        }
        assert!(sql.now.contains("Only add columns.") && sql.now.contains("Declare foreign keys."), "{}", sql.now);
        assert!(!sql.always.contains("Only add columns.") && !sql.always.contains("Declare foreign keys."));
        assert_eq!(page.now, "");
        assert_eq!(page.rules.iter().map(|rule| rule.path.as_str()).collect::<Vec<_>>(), [".nb/rules/always.md"]);
        assert_eq!(sql.record()["memories"], json!([{ "id": "brief", "title": "brief" }, { "id": "keys", "title": "keys" }]));
    }

    #[test]
    fn an_agent_gets_no_file_twice_and_never_more_than_there_is_room_for() {
        let long = "Rule. ".repeat(3000);
        let root = project(&[("AGENTS.md", "Be brief."), ("CLAUDE.md", "Be brief."), (".github/copilot-instructions.md", &long)]);
        let rules = discover_rules(&root, &[]).rules;
        std::fs::remove_dir_all(&root).unwrap();
        let of = |own: &[RuleSource]| Guidance::new(rules.clone(), own, &[], &[], "");
        assert!(of(&[]).always.contains("Be brief."));
        assert!(!of(&[RuleSource::ClaudeMd]).always.contains("Be brief."), "the same text is in the file it reads itself");

        let many: Vec<Memory> = (0..200).map(|i| memory(&format!("m{i}"), &"word ".repeat(200), None, i % 2 == 0)).collect();
        let full = Guidance::new(rules.clone(), &[], &many, &[], "a word");
        assert!(full.always.chars().count() < PINNED_CHARS + ALWAYS_RULES_CHARS + OTHER_RULES_CHARS + 300);
        assert!(full.now.chars().count() < FITTING_CHARS + FILE_RULES_CHARS + 300);
    }

    #[test]
    fn an_agent_that_goes_on_hears_of_changes_once() {
        let of = |memories: &[Memory]| Guidance::new(vec![], &[], memories, &[], "");
        let (before, after) = (of(&[]), of(&[memory("brief", "Be brief.", None, true)]));
        assert_eq!(after.with_message(false, None), "");
        assert!(after.with_message(true, Some(&before.record())).contains("Be brief."));
        assert_eq!(after.with_message(true, Some(&after.record())), "");
        assert!(before.with_message(true, Some(&after.record())).contains("no memories and rules"));
    }
}
