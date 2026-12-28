//! Problems in a project's files, as the language servers on this computer see them.
//!
//! A server starts when somebody first asks about its language and ends when nobody has asked for a while. Before each
//! answer it gets the files as they are on disk now, so it doesn't matter who changed them.
//!
//! Language servers can run code of the project they look at. Those settings are turned off where the server has them.
//! Where it hasn't, the server only starts in a project the user has allowed to start its own programs. It works in the
//! sandbox of its folder and of whoever asks.

use anyhow::{Context, Result, anyhow};
use nb_context::{
    DiagnosticSeverity, DiagnosticsSnapshot, FileDiagnosticCounts, FileStamp, LspDiagnostic, LspServerStatus, ServerState,
    normalize_rel_path, shared_code_index,
};
use nb_core::SandboxMode;
use nb_providers::sandbox::SandboxPolicy;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tracing::{debug, warn};

/// A large Rust project takes gigabytes, so only a few stay at a time: one for each language.
const MOST_SERVERS: usize = 4;
/// One that was used since then keeps its place. Each start reads the whole project again, so with many chats they
/// must not push each other out all the time.
const IN_USE: Duration = Duration::from_secs(300);
const IDLE: Duration = Duration::from_secs(600);
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// How many processor cores one may keep busy.
const CORES: usize = 2;
const INITIALIZE: Duration = Duration::from_secs(30);
const REQUEST: Duration = Duration::from_secs(20);
/// A server that failed isn't started again right away.
const AFTER_FAILING: Duration = Duration::from_secs(60);
/// One that needed too much memory would soon need it again.
const AFTER_TOO_MUCH: Duration = Duration::from_secs(1800);
/// Some servers send a file's problems in parts. This long without more means that was all.
const QUIET: Duration = Duration::from_millis(500);
/// How long a server that is not asked gets to think about a change in a file that isn't open.
const AFTER_CHANGES: Duration = Duration::from_millis(1500);
/// How soon a server says that it reads the project again, after it heard of changes.
const NOTICES_IN: Duration = Duration::from_millis(300);
/// Without a named file, the files changed last are looked at.
const RECENT_FILES: usize = 20;
/// And those asked about before.
const MOST_OPEN: usize = 100;
const MOST_TEXT: u64 = 512 * 1024;
const MOST_MESSAGE: usize = 32 * 1024 * 1024;
const MOST_PER_FILE: usize = 200;
#[derive(Debug, Clone, Deserialize)]
pub struct Spec {
    language: String,
    server: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    extensions: Vec<String>,
    /// The server's own settings, sent when it starts.
    #[serde(default)]
    options: Value,
    /// Files that make the server run a program the project names.
    #[serde(default)]
    project_code: Vec<String>,
    /// It answers before it has read the project, and says when it has.
    #[serde(default)]
    says_when_indexed: bool,
    /// It passes on questions to TypeScript's own `tsserver`. What it sends by itself comes in parts, and nothing comes
    /// for a file that had no problems and still has none.
    #[serde(default)]
    asks_tsserver: bool,
}

/// In the order they are tried. `NB_LSP_SERVERS` replaces them, as a JSON list of the same fields.
fn known_servers() -> Vec<Spec> {
    if let Ok(said) = std::env::var("NB_LSP_SERVERS") {
        match serde_json::from_str(&said) {
            Ok(specs) => return specs,
            Err(error) => warn!("NB_LSP_SERVERS can't be read: {error}"),
        }
    }
    let spec = |language: &str, command: &str, args: &[&str], extensions: &[&str]| Spec {
        language: language.into(),
        server: command.into(),
        command: command.into(),
        args: args.iter().map(|arg| (*arg).into()).collect(),
        extensions: extensions.iter().map(|extension| (*extension).into()).collect(),
        options: Value::Null,
        project_code: Vec::new(),
        says_when_indexed: false,
        asks_tsserver: false,
    };
    let scripts = ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];
    let mut rust = spec("rust", "rust-analyzer", &[], &["rs"]);
    rust.options = json!({
        // Building would run the project's build scripts and macros, and would wait for the agents' own builds.
        "checkOnSave": false, "cargo": { "buildScripts": { "enable": false } }, "procMacro": { "enable": false },
        // It would otherwise work through all dependencies first, on every core.
        "cachePriming": { "enable": false }, "numThreads": CORES,
    });
    // These say which compiler to run.
    let names = [".cargo/config", ".cargo/config.toml", "rust-toolchain", "rust-toolchain.toml", "rust-analyzer.toml"];
    rust.project_code = names.into_iter().chain(["rust-project.json", ".rust-project.json"]).map(String::from).collect();
    rust.says_when_indexed = true;
    let mut language_server = spec("typescript", "typescript-language-server", &["--stdio"], &scripts);
    // It runs the TypeScript that is installed in the project.
    let names = ["node_modules/typescript", ".yarn/sdks/typescript", ".vscode/pnpify/typescript", ".pnpm/sdks/typescript"];
    language_server.project_code = names.map(String::from).to_vec();
    language_server.asks_tsserver = true;
    // TypeScript 7 has a server of its own, which runs nothing of the project.
    let native = spec("typescript", "tsc", &["--lsp", "--stdio"], &scripts);
    vec![
        rust,
        native,
        language_server,
        spec("python", "pyright-langserver", &["--stdio"], &["py", "pyi"]),
        spec("go", "gopls", &["serve"], &["go"]),
    ]
}

