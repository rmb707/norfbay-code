//! What an agent did on the way to its answer, as a reply's metadata keeps it: `notes`, what it said about the
//! work, `tools`, the newest steps in full, and `older_steps`, a letter for each step before those.
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// Something an agent said between two steps.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkNote {
    /// How many steps came before it.
    pub at: usize,
    pub text: String,
    /// When it was said, in milliseconds since 1970.
    #[serde(default)]
    pub time: i64,
    /// It is a message to the person and not only a note about the next step, so the chat always shows it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub report: bool,
    /// The agent thought it and did not say it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub thought: bool,
}

impl WorkNote {
    pub fn new(at: usize, text: &str) -> Self {
        let text = text.trim();
        Self { at, text: text.into(), time: chrono::Utc::now().timestamp_millis(), report: is_report(text), thought: false }
    }

    pub fn thought(at: usize, text: &str) -> Self {
        Self { report: false, thought: true, ..Self::new(at, text) }
    }
}

/// Agents say what they do next in a sentence or two. A list, a table, a picture or several paragraphs tell more.
fn is_report(text: &str) -> bool {
    let numbered = |line: &str| line.trim_start_matches(|c: char| c.is_ascii_digit()).starts_with(". ") && !line.starts_with('.');
    let block = |line: &str| ["#", "- ", "* ", "+ ", "|", "```", "~~~", "> "].iter().any(|mark| line.starts_with(mark)) || numbered(line);
    text.chars().count() > 500
        || text.contains("![")
        || text.matches("\n\n").count() > 1
        || text.lines().any(|line| block(line.trim_start()))
}

/// How many steps of a turn are kept in full. A long turn has thousands.
pub const STEPS_IN_FULL: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Command,
    Edit,
    Read,
    Search,
    Web,
    Browser,
    Mcp,
    Other,
}

const FILE_ARGUMENTS: [&str; 7] = ["Path", "path", "file_path", "TargetFile", "filename", "AbsolutePath", "notebook_path"];

/// The file a tool was given.
pub fn file_of(arguments: &str) -> Option<String> {
    let given: serde_json::Value = serde_json::from_str(arguments).ok()?;
    FILE_ARGUMENTS.iter().find_map(|name| given[*name].as_str()).map(str::to_string)
}

impl StepKind {
    /// The page sorts steps in the same way: `classifyTool` in workLog.ts.
    pub fn of(tool: &str, arguments: &str) -> Self {
        let name = tool.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
        // Whose tool it is comes first: one that is called "execute_sql" or "browser_click" runs no command.
        let own_name = name.rsplit("__").next().unwrap_or_default();
        // The tools for pages and desktops are the same. One that names a page is about that. `preview_` is their older name.
        let on_page = own_name == "computer_open" || (own_name.starts_with("computer_") && arguments.contains(r#""session_id""#));
        let in_browser = on_page || own_name.starts_with("preview_") || own_name.starts_with("browser_");
        let connected = name.contains("_mcp_") || ["mcp_", "nb_", "computer_"].iter().any(|start| name.starts_with(start));
        if has(&["subagent", "todo"]) {
            Self::Other
        } else if in_browser {
            Self::Browser
        } else if connected {
            // Most of what they read and write isn't files.
            let on_file = file_of(arguments).is_some();
            if on_file && has(&["edit", "write", "patch", "replace", "create_file"]) {
                Self::Edit
            } else if on_file && has(&["read", "view"]) {
                Self::Read
            } else {
                Self::Mcp
            }
        } else if has(&["command", "bash", "shell", "exec", "terminal", "run_"]) {
            Self::Command
        } else if has(&["edit", "write", "patch", "replace", "create_file", "apply"]) {
            Self::Edit
        } else if has(&["search", "grep", "find", "glob", "recall"]) {
            if has(&["web"]) { Self::Web } else { Self::Search }
        } else if has(&["read", "view", "open_file", "list_dir"]) {
            Self::Read
        } else if has(&["browser", "web", "fetch", "http"]) {
            Self::Web
        } else {
            Self::Other
        }
    }

    /// Its letter in `older_steps`, a capital one when the step failed.
    pub fn letter(self, failed: bool) -> char {
        let letter = match self {
            Self::Command => 'c',
            Self::Edit => 'e',
            Self::Read => 'r',
            Self::Search => 's',
            Self::Web => 'w',
            Self::Browser => 'b',
            Self::Mcp => 'm',
            Self::Other => 'o',
        };
        if failed { letter.to_ascii_uppercase() } else { letter }
    }
}

fn notes(metadata_json: &str) -> Vec<WorkNote> {
    #[derive(Deserialize)]
    struct Kept {
        notes: Vec<WorkNote>,
    }
    if !metadata_json.contains(r#""notes":[{"#) {
        return vec![];
    }
    serde_json::from_str(metadata_json).map_or(vec![], |kept: Kept| kept.notes)
}

/// What a reply told the person: its reports on the way, and then its answer.
pub fn told<'a>(content: &'a str, metadata_json: &str) -> Cow<'a, str> {
    let mut parts: Vec<String> = notes(metadata_json).into_iter().filter(|note| note.report).map(|note| note.text).collect();
    if parts.is_empty() {
        return content.into();
    }
    parts.push(content.into());
    parts.join("\n\n").into()
}

