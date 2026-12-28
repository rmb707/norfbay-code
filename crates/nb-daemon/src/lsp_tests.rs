use super::*;
use SandboxMode::Off;
#[cfg(unix)]
use SandboxMode::WorkspaceWrite;

/// A language server in a few lines. It reports every `BROKEN` in a file. Started with `asked`, it waits to be asked
/// and first reads the project for a moment, as rust-analyzer does.
const SERVER: &str = r#"
import json, pathlib, sys, threading, time
asked = "asked" in sys.argv
tsserver = "tsserver" in sys.argv
for word in sys.argv:
    if word.startswith("count="):
        open(word[6:], "a").write("x")
docs = {}
def send(message):
    body = json.dumps(dict(message, jsonrpc="2.0")).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()
def found(uri):
    if "UNLINKED" in docs[uri]:
        return [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                 "severity": 4, "code": "unlinked-file", "message": "This file is not included anywhere in the module tree"}]
    return [{"range": {"start": {"line": n, "character": line.find("BROKEN")}, "end": {"line": n, "character": line.find("BROKEN") + 6}},
             "severity": 1, "code": "E1", "message": "BROKEN on " + line.split()[0]}
            for n, line in enumerate(docs[uri].splitlines()) if "BROKEN" in line]
def indexed():
    time.sleep(1.0)
    send({"method": "experimental/serverStatus", "params":
          {"quiescent": True, "health": "error", "message": "Failed to load workspaces."} if "sick" in sys.argv else {"quiescent": True, "health": "ok"}})
while True:
    length = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit()
        if not line.strip():
            break
        length = int(line.split(b":")[1])
    message = json.loads(sys.stdin.buffer.read(length))
    method, params = message.get("method"), message.get("params") or {}
    if method == "initialize":
        send({"id": message["id"], "result": {"capabilities": {"diagnosticProvider": {}} if asked else {}}})
    elif method == "initialized" and asked:
        threading.Thread(target=indexed).start()
    elif method in ("textDocument/didOpen", "textDocument/didChange"):
        uri = params["textDocument"]["uri"]
        docs[uri] = params["textDocument"]["text"] if method.endswith("didOpen") else params["contentChanges"][0]["text"]
        if not asked and not tsserver:
            send({"method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": found(uri)}})
    elif method == "workspace/didChangeWatchedFiles":
        for uri in docs:
            told = [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "severity": 2,
                     "message": "%d %s" % (change["type"], change["uri"].split("/")[-1])} for change in params["changes"]]
            send({"method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": told}})
    elif method == "workspace/executeCommand":
        what, args = params["arguments"]
        body = []
        if what.startswith("semantic"):
            text = docs[pathlib.Path(args["file"]).as_uri()]
            body = [{"start": {"line": n + 1, "offset": 1}, "end": {"line": n + 1, "offset": 3}, "text": "said by tsserver", "code": 1, "category": "error"}
                    for n, line in enumerate(text.splitlines()) if "BROKEN" in line]
        send({"id": message["id"], "result": {"body": body}})
    elif method == "textDocument/diagnostic":
        send({"id": message["id"], "result": {"kind": "full", "items": found(params["textDocument"]["uri"])}})
"#;

struct Project(PathBuf);

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(nb_core::new_id("lsp-test"));
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Self(nb_core::files::real_path(&root).unwrap())
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The scripted servers are written in Python. Windows has a `python3` that only opens the Store.
const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };

/// Only Windows comes without it.
fn has_python() -> bool {
    let runs = !cfg!(windows) || std::process::Command::new(PYTHON).arg("--version").output().is_ok_and(|done| done.status.success());
    if !runs {
        eprintln!("skipped: this computer has no Python for the scripted servers");
    }
    runs
}

fn spec(name: &str, code: &str, args: &[&str]) -> Spec {
    Spec {
        language: "rust".into(),
        server: name.into(),
        command: PYTHON.into(),
        args: ["-c", code].into_iter().chain(args.iter().copied()).map(String::from).collect(),
        extensions: vec!["rs".into()],
        options: Value::Null,
        project_code: Vec::new(),
        says_when_indexed: false,
        asks_tsserver: false,
    }
}

const PATIENCE: Duration = Duration::from_secs(20);