/// Why this server may not start here: it could run programs of the project, and the user hasn't allowed those.
fn held_back_by(spec: &Spec, root: &Path) -> Option<String> {
    // Its program would work with them on this computer, and not in the container.
    if nb_core::outside::is_open(root) {
        return Some("A container can change these files at any time".into());
    }
    if nb_core::agent_settings::allowed(root) {
        return None;
    }
    // Whoever made these files may know a way that nobody else does, with any server.
    if nb_core::outside::is_copy(root) {
        return Some("These files came from outside, and it could run programs they bring".into());
    }
    if spec.project_code.is_empty() {
        return None;
    }
    let home = std::env::home_dir().and_then(|home| nb_core::files::real_path(&home).ok());
    let above = |folder: &Path| {
        let folders = folder.ancestors().take_while(|folder| Some(*folder) != home.as_deref());
        folders.map(Path::to_path_buf).collect::<Vec<_>>()
    };
    let mut folders = above(root);
    // Without a project at the top, a server takes one from any folder directly below, whatever its name is and also
    // through a link. It then works from where the link leads.
    for folder in std::fs::read_dir(root).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.is_dir()) {
        if let Some(real) = nb_core::files::real_path(&folder).ok().filter(|real| real.parent() != Some(root)) {
            folders.extend(above(&real));
        }
        folders.push(folder);
    }
    let found = folders.iter().flat_map(|folder| spec.project_code.iter().map(move |name| folder.join(name))).find(|path| path.exists());
    // Deeper down it is unlikely, but costs little to look for.
    let is_one = |path: &PathBuf| spec.project_code.iter().any(|name| path.ends_with(name));
    let found = found.or_else(|| nb_context::list_files(root).into_iter().map(|path| root.join(path)).find(is_one))?;
    let found = found.strip_prefix(root).unwrap_or(&found).to_string_lossy().replace('\\', "/");
    Some(format!("{found} would let it run programs of this project"))
}

/// How much memory one may take, with what it started.
fn most_memory() -> u64 {
    nb_core::all_memory().map_or(4 << 30, |all| (all / 4).min(4 << 30))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, PartialEq)]
enum Status {
    Starting,
    Running,
    Ended(String),
}

/// A file the server has been given.
struct Open {
    version: i64,
    text: u64,
    stamp: Option<FileStamp>,
    /// When problems for this text last arrived.
    heard: Option<Instant>,
}

/// What a server last said about a file.
struct Said {
    /// The file as it was then.
    stamp: Option<FileStamp>,
    problems: Vec<LspDiagnostic>,
    /// The server found no way to it from the project, so it says next to nothing about it.
    left_out: bool,
}

/// What came of asking a server about files.
enum Outcome {
    NotYet,
    /// It could not read the project, for this reason.
    NoProject(String),
    Looked {
        files: usize,
        left_out: Vec<String>,
    },
}

struct Server {
    spec: Spec,
    root: PathBuf,
    sandbox: SandboxMode,
    /// The process group, so that what the server started ends with it.
    group: Option<u32>,
    out: mpsc::UnboundedSender<Value>,
    pending: Mutex<HashMap<i64, oneshot::Sender<Result<Value>>>>,
    next: AtomicI64,
    status: watch::Sender<Status>,
    /// Counts what arrives, for those who wait.
    news: watch::Sender<u64>,
    /// Said by servers that are busy for a while after they start.
    indexing: Mutex<bool>,
    /// Why it could not read the project.
    no_project: Mutex<Option<String>>,
    /// The server waits to be asked for problems, instead of sending them.
    asked: Mutex<bool>,
    files: tokio::sync::Mutex<BTreeMap<String, Open>>,
    /// Readable without waiting.
    said: Mutex<BTreeMap<String, Said>>,
    started: SystemTime,
    /// The project's files as the server last heard of them.
    disk: Mutex<Option<BTreeMap<String, FileStamp>>>,
    /// When it was last told that files changed which it may read but aren't open.
    told: Mutex<Option<Instant>>,
    used: Mutex<Instant>,
}

