//! What an agent is doing, in the words people read in the sidebar, the palette and the rows of other agents.
//! A thread's header says the same: `doingNow` in WorkActivityRail.tsx.

use nb_core::work_log::{StepKind, file_of};

/// What a step does while it runs. `arguments` may be empty when only the tool is known.
pub fn doing(tool: &str, arguments: &str) -> String {
    let tool = tool.lines().next().unwrap_or_default().trim();
    let path = file_of(arguments);
    let file = path.as_deref().and_then(|path| path.rsplit('/').find(|part| !part.is_empty())).unwrap_or("a file");
    match StepKind::of(tool, arguments) {
        StepKind::Command => "Running a command".into(),
        StepKind::Edit => format!("Editing {file}"),
        StepKind::Read => format!("Reading {file}"),
        StepKind::Search => "Searching".into(),
        StepKind::Web => "Browsing".into(),
        StepKind::Other if tool.to_lowercase().contains("wait_subagents") => "Waiting for its agents".into(),
        StepKind::Other if tool.to_lowercase().contains("subagent") => "Working with another agent".into(),
        StepKind::Browser | StepKind::Mcp | StepKind::Other => format!("Using {}", label(tool)),
    }
}

/// What the model does while it writes the call of a tool, before the tool runs. The web app says the same: `draftWords`.
pub fn preparing(tool: &str) -> &'static str {
    if tool == nb_providers::SUMS_UP {
        return "Summing up older messages…";
    }
    if matches!(StepKind::of(tool, ""), StepKind::Edit) { "Writing a file…" } else { "Preparing the next step…" }
}

/// "mcp__github__create_issue" reads as "create issue (github)".
fn label(tool: &str) -> String {
    let (server, name) = tool.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")).unwrap_or(("", tool));
    let words: String = name.trim_start_matches("nb_").replace('_', " ").chars().take(64).collect();
    match server {
        "" if words.is_empty() => "a tool".into(),
        "" => words,
        "nb_code" | "nb-code" => format!("{words} (NB Code)"),
        _ => format!("{words} ({server})"),
    }
}

/// How a step ended. Its arguments aren't known any more.
pub fn ended(tool: &str, failed: bool) -> String {
    let doing = doing(tool, "");
    if failed { format!("{doing} failed ✗") } else { format!("Finished {}{} ✓", doing[..1].to_lowercase(), &doing[1..]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_named_by_what_they_do() {
        for (tool, arguments, words) in [
            ("run_command", r#"{"command":"npm test"}"#, "Running a command"),
            ("Bash", "{}", "Running a command"),
            ("edit_file", r#"{"file_path":"/p/src/cart.ts"}"#, "Editing cart.ts"),
            ("write_file", "cut off", "Editing a file"),
            ("view_image", r#"{"path":"shots/home.png"}"#, "Reading home.png"),
            ("list_dir", r#"{"path":"src/"}"#, "Reading src"),
            ("Grep", r#"{"pattern":"x","path":"src"}"#, "Searching"),
            ("web_search", r#"{"query":"x"}"#, "Browsing"),
            ("web_fetch", r#"{"url":"https://example.com"}"#, "Browsing"),
            ("image_generator", "{}", "Using image generator"),
            ("mcp__nb-code__nb_wait_subagents", "{}", "Waiting for its agents"),
            ("spawn_subagent", "{}", "Working with another agent"),
            ("mcp__github__create_issue", "{}", "Using create issue (github)"),
            ("mcp__files__read_file", r#"{"path":"/p/a.txt"}"#, "Reading a.txt"),
            ("mcp__nb_code__nb_thread_send", r#"{"thread_id":"x"}"#, "Using thread send (NB Code)"),
            ("mcp__nb-code__computer_act", r#"{"action":"scroll"}"#, "Using computer act (NB Code)"),
            (" ", "", "Using a tool"),
        ] {
            assert_eq!(doing(tool, arguments), words, "{tool}");
        }
        assert_eq!((preparing("write_file"), preparing("run_shell")), ("Writing a file…", "Preparing the next step…"));
        assert_eq!(ended("read_file", false), "Finished reading a file ✓");
        assert_eq!(ended("mcp__github__create_issue", true), "Using create issue (github) failed ✗");
    }
}