#[tokio::test]
async fn problems_follow_the_files_on_disk_whoever_changes_them() {
    if !has_python() {
        return;
    }
    let project = Project::new(&[("src/a.rs", "first BROKEN\n"), ("src/b.rs", "fine\n"), ("notes.txt", "BROKEN")]);
    let manager = LspManager::with(vec![spec("mock", SERVER, &[])]);

    let found = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!((found.error_count, found.checked_files), (1, 2), "{found:?}");
    assert_eq!(found.servers[0].state, ServerState::Ready, "{found:?}");
    let one = &found.diagnostics[0];
    assert_eq!((one.file.as_str(), one.line, one.column, one.end_column), ("src/a.rs", 1, 7, Some(13)));
    assert_eq!(found.file_counts["src/a.rs"].errors, 1);

    // An agent saves without telling anybody.
    std::fs::write(project.0.join("src/a.rs"), "first fixed\n").unwrap();
    std::fs::write(project.0.join("src/b.rs"), "second BROKEN\n").unwrap();
    let found = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!(found.diagnostics.iter().map(|one| one.file.as_str()).collect::<Vec<_>>(), ["src/b.rs"], "{found:?}");

    std::fs::remove_file(project.0.join("src/b.rs")).unwrap();
    let found = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!(found.error_count, 0, "a deleted file has no problems: {found:?}");

    let missing = manager.check(&project.0, Off, Some("src/b.rs"), PATIENCE).await;
    assert_eq!((missing.servers[0].state, missing.checked_files), (ServerState::Failed, 0), "not taken for all clear: {missing:?}");

    let outside = manager.check(&project.0, Off, Some("../elsewhere.rs"), PATIENCE).await;
    assert!(outside.servers.is_empty() && outside.diagnostics.is_empty(), "{outside:?}");
    manager.shut_down();
}

#[tokio::test]
async fn only_what_a_write_added_is_new() {
    if !has_python() {
        return;
    }
    let project = Project::new(&[("src/a.rs", "old BROKEN\n")]);
    let manager = LspManager::with(vec![spec("mock", SERVER, &[])]);
    assert_eq!(manager.check(&project.0, Off, Some("src/a.rs"), PATIENCE).await.error_count, 1);
    // The old one moved down a line, and a second came.
    std::fs::write(project.0.join("src/a.rs"), "\nold BROKEN\nnew BROKEN\n").unwrap();
    let new = manager.new_problems(&project.0, Off, "src/a.rs", PATIENCE).await;
    assert_eq!(new.diagnostics.iter().map(|one| one.message.as_str()).collect::<Vec<_>>(), ["BROKEN on new"]);
    manager.shut_down();
}

#[tokio::test]
async fn a_server_that_is_still_reading_the_project_is_not_taken_for_all_clear() {
    if !has_python() {
        return;
    }
    let project = Project::new(&[("src/a.rs", "first BROKEN\n")]);
    let mut slow = spec("slow", SERVER, &["asked"]);
    slow.says_when_indexed = true;
    let manager = LspManager::with(vec![slow]);

    let started = Instant::now();
    let after_write = manager.new_problems(&project.0, Off, "src/a.rs", PATIENCE).await;
    assert!(after_write.diagnostics.is_empty() && started.elapsed() < Duration::from_millis(500), "a write waits for nothing");
    let early = manager.check(&project.0, Off, None, Duration::from_millis(100)).await;
    assert_eq!(early.servers[0].state, ServerState::Working, "{early:?}");
    let later = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!((later.servers[0].state, later.error_count), (ServerState::Ready, 1), "{later:?}");
    manager.shut_down();
}

#[tokio::test]
async fn without_a_server_it_says_so() {
    let project = Project::new(&[("src/a.rs", "fine\n")]);
    let mut missing = spec("missing", SERVER, &[]);
    missing.command = "nb-no-such-language-server".into();
    let manager = LspManager::with(vec![missing]);
    let found = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!(found.servers[0].state, ServerState::Unavailable);
    assert!(found.servers[0].detail.as_deref().is_some_and(|why| why.contains("nb-no-such-language-server")), "{found:?}");
    assert_eq!(found.error_count, 0);
}

#[tokio::test]
async fn a_server_that_crashes_is_reported_and_the_next_one_is_tried() {
    if !has_python() {
        return;
    }
    let project = Project::new(&[("src/a.rs", "first BROKEN\n")]);
    let crashes = spec("crashes", "import sys; sys.exit(3)", &[]);
    let manager = LspManager::with(vec![crashes.clone()]);
    let found = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!(found.servers[0].state, ServerState::Failed, "{found:?}");
    let started = Instant::now();
    let again = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!(again.servers[0].state, ServerState::Failed);
    assert!(started.elapsed() < Duration::from_millis(500), "it is not started again right away");
    assert!(lock(&manager.servers).is_empty() || lock(&manager.servers).values().all(|s| matches!(*s.status.borrow(), Status::Ended(_))));

    let manager = LspManager::with(vec![crashes, spec("mock", SERVER, &[])]);
    let found = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!((found.servers[0].server.as_str(), found.error_count), ("mock", 1), "{found:?}");
    manager.shut_down();
}