impl Server {
    async fn start(spec: Spec, program: &Path, root: PathBuf, sandbox: SandboxMode) -> Result<Arc<Self>> {
        let mut command = Command::new(program);
        // Not in the project's folder: what a server starts there may take the project's files for its own.
        command.args(&spec.args).current_dir(program.parent().context("no folder")?);
        for name in nb_providers::shell::PRIVATE_VARIABLES {
            command.env_remove(name);
        }
        // Go would otherwise download and run the version a project asks for.
        command.env("GOTOOLCHAIN", "local").env("GOMAXPROCS", CORES.to_string());
        let folder = root.clone();
        if !tokio::task::spawn_blocking(move || nb_core::agent_settings::allowed(&folder)).await? {
            // These go before what a project's settings say, should one of those be missed.
            command.env("RUSTC_WRAPPER", "").env("RUSTC_WORKSPACE_WRAPPER", "");
            if let Some(rustc) = nb_core::cli::find_cli("rustc").filter(|rustc| rustc.is_absolute()) {
                command.env("RUSTC", rustc);
            }
            nb_core::git::for_an_agent(nb_core::git::guard(&mut command, &root)).await?;
        }
        SandboxPolicy::new(sandbox, root.clone()).apply(&mut command)?;
        // The sandbox can be a program of its own around this one, so these come after it.
        #[cfg(unix)]
        command.process_group(0);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let says_when_indexed = spec.says_when_indexed;
        command.env(nb_core::started::FOLDER, &root);
        let mut child = nb_core::started::start(&mut command).with_context(|| format!("{} could not be started", spec.server))?;
        #[cfg(windows)]
        nb_providers::start_group(child.id().context("it ended at once")?);
        let (notes, _) = nb_providers::keep_notes(&mut child);
        let (stdin, stdout) = (child.stdin.take().context("no input")?, child.stdout.take().context("no output")?);
        let (out, waiting) = mpsc::unbounded_channel();
        let server = Arc::new(Self {
            spec,
            root,
            sandbox,
            group: child.id(),
            out,
            pending: Mutex::default(),
            next: AtomicI64::new(1),
            status: watch::Sender::new(Status::Starting),
            news: watch::Sender::new(0),
            indexing: Mutex::new(says_when_indexed),
            no_project: Mutex::default(),
            asked: Mutex::new(false),
            files: Default::default(),
            said: Mutex::default(),
            started: SystemTime::now(),
            disk: Mutex::default(),
            told: Mutex::default(),
            used: Mutex::new(Instant::now()),
        });
        tokio::spawn(write(stdin, waiting));
        let listener = Arc::downgrade(&server);
        tokio::spawn(async move {
            listen(&listener, stdout).await;
            let how = match tokio::time::timeout(Duration::from_secs(1), child.wait()).await {
                Ok(Ok(status)) => {
                    let notes = String::from_utf8_lossy(&lock(&notes)).into_owned();
                    let last = notes.lines().rev().map(str::trim).find(|line| !line.is_empty());
                    last.map_or_else(|| format!("It ended: {status}"), |line| format!("It ended: {}", line.trim_end_matches('.')))
                }
                _ => "It stopped answering".into(),
            };
            if let Some(server) = listener.upgrade() {
                server.end(how);
            }
        });
        let starting = server.clone();
        tokio::spawn(async move {
            if let Err(error) = starting.initialize().await {
                starting.end(error.to_string());
            }
        });
        Ok(server)
    }

    async fn initialize(&self) -> Result<()> {
        let uri = file_uri(&self.root);
        let params = json!({
            // It ends when it doesn't see this program any more, and from the sandbox it never does.
            "processId": (!self.sandbox.is_active()).then(std::process::id),
            "clientInfo": { "name": "NB Code", "version": env!("CARGO_PKG_VERSION") },
            "rootUri": uri,
            "workspaceFolders": [{ "uri": uri, "name": "project" }],
            "initializationOptions": self.spec.options,
            "capabilities": {
                "workspace": {
                    "workspaceFolders": true,
                    "configuration": true,
                    // It would otherwise watch the project itself, and read new settings before anybody looked at them.
                    "didChangeWatchedFiles": { "dynamicRegistration": !self.spec.project_code.is_empty() },
                },
                "window": { "workDoneProgress": true },
                "textDocument": {
                    "synchronization": { "didSave": true },
                    "publishDiagnostics": { "versionSupport": true },
                    "diagnostic": {},
                },
                "experimental": { "serverStatusNotification": true },
            },
        });
        let answer = self.request("initialize", params, INITIALIZE).await?;
        *lock(&self.asked) = !answer["capabilities"]["diagnosticProvider"].is_null();
        self.notify("initialized", json!({}));
        self.status.send_if_modified(|status| {
            let was_starting = *status == Status::Starting;
            if was_starting {
                *status = Status::Running;
            }
            was_starting
        });
        self.arrived();
        Ok(())
    }

