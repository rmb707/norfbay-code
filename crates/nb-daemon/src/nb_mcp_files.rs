//! MCP tools for the files and changes of a project: what a person does in "Files" and "Changes", for agents that
//! work elsewhere, or that look at another thread's work.

use crate::code_api::Found;
use crate::nb_mcp::{api_json_ok, calling_thread_id, opt_str, percent_encode, req_str, resolve_project_id, truncate_chars};
use anyhow::{Context, Result, bail};
use reqwest::Method;
use serde_json::{Value, json};

const MOST_TEXT: usize = 60_000;
const MOST_FILES: usize = 400;
const LINES_AT_ONCE: usize = 1_500;
const PROJECT: &str = "Id or name. Default: the project of this thread, or of the current folder.";
const THREAD: &str = "Id of a thread that works in its own copy of the project: its files are used. Default: this thread.";

pub fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "nb_files",
            "description": "Find or read the files of a project on the computer that runs NB Code. With `query`: the files whose name fits best, like the app's quick open. With `path`: the text of that file with its `version`, which nb_file_write needs. Only files inside the project can be read. For files in your own working folder, your own tools are quicker.",
            "inputSchema": { "type": "object", "properties": {
                "query": { "type": "string", "description": "Part of a name or path. Letters may be left out." },
                "path": { "type": "string", "description": "From the project's folder." },
                "start_line": { "type": "integer", "description": format!("With path: where to begin, from 1. At most {LINES_AT_ONCE} lines come back.") },
                "project_id": { "type": "string", "description": PROJECT },
                "thread_id": { "type": "string", "description": THREAD }
            } }
        }),
        json!({
            "name": "nb_file_write",
            "description": "Save the whole text of a file in a project on the computer that runs NB Code. Line breaks, encoding and permissions stay as they were. Pass the `version` you read, or `create: true` for a new file. Refused without either, when the file changed since `version` was read, when it is outside the project, and for files the person can't edit in the app either.",
            "inputSchema": { "type": "object", "properties": {
                "path": { "type": "string", "description": "From the project's folder." },
                "content": { "type": "string", "description": "The complete new text." },
                "version": { "type": "string", "description": "From nb_files: the version your text is based on. Needed for a file that exists." },
                "create": { "type": "boolean", "description": "True instead of `version` to make a new file. Refused when there is one already." },
                "project_id": { "type": "string", "description": PROJECT },
                "thread_id": { "type": "string", "description": THREAD }
            }, "required": ["path", "content"] }
        }),
        json!({
            "name": "nb_changes",
            "description": "What changed in a project's Git repository: the files with their added and removed lines, or with `path` the changed lines of one file.",
            "inputSchema": { "type": "object", "properties": {
                "from": { "type": "string", "description": "uncommitted (default): everything since the last commit. reply: what the thread's latest reply changed. branch: everything since the branch began. commit:<sha>: one commit." },
                "path": { "type": "string", "description": "A file from the list, exactly as it is written there." },
                "ignore_spaces": { "type": "boolean", "description": "Leave out changes that only move or align code." },
                "project_id": { "type": "string", "description": PROJECT },
                "thread_id": { "type": "string", "description": "Id of the thread whose replies, branch or copy of the project is meant. Default: this thread." }
            } }
        }),
        json!({
            "name": "nb_code",
            "description": "Look something up in a project's code (Rust, TypeScript, JavaScript, Python, Go, C and C++) without reading files. Pass one of: `define`, where something with this name is defined; `uses`, every place that uses the exact name; `map`, which files use which.",
            "inputSchema": { "type": "object", "properties": {
                "define": { "type": "string", "description": "A name or a part of it." },
                "uses": { "type": "string", "description": "The exact name of a function, type or value." },
                "map": { "type": "string", "description": "A file or folder: what it uses and what uses it. `all` is the whole project, a large one by its folders." },
                "depth": { "type": "integer", "description": "With map: how many steps away. Default 1, at most 6." },
                "project_id": { "type": "string", "description": PROJECT },
                "thread_id": { "type": "string", "description": THREAD }
            } }
        }),
        json!({
            "name": "nb_problems",
            "description": "Errors and warnings from the language servers on this computer, such as wrong types and missing imports, without a build. Use it after you changed files. Says what it could not look at.",
            "inputSchema": { "type": "object", "properties": {
                "path": { "type": "string", "description": "A file, from the project's folder. Default: the files changed last." },
                "project_id": { "type": "string", "description": PROJECT },
                "thread_id": { "type": "string", "description": THREAD }
            } }
        }),
    ]
}

