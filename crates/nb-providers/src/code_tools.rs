//! The agent's tools that look into a project's code: where things are, what uses what and what is wrong.

use crate::tools::{ToolContext, resolve_workspace_path, to_workspace_rel_path};
use crate::types::ToolDef;
use nb_core::{ApprovalRequest, SandboxMode};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Answer = (String, bool, Option<ApprovalRequest>, Option<String>);

/// Asks the language servers about the project in a folder: all of it or one file. They work in this sandbox. With `true` after that file was
/// written, and then only what is new comes back.
pub type DiagnosticsFn = Arc<
    dyn Fn(
            PathBuf,
            SandboxMode,
            Option<String>,
            bool,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = nb_context::DiagnosticsSnapshot> + Send>>
        + Send
        + Sync,
>;

pub(crate) const NAMES: [&str; 4] = ["workspace_symbols", "find_references", "code_map", "get_diagnostics"];

pub(crate) fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "workspace_symbols".into(),
            description: "Find where something is defined, by its name or a part of it, in the whole project (Rust, TypeScript, JavaScript, Python, Go, C and C++).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "kind": { "type": "string", "enum": ["function", "method", "struct", "class", "trait", "interface", "enum", "component", "type_alias", "const", "module"] },
                    "language": { "type": "string", "enum": ["rust", "typescript", "javascript", "python", "go", "cpp"] },
                    "limit": { "type": "integer", "description": "Default 40, at most 300" }
                },
                "required": ["query"]
            }),
        },
        ToolDef {
            name: "find_references".into(),
            description: "Find where a name is defined and used in the whole project, the definitions first. Goes by whole names, so it skips longer ones that contain it.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "symbol": { "type": "string", "description": "The exact name" },
                    "file": { "type": "string", "description": "Only in this file, by its path from the project's folder" },
                    "limit": { "type": "integer", "description": "Default 50, at most 300" }
                },
                "required": ["symbol"]
            }),
        },
        ToolDef {
            name: "code_map".into(),
            description: "Which files use which. Without `focus`: the whole project, a large one by its folders. With it: that file or folder and what is next to it.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "focus": { "type": "string", "description": "A file or folder, from the project's folder" },
                    "depth": { "type": "integer", "description": "How many steps away from `focus`. Default 1, at most 6" }
                }
            }),
        },
        ToolDef {
            name: "get_diagnostics".into(),
            description: "Errors and warnings from the language servers, with file, line and message, without building. Without `path`: the files changed last. A server that is not `ready` has not looked at everything.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "A file, from the project's folder" }
                }
            }),
        },
    ]
}

pub(crate) async fn run(ctx: &ToolContext, name: &str, args: &Value) -> Answer {
    match name {
        "workspace_symbols" => exec_workspace_symbols(ctx, args).await,
        "find_references" => exec_find_references(ctx, args).await,
        "code_map" => exec_code_map(ctx, args).await,
        _ => exec_get_diagnostics(ctx, args).await,
    }
}

/// What a file that was just written has wrong with it now, for the end of the tool's answer.
pub(crate) async fn after_write(ctx: &ToolContext, args: &Value) -> String {
    nb_context::shared_code_index().changed(&ctx.workspace_root);
    let (Some(ask), Some(path)) = (&ctx.diagnostics, words(args, "path")) else { return String::new() };
    let path = to_workspace_rel_path(&ctx.workspace_root, &path);
    let found = ask(ctx.workspace_root.clone(), ctx.live_sandbox_mode(), Some(path.clone()), true).await;
    new_problems_hint(&found, &path).map(|hint| format!("\n\n{hint}")).unwrap_or_default()
}

/// Reading a large project for the first time takes a moment.
async fn from_index(ctx: &ToolContext, ask: impl FnOnce(&nb_context::CodeIndexManager, &Path) -> String + Send + 'static) -> Answer {
    let root = ctx.workspace_root.clone();
    match tokio::task::spawn_blocking(move || ask(nb_context::shared_code_index(), &root)).await {
        Ok(text) => (text, false, None, None),
        Err(error) => (format!("The project's code could not be read: {error}"), true, None, None),
    }
}