    fn send(&self, message: Value) {
        // A server that is gone is noticed where its output ends.
        let _ = self.out.send(message);
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    async fn request(&self, method: &str, params: Value, within: Duration) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tell, answer) = oneshot::channel();
        lock(&self.pending).insert(id, tell);
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let answer = tokio::time::timeout(within, answer).await;
        if lock(&self.pending).remove(&id).is_some() {
            self.notify("$/cancelRequest", json!({ "id": id }));
        }
        answer.map_err(|_| anyhow!("{} did not answer in time", self.spec.server))?.context("It ended")?
    }

    fn arrived(&self) {
        self.news.send_modify(|count| *count += 1);
    }

    fn end(&self, why: String) {
        let ended = self.status.send_if_modified(|status| {
            let first = !matches!(status, Status::Ended(_));
            if first {
                *status = Status::Ended(why.clone());
            }
            first
        });
        if !ended {
            return;
        }
        debug!("{} in {}: {why}", self.spec.server, self.root.display());
        lock(&self.pending).clear();
        lock(&self.said).clear();
        if let Some(group) = self.group {
            nb_providers::end_group(group);
        }
        self.arrived();
    }

    /// Waits until `done`, the server is gone or `until` is over.
    async fn wait(&self, until: Instant, done: impl Fn() -> bool) {
        let mut news = self.news.subscribe();
        loop {
            *lock(&self.used) = Instant::now();
            news.borrow_and_update();
            if done() || matches!(*self.status.borrow(), Status::Ended(_)) {
                return;
            }
            // The quiet time of a server ends without news, so it is looked at now and then.
            let next = (Instant::now() + QUIET / 2).min(until);
            if tokio::time::timeout_at(next, news.changed()).await.is_err() && Instant::now() >= until {
                return;
            }
        }
    }

    /// Whether it runs, and is held to at least this.
    fn serves(&self, sandbox: SandboxMode) -> bool {
        self.sandbox >= sandbox && !matches!(*self.status.borrow(), Status::Ended(_))
    }

    fn ready(&self) -> bool {
        *self.status.borrow() == Status::Running && !*lock(&self.indexing)
    }

    /// Gives the server the files as they are now. Returns those it knows.
    async fn give(&self, files: &mut BTreeMap<String, Open>, wanted: &[String]) -> Vec<String> {
        let new: Vec<String> = wanted.iter().filter(|path| !files.contains_key(*path)).cloned().collect();
        let too_many = (files.len() + new.len()).saturating_sub(MOST_OPEN);
        let others: Vec<String> = files.keys().filter(|path| !wanted.contains(path)).take(too_many).cloned().collect();
        for path in others {
            self.close(files, &path);
        }
        // The wanted ones first: there may not be time for all.
        let open = files.keys().filter(|path| !wanted.contains(path)).cloned();
        let all: Vec<String> = wanted.iter().cloned().chain(open).collect();
        let mut known = Vec::new();
        for path in all {
            let full = self.root.join(&path);
            let file = nb_core::inside::open(&full).ok();
            let small = file.filter(|file| file.metadata().is_ok_and(|meta| meta.len() <= MOST_TEXT));
            let text = small.and_then(|file| std::io::read_to_string(file).ok());
            let Some(text) = text else {
                self.close(files, &path);
                continue;
            };
            let uri = file_uri(&full);
            let mut hash = DefaultHasher::new();
            text.hash(&mut hash);
            let (hash, stamp) = (hash.finish(), FileStamp::of(&full));
            match files.get_mut(&path) {
                None => {
                    files.insert(path.clone(), Open { version: 1, text: hash, stamp, heard: None });
                    let document = json!({ "uri": uri, "languageId": language_id(&path), "version": 1, "text": text });
                    self.notify("textDocument/didOpen", json!({ "textDocument": document }));
                }
                Some(open) if open.text != hash => {
                    *open = Open { version: open.version + 1, text: hash, stamp, heard: None };
                    let document = json!({ "uri": uri, "version": open.version });
                    self.notify("textDocument/didChange", json!({ "textDocument": document, "contentChanges": [{ "text": text }] }));
                    self.notify("textDocument/didSave", json!({ "textDocument": { "uri": uri }, "text": text }));
                }
                // Saved again as it was.
                Some(open) => {
                    open.stamp = stamp;
                    if let Some(said) = lock(&self.said).get_mut(&path) {
                        said.stamp = stamp;
                    }
                }
            }
            known.push(path);
        }
        known
    }

    fn close(&self, files: &mut BTreeMap<String, Open>, path: &str) {
        if files.remove(path).is_some() {
            lock(&self.said).remove(path);
            self.notify("textDocument/didClose", json!({ "textDocument": { "uri": file_uri(&self.root.join(path)) } }));
        }
    }

    /// Tells the server which files changed that it reads but was not given.
    async fn tell_changes(&self, now: BTreeMap<String, FileStamp>, until: Instant) {
        let open: Vec<String> = self.files.lock().await.keys().cloned().collect();
        let before = lock(&self.disk).replace(now.clone());
        let how = |path: &String, stamp: &FileStamp| match &before {
            Some(before) => match before.get(path) {
                Some(known) => (known != stamp).then_some(2),
                None => Some(1),
            },
            // It read the project after it started, and may have been faster than whoever changed this.
            None => stamp.is_since(self.started).then_some(2),
        };
        let gone = before.iter().flatten().filter(|(path, _)| !now.contains_key(*path)).map(|(path, _)| (path, 3));
        let written = now.iter().filter_map(|(path, stamp)| Some((path, how(path, stamp)?)));
        let changes: Vec<Value> = gone
            .chain(written)
            .filter(|(path, _)| !open.contains(path))
            .map(|(path, how)| json!({ "uri": file_uri(&self.root.join(path)), "type": how }))
            .collect();
        if changes.is_empty() {
            return;
        }
        *lock(&self.told) = Some(Instant::now());
        self.notify("workspace/didChangeWatchedFiles", json!({ "changes": changes }));
        if self.spec.says_when_indexed {
            tokio::time::sleep(NOTICES_IN).await;
            self.wait(until, || self.ready()).await;
        }
    }

    /// Asks for a file's problems. `None` when no answer came in time.
    async fn ask(&self, path: &str, until: Instant) -> Option<Value> {
        *lock(&self.used) = Instant::now();
        let left = until.saturating_duration_since(Instant::now()).min(REQUEST);
        let full = self.root.join(path);
        if left.is_zero() {
            return None;
        }
        if !self.spec.asks_tsserver {
            let params = json!({ "textDocument": { "uri": file_uri(&full) } });
            return Some(self.request("textDocument/diagnostic", params, left).await.ok()?["items"].take());
        }
        let mut all = Vec::new();
        for what in ["syntacticDiagnosticsSync", "semanticDiagnosticsSync"] {
            let params = json!({ "command": "typescript.tsserverRequest", "arguments": [what, { "file": full }] });
            let answer = self.request("workspace/executeCommand", params, left).await.ok()?;
            all.extend(answer["body"].as_array()?.iter().map(from_tsserver));
        }
        Some(Value::Array(all))
    }

    fn keep(&self, path: String, stamp: Option<FileStamp>, items: &Value) {
        let left_out = items.as_array().into_iter().flatten().any(|item| item["code"] == "unlinked-file");
        let said = Said { stamp, problems: problems(&path, items), left_out };
        lock(&self.said).insert(path, said);
    }

    /// Looks at these files, or with `all` also at the others that are open.
    async fn check(&self, wanted: &[String], all: bool, disk: BTreeMap<String, FileStamp>, until: Instant) -> Outcome {
        self.wait(until, || self.ready()).await;
        if !self.ready() {
            return Outcome::NotYet;
        }
        self.tell_changes(disk, until).await;
        if !self.ready() {
            return Outcome::NotYet;
        }
        if let Some(why) = lock(&self.no_project).clone() {
            return Outcome::NoProject(why);
        }
        let mut looked = self.give(&mut *self.files.lock().await, wanted).await;
        looked.retain(|path| all || wanted.contains(path));
        if *lock(&self.asked) || self.spec.asks_tsserver {
            for path in &looked {
                let Some(items) = self.ask(path, until).await else { return Outcome::NotYet };
                if let Some(open) = self.files.lock().await.get_mut(path) {
                    open.heard = Some(Instant::now());
                    self.keep(path.clone(), open.stamp, &items);
                }
            }
        } else {
            let quiet = |since: Option<Instant>, long: Duration| since.is_some_and(|at| at.elapsed() >= long);
            let settled = || {
                lock(&self.told).is_none_or(|at| at.elapsed() >= AFTER_CHANGES)
                    && self
                        .files
                        .try_lock()
                        .is_ok_and(|files| looked.iter().filter_map(|path| files.get(path)).all(|open| quiet(open.heard, QUIET)))
            };
            self.wait(until, settled).await;
            if !settled() {
                return Outcome::NotYet;
            }
        }
        let said = lock(&self.said);
        let left_out: Vec<String> = looked.iter().filter(|path| said.get(*path).is_some_and(|said| said.left_out)).cloned().collect();
        Outcome::Looked { files: looked.len() - left_out.len(), left_out }
    }

    async fn received(&self, message: Value) {
        let method = message["method"].as_str();
        match (message.get("id"), method) {
            // The server asks. It waits for the answer before it goes on.
            (Some(id), Some(method)) => {
                let result = match method {
                    "workspace/configuration" => {
                        let asked = message["params"]["items"].as_array().map_or(0, Vec::len);
                        Value::Array(vec![Value::Null; asked])
                    }
                    _ => Value::Null,
                };
                self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
            }
            (Some(id), None) => {
                let Some(tell) = id.as_i64().and_then(|id| lock(&self.pending).remove(&id)) else { return };
                let answer = match message.get("error") {
                    Some(error) => Err(anyhow!("{}", error["message"].as_str().unwrap_or("It refused"))),
                    None => Ok(message["result"].clone()),
                };
                let _ = tell.send(answer);
            }
            (None, Some("textDocument/publishDiagnostics")) => {
                let params = &message["params"];
                let Some(path) = params["uri"].as_str().and_then(|uri| from_file_uri(uri, &self.root)) else { return };
                let mut files = self.files.lock().await;
                let stamp = if let Some(open) = files.get_mut(&path) {
                    // About a text it no longer has.
                    if params["version"].as_i64().is_some_and(|version| version < open.version) {
                        return;
                    }
                    open.heard = Some(Instant::now());
                    open.stamp
                } else {
                    FileStamp::of(&self.root.join(&path))
                };
                self.keep(path, stamp, &params["diagnostics"]);
                drop(files);
                self.arrived();
            }
            (None, Some("experimental/serverStatus")) => {
                let params = &message["params"];
                let why = params["message"].as_str().unwrap_or("It could not read the project");
                // The rest repeats what `cargo` wrote.
                let why: Vec<&str> = why.lines().map(str::trim).filter(|line| !line.is_empty()).take(4).collect();
                *lock(&self.no_project) = (params["health"] == "error").then(|| why.join(" ").trim_end_matches('.').to_string());
                *lock(&self.indexing) = params["quiescent"] == false;
                self.arrived();
            }
            _ => {}
        }
    }
}