pub async fn execute(base_url: &str, name: &str, args: &Value) -> Option<Result<Value>> {
    Some(match name {
        "nb_files" => files(base_url, args).await,
        "nb_file_write" => write(base_url, args).await,
        "nb_changes" => changes(base_url, args).await,
        "nb_code" => code(base_url, args).await,
        "nb_problems" => problems(base_url, args).await,
        _ => return None,
    })
}

/// The project that is meant, and the thread whose copy of it counts.
struct Place {
    project_id: String,
    thread_id: Option<String>,
    root: String,
}

async fn place(base_url: &str, args: &Value) -> Result<Place> {
    let asked = opt_str(args, "thread_id");
    // The own thread says nothing about another project.
    let thread_id = asked.or_else(|| if opt_str(args, "project_id").is_none() { calling_thread_id() } else { None });
    let mut worktree = None;
    let project_id = match &thread_id {
        Some(id) => {
            let state = api_json_ok(base_url, Method::GET, &format!("/api/threads/{}/state?limit=1", percent_encode(id)), None).await?;
            worktree = opt_str(&state["thread"], "worktree_path");
            req_str(&state["thread"], "project_id")?
        }
        None => resolve_project_id(base_url, args).await?,
    };
    let root = match worktree {
        Some(root) => root,
        None => {
            let all = api_json_ok(base_url, Method::GET, "/api/projects", None).await?;
            let project = all["projects"].as_array().and_then(|all| all.iter().find(|project| project["id"] == project_id.as_str()));
            req_str(project.context("There is no such project.")?, "workspace_root")?
        }
    };
    Ok(Place { project_id, thread_id, root })
}

/// `?name=value` with the thread, for the values that are there.
fn query(place: &Place, values: &[(&str, &str)]) -> String {
    let thread = place.thread_id.as_deref().map(|id| ("thread_id", id));
    let all: Vec<_> = values.iter().copied().chain(thread).map(|(name, value)| format!("{name}={}", percent_encode(value))).collect();
    format!("?{}", all.join("&"))
}

async fn files(base_url: &str, args: &Value) -> Result<Value> {
    let place = place(base_url, args).await?;
    if let Some(path) = opt_str(args, "path") {
        let url = format!("/api/projects/{}/file{}", place.project_id, query(&place, &[("path", &path), ("for_agent", "true")]));
        let file = api_json_ok(base_url, Method::GET, &url, None).await?;
        let Some(text) = file["content"].as_str() else {
            bail!("{path} is not a text file ({}, {} bytes).", file["kind"].as_str().unwrap_or("unknown"), file["size_bytes"]);
        };
        // In a part of the text a key can't always be told.
        let text = nb_core::redact_private_keys(text);
        return Ok(json!({
            "path": file["path"],
            "version": file["version"],
            "read_only": file["read_only"],
            "truncated": file["truncated"],
            "text": lines_from(&text, args["start_line"].as_u64().unwrap_or(1) as usize),
        }));
    }
    let wanted = opt_str(args, "query").context("Pass `query` to find files or `path` to read one.")?;
    let url = format!("/api/fs/search?root={}&q={}&limit=50", percent_encode(&place.root), percent_encode(&wanted));
    let found = api_json_ok(base_url, Method::GET, &url, None).await?;
    let paths: Vec<&Value> = found["files"].as_array().into_iter().flatten().map(|file| &file["rel_path"]).collect();
    Ok(json!({ "folder": place.root, "files": paths, "matches": found["total"] }))
}

async fn code(base_url: &str, args: &Value) -> Result<Value> {
    let asked = ["define", "uses", "map"].into_iter().find_map(|what| Some((what, opt_str(args, what)?)));
    let (what, name) = asked.context("Pass `define`, `uses` or `map`.")?;
    let place = place(base_url, args).await?;
    let ask = async |kind: &str, values: &[(&str, &str)]| {
        api_json_ok(base_url, Method::GET, &format!("/api/projects/{}/{kind}{}", place.project_id, query(&place, values)), None).await
    };
    Ok(Value::String(match what {
        "define" => {
            let Found { found, not_read } = serde_json::from_value(ask("symbols", &[("q", &name)]).await?)?;
            nb_context::symbols_text(&found, &not_read)
        }
        "uses" => {
            let Found { found, not_read } = serde_json::from_value(ask("references", &[("symbol", &name), ("limit", "100")]).await?)?;
            nb_context::references_text(&name, &found, &not_read)
        }
        _ => {
            let depth = args["depth"].as_u64().unwrap_or(1).to_string();
            let focus = if name == "all" { "" } else { &name };
            serde_json::from_value::<nb_context::CodemapGraph>(ask("codemap", &[("focus", focus), ("depth", &depth)]).await?)?.text()
        }
    }))
}