fn words(args: &Value, name: &str) -> Option<String> {
    args.get(name).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

fn number(args: &Value, name: &str, usual: u64) -> usize {
    args.get(name).and_then(|v| v.as_u64()).unwrap_or(usual) as usize
}

async fn exec_workspace_symbols(ctx: &ToolContext, args: &Value) -> Answer {
    let (query, kind, language) = (words(args, "query").unwrap_or_default(), words(args, "kind"), words(args, "language"));
    let limit = number(args, "limit", 40);
    from_index(ctx, move |index, root| {
        nb_context::symbols_text(&index.workspace_symbols(root, &query, kind.as_deref(), language.as_deref(), limit), &index.not_read(root))
    })
    .await
}

async fn exec_find_references(ctx: &ToolContext, args: &Value) -> Answer {
    let Some(symbol) = words(args, "symbol") else {
        return ("find_references requires a non-empty `symbol`.".into(), true, None, None);
    };
    let (file, limit) = (words(args, "file"), number(args, "limit", 50));
    from_index(ctx, move |index, root| {
        nb_context::references_text(&symbol, &index.find_references(root, &symbol, file.as_deref(), limit), &index.not_read(root))
    })
    .await
}

async fn exec_code_map(ctx: &ToolContext, args: &Value) -> Answer {
    let (focus, depth) = (words(args, "focus"), number(args, "depth", 1));
    from_index(ctx, move |index, root| index.codemap(root, focus.as_deref(), depth, 80).text()).await
}

async fn exec_get_diagnostics(ctx: &ToolContext, args: &Value) -> Answer {
    let Some(ask) = &ctx.diagnostics else {
        return ("Language servers aren't available here. Use the project's own build instead.".into(), true, None, None);
    };
    let path = match args.get("path").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => match resolve_workspace_path(&ctx.workspace_root, raw) {
            Ok(_) => Some(to_workspace_rel_path(&ctx.workspace_root, raw)),
            Err(e) => return (e, true, None, None),
        },
        None => None,
    };
    let snapshot = ask(ctx.workspace_root.clone(), ctx.live_sandbox_mode(), path, false).await;
    (snapshot.text(), false, None, None)
}