async fn write(mut stdin: ChildStdin, mut waiting: mpsc::UnboundedReceiver<Value>) {
    while let Some(message) = waiting.recv().await {
        let body = message.to_string();
        let message = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        if stdin.write_all(message.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            return;
        }
    }
}

async fn listen(server: &Weak<Server>, stdout: ChildStdout) {
    let mut reader = BufReader::new(stdout);
    loop {
        let mut length = None;
        let mut line = String::new();
        loop {
            line.clear();
            if !matches!(reader.read_line(&mut line).await, Ok(read) if read > 0) {
                return;
            }
            if line.trim().is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse::<usize>().ok();
            }
        }
        let Some(length) = length.filter(|length| *length <= MOST_MESSAGE) else { return };
        let mut body = vec![0; length];
        if reader.read_exact(&mut body).await.is_err() {
            return;
        }
        let Some(server) = server.upgrade() else { return };
        let Ok(message) = serde_json::from_slice(&body) else { return };
        server.received(message).await;
    }
}

fn problems(path: &str, items: &Value) -> Vec<LspDiagnostic> {
    let number = |value: &Value| value.as_u64().map(|number| number as usize + 1);
    let one = |item: &Value| {
        let (start, end) = (&item["range"]["start"], &item["range"]["end"]);
        let severity = match item["severity"].as_u64() {
            Some(2) => DiagnosticSeverity::Warning,
            Some(3) => DiagnosticSeverity::Info,
            Some(4) => DiagnosticSeverity::Hint,
            _ => DiagnosticSeverity::Error,
        };
        Some(LspDiagnostic {
            file: path.to_string(),
            line: number(&start["line"])?,
            column: number(&start["character"])?,
            end_line: number(&end["line"]),
            end_column: number(&end["character"]),
            severity,
            message: item["message"].as_str()?.to_string(),
            code: item["code"].as_str().map(String::from).or_else(|| item["code"].as_i64().map(|code| code.to_string())),
            source: item["source"].as_str().map(String::from),
        })
    };
    // Hints are suggestions for an editor, such as that a word could be spelled differently.
    let all = items.as_array().into_iter().flatten().filter_map(one).filter(|one| one.severity != DiagnosticSeverity::Hint);
    all.take(MOST_PER_FILE).collect()
}