async fn problems(base_url: &str, args: &Value) -> Result<Value> {
    let place = place(base_url, args).await?;
    let path = opt_str(args, "path").unwrap_or_default();
    let url = format!("/api/projects/{}/diagnostics{}", place.project_id, query(&place, &[("path", &path), ("patient", "true")]));
    let found: nb_context::DiagnosticsSnapshot = serde_json::from_value(api_json_ok(base_url, Method::GET, &url, None).await?)?;
    Ok(Value::String(found.text()))
}

/// Part of a long text, with a note where the rest is.
fn lines_from(text: &str, start: usize) -> String {
    let start = start.max(1);
    let total = text.lines().count();
    let mut part = String::new();
    let mut next = start;
    for line in text.lines().skip(start - 1).take(LINES_AT_ONCE) {
        if !part.is_empty() && part.len() + line.len() > MOST_TEXT {
            break;
        }
        part.push_str(line);
        part.push('\n');
        next += 1;
    }
    if next <= total {
        part = format!("{}[Lines {start} to {} of {total}. Go on with start_line {next}.]", truncate_chars(&part, MOST_TEXT), next - 1);
    } else if start == 1 {
        return truncate_chars(text, MOST_TEXT);
    }
    part
}

async fn write(base_url: &str, args: &Value) -> Result<Value> {
    let version = opt_str(args, "version");
    // Or an agent would replace a file without knowing what is in it.
    match (&version, args["create"] == true) {
        (None, false) => bail!(
            "Nothing was saved. To change a file, read it with nb_files and pass its `version`. To make a new one, pass `create: true`."
        ),
        (Some(_), true) => bail!("Nothing was saved. Pass `version` to change a file or `create: true` to make one, not both."),
        _ => {}
    }
    let place = place(base_url, args).await?;
    // Not `req_str`: an empty text is a text, and spaces around it belong to the file.
    let content = args["content"].as_str().context("Missing `content`, the complete new text of the file.")?;
    let body =
        json!({ "path": req_str(args, "path")?, "content": content, "version": version, "thread_id": place.thread_id, "for_agent": true });
    let mut saved = api_json_ok(base_url, Method::PUT, &format!("/api/projects/{}/file", place.project_id), Some(body)).await?;
    if version.is_none() && content.contains("[PRIVATE_KEY]") {
        saved["note"] = nb_core::PLACEHOLDER_NOTE.into();
    }
    Ok(saved)
}

async fn changes(base_url: &str, args: &Value) -> Result<Value> {
    let place = place(base_url, args).await?;
    let from = opt_str(args, "from").unwrap_or_else(|| "uncommitted".into());
    let ignore = args["ignore_spaces"].as_bool().unwrap_or(false);
    let url = format!(
        "/api/projects/{}/changes{}",
        place.project_id,
        query(&place, &[("from", &from), ("ignore_whitespace", &ignore.to_string())])
    );
    let all = api_json_ok(base_url, Method::GET, &url, None).await?;
    if let Some(problem) = all["problem"].as_str() {
        bail!("{problem}");
    }
    let files = all["files"].as_array().cloned().unwrap_or_default();
    let Some(path) = opt_str(args, "path") else {
        let listed: Vec<_> = files.iter().take(MOST_FILES).map(summary).collect();
        return Ok(json!({
            "repository": all["root"],
            "branch": all["branch"],
            "compared_with": all["base"],
            "files_changed": files.len(),
            "additions": all["total_additions"],
            "deletions": all["total_deletions"],
            "files": listed,
        }));
    };
    let file = files.iter().find(|file| file["path"] == path.as_str());
    let file = file.with_context(|| format!("{path} has no changes there. Call nb_changes without `path` for the files that have."))?;
    let paths: Vec<_> = [&file["path"], &file["old_path"]].into_iter().filter(|path| path.is_string()).collect();
    let body = json!({ "from": from, "ignore_whitespace": ignore, "thread_id": place.thread_id, "paths": paths });
    let read = api_json_ok(base_url, Method::POST, &format!("/api/projects/{}/changes/patches", place.project_id), Some(body)).await?;
    let patch = &read["patches"][&path];
    let hunks: Vec<_> = patch["hunks"].as_array().into_iter().flatten().filter_map(|hunk| hunk["patch_text"].as_str()).collect();
    let text = if hunks.is_empty() { patch["patch"].as_str().unwrap_or("").to_string() } else { hunks.concat() };
    Ok(
        json!({ "file": summary(file), "patch": truncate_chars(&text, MOST_TEXT), "truncated": patch["truncated"] == true || text.chars().count() > MOST_TEXT }),
    )
}