fn new_problems_hint(snapshot: &nb_context::DiagnosticsSnapshot, path: &str) -> Option<String> {
    if snapshot.diagnostics.is_empty() {
        return None;
    }
    let mut lines = vec![format!("[The language server found these in {path} and had not reported them before:]")];
    for one in snapshot.diagnostics.iter().take(8) {
        let kind = if one.severity == nb_context::DiagnosticSeverity::Error { "error" } else { "warning" };
        lines.push(format!("- {kind} at line {}:{}: {}", one.line, one.column, one.message));
    }
    if snapshot.diagnostics.len() > 8 {
        lines.push(format!("- and {} more: get_diagnostics lists them", snapshot.diagnostics.len() - 8));
    }
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::execute_tool;
    use crate::tools::tests::make_ctx;
    use crate::types::ToolCallSpec;
    use nb_core::{AgentRole, new_id};

    #[tokio::test]
    async fn code_intelligence_and_post_write_diagnostics_tools_work() {
        let tmp = std::env::temp_dir().join(format!("nb-code-intel-test-{}", new_id("ci")));
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(
            tmp.join("src/alpha.ts"),
            "import { betaHelper } from './beta';\nexport function alphaRun() { return betaHelper(); }\n",
        )
        .unwrap();
        std::fs::write(tmp.join("src/beta.ts"), "export function betaHelper() { return 42; }\n").unwrap();

        let mut ctx = make_ctx(AgentRole::Builder, tmp.clone());
        ctx.autonomy_policy = nb_core::AutonomyPolicy::FullBypass;

        let syms = execute_tool(
            &ctx,
            &ToolCallSpec { id: "s1".into(), name: "workspace_symbols".into(), arguments: json!({ "query": "betaHelper" }).to_string() },
        )
        .await;
        assert!(!syms.is_error, "{}", syms.output);
        assert_eq!(syms.output, "src/beta.ts:1 function: export function betaHelper() { return 42; }");

        let refs = execute_tool(
            &ctx,
            &ToolCallSpec { id: "r1".into(), name: "find_references".into(), arguments: json!({ "symbol": "betaHelper" }).to_string() },
        )
        .await;
        assert!(!refs.is_error, "{}", refs.output);
        assert!(refs.output.contains("src/alpha.ts") && refs.output.contains("src/beta.ts"), "{}", refs.output);

        let cmap = execute_tool(&ctx, &ToolCallSpec { id: "m1".into(), name: "code_map".into(), arguments: "{}".into() }).await;
        assert!(!cmap.is_error, "{}", cmap.output);
        assert!(cmap.output.contains("src/alpha.ts (alphaRun) uses src/beta.ts"), "{}", cmap.output);

        let none = execute_tool(&ctx, &ToolCallSpec { id: "d0".into(), name: "get_diagnostics".into(), arguments: "{}".into() }).await;
        assert!(none.is_error && none.output.contains("aren't available"), "{}", none.output);

        // A write tells the agent what became wrong with it, and nothing when the server finds nothing.
        ctx.sandbox_mode = SandboxMode::WorkspaceWrite;
        ctx.diagnostics = Some(Arc::new(|root, sandbox, path, _| {
            assert_eq!(sandbox, SandboxMode::WorkspaceWrite, "the servers are held to what the agent is held to");
            Box::pin(async move {
                let file = path.unwrap_or_default();
                let wrong = nb_context::LspDiagnostic {
                    file: file.clone(),
                    line: 1,
                    column: 7,
                    end_line: Some(1),
                    end_column: Some(12),
                    severity: nb_context::DiagnosticSeverity::Error,
                    message: "Type 'string' is not assignable to type 'number'".into(),
                    code: Some("2322".into()),
                    source: Some("ts".into()),
                };
                nb_context::DiagnosticsSnapshot {
                    root: root.display().to_string(),
                    diagnostics: if file.ends_with("broken.ts") { vec![wrong] } else { Vec::new() },
                    ..Default::default()
                }
            })
        }));
        let write = async |path: &str| {
            let arguments = json!({ "path": path, "content": "const x: number = 'oops';\n" }).to_string();
            execute_tool(&ctx, &ToolCallSpec { id: path.into(), name: "write_file".into(), arguments }).await
        };
        let wrote = write("src/broken.ts").await;
        assert!(
            !wrote.is_error && wrote.output.contains("found these in src/broken.ts") && wrote.output.contains("line 1:7"),
            "{}",
            wrote.output
        );
        let clean = write("src/fine.ts").await;
        assert!(!clean.is_error && !clean.output.contains("language server"), "{}", clean.output);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn a_key_is_neither_quoted_after_a_write_nor_shown_by_its_uses() {
        let tmp = std::env::temp_dir().join(new_id("nb-code-keys"));
        std::fs::create_dir_all(&tmp).unwrap();
        let mut ctx = make_ctx(AgentRole::Builder, tmp.clone());
        ctx.autonomy_policy = nb_core::AutonomyPolicy::FullBypass;
        let call = async |ctx: &ToolContext, name: &str, args: Value| {
            execute_tool(ctx, &ToolCallSpec { id: name.into(), name: name.into(), arguments: args.to_string() }).await.output
        };
        let row = |word: &str| format!("Ab3d{word}{}", "Ef5g".repeat(13));
        let key = format!("-----BEGIN {0}-----\n{1}\n{1}\n{2}\n-----END {0}-----", "PRIVATE KEY", row("NotAKey1"), row("+inAKey/"));

        // A language server can quote the line it is about.
        let quoted = key.clone();
        ctx.diagnostics = Some(Arc::new(move |root, _, path, _| {
            let wrong = nb_context::LspDiagnostic {
                file: path.unwrap_or_default(),
                line: 1,
                column: 7,
                end_line: None,
                end_column: None,
                severity: nb_context::DiagnosticSeverity::Error,
                message: format!("Unexpected text: {quoted}"),
                code: None,
                source: None,
            };
            let found =
                nb_context::DiagnosticsSnapshot { root: root.display().to_string(), diagnostics: vec![wrong], ..Default::default() };
            Box::pin(async move { found })
        }));
        let wrote = call(&ctx, "write_file", json!({ "path": "a.ts", "content": "x\n" })).await;
        assert!(wrote.contains("Unexpected text") && wrote.contains("[PRIVATE_KEY]") && !wrote.contains("Ef5g"), "{wrote}");

        // A line out of the middle of a key says nothing about it, but its file does.
        std::fs::write(tmp.join("key.ts"), format!("export const k = `{key}`;\n")).unwrap();
        nb_context::shared_code_index().changed(&tmp);
        let found = call(&ctx, "find_references", json!({ "symbol": "inAKey" })).await;
        assert!(found.contains("key.ts") && found.contains("[PRIVATE_KEY]") && !found.contains("Ef5g"), "{found}");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