/// How `tsserver` says it, in the form of a language server.
fn from_tsserver(item: &Value) -> Value {
    let place = |place: &Value| json!({ "line": place["line"].as_u64().and_then(|line| line.checked_sub(1)), "character": place["offset"].as_u64().and_then(|at| at.checked_sub(1)) });
    let severity = match item["category"].as_str() {
        Some("error") => 1,
        Some("warning") => 2,
        _ => 4,
    };
    json!({
        "range": { "start": place(&item["start"]), "end": place(&item["end"]) },
        "severity": severity, "message": item["text"], "code": item["code"], "source": "ts",
    })
}

fn not_part_of_it(files: &[String]) -> Option<String> {
    let mut named = files.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    if files.len() > 5 {
        named.push_str(&format!(" and {} more", files.len() - 5));
    }
    let verb = if files.len() == 1 { "is" } else { "are" };
    (!files.is_empty()).then(|| format!("{named} {verb} in no crate that is built now (is a `mod` line missing?)"))
}

fn language_id(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase().as_str() {
        "rs" => "rust",
        "tsx" => "typescriptreact",
        "jsx" => "javascriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "py" | "pyi" => "python",
        "go" => "go",
        _ => "typescript",
    }
}

fn file_uri(path: &Path) -> String {
    reqwest::Url::from_file_path(path).map(String::from).unwrap_or_default()
}

/// The path from `root`, for a file inside it.
fn from_file_uri(uri: &str, root: &Path) -> Option<String> {
    let path = reqwest::Url::parse(uri).ok()?.to_file_path().ok()?;
    let inside = path.strip_prefix(root).map(Path::to_path_buf).ok().or_else(|| {
        let real = nb_core::files::real_path(&path).ok()?;
        real.strip_prefix(root).map(Path::to_path_buf).ok()
    })?;
    Some(inside.to_str()?.replace(std::path::MAIN_SEPARATOR, "/"))
}

/// The language servers that run, for every project.
pub struct LspManager {
    specs: Vec<Spec>,
    servers: Mutex<HashMap<(PathBuf, String), Arc<Server>>>,
    /// What didn't work, and until when it isn't tried again.
    failed: Mutex<HashMap<(PathBuf, String), (Instant, String)>>,
    starting: tokio::sync::Mutex<()>,
}

impl LspManager {
    pub fn new() -> Arc<Self> {
        Self::with(known_servers())
    }

    fn with(specs: Vec<Spec>) -> Arc<Self> {
        Arc::new(Self { specs, servers: Mutex::default(), failed: Mutex::default(), starting: Default::default() })
    }

    /// What is wrong in `path`, or in the project's files when there is none. Waits at most `patience` for the servers.
    pub async fn check(self: &Arc<Self>, root: &Path, sandbox: SandboxMode, path: Option<&str>, patience: Duration) -> DiagnosticsSnapshot {
        let root = nb_core::files::real_path(root).unwrap_or_else(|_| root.to_path_buf());
        let path = path.map(normalize_rel_path);
        let until = Instant::now() + patience;
        let mut languages: Vec<&str> = self.specs.iter().map(|spec| spec.language.as_str()).collect();
        languages.dedup();
        let all = languages.into_iter().map(|language| self.check_language(&root, sandbox, path.as_deref(), language, until));
        let checked: Vec<_> = futures::future::join_all(all).await.into_iter().flatten().collect();
        let servers: Vec<LspServerStatus> = checked.iter().map(|(status, _)| status.clone()).collect();
        let checked_files = checked.iter().map(|(_, files)| files).sum();
        let asks = servers.iter().any(|server| server.state == ServerState::Blocked);
        let (settings, left_out) = asks.then(|| (nb_core::agent_settings::digest(&root), nb_core::agent_settings::left_out(&root))).unzip();
        DiagnosticsSnapshot {
            checked_files,
            servers,
            settings,
            left_out: left_out.unwrap_or_default(),
            ..self.known(&root, path.as_deref())
        }
    }