/// `M src/app.ts +3 -1`: short, because there can be hundreds.
fn summary(file: &Value) -> String {
    let text = |key: &str| file[key].as_str().unwrap_or("").to_string();
    let renamed = file["old_path"].as_str().map(|old| format!(" (was {old})")).unwrap_or_default();
    let staged = if file["staged"] == true { ", staged" } else { "" };
    let lines = if file["binary"] == true { "not text".into() } else { format!("+{} -{}", file["additions"], file["deletions"]) };
    format!("{} {}{renamed} {lines}{staged}", text("status"), text("path"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_file_is_read_in_parts() {
        assert_eq!(lines_from("one\r\ntwo", 1), "one\r\ntwo");
        let text: String = (1..=2000).map(|n| format!("line {n}\n")).collect();
        let first = lines_from(&text, 1);
        assert!(first.contains("line 1500\n[Lines 1 to 1500 of 2000. Go on with start_line 1501.]"), "{}", &first[first.len() - 90..]);
        let rest = lines_from(&text, 1501);
        assert!(rest.starts_with("line 1501\n") && rest.ends_with("line 2000\n"));
        assert_eq!(lines_from("one\n", 9), "");
        // One line longer than the room there is still comes back, and the note stays.
        let wide = format!("{}\nend\n", "x".repeat(MOST_TEXT * 2));
        assert!(lines_from(&wide, 1).ends_with("Go on with start_line 2.]"));
    }

    /// A stand-in for NB Code with one project, whose every file has this text.
    async fn app_with(text: String) -> String {
        use axum::{Json, Router, routing::get};
        let file = json!({ "path": "app.yaml", "version": "v1", "content": text });
        let app = Router::new()
            .route("/api/projects", get(async || Json(json!({ "projects": [{ "id": "p", "title": "P", "workspace_root": "/p" }] }))))
            .route(
                "/api/projects/p/file",
                get(async move || Json(file)).put(async || Json(json!({ "path": "app.yaml", "version": "v2" }))),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        base
    }

    #[tokio::test]
    async fn a_part_out_of_the_middle_of_a_key_is_not_read() {
        let key = crate::orchestrator::tests::made_up_key();
        let base = app_with(format!("{}{key}\n", "a: 1\n".repeat(1490))).await;
        for start in [1, 1492, 1500, 1520] {
            let read = files(&base, &json!({ "project_id": "p", "path": "app.yaml", "start_line": start })).await.unwrap();
            let text = read["text"].as_str().unwrap();
            assert!(text.contains("[PRIVATE_KEY]") && !text.contains("NotAKey"), "from {start}: {text}");
        }
        let new = async |content: &str| {
            write(&base, &json!({ "project_id": "p", "path": "b.yaml", "content": content, "create": true })).await.unwrap()
        };
        assert!(new("key: [PRIVATE_KEY]").await["note"].as_str().unwrap().contains("not in this file"));
        assert!(new("key: x").await["note"].is_null());
    }

    #[tokio::test]
    async fn a_file_is_not_replaced_unread() {
        // Refused before anything is asked of NB Code, which isn't there.
        let refused = async |args: Value| write("http://127.0.0.1:9", &args).await.unwrap_err().to_string();
        for more in [json!({}), json!({ "version": "" }), json!({ "create": false })] {
            let mut args = json!({ "path": "a.txt", "content": "new" });
            args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let why = refused(args).await;
            assert!(why.contains("`version`") && why.contains("`create: true`"), "{why}");
        }
        assert!(refused(json!({ "path": "a.txt", "content": "", "version": "v", "create": true })).await.contains("not both"));
    }

    #[test]
    fn a_changed_file_is_told_in_one_line() {
        let file =
            json!({ "status": "R", "path": "b.txt", "old_path": "a.txt", "staged": true, "additions": 2, "deletions": 0, "binary": false });
        assert_eq!(summary(&file), "R b.txt (was a.txt) +2 -0, staged");
        assert_eq!(summary(&json!({ "status": "??", "path": "x.png", "binary": true })), "?? x.png not text");
    }
}