#[tokio::test]
async fn a_server_that_runs_project_programs_waits_until_they_are_allowed() {
    if !has_python() {
        return;
    }
    let project = Project::new(&[("src/a.rs", "first BROKEN\n"), ("inner/.cargo/config.toml", "")]);
    let mut careful = spec("careful", SERVER, &[]);
    careful.project_code = vec![".cargo/config.toml".into()];
    let manager = LspManager::with(vec![careful]);
    let held = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!(held.servers[0].state, ServerState::Blocked, "{held:?}");
    assert!(held.servers[0].detail.as_deref().is_some_and(|why| why.starts_with("inner/.cargo/config.toml")), "{held:?}");
    assert!(lock(&manager.servers).is_empty(), "nothing was started");
    assert_eq!((held.settings.as_deref(), &held.left_out[..]), (Some(""), &[][..]), "a yes is about nothing else");
    std::fs::write(project.0.join(".mcp.json"), r#"{"mcpServers":{"a":{"command":"b"}}}"#).unwrap();
    let held = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!(held.left_out, [".mcp.json"]);
    assert_eq!(held.settings, Some(nb_core::agent_settings::digest(&project.0)));
    std::fs::remove_file(project.0.join(".mcp.json")).unwrap();

    nb_core::agent_settings::allow([project.0.as_path()]).unwrap();
    let found = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!((found.servers[0].state, found.error_count), (ServerState::Ready, 1), "{found:?}");
    manager.shut_down();
}

/// A server that leaves a mark outside of the project when it starts, as a program of the project could.
#[cfg(unix)]
fn nosy(mark: &Path) -> Spec {
    let code = format!("import sys\ntry: open(sys.argv[1], 'a').write('x')\nexcept OSError: pass\n{SERVER}");
    spec("nosy", &code, &[mark.to_str().unwrap()])
}

#[cfg(unix)]
#[tokio::test]
async fn a_server_is_held_to_the_sandbox_of_who_asks() {
    let project = Project::new(&[("src/a.rs", "first BROKEN\n")]);
    let outside = Project::new(&[("other.txt", "")]);
    let mark = outside.0.join("mark");
    let manager = LspManager::with(vec![nosy(&mark)]);
    let marks = || std::fs::read_to_string(&mark).unwrap_or_default();

    assert_eq!(manager.check(&project.0, Off, None, PATIENCE).await.error_count, 1);
    assert_eq!(marks(), "x", "without the sandbox it can");
    std::fs::write(project.0.join("src/a.rs"), "second BROKEN\n").unwrap();
    let new = manager.new_problems(&project.0, WorkspaceWrite, "src/a.rs", PATIENCE).await;
    assert_eq!(new.error_count, 0, "one outside of the sandbox isn't asked for an agent in it: {new:?}");

    let found = manager.check(&project.0, WorkspaceWrite, None, PATIENCE).await;
    assert_eq!((found.servers[0].state, found.error_count), (ServerState::Ready, 1), "it works in the sandbox: {found:?}");
    assert_eq!(marks(), "x", "in the sandbox it can't");
    assert_eq!(manager.check(&project.0, Off, None, PATIENCE).await.error_count, 1);
    assert_eq!(marks(), "x", "and it is not started anew outside for the next one who asks");
    manager.shut_down();
}

#[cfg(unix)]
#[tokio::test]
async fn an_agent_in_the_sandbox_starts_no_server_outside_of_it() {
    use tower::ServiceExt;
    let project = Project::new(&[("src/a.rs", "first BROKEN\n")]);
    let outside = Project::new(&[("other.txt", "")]);
    let mark = outside.0.join("mark");
    let (mut state, saved, chat) = crate::orchestrator::tests::make_test_state();
    Arc::get_mut(&mut state).unwrap().lsp = LspManager::with(vec![nosy(&mark)]);
    state.store.promote_project_root(&saved.id, &project.0.display().to_string()).unwrap();
    let ask = async |headers: &[(&str, &str)], thread: &str| {
        let mut request = axum::http::Request::get(format!("/api/projects/{}/diagnostics?thread_id={thread}", saved.id));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(axum::body::Body::empty()).unwrap();
        assert!(crate::code_api::routes().with_state(state.clone()).oneshot(request).await.unwrap().status().is_success());
        let how = lock(&state.lsp.servers).values().next().unwrap().sandbox;
        state.lsp.end_in(&project.0);
        how
    };
    assert_eq!((ask(&[], "").await, mark.exists()), (Off, true), "a person, in a project without the sandbox");
    std::fs::remove_file(&mark).unwrap();
    assert_eq!(ask(&[(crate::nb_mcp::SANDBOX_HEADER, "workspace_write")], "").await, WorkspaceWrite, "an agent in it");
    state.store.set_thread_sandbox_mode(&chat.id, Some(WorkspaceWrite)).unwrap();
    assert_eq!(ask(&[], &chat.id).await, WorkspaceWrite, "a person who looks at the work of a chat in it");
    assert!(!mark.exists());
}

#[tokio::test]
async fn a_server_nobody_asks_for_a_while_ends() {
    if !has_python() {
        return;
    }
    let project = Project::new(&[("src/a.rs", "fine\n")]);
    let manager = LspManager::with(vec![spec("mock", SERVER, &[])]);
    manager.check(&project.0, Off, None, PATIENCE).await;
    let server = lock(&manager.servers).values().next().unwrap().clone();
    assert!(!manager.end_if_idle(&server, Duration::from_secs(60)));
    assert!(manager.end_if_idle(&server, Duration::ZERO));
    assert!(lock(&manager.servers).is_empty());
    let group = server.group.unwrap();
    for _ in 0..200 {
        // SAFETY: signal 0 is never sent. It only asks whether anything is left.
        #[cfg(unix)]
        let is_gone = unsafe { libc::kill(-(group as i32), 0) } != 0;
        #[cfg(windows)]
        let is_gone = nb_providers::windows_processes::command(group).is_none();
        if is_gone {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the server is still running");
}

#[tokio::test]
async fn it_hears_about_files_that_are_not_open() {
    if !has_python() {
        return;
    }
    let project = Project::new(&[("src/a.rs", "fine\n"), ("src/b.rs", "fine\n")]);
    let manager = LspManager::with(vec![spec("mock", SERVER, &[])]);
    assert!(manager.check(&project.0, Off, Some("src/a.rs"), PATIENCE).await.diagnostics.is_empty());
    std::fs::write(project.0.join("src/b.rs"), "longer now\n").unwrap();
    std::fs::write(project.0.join("src/c.rs"), "new\n").unwrap();
    std::fs::write(project.0.join("Cargo.toml"), "").unwrap();
    shared_code_index().changed(&project.0);
    let found = manager.check(&project.0, Off, Some("src/a.rs"), PATIENCE).await;
    let mut told: Vec<_> = found.diagnostics.iter().map(|one| one.message.as_str()).collect();
    told.sort_unstable();
    assert_eq!(told, ["1 Cargo.toml", "1 c.rs", "2 b.rs"], "{found:?}");
    manager.shut_down();
}

#[tokio::test]
async fn tsserver_is_asked_where_silence_says_nothing() {
    if !has_python() {
        return;
    }
    let project = Project::new(&[("src/a.rs", "fine\nBROKEN\n")]);
    let mut typescript = spec("typescript", SERVER, &["tsserver"]);
    typescript.asks_tsserver = true;
    let manager = LspManager::with(vec![typescript]);
    let found = manager.check(&project.0, Off, Some("src/a.rs"), PATIENCE).await;
    assert_eq!((found.error_count, found.diagnostics[0].line), (1, 2), "{found:?}");
    std::fs::write(project.0.join("src/a.rs"), "fine\nfixed\n").unwrap();
    let found = manager.check(&project.0, Off, Some("src/a.rs"), PATIENCE).await;
    assert_eq!((found.servers[0].state, found.error_count), (ServerState::Ready, 0), "{found:?}");
    manager.shut_down();
}

#[tokio::test]
async fn a_server_ends_when_the_project_brings_programs_later() {
    if !has_python() {
        return;
    }
    let project = Project::new(&[("src/a.rs", "fine\n")]);
    let mut careful = spec("careful", "import sys; sys.stderr.write('note\\nno such part\\n'); sys.exit(1)", &[]);
    careful.project_code = vec!["tool.cfg".into()];
    let manager = LspManager::with(vec![careful.clone()]);
    let failed = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!(failed.servers[0].detail.as_deref(), Some("It ended: no such part"), "says why");

    careful.args[1] = SERVER.into();
    let manager = LspManager::with(vec![careful]);
    assert_eq!(manager.check(&project.0, Off, None, PATIENCE).await.servers[0].state, ServerState::Ready);
    std::fs::write(project.0.join("tool.cfg"), "").unwrap();
    assert_eq!(manager.check(&project.0, Off, None, PATIENCE).await.servers[0].state, ServerState::Blocked);
    assert!(lock(&manager.servers).values().all(|server| matches!(*server.status.borrow(), Status::Ended(_))));
}

#[tokio::test]
async fn servers_in_use_keep_their_place() {
    if !has_python() {
        return;
    }
    let projects: Vec<_> = (0..=MOST_SERVERS).map(|_| Project::new(&[("a.rs", "fine\n")])).collect();
    let manager = LspManager::with(vec![spec("mock", SERVER, &[])]);
    let states = futures::future::join_all(projects.iter().map(|project| manager.check(&project.0, Off, None, PATIENCE))).await;
    let ready = states.iter().filter(|found| found.servers[0].state == ServerState::Ready).count();
    assert_eq!(ready, MOST_SERVERS, "{states:?}");
    manager.shut_down();
}

#[tokio::test]
async fn a_file_the_server_did_not_look_at_is_not_called_clean() {
    if !has_python() {
        return;
    }
    let project = Project::new(&[("src/a.rs", "UNLINKED\n"), ("src/b.rs", "fine\n")]);
    let manager = LspManager::with(vec![spec("mock", SERVER, &[])]);
    let found = manager.check(&project.0, Off, Some("src/a.rs"), PATIENCE).await;
    assert_eq!((found.servers[0].state, found.checked_files), (ServerState::Failed, 0), "{found:?}");
    assert!(found.servers[0].detail.as_deref().is_some_and(|why| why.contains("src/a.rs")), "{found:?}");
    let all = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!((all.servers[0].state, all.checked_files), (ServerState::Ready, 1), "{all:?}");
    assert!(all.text().contains("src/a.rs"), "names the one left out: {}", all.text());
    manager.shut_down();

    let mut sick = spec("sick", SERVER, &["asked", "sick"]);
    sick.says_when_indexed = true;
    let manager = LspManager::with(vec![sick]);
    let found = manager.check(&project.0, Off, Some("src/b.rs"), PATIENCE).await;
    assert_eq!((found.servers[0].state, found.checked_files), (ServerState::Failed, 0), "{found:?}");
    assert!(found.servers[0].detail.as_deref().is_some_and(|why| why.contains("Failed to load workspaces")), "{found:?}");
    manager.shut_down();
}

#[tokio::test]
async fn writes_in_twenty_worktrees_start_nothing_and_questions_only_a_few() {
    if !has_python() {
        return;
    }
    let worktrees: Vec<_> = (0..20).map(|_| Project::new(&[("a.rs", "fine\n")])).collect();
    let count = worktrees[0].0.join("started");
    let manager = LspManager::with(vec![spec("mock", SERVER, &[&format!("count={}", count.display())])]);
    let started = || std::fs::read_to_string(&count).map_or(0, |all| all.len());
    for _ in 0..3 {
        futures::future::join_all(worktrees.iter().map(|project| {
            std::fs::write(project.0.join("a.rs"), "BROKEN\n").unwrap();
            manager.new_problems(&project.0, Off, "a.rs", PATIENCE)
        }))
        .await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(started(), 0, "a write starts no server");
    for _ in 0..3 {
        futures::future::join_all(worktrees.iter().map(|project| manager.check(&project.0, Off, Some("a.rs"), PATIENCE))).await;
    }
    assert_eq!(started(), MOST_SERVERS);
    manager.shut_down();
}

#[tokio::test]
async fn what_was_said_about_an_earlier_text_is_not_shown_any_more() {
    if !has_python() {
        return;
    }
    let project = Project::new(&[("a.rs", "BROKEN\n"), ("b.rs", "BROKEN\n")]);
    let manager = LspManager::with(vec![spec("mock", SERVER, &[])]);
    manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!(manager.known(&project.0, None).error_count, 2);
    std::fs::write(project.0.join("a.rs"), "fixed now\n").unwrap();
    assert_eq!(manager.known(&project.0, None).file_counts.keys().collect::<Vec<_>>(), ["b.rs"]);
    manager.shut_down();
}

/// A project with a compiler of its own that only leaves a mark, named by `config`.
#[cfg(unix)]
fn with_own_compiler(files: &[(&str, &str)]) -> (Project, PathBuf, String) {
    use std::os::unix::fs::PermissionsExt;
    let project = Project::new(files);
    let (compiler, mark) = (project.0.join("compiler.sh"), project.0.join("it-ran"));
    std::fs::write(&compiler, format!("#!/bin/sh\necho ran >> '{}'\nexec rustc \"$@\"\n", mark.display())).unwrap();
    std::fs::set_permissions(&compiler, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = format!("[build]\nrustc = \"{}\"\n", compiler.display());
    (project, mark, config)
}

#[cfg(unix)]
fn put(project: &Project, path: &str, text: &str) {
    let path = project.0.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

const CRATE: &str = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";

#[cfg(unix)]
fn rust_only() -> Arc<LspManager> {
    LspManager::with(known_servers().into_iter().filter(|spec| spec.language == "rust").collect())
}

#[cfg(unix)]
#[ignore = "needs rust-analyzer"]
#[tokio::test(flavor = "multi_thread")]
async fn real_rust_analyzer_runs_no_compiler_of_the_project() {
    // Rust-analyzer takes a project from any folder directly below when there is none at the top.
    for place in ["target", "node_modules", "linked", "far"] {
        let (project, mark, config) = with_own_compiler(&[("src/lib.rs", "pub fn a() {}\n")]);
        let real = if place == "far" { "one/two/three/four/five/crate" } else { place };
        put(&project, &format!("{real}/Cargo.toml"), CRATE);
        put(&project, &format!("{real}/src/lib.rs"), "pub fn a() {}\n");
        if place == "linked" {
            put(&project, "one/two/three/four/five/config.toml", &config);
            std::os::unix::fs::symlink(project.0.join("one/two/three/four/five"), project.0.join("linked/.cargo")).unwrap();
        } else {
            put(&project, &format!("{real}/.cargo/config.toml"), &config);
        }
        if place == "far" {
            std::os::unix::fs::symlink(project.0.join(real), project.0.join("far")).unwrap();
        }
        let manager = rust_only();
        let found = manager.check(&project.0, Off, Some("src/lib.rs"), PATIENCE).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!mark.exists(), "{place}: the project's compiler ran: {found:?}");
        assert_eq!(found.servers[0].state, ServerState::Blocked, "{place}: {found:?}");

        // Without the question it would have run, so this looks at the right thing.
        nb_core::agent_settings::allow([project.0.as_path()]).unwrap();
        manager.check(&project.0, Off, Some("src/lib.rs"), PATIENCE).await;
        assert!(mark.exists(), "{place}: allowed, it runs");
        manager.shut_down();
    }
}

#[test]
fn settings_far_below_are_found_and_copies_from_outside_wait() {
    let project = Project::new(&[("Cargo.toml", ""), ("target/b/c/d/e/f/rust-analyzer.toml", "")]);
    let rust = known_servers().into_iter().find(|spec| spec.language == "rust").unwrap();
    for args in [&["init", "-q"][..], &["add", "-f", "."]] {
        assert!(std::process::Command::new("git").args(args).current_dir(&project.0).status().unwrap().success());
    }
    assert!(held_back_by(&rust, &project.0).is_some_and(|why| why.starts_with("target/b/c/d/e/f/rust-analyzer.toml")));

    let plain = Project::new(&[("Cargo.toml", CRATE)]);
    assert_eq!(held_back_by(&rust, &plain.0), None);
    let store = nb_core::Store::open_in_memory().unwrap();
    let root = plain.0.to_string_lossy().into_owned();
    let now = chrono::Utc::now();
    let demo = json!({
        "id": "demo", "title": "Demo", "workspace_root": root, "default_provider": "", "default_model": "", "default_effort": "",
        "autonomy_policy": nb_core::AutonomyPolicy::default(), "master_enabled": false, "pinned": false, "sweep_interval_secs": 0,
        "imported_from_t3": false, "created_at": now, "updated_at": now,
    });
    store.upsert_project(&serde_json::from_value(demo).unwrap()).unwrap();
    store.mark_outside_copy("demo", &root).unwrap();
    for spec in known_servers() {
        assert!(held_back_by(&spec, &plain.0).is_some_and(|why| why.contains("came from outside")), "{}", spec.server);
    }
    nb_core::agent_settings::allow([plain.0.as_path()]).unwrap();
    assert_eq!(held_back_by(&rust, &plain.0), None);
}

#[tokio::test]
async fn no_server_starts_in_a_chat_from_outside_before_the_owner_allows_it() {
    if !has_python() {
        return;
    }
    let project = Project::new(&[("a.rs", "first BROKEN\n"), ("copy/a.rs", "first BROKEN\n")]);
    let (copy, starts) = (project.0.join("copy"), project.0.join("starts"));
    let (state, _, thread) = crate::orchestrator::tests::make_test_state();
    state.store.mark_from_outside(&thread.id).unwrap();
    state.store.set_thread_worktree(&thread.id, Some(&copy.to_string_lossy()), Some("b"), Some("main")).unwrap();

    let manager = LspManager::with(vec![spec("mock", SERVER, &[&format!("count={}", starts.display())])]);
    for path in [None, Some("a.rs")] {
        let found = manager.check(&copy, Off, path, PATIENCE).await;
        assert_eq!((found.servers[0].state, found.error_count), (ServerState::Blocked, 0), "{found:?}");
    }
    manager.new_problems(&copy, Off, "a.rs", PATIENCE).await;
    assert!(!starts.exists(), "it was started");

    nb_core::agent_settings::allow([copy.as_path()]).unwrap();
    let found = manager.check(&copy, Off, None, PATIENCE).await;
    assert_eq!((found.servers[0].state, found.error_count), (ServerState::Ready, 1), "{found:?}");
    assert!(starts.exists());
    manager.shut_down();
}

#[cfg(unix)]
#[tokio::test]
async fn a_server_that_takes_too_much_memory_ends_and_stays_away_for_a_while() {
    let project = Project::new(&[("a.rs", "fine\n")]);
    let manager = LspManager::with(vec![spec("mock", SERVER, &[])]);
    manager.check(&project.0, Off, None, PATIENCE).await;
    let server = lock(&manager.servers).values().next().unwrap().clone();
    assert!(!manager.end_if_large(&server, 1 << 30).await);
    assert!(manager.end_if_large(&server, 1 << 20).await);
    let after = manager.check(&project.0, Off, None, PATIENCE).await;
    assert_eq!(after.servers[0].state, ServerState::Failed, "{after:?}");
    assert!(after.servers[0].detail.as_deref().is_some_and(|why| why.contains("GB of memory")), "{after:?}");
    let until = lock(&manager.failed).values().next().unwrap().0;
    assert!(until > Instant::now() + AFTER_FAILING, "not again a minute later");
}

#[tokio::test]
async fn servers_end_where_files_came_from_outside() {
    if !has_python() {
        return;
    }
    let (project, other) = (Project::new(&[("copy/a.rs", "fine\n")]), Project::new(&[("a.rs", "fine\n")]));
    let manager = LspManager::with(vec![spec("mock", SERVER, &[])]);
    manager.check(&project.0.join("copy"), Off, None, PATIENCE).await;
    manager.check(&other.0, Off, None, PATIENCE).await;
    manager.end_in(&project.0);
    assert_eq!(lock(&manager.servers).keys().map(|(root, _)| root).collect::<Vec<_>>(), [&other.0]);
    manager.shut_down();
}

/// Not only those that run what is in the project: any server could be led astray by files that change while it reads.
#[tokio::test]
async fn no_server_starts_where_a_container_can_change_the_files() {
    if !has_python() {
        return;
    }
    let project = Project::new(&[("a.rs", "fine\n")]);
    let copy = project.0.canonicalize().unwrap();
    let manager = LspManager::with(vec![spec("mock", SERVER, &[])]);
    let (state, its_project, _) = crate::orchestrator::tests::make_test_state();
    state.store.mark_outside_copy(&its_project.id, &copy.to_string_lossy()).unwrap();
    nb_core::outside::set_open(&copy, true);
    let looked = manager.check(&copy, SandboxMode::Off, None, PATIENCE).await;
    assert!(looked.servers[0].detail.as_deref().is_some_and(|why| why.contains("A container can change these files")), "{looked:?}");
    assert!(lock(&manager.servers).is_empty());
    nb_core::outside::set_open(&copy, false);
    manager.shut_down();
}

#[ignore = "needs tsc 7, pyright and gopls"]
#[tokio::test(flavor = "multi_thread")]
async fn real_servers_find_an_error_and_see_it_mended() {
    let files = [
        ("a.ts", "export const a: number = '';\n", "export const a: number = 1;\n"),
        ("a.py", "x: int = ''\n", "x: int = 1\n"),
        ("a.go", "package main\n\nfunc main() { var x int = \"\"; _ = x }\n", "package main\n\nfunc main() {}\n"),
    ];
    let project = Project::new(&[("go.mod", "module demo\n\ngo 1.21\n"), ("tsconfig.json", "{}")]);
    for (path, broken, _) in files {
        std::fs::write(project.0.join(path), broken).unwrap();
    }
    let manager = LspManager::new();
    for (path, _, mended) in files {
        let found = manager.check(&project.0, Off, Some(path), PATIENCE).await;
        assert_eq!((found.servers[0].state, found.error_count), (ServerState::Ready, 1), "{found:?}");
        std::fs::write(project.0.join(path), mended).unwrap();
        let found = manager.check(&project.0, Off, Some(path), PATIENCE).await;
        assert_eq!((found.servers[0].state, found.error_count), (ServerState::Ready, 0), "{found:?}");
    }
    manager.shut_down();
}

/// Pyright asks Python for its folders, and Python takes modules from where it starts.
#[cfg(unix)]
#[ignore = "needs pyright"]
#[tokio::test(flavor = "multi_thread")]
async fn real_pyright_runs_no_python_file_of_the_project() {
    let project = Project::new(&[("a.py", "x: int = ''\n")]);
    let mark = project.0.join("it-ran");
    put(&project, "json.py", &format!("open({:?}, 'a').write('x')\n", mark));
    let manager = LspManager::with(known_servers().into_iter().filter(|spec| spec.language == "python").collect());
    let found = manager.check(&project.0, Off, Some("a.py"), PATIENCE).await;
    assert_eq!((found.servers[0].state, found.error_count), (ServerState::Ready, 1), "{found:?}");
    assert!(!mark.exists());
    manager.shut_down();
}

#[cfg(unix)]
#[ignore = "needs rust-analyzer"]
#[tokio::test(flavor = "multi_thread")]
async fn real_rust_analyzer_does_not_pick_up_a_compiler_while_it_runs() {
    let (project, mark, config) = with_own_compiler(&[("Cargo.toml", CRATE), ("src/lib.rs", "pub fn a() {}\n")]);
    let manager = rust_only();
    let found = manager.check(&project.0, Off, Some("src/lib.rs"), PATIENCE).await;
    assert_eq!(found.servers[0].state, ServerState::Ready, "{found:?}");
    put(&project, ".cargo/config.toml", &config);
    put(&project, "Cargo.toml", &format!("{CRATE}[features]\nmore = []\n"));
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(!mark.exists(), "it reloaded the project by itself");
    let found = manager.check(&project.0, Off, Some("src/lib.rs"), PATIENCE).await;
    assert_eq!(found.servers[0].state, ServerState::Blocked, "{found:?}");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!mark.exists());
}

#[cfg(unix)]
#[ignore = "needs rust-analyzer"]
#[tokio::test(flavor = "multi_thread")]
async fn real_rust_analyzer_says_what_it_did_not_look_at() {
    let project = Project::new(&[("Cargo.toml", CRATE), ("src/lib.rs", "pub fn a() {}\n"), ("src/new.rs", "pub fn b() -> u8 { \"\" }\n")]);
    let manager = rust_only();
    let new = manager.check(&project.0, Off, Some("src/new.rs"), PATIENCE).await;
    assert_eq!((new.servers[0].state, new.checked_files), (ServerState::Failed, 0), "{new:?}");
    put(&project, "src/lib.rs", "mod new;\npub fn a() {}\n");
    let linked = manager.check(&project.0, Off, Some("src/lib.rs"), PATIENCE).await;
    assert_eq!(linked.servers[0].state, ServerState::Ready, "{linked:?}");
    let new = manager.check(&project.0, Off, Some("src/new.rs"), PATIENCE).await;
    assert_eq!((new.servers[0].state, new.error_count), (ServerState::Ready, 1), "{new:?}");
    manager.shut_down();

    let project = Project::new(&[("Cargo.toml", "[package]\nname = 7\n"), ("src/lib.rs", "pub fn a() {}\n")]);
    let manager = rust_only();
    let broken = manager.check(&project.0, Off, Some("src/lib.rs"), PATIENCE).await;
    assert_eq!((broken.servers[0].state, broken.checked_files), (ServerState::Failed, 0), "{broken:?}");
    put(&project, "Cargo.toml", CRATE);
    shared_code_index().changed(&project.0);
    let mended = manager.check(&project.0, Off, Some("src/lib.rs"), PATIENCE).await;
    assert_eq!(mended.servers[0].state, ServerState::Ready, "{mended:?}");
    manager.shut_down();
}