    /// `None` when the project has no files of this language.
    async fn check_language(
        self: &Arc<Self>,
        root: &Path,
        sandbox: SandboxMode,
        path: Option<&str>,
        language: &str,
        until: Instant,
    ) -> Option<(LspServerStatus, usize)> {
        let specs: Vec<&Spec> = self.specs.iter().filter(|spec| spec.language == language).collect();
        let extensions = &specs[0].extensions;
        if path.is_some_and(|path| !nb_context::has_extension(path, extensions)) {
            return None;
        }
        let on_disk = async || {
            let (folder, wanted) = (root.to_path_buf(), extensions.clone());
            tokio::task::spawn_blocking(move || {
                let index = shared_code_index();
                (index.files(&folder, &wanted), index.manifests(&folder))
            })
            .await
            .unwrap_or_default()
        };
        // Reading a project takes a while, so for one file that waits until there is a server for it.
        let (files, mut disk): (Vec<String>, _) = match path {
            Some(path) => (vec![path.into()], None),
            None => {
                let disk = on_disk().await;
                (disk.0.iter().take(RECENT_FILES).map(|(path, _)| path.clone()).collect(), Some(disk))
            }
        };
        if files.is_empty() {
            return None;
        }
        let status = |server: &str, state, detail| LspServerStatus { language: language.into(), server: server.into(), state, detail };

        // The first that is installed, may run here and has not just failed.
        let mut refused: Option<LspServerStatus> = None;
        // What the user can do something about is said first.
        let mut refuse = |server: &str, state, why| {
            if refused.as_ref().is_none_or(|before| before.state != ServerState::Blocked) {
                refused = Some(status(server, state, Some(why)));
            }
        };
        for spec in &specs {
            let key = (root.to_path_buf(), spec.server.clone());
            // A relative path could lead to something the project brought.
            let Some(program) = nb_core::cli::find_cli(&spec.command).filter(|program| program.is_absolute()) else { continue };
            let (careful, folder) = ((*spec).clone(), root.to_path_buf());
            let running = lock(&self.servers).get(&key).filter(|server| server.serves(sandbox)).cloned();
            // Before the search, so that the server hears of no change that came after it.
            if running.is_some() && disk.is_none() {
                disk = Some(on_disk().await);
            }
            let held = tokio::task::spawn_blocking(move || held_back_by(&careful, &folder)).await;
            let held = held.unwrap_or_else(|_| Some("The project's settings could not be searched".into()));
            if let Some(why) = held {
                // It can have come with a pull while the server ran.
                if let Some(server) = running {
                    server.end("The project brought programs of its own".into());
                }
                refuse(&spec.server, ServerState::Blocked, why);
                continue;
            }
            let server = match running {
                Some(server) => server,
                None => {
                    let just_failed = lock(&self.failed).get(&key).filter(|(until, _)| Instant::now() < *until).map(|(_, why)| why.clone());
                    if let Some(why) = just_failed {
                        refuse(&spec.server, ServerState::Failed, why);
                        continue;
                    }
                    match self.start(&key, sandbox, spec, &program).await {
                        Ok(server) => server,
                        Err(error) => {
                            self.not_again(&key, AFTER_FAILING, &error.to_string());
                            refuse(&spec.server, ServerState::Failed, error.to_string());
                            continue;
                        }
                    }
                }
            };
            if disk.is_none() {
                disk = Some(on_disk().await);
            }
            let (code, manifests) = disk.clone().unwrap_or_default();
            let outcome = server.check(&files, path.is_none(), code.into_iter().chain(manifests).collect(), until).await;
            let now = server.status.borrow().clone();
            return Some(match now {
                Status::Ended(why) => {
                    self.not_again(&key, AFTER_FAILING, &why);
                    // Another may still work.
                    refuse(&spec.server, ServerState::Failed, why);
                    continue;
                }
                _ => match outcome {
                    Outcome::NotYet => (status(&spec.server, ServerState::Working, Some("Still looking through the project".into())), 0),
                    Outcome::NoProject(why) => (status(&spec.server, ServerState::Failed, Some(why)), 0),
                    Outcome::Looked { files: 0, left_out } if left_out.is_empty() => {
                        let why = format!("{} is missing, too large or not text", files[0]);
                        (status(&spec.server, ServerState::Failed, Some(why)), 0)
                    }
                    Outcome::Looked { files, left_out } => {
                        let state = if files == 0 { ServerState::Failed } else { ServerState::Ready };
                        (status(&spec.server, state, not_part_of_it(&left_out)), files)
                    }
                },
            });
        }
        Some((
            refused.unwrap_or_else(|| {
                let wanted: Vec<&str> = specs.iter().map(|spec| spec.command.as_str()).collect();
                status(&specs[0].server, ServerState::Unavailable, Some(format!("Install {} to see problems", wanted.join(" or "))))
            }),
            0,
        ))
    }

    /// Says for how long it isn't started again, unless that was said for longer already.
    fn not_again(&self, key: &(PathBuf, String), pause: Duration, why: &str) {
        let until = Instant::now() + pause;
        let mut failed = lock(&self.failed);
        if failed.get(key).is_none_or(|(before, _)| *before < until) {
            failed.insert(key.clone(), (until, why.into()));
        }
    }

