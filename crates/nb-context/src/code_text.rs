//! What agents get to read about a project's code. Every tool call costs room in their context, so it is one line for
//! each thing instead of JSON.

use crate::code_index::{CodeSymbol, CodemapGraph, DiagnosticSeverity, DiagnosticsSnapshot, ServerState, SymbolReference};
use std::collections::BTreeMap;
use std::fmt::Write;

const MOST_PROBLEMS: usize = 100;
const MOST_LINKS: usize = 12;

/// `src/a.rs:12 function: pub fn open()`
pub fn symbols_text(symbols: &[CodeSymbol], not_read: &str) -> String {
    if symbols.is_empty() {
        return format!("Nothing in the code that was read has such a name. {not_read}");
    }
    let line = |one: &CodeSymbol| format!("{}:{} {}: {}", one.file, one.line, one.kind.as_str(), one.signature);
    symbols.iter().map(line).collect::<Vec<_>>().join("\n")
}

pub fn references_text(symbol: &str, references: &[SymbolReference], not_read: &str) -> String {
    if references.is_empty() {
        return format!("`{symbol}` is not in the code that was read. {not_read}");
    }
    let mut text = String::from("Found by name, so other things with the same name are among them.");
    for one in references {
        let what = if one.is_definition { " (defined here)" } else { "" };
        let _ = write!(text, "\n{}:{}{what}: {}", one.file, one.line, one.snippet);
    }
    text
}

impl CodemapGraph {
    pub fn text(&self) -> String {
        if self.nodes.is_empty() {
            return match &self.focus {
                Some(focus) => format!("There is no code at `{focus}`."),
                None => "There is no code in this project that can be read this way.".into(),
            };
        }
        let mut uses: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for edge in &self.edges {
            uses.entry(&edge.from).or_default().push(&edge.to);
        }
        let mut text = format!("{} files, {} symbols.", self.total_files, self.total_symbols);
        if self.nodes[0].is_folder {
            text.push_str(" By folder: pass a folder or a file as `focus` to see its files.");
        }
        for node in &self.nodes {
            let _ = write!(text, "\n{}", node.id);
            if node.is_folder {
                let _ = write!(text, " ({} files, {} symbols)", node.file_count, node.symbol_count);
            } else if !node.key_symbols.is_empty() {
                let _ = write!(text, " ({})", node.key_symbols.join(", "));
            }
            if node.error_count > 0 {
                let _ = write!(text, " [{} errors]", node.error_count);
            }
            if let Some(used) = uses.get(node.id.as_str()) {
                let _ = write!(text, " uses {}", used[..used.len().min(MOST_LINKS)].join(", "));
                if used.len() > MOST_LINKS {
                    let _ = write!(text, " and {} more", used.len() - MOST_LINKS);
                }
            }
        }
        if self.truncated {
            text.push_str("\nThere is more. A smaller `focus` shows all of its part.");
        }
        if self.cycle_count > 0 {
            let _ = write!(text, "\n{} groups of files where each needs all the others, the largest first:", self.cycle_count);
            for group in self.cycles.iter().take(5) {
                let _ = write!(text, "\n- {}", group.iter().take(8).cloned().collect::<Vec<_>>().join(", "));
                if group.len() > 8 {
                    let _ = write!(text, " and {} more", group.len() - 8);
                }
            }
            if self.cycle_count > 5 {
                let _ = write!(text, "\n- and {} more groups", self.cycle_count - 5);
            }
        }
        text
    }
}

impl DiagnosticsSnapshot {
    /// Says too what nobody looked at: an agent takes an empty list for good news.
    pub fn text(&self) -> String {
        let mut lines = Vec::new();
        for one in self.diagnostics.iter().take(MOST_PROBLEMS) {
            let kind = match one.severity {
                DiagnosticSeverity::Error => "error",
                DiagnosticSeverity::Warning => "warning",
                DiagnosticSeverity::Info | DiagnosticSeverity::Hint => "note",
            };
            let code = one.code.as_deref().map(|code| format!(" [{code}]")).unwrap_or_default();
            lines.push(format!("{}:{}:{} {kind}{code}: {}", one.file, one.line, one.column, one.message.replace('\n', " ")));
        }
        if self.diagnostics.len() > MOST_PROBLEMS {
            lines.push(format!("and {} more", self.diagnostics.len() - MOST_PROBLEMS));
        }
        if self.checked_files > 0 {
            let found = if self.diagnostics.is_empty() { "No problems" } else { "That is all" };
            let files = if self.checked_files == 1 { "file" } else { "files" };
            lines.push(format!("{found} in the {} {files} looked at. Others were not looked at.", self.checked_files));
        }
        for server in &self.servers {
            if server.state == ServerState::Ready {
                lines.extend(server.detail.as_ref().map(|missed| format!("{}: {missed}, so not checked.", server.language)));
                continue;
            }
            let what = if server.state == ServerState::Working { "not finished, ask again" } else { "not checked" };
            let why = server.detail.as_deref().unwrap_or_default();
            lines.push(format!("{}: {what}. {}: {why}.", server.language, server.server));
        }
        if self.servers.is_empty() {
            lines.push("There is no language server for these files. Use the project's own build.".into());
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_index::LspServerStatus;

    #[test]
    fn an_empty_list_of_problems_says_what_was_not_looked_at() {
        let server = |state, detail: &str| LspServerStatus {
            language: "rust".into(),
            server: "rust-analyzer".into(),
            state,
            detail: (!detail.is_empty()).then(|| detail.into()),
        };
        let with = |state| DiagnosticsSnapshot { servers: vec![server(state, "why")], ..Default::default() }.text();
        assert_eq!(with(ServerState::Working), "rust: not finished, ask again. rust-analyzer: why.");
        assert_eq!(with(ServerState::Unavailable), "rust: not checked. rust-analyzer: why.");
        let done = DiagnosticsSnapshot { servers: vec![server(ServerState::Ready, "")], checked_files: 3, ..Default::default() }.text();
        assert_eq!(done, "No problems in the 3 files looked at. Others were not looked at.");
        let partly =
            DiagnosticsSnapshot { servers: vec![server(ServerState::Ready, "a.rs is alone")], checked_files: 1, ..Default::default() };
        assert!(partly.text().ends_with("rust: a.rs is alone, so not checked."), "{}", partly.text());
        assert!(DiagnosticsSnapshot::default().text().contains("no language server"));
    }
}