/// The words people can search a message for: what it says, and all that the agent said on the way to it.
pub(crate) fn words<'a>(content: &'a str, metadata_json: &str) -> Cow<'a, str> {
    let notes = notes(metadata_json);
    if notes.is_empty() {
        return content.into();
    }
    notes.iter().fold(content.to_string(), |words, note| words + "\n\n" + &note.text).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_sorted_by_what_they_do() {
        for (tool, arguments, letter) in [
            ("Bash", "{}", 'c'),
            ("edit_file", "{}", 'e'),
            ("Read", "{}", 'r'),
            ("Grep", "{}", 's'),
            ("web_search", "{}", 'w'),
            ("WebFetch", "{}", 'w'),
            ("run_subagent", "{}", 'o'),
            ("TodoWrite", "{}", 'o'),
            ("image_generator", "{}", 'o'),
            ("mcp__github__read_issue", "{}", 'm'),
            ("mcp__db__execute_sql", "{}", 'm'),
            ("mcp__ci__run_command", r#"{"command":"x"}"#, 'm'),
            ("mcp__nb-code__nb_secret_run", r#"{"command":"x"}"#, 'm'),
            ("mcp__repowise__search_codebase", "{}", 'm'),
            ("nb_status", "{}", 'm'),
            ("computer_observe", "{}", 'm'),
            ("call_mcp_tool", "{}", 'm'),
            ("computer_open", r#"{"url":"http://localhost"}"#, 'b'),
            ("mcp__nb-code__computer_act", r#"{"session_id":"brw_1","action":"scroll"}"#, 'b'),
            ("mcp__nb-code__computer_act", r#"{"state_id":"st_1","action":"scroll"}"#, 'm'),
            ("mcp__nb-code__preview_act", "{}", 'b'),
            ("mcp__playwright__browser_click", "{}", 'b'),
            ("mcp__files__write_file", r#"{"path":"/p/a.txt"}"#, 'e'),
            ("mcp__files__read_file", r#"{"path":"/p/a.txt"}"#, 'r'),
        ] {
            assert_eq!(StepKind::of(tool, arguments).letter(false), letter, "{tool}");
        }
        assert_eq!(StepKind::Command.letter(true), 'C');
    }

    #[test]
    fn a_reply_tells_its_reports_and_is_found_by_all_its_notes() {
        let notes = [WorkNote::new(0, "Looking around."), WorkNote::new(2, "Two are fixed:\n\n- Login\n- Search")];
        let metadata = serde_json::json!({ "tools": [], "notes": notes }).to_string();
        assert_eq!(words("Done.", &metadata), "Done.\n\nLooking around.\n\nTwo are fixed:\n\n- Login\n- Search");
        assert_eq!(told("Done.", &metadata), "Two are fixed:\n\n- Login\n- Search\n\nDone.");
        for other in ["", "{}", r#"{"notes":[]}"#, r#"{"notes":[{"at":-1}]}"#] {
            assert_eq!((words("Done.", other), told("Done.", other)), ("Done.".into(), "Done.".into()));
        }
    }

    #[test]
    fn a_report_is_more_than_what_comes_next() {
        for note in
            ["Now the tests.", "**Level 1 is done.** On to 2.", "26 pass.\n\nNext: the page.", "Version 1. Then 2.", "...so it is #3"]
        {
            assert!(!is_report(note), "{note}");
        }
        for report in ["Done:\n1. Login", "| a | b |", "![Home](/tmp/a.png)", "One.\n\nTwo.\n\nThree.", &"word ".repeat(120)] {
            assert!(is_report(report), "{report}");
        }
    }
}