    async fn start(self: &Arc<Self>, key: &(PathBuf, String), sandbox: SandboxMode, spec: &Spec, program: &Path) -> Result<Arc<Server>> {
        let _one_at_a_time = self.starting.lock().await;
        if let Some(server) = lock(&self.servers).get(key) {
            if server.serves(sandbox) {
                return Ok(server.clone());
            }
            server.end("It now has to work in the sandbox".into());
        }
        {
            let mut servers = lock(&self.servers);
            servers.retain(|_, server| !matches!(*server.status.borrow(), Status::Ended(_)));
            if servers.len() >= MOST_SERVERS {
                let used = |server: &Arc<Server>| *lock(&server.used);
                let unused = servers.iter().filter(|(_, server)| used(server).elapsed() >= IN_USE);
                let oldest = unused.min_by_key(|(_, server)| used(server)).map(|(key, _)| key.clone());
                let oldest = oldest.context("Too many other projects are being checked, try again in a few minutes")?;
                if let Some(server) = servers.remove(&oldest) {
                    server.end("Another project needed its place".into());
                }
            }
        }
        let server = Server::start(spec.clone(), program, key.0.clone(), sandbox).await?;
        lock(&self.servers).insert(key.clone(), server.clone());
        let (manager, watched) = (Arc::downgrade(self), Arc::downgrade(&server));
        let most = most_memory();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(LOOK_EVERY).await;
                let (Some(manager), Some(server)) = (manager.upgrade(), watched.upgrade()) else { return };
                if manager.end_if_idle(&server, IDLE) || manager.end_if_large(&server, most).await {
                    return;
                }
            }
        });
        Ok(server)
    }

    fn end_if_idle(&self, server: &Arc<Server>, limit: Duration) -> bool {
        if lock(&server.used).elapsed() < limit {
            return matches!(*server.status.borrow(), Status::Ended(_));
        }
        lock(&self.servers).retain(|_, one| !Arc::ptr_eq(one, server));
        server.end("Nobody asked for a while".into());
        true
    }

    /// On Windows nobody knows how much a program takes, so there it goes on.
    async fn end_if_large(&self, server: &Arc<Server>, most: u64) -> bool {
        let Some(group) = server.group else { return false };
        let taken = tokio::task::spawn_blocking(move || crate::memory_guard::memory_of(group as i32)).await.unwrap_or_default();
        if taken < most {
            return false;
        }
        let why = format!(
            "It took {:.1} GB of memory for this project, so it was ended. It can start again {} minutes later",
            taken as f64 / (1u64 << 30) as f64,
            AFTER_TOO_MUCH.as_secs() / 60
        );
        warn!("{} in {}: {why}", server.spec.server, server.root.display());
        self.not_again(&(server.root.clone(), server.spec.server.clone()), AFTER_TOO_MUCH, &why);
        lock(&self.servers).retain(|_, one| !Arc::ptr_eq(one, server));
        server.end(why);
        true
    }

    /// Call this when files came into this folder from outside. What a server was allowed there was about others.
    pub fn end_in(&self, folder: &Path) {
        let folder = nb_core::files::real_path(folder).unwrap_or_else(|_| folder.to_path_buf());
        lock(&self.servers).retain(|(root, _), server| {
            let stays = !root.starts_with(&folder);
            if !stays {
                server.end("Files came from outside".into());
            }
            stays
        });
    }

    /// The groups of those at work in this folder.
    pub fn groups_in(&self, folder: &Path) -> Vec<u32> {
        let folder = nb_core::files::real_path(folder).unwrap_or_else(|_| folder.to_path_buf());
        lock(&self.servers).iter().filter(|((root, _), _)| root.starts_with(&folder)).filter_map(|(_, server)| server.group).collect()
    }

    /// What the servers said before, without starting or asking any. Files that changed since are left out: what was
    /// said there may be mended.
    pub fn known(&self, root: &Path, path: Option<&str>) -> DiagnosticsSnapshot {
        self.said(root, path, |root, file, said| said.stamp.is_some() && FileStamp::of(&root.join(file)) == said.stamp)
    }

    fn said(&self, root: &Path, path: Option<&str>, holds: impl Fn(&Path, &str, &Said) -> bool) -> DiagnosticsSnapshot {
        let root = nb_core::files::real_path(root).unwrap_or_else(|_| root.to_path_buf());
        let mut diagnostics = Vec::new();
        for ((of, _), server) in lock(&self.servers).iter() {
            if *of != root {
                continue;
            }
            let all = lock(&server.said);
            let wanted = all.iter().filter(|(file, said)| path.is_none_or(|path| *file == path) && holds(&root, file, said));
            diagnostics.extend(wanted.flat_map(|(_, said)| said.problems.iter().cloned()));
        }
        diagnostics.sort_by(|a, b| (a.severity, &a.file, a.line, a.column).cmp(&(b.severity, &b.file, b.line, b.column)));
        let mut file_counts: BTreeMap<String, FileDiagnosticCounts> = BTreeMap::new();
        for one in &diagnostics {
            match one.severity {
                DiagnosticSeverity::Error => file_counts.entry(one.file.clone()).or_default().errors += 1,
                DiagnosticSeverity::Warning => file_counts.entry(one.file.clone()).or_default().warnings += 1,
                DiagnosticSeverity::Info | DiagnosticSeverity::Hint => {}
            }
        }
        DiagnosticsSnapshot {
            root: root.display().to_string(),
            error_count: file_counts.values().map(|count| count.errors).sum(),
            warning_count: file_counts.values().map(|count| count.warnings).sum(),
            diagnostics,
            file_counts,
            ..Default::default()
        }
    }

    /// The errors and warnings in `path` that were not there the last time the servers looked at it. Nothing while no
    /// server is ready: one that is still reading the project would keep an agent waiting with every file it writes.
    /// None is started for it either, because many agents write in many projects at the same time.
    pub async fn new_problems(self: &Arc<Self>, root: &Path, sandbox: SandboxMode, path: &str, patience: Duration) -> DiagnosticsSnapshot {
        let path = normalize_rel_path(path);
        if !self.is_ready_for(root, sandbox, &path) {
            return DiagnosticsSnapshot::default();
        }
        // Lines move, so a problem is known by what it says.
        let mut before: Vec<(String, Option<String>)> =
            self.said(root, Some(&path), |_, _, _| true).diagnostics.into_iter().map(|one| (one.message, one.code)).collect();
        let mut now = self.check(root, sandbox, Some(&path), patience).await;
        now.diagnostics.retain(|one| {
            let known = before.iter().position(|(message, code)| *message == one.message && *code == one.code);
            known.map(|at| before.swap_remove(at)).is_none() && one.severity <= DiagnosticSeverity::Warning
        });
        now
    }

    fn is_ready_for(&self, root: &Path, sandbox: SandboxMode, path: &str) -> bool {
        let root = nb_core::files::real_path(root).unwrap_or_else(|_| root.to_path_buf());
        let servers = lock(&self.servers);
        let fits = |server: &Server| nb_context::has_extension(path, &server.spec.extensions) && server.serves(sandbox) && server.ready();
        servers.iter().any(|((of, _), server)| *of == root && fits(server))
    }

    pub fn shut_down(&self) {
        for (_, server) in lock(&self.servers).drain() {
            server.end("NB Code is closing".into());
        }
    }
}

#[cfg(test)]
#[path = "lsp_tests.rs"]
mod tests;
