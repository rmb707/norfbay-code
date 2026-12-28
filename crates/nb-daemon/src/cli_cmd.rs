//! The `nb` commands for scripts and CI: they answer in JSON on request and say in their exit code how it went.

use anyhow::{Context, Result, bail};
use futures::StreamExt;
use nb_core::access_key::{self, Caller};
use nb_core::{nb_home_dir, redact_json, redact_text};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

const EXIT_OK: i32 = 0;
const EXIT_FAIL: i32 = 1;
const EXIT_USAGE: i32 = 2;
/// The agent stopped before it was done.
const EXIT_UNFINISHED: i32 = 3;
/// As `timeout` and the shell have them.
const EXIT_TIMEOUT: i32 = 124;
const EXIT_INTERRUPTED: i32 = 130;
#[cfg(unix)]
const EXIT_TERMINATED: i32 = 143;

/// Agents take a while. Whoever wants less says so.
const USUAL_TIMEOUT_SECS: u64 = 1800;
const READ_LIMIT: Duration = Duration::from_secs(30);
const INPUT_LIMIT: u64 = 1024 * 1024;

#[derive(Debug)]
struct Failure {
    code: &'static str,
    message: String,
    exit: i32,
}

impl Failure {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), exit: EXIT_FAIL }
    }

    fn unfinished(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), exit: EXIT_UNFINISHED }
    }

    fn usage(error: anyhow::Error) -> Self {
        Self { code: "usage", message: format!("{error:#}"), exit: EXIT_USAGE }
    }

    /// In JSON it goes where the rest of the output goes, so a script reads one stream.
    fn tell(self, in_json: bool) -> i32 {
        if in_json {
            say_json(&json!({ "type": "error", "code": self.code, "message": self.message, "exit_code": self.exit }));
        } else {
            let packaged = std::env::args().nth(1).as_deref() == Some("cli");
            let message = if packaged && self.exit == EXIT_USAGE { crate::nb_mcp::as_nb_code(&self.message) } else { self.message };
            eprintln!("error: {}", redact_text(&message));
        }
        self.exit
    }
}

type Done<T> = std::result::Result<T, Failure>;

/// One line of JSON. Whoever reads it may be gone already, as with `| head -1`.
fn say_json(value: &Value) {
    let _ = writeln!(std::io::stdout().lock(), "{}", redact_json(value));
}

fn say(text: &str) {
    let _ = writeln!(std::io::stdout().lock(), "{}", redact_text(text).trim_end());
}

/// The words of a command, one option at a time.
struct Words<'a>(std::slice::Iter<'a, String>);

impl Words<'_> {
    fn value(&mut self, option: &str) -> Result<String> {
        self.0.next().cloned().with_context(|| format!("{option} needs a value"))
    }
}

#[derive(Debug, PartialEq)]
struct RunOpts {
    /// `-` until the input is read.
    prompt: String,
    project: Option<String>,
    /// `model`, `provider_id` and `effort`, as the server calls them.
    model: serde_json::Map<String, Value>,
    worktree: bool,
    json: bool,
    timeout: Duration,
    ephemeral: bool,
    unsupervised: bool,
    quiet: bool,
}

fn parse_run_args(args: &[String]) -> Result<RunOpts> {
    let mut opts = RunOpts {
        prompt: String::new(),
        project: None,
        model: Default::default(),
        worktree: false,
        json: false,
        timeout: Duration::from_secs(USUAL_TIMEOUT_SECS),
        ephemeral: false,
        unsupervised: false,
        quiet: false,
    };
    let mut prompt: Vec<&str> = Vec::new();
    let mut words = Words(args.iter());
    while let Some(word) = words.0.next() {
        match word.as_str() {
            "--" => prompt.extend(words.0.by_ref().map(String::as_str)),
            "--project" | "-p" => opts.project = Some(words.value(word)?),
            "--model" | "-m" => drop(opts.model.insert("model".into(), words.value(word)?.into())),
            "--provider" => drop(opts.model.insert("provider_id".into(), words.value(word)?.into())),
            "--effort" => drop(opts.model.insert("effort".into(), words.value(word)?.into())),
            "--timeout" => {
                let secs = words.value(word)?.parse().ok().filter(|secs| *secs > 0);
                opts.timeout = Duration::from_secs(secs.context("--timeout needs a number of seconds above 0")?);
            }
            "--worktree" => opts.worktree = true,
            "--json" => opts.json = true,
            "--ephemeral" => opts.ephemeral = true,
            "--unsupervised" => opts.unsupervised = true,
            "--quiet" | "-q" => opts.quiet = true,
            other if other.starts_with('-') && other != "-" => bail!("`nb run` has no option {other}"),
            other => prompt.push(other),
        }
    }
    if opts.unsupervised && !opts.ephemeral {
        bail!("--unsupervised only goes with --ephemeral. What agents may do in your own projects is set in the app");
    }
    opts.prompt = prompt.join(" ");
    if opts.prompt.trim().is_empty() {
        bail!("Usage: nb run <prompt, or - to read it from the input> [options]. See nb help");
    }
    Ok(opts)
}

/// The prompt from the input. On a thread of its own, because nothing can end a read that waits.
async fn read_prompt(input: impl Read + Send + 'static) -> Done<String> {
    let (send, read) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut prompt = Vec::new();
        let _ = send.send(input.take(INPUT_LIMIT + 1).read_to_end(&mut prompt).map(|_| prompt));
    });
    let wrong = |why: &str| Failure::usage(anyhow::anyhow!("{why}"));
    let prompt = read.await.ok().and_then(std::io::Result::ok).ok_or_else(|| wrong("Could not read the prompt from the input."))?;
    if prompt.len() as u64 > INPUT_LIMIT {
        return Err(wrong("The input is longer than 1 MB. Put it into a file of the project and name that in the prompt."));
    }
    let prompt = String::from_utf8(prompt).map_err(|_| wrong("The input is not text in UTF-8."))?;
    if prompt.trim().is_empty() {
        return Err(wrong("The input was empty."));
    }
    Ok(prompt)
}

/// Asks as the agent whose chat this runs in, if there is one: some things only a person may do. `home` is the server's.
fn client(home: &Path) -> Caller {
    let mut headers = HeaderMap::new();
    if let Some(asker) = crate::nb_mcp::asking_agent().and_then(|id| HeaderValue::from_str(&id).ok()) {
        headers.insert(crate::nb_mcp::ASKER_HEADER, asker);
    }
    let settings = Client::builder().connect_timeout(Duration::from_secs(3)).default_headers(headers);
    Caller::of(home, settings).expect("failed to build reqwest client")
}

async fn answer_of(request: reqwest::RequestBuilder) -> Done<Value> {
    let response = request.send().await.map_err(unreachable)?;
    let status = response.status();
    let text = response.text().await.map_err(unreachable)?;
    let answer = serde_json::from_str::<Value>(&text);
    if status == StatusCode::UNAUTHORIZED {
        let file = access_key::file();
        let why = if file.exists() { "it doesn't take the key in" } else { "there is no key in" };
        let hint = "If it has another folder, set NB_CODE_HOME to that one.";
        return Err(Failure::new("key_refused", format!("NB Code didn't let this command in: {why} {}. {hint}", file.display())));
    }
    if !status.is_success() {
        let why = answer.ok().and_then(|answer| answer["error"].as_str().map(String::from)).unwrap_or(text);
        return Err(Failure::new("refused", format!("NB Code answered {status}: {why}")));
    }
    answer.map_err(|_| Failure::new("bad_response", "Something else than NB Code answered at this address."))
}

fn unreachable(error: reqwest::Error) -> Failure {
    let why = if error.is_timeout() { "took too long to answer" } else { "can't be reached" };
    Failure::new("unreachable", format!("NB Code {why}. Is it running? ({})", error.without_url()))
}

/// An NB Code of its own for one run, with an empty home that goes with it.
struct Ephemeral {
    child: tokio::process::Child,
    url: String,
    home: nb_core::files::Temporary,
}

impl Drop for Ephemeral {
    /// It ends the agents it started, which a kill would leave running.
    fn drop(&mut self) {
        if let Some(pid) = self.child.id() {
            #[cfg(unix)]
            // SAFETY: only sends a signal, to a child that hasn't been waited for.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM)
            };
            // Nothing can ask it there, so its agents end with it.
            #[cfg(windows)]
            nb_providers::end_group(pid);
        }
        for _ in 0..100 {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.start_kill();
    }
}

impl Ephemeral {
    async fn start() -> Result<Self> {
        let address = tokio::net::TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
        let url = format!("http://{address}");
        let home = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-run")));
        nb_core::files::private_folder(&home)?;
        // The same models as in the app. Keys stay where they are, and nothing else of the settings is about one run.
        let settings = nb_core::load_user_settings();
        let models = json!({ "custom_providers": settings.custom_providers, "disabled_provider_ids": settings.disabled_provider_ids });
        std::fs::write(home.join("settings.json"), models.to_string())?;

        let mut start = tokio::process::Command::new(std::env::current_exe()?);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("NB_CODE_") && name != "NB_CODE_WEB_DIST" {
                start.env_remove(name);
            }
        }
        let nothing = std::process::Stdio::null;
        start.env("NB_CODE_HOME", &*home).env("NB_CODE_BIND", address.to_string()).env("NB_CODE_ROLE", "ephemeral");
        // A name like `nb` would make it this command again.
        #[cfg(unix)]
        start.arg0("nbd");
        let child = start.stdin(nothing()).stdout(nothing()).stderr(nothing()).spawn()?;
        let mut it = Self { child, url, home };
        #[cfg(windows)]
        if let Some(pid) = it.child.id() {
            nb_providers::start_group(pid);
        }
        let client = client(&it.home);
        for _ in 0..300 {
            if let Some(status) = it.child.try_wait()? {
                bail!("it ended right away ({status})");
            }
            if client.get(format!("{}/api/health", it.url)).timeout(READ_LIMIT).send().await.is_ok_and(|r| r.status().is_success()) {
                return Ok(it);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        bail!("it wasn't ready after 30 seconds")
    }
}

/// The project with this id, title or folder, or the one around the current folder.
fn match_project<'a>(projects: &'a [Value], wanted: Option<&str>, here: &Path) -> Option<&'a Value> {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.into());
    let root = |project: &Value| project["workspace_root"].as_str().filter(|root| !root.is_empty()).map(|root| real(Path::new(root)));
    if let Some(wanted) = wanted {
        let folder = real(&here.join(wanted));
        return projects
            .iter()
            .find(|project| project["id"] == wanted)
            .or_else(|| projects.iter().find(|project| root(project).as_ref() == Some(&folder)))
            .or_else(|| projects.iter().find(|project| project["title"].as_str().is_some_and(|title| title.eq_ignore_ascii_case(wanted))));
    }
    let here = real(here);
    // A project can be a folder of another one.
    let around = projects.iter().filter_map(|project| Some((root(project).filter(|root| here.starts_with(root))?, project)));
    around.max_by_key(|(root, _)| root.components().count()).map(|(_, project)| project)
}

async fn find_project(client: &Caller, base: &str, wanted: Option<&str>) -> Done<Value> {
    let answer = answer_of(client.get(format!("{base}/api/projects")).timeout(READ_LIMIT)).await?;
    let here = std::env::current_dir().unwrap_or_default();
    let projects = answer["projects"].as_array().map_or(&[][..], Vec::as_slice);
    match_project(projects, wanted, &here).cloned().ok_or_else(|| {
        let what =
            wanted.map_or_else(|| "The current folder is in no project.".into(), |wanted| format!("There is no project “{wanted}”."));
        Failure::new("project_not_found", format!("{what} Add it in the app, or name another one with --project."))
    })
}

/// The folder as the only project of an NB Code that is there for one run.
async fn add_project(client: &Caller, base: &str, opts: &RunOpts) -> Done<Value> {
    let folder = PathBuf::from(opts.project.as_deref().unwrap_or("."));
    let folder = folder.canonicalize().ok().filter(|folder| folder.is_dir());
    let folder = folder.ok_or_else(|| Failure::new("project_not_found", "With --ephemeral, --project has to be a folder that exists."))?;
    let title = folder.file_name().map_or_else(|| "Project".into(), |name| name.to_string_lossy());
    let mut project = json!({ "title": title, "workspace_root": folder });
    if opts.unsupervised {
        project["autonomy_policy"] = json!("full_bypass");
    }
    let added = answer_of(client.post(format!("{base}/api/projects")).timeout(READ_LIMIT).json(&project)).await?;
    Ok(added.get("project").cloned().unwrap_or(added))
}

fn title_of(prompt: &str) -> String {
    let line = prompt.trim().lines().next().unwrap_or_default();
    if line.chars().count() <= 64 { line.into() } else { line.chars().take(63).chain(['…']).collect() }
}

/// Where a turn was started, to stop it when nobody waits for it any more.
#[derive(Default)]
struct Started {
    turn: std::sync::OnceLock<(Caller, String)>,
    daemon: tokio::sync::Mutex<Option<Ephemeral>>,
}

/// Ends when Ctrl+C or the system stops this command, with the exit code for it.
async fn told_to_stop() -> i32 {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let (Ok(mut interrupt), Ok(mut terminate)) = (signal(SignalKind::interrupt()), signal(SignalKind::terminate())) {
            return tokio::select! {
                _ = interrupt.recv() => EXIT_INTERRUPTED,
                _ = terminate.recv() => EXIT_TERMINATED,
            };
        }
    }
    #[cfg(not(unix))]
    if tokio::signal::ctrl_c().await.is_ok() {
        return EXIT_INTERRUPTED;
    }
    std::future::pending().await
}

/// Does it unless the time is up before, or somebody stops this command.
async fn in_time<T>(work: impl Future<Output = Done<T>>, time: Pin<&mut tokio::time::Sleep>, too_late: String) -> Done<T> {
    tokio::select! {
        done = work => done,
        () = time => Err(Failure { code: "timeout", message: too_late, exit: EXIT_TIMEOUT }),
        exit = told_to_stop() => Err(Failure { code: "interrupted", message: "Stopped.".into(), exit }),
    }
}

/// Whether an agent of NB Code started this command.
fn asked_by_agent() -> bool {
    let marks = [nb_core::started::THREAD, nb_core::started::CHAT, nb_core::started::AGENT];
    marks.iter().any(|name| std::env::var_os(name).is_some_and(|id| !id.is_empty()))
}

async fn run(args: &[String], base: &str) -> i32 {
    let in_json = args.iter().take_while(|arg| *arg != "--").any(|arg| arg == "--json");
    let mut opts = match parse_run_args(args) {
        Ok(opts) => opts,
        Err(error) => return Failure::usage(error).tell(in_json),
    };
    if opts.ephemeral && asked_by_agent() {
        let why = "An agent can't start an NB Code of its own, which wouldn't know what this chat may do. Leave out --ephemeral.";
        return Failure::new("not_for_agents", why).tell(in_json);
    }
    let (mut time, secs) = (std::pin::pin!(tokio::time::sleep(opts.timeout)), opts.timeout.as_secs());
    if opts.prompt == "-" {
        let too_late = format!("The input had no end after {secs} seconds, so nothing was started.");
        match in_time(read_prompt(std::io::stdin()), time.as_mut(), too_late).await {
            Ok(prompt) => opts.prompt = prompt,
            Err(failure) => return failure.tell(in_json),
        }
    }
    let started = Started::default();
    let too_late = format!("It wasn't done after {secs} seconds, so it was stopped.");
    let ended = in_time(run_turn(base, &opts, &started), time, too_late).await;
    match ended {
        Ok(()) => EXIT_OK,
        Err(failure) => {
            // Not what ended by itself: where it waits for the person, they go on with it in the app.
            if let Some((client, url)) = started.turn.get().filter(|_| failure.exit != EXIT_UNFINISHED) {
                let _ = client.post(format!("{url}/stop")).timeout(Duration::from_secs(5)).send().await;
            }
            failure.tell(in_json)
        }
    }
}

async fn run_turn(base: &str, opts: &RunOpts, started: &Started) -> Done<()> {
    let (client, base) = if opts.ephemeral {
        let daemon = Ephemeral::start().await;
        let daemon = daemon.map_err(|error| Failure::new("not_started", format!("NB Code could not start for this run: {error:#}")))?;
        // Its own key, not the one of the app.
        let there = (client(&daemon.home), daemon.url.clone());
        *started.daemon.lock().await = Some(daemon);
        there
    } else {
        (client(&nb_home_dir()), base.to_string())
    };
    let client = &client;
    let project = match opts.ephemeral {
        true => add_project(client, &base, opts).await?,
        false => find_project(client, &base, opts.project.as_deref()).await?,
    };
    let project_url = format!("{base}/api/projects/{}", project["id"].as_str().unwrap_or_default());

    let mut thread = Value::Object(opts.model.clone());
    thread["title"] = json!(title_of(&opts.prompt));
    if opts.worktree {
        thread["workspace_mode"] = json!("worktree");
    }
    // A copy of a large project takes a while. The time for the whole run covers it.
    let made = answer_of(client.post(format!("{project_url}/threads")).json(&thread)).await?;
    let thread = made.get("thread").unwrap_or(&made);
    let Some(id) = thread["id"].as_str() else {
        return Err(Failure::new("bad_response", "NB Code made a thread without an id."));
    };
    let url = format!("{base}/api/threads/{id}");
    if opts.json {
        let of = |name: &str| opts.model.get(name).unwrap_or(&thread[name]).clone();
        say_json(
            &json!({ "type": "start", "thread_id": id, "project_id": project["id"], "provider_id": of("provider_id"), "model": of("model") }),
        );
    }

    let mut message = Value::Object(opts.model.clone());
    message["content"] = json!(opts.prompt);
    let _ = started.turn.set((client.clone(), url.clone()));
    let response = client.post(format!("{url}/message")).json(&message).send().await.map_err(unreachable)?;
    let streams = response.headers().get(CONTENT_TYPE).is_some_and(|kind| kind.as_bytes().starts_with(b"text/event-stream"));
    if !streams {
        let (status, why) = (response.status(), response.text().await.unwrap_or_default());
        return Err(Failure::new("not_started", format!("NB Code started no turn for this ({status}): {why}")));
    }
    let (answer, finish_reason) = follow(response, opts).await?;
    if let Some(failure) = unfinished(&finish_reason) {
        // In JSON it went out as it came in.
        if !opts.json && !answer.is_empty() {
            say(&answer);
        }
        return Err(failure);
    }

    let query = [("thread_id", id), ("from", "reply")];
    let changes = answer_of(client.get(format!("{project_url}/changes")).query(&query).timeout(READ_LIMIT)).await;
    let files: Vec<Value> = match &changes {
        Ok(changes) => changes["files"].as_array().into_iter().flatten().map(|file| file["path"].clone()).collect(),
        Err(_) => Vec::new(),
    };
    if opts.json {
        say_json(&json!({
            "type": "done", "thread_id": id, "project_id": project["id"], "answer": answer, "changed_files": files,
            "finish_reason": finish_reason, "exit_code": EXIT_OK,
        }));
        return Ok(());
    }
    say(&answer);
    if !opts.quiet && !files.is_empty() {
        eprintln!("\nChanged files:");
        for file in &files {
            eprintln!("  {}", file.as_str().unwrap_or_default());
        }
    }
    Ok(())
}

/// The reply as it comes in.
#[derive(Default)]
struct Reply {
    answer: String,
    /// What wasn't passed on yet. A key can come in several pieces, so only whole lines go out, and a private key only
    /// when all of it is there.
    held: String,
    ended: Option<Done<String>>,
}

impl Reply {
    fn pass_on(&mut self, all: bool) {
        let open_key = self.held.contains("-----BEGIN") && !self.held.contains("-----END");
        let end = if all { self.held.len() } else { self.held.rfind('\n').filter(|_| !open_key).map_or(0, |at| at + 1) };
        if end > 0 {
            say_json(&json!({ "type": "delta", "text": self.held[..end] }));
            self.held.drain(..end);
        }
    }

    /// Says what happens while the agent works. People read it beside the output, and scripts in it.
    fn take(&mut self, event: &Value, opts: &RunOpts) -> Done<()> {
        let text = |name: &str| event[name].as_str().unwrap_or_default();
        let tell = |words: String| {
            if !opts.json && !opts.quiet {
                eprintln!("{}", redact_text(&words));
            }
        };
        let kind = text("type");
        if opts.json && kind != "text_delta" {
            self.pass_on(true);
        }
        match kind {
            "text_delta" => {
                self.answer.push_str(text("text"));
                if opts.json {
                    self.held.push_str(text("text"));
                    self.pass_on(false);
                }
            }
            "note" if event["thought"] != true => {
                let note = text("text").trim();
                if let Some(before) = self.answer.trim_end().strip_suffix(note) {
                    self.answer.truncate(before.trim_end().len());
                }
                tell(note.into());
            }
            "tool_call" => {
                tell(format!("• {}", text("name")));
                if opts.json {
                    say_json(&json!({ "type": "tool", "id": event["id"], "name": event["name"] }));
                }
            }
            "tool_result" if opts.json => {
                say_json(&json!({ "type": "tool_result", "id": event["id"], "name": event["name"], "is_error": event["is_error"] }));
            }
            "usage" if opts.json => say_json(event),
            "approval_required" | "user_input_required" => {
                let what = if kind == "approval_required" { &event["approval"]["reason"] } else { &event["question"] };
                let what = what.as_str().unwrap_or_default();
                if opts.ephemeral {
                    let hint = "Nobody can answer in a run with --ephemeral. With --unsupervised, commands don't ask.";
                    return Err(Failure::unfinished("needs_a_person", format!("{what}\n{hint}")));
                }
                tell(format!("Waiting for your answer in NB Code: {what}"));
                if opts.json {
                    say_json(&json!({ "type": "waiting", "for": kind, "text": what }));
                }
            }
            "done" => self.ended = Some(Ok(text("finish_reason").into())),
            // Another account or model may still take over.
            "error" => self.ended = Some(Err(Failure::new("turn_failed", text("message")))),
            _ => {}
        }
        Ok(())
    }
}

/// Why a turn that ended by itself didn't do its job.
fn unfinished(reason: &str) -> Option<Failure> {
    match reason {
        reason if nb_providers::is_finished(reason) => None,
        "awaiting_approval" | "approval_required" => {
            let what = "The agent waits for your approval. Answer in NB Code, and it goes on there.";
            Some(Failure::unfinished("needs_a_person", what))
        }
        _ => Some(Failure::unfinished("not_finished", format!("The agent stopped before it was done ({reason})."))),
    }
}

/// Follows a turn to its end. One that stops in the middle didn't work, whatever it said before.
async fn follow(response: reqwest::Response, opts: &RunOpts) -> Done<(String, String)> {
    let (mut stream, mut buffer, mut reply) = (response.bytes_stream(), Vec::new(), Reply::default());
    while let Some(chunk) = stream.next().await {
        buffer.extend_from_slice(&chunk.map_err(|error| Failure::new("cut_off", format!("The connection to NB Code broke: {error}")))?);
        // Split at line ends only: a letter can be in two chunks.
        while let Some(end) = buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = buffer.drain(..=end).collect();
            let event = line.strip_prefix(b"data:").and_then(|data| serde_json::from_slice::<Value>(data).ok());
            if let Some(event) = event {
                reply.take(&event, opts)?;
            }
        }
    }
    if opts.json {
        reply.pass_on(true);
    }
    match reply.ended {
        Some(ended) => ended.map(|reason| (reply.answer.trim().to_string(), reason)),
        None => Err(Failure::new("cut_off", "The turn ended before the agent was done. NB Code shows why in the thread.")),
    }
}

async fn status(args: &[String], base: &str) -> Done<i32> {
    if let Some(other) = args.iter().find(|arg| *arg != "--json") {
        return Err(Failure::usage(anyhow::anyhow!("`nb status` has no option {other}")));
    }
    say_json(&answer_of(client(&nb_home_dir()).get(format!("{base}/api/status")).timeout(READ_LIMIT)).await?);
    Ok(EXIT_OK)
}

async fn threads(args: &[String], base: &str) -> Done<i32> {
    let (mut wanted, mut query, mut limit) = (None, String::new(), usize::MAX);
    let mut words = Words(args.iter());
    while let Some(word) = words.0.next() {
        match word.as_str() {
            "--json" => {}
            "--project" | "-p" => wanted = Some(words.value(word).map_err(Failure::usage)?),
            "--query" | "-q" => query = words.value(word).map_err(Failure::usage)?.to_lowercase(),
            "--limit" | "-n" => {
                let number = words.value(word).map_err(Failure::usage)?;
                limit = number.parse().map_err(|_| Failure::usage(anyhow::anyhow!("--limit needs a number")))?;
            }
            other => return Err(Failure::usage(anyhow::anyhow!("`nb threads` has no option {other}"))),
        }
    }
    let client = client(&nb_home_dir());
    let projects = match &wanted {
        Some(wanted) => vec![find_project(&client, base, Some(wanted)).await?],
        None => {
            let mut all = answer_of(client.get(format!("{base}/api/projects")).timeout(READ_LIMIT)).await?;
            all["projects"].as_array_mut().map(std::mem::take).unwrap_or_default()
        }
    };
    let mut found = Vec::new();
    for project in &projects {
        let url = format!("{base}/api/projects/{}/threads", project["id"].as_str().unwrap_or_default());
        let mut of_project = answer_of(client.get(url).timeout(READ_LIMIT)).await?;
        let of_project = of_project["threads"].as_array_mut().map(std::mem::take).unwrap_or_default();
        found.extend(of_project.into_iter().filter(|thread| thread["title"].as_str().unwrap_or_default().to_lowercase().contains(&query)));
    }
    let total = found.len();
    found.truncate(limit);
    say_json(&json!({ "threads": found, "total": total }));
    Ok(EXIT_OK)
}

/// What isn't committed yet, new files included, as the app shows it.
async fn diff(args: &[String], base: &str) -> Done<i32> {
    let (mut wanted, mut in_json, mut stat) = (None, false, false);
    let mut words = Words(args.iter());
    while let Some(word) = words.0.next() {
        match word.as_str() {
            "--json" => in_json = true,
            "--stat" => stat = true,
            "--project" | "-p" => wanted = Some(words.value(word).map_err(Failure::usage)?),
            other => return Err(Failure::usage(anyhow::anyhow!("`nb diff` has no option {other}"))),
        }
    }
    let client = client(&nb_home_dir());
    let project = find_project(&client, base, wanted.as_deref()).await?;
    let url = format!("{base}/api/projects/{}/changes", project["id"].as_str().unwrap_or_default());
    let changes = answer_of(client.get(&url).timeout(READ_LIMIT)).await?;
    if let Some(problem) = changes["problem"].as_str() {
        return Err(Failure::new("no_changes_to_read", problem));
    }
    if in_json {
        say_json(&changes);
        return Ok(EXIT_OK);
    }
    let files = changes["files"].as_array().map_or(&[][..], Vec::as_slice);
    if stat {
        for file in files {
            let path = file["path"].as_str().unwrap_or_default();
            say(&format!("{:<2} +{} -{} {path}", file["status"].as_str().unwrap_or_default(), file["additions"], file["deletions"]));
        }
        return Ok(EXIT_OK);
    }
    // In parts, because the server reads only so many at once.
    for some in files.chunks(20) {
        let paths: Vec<&str> = some.iter().filter_map(|file| file["path"].as_str()).collect();
        let read = answer_of(client.post(format!("{url}/patches")).timeout(READ_LIMIT).json(&json!({ "paths": paths }))).await?;
        for path in paths {
            let patch = &read["patches"][path];
            say(&format!("--- a/{path}\n+++ b/{path}"));
            let hunks = patch["hunks"].as_array().into_iter().flatten().filter_map(|hunk| hunk["patch_text"].as_str());
            match patch["patch"].as_str().filter(|whole| !whole.is_empty()) {
                Some(whole) => say(whole),
                None => hunks.for_each(say),
            }
            if patch["truncated"] == true {
                eprintln!("{path} changed too much to show all of it.");
            }
        }
    }
    Ok(EXIT_OK)
}

async fn doctor(args: &[String], base: &str) -> Done<i32> {
    if let Some(other) = args.iter().find(|arg| *arg != "--json") {
        return Err(Failure::usage(anyhow::anyhow!("`nb doctor` has no option {other}")));
    }
    let client = client(&nb_home_dir());
    let asked = answer_of(client.get(format!("{base}/api/health/checks")).timeout(Duration::from_secs(40))).await;
    let runs = asked.is_ok();
    let checks = match asked {
        Ok(mut answer) => answer["checks"].take(),
        Err(refused) if refused.code == "key_refused" => return Err(refused),
        Err(_) => json!(crate::health::checks_json().await),
    };
    let ok = runs && checks.as_array().is_some_and(|checks| checks.iter().all(|check| check["state"] != "bad"));
    say_json(&json!({ "ok": ok, "running": runs, "checks": checks }));
    Ok(if ok { EXIT_OK } else { EXIT_FAIL })
}

/// Runs a command for scripts and returns its exit code. `None` for the others, which `nb_mcp` has.
pub async fn try_run(args: &[String], base: &str) -> Option<i32> {
    let (command, args) = args.split_first()?;
    let base = base.trim().trim_end_matches('/');
    let in_json = args.iter().any(|arg| arg == "--json");
    let done = match command.as_str() {
        "run" => return Some(run(args, base).await),
        "diff" => diff(args, base).await,
        "status" if in_json => status(args, base).await,
        "threads" if in_json => threads(args, base).await,
        "doctor" if in_json => doctor(args, base).await,
        _ => return None,
    };
    Some(done.unwrap_or_else(|failure| failure.tell(in_json)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::{get, post};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn words(line: &str) -> Vec<String> {
        line.split(' ').map(String::from).collect()
    }

    #[test]
    fn the_options_of_a_run() {
        let line =
            "--project shop --model m1 --provider p1 --worktree --json --timeout 45 --ephemeral --unsupervised -q fix tests -- --all";
        let opts = parse_run_args(&words(line)).unwrap();
        assert_eq!((opts.prompt.as_str(), opts.project.as_deref()), ("fix tests --all", Some("shop")));
        assert_eq!(Value::Object(opts.model), json!({ "model": "m1", "provider_id": "p1" }));
        assert!(opts.worktree && opts.json && opts.ephemeral && opts.unsupervised && opts.quiet);
        assert_eq!(opts.timeout, Duration::from_secs(45));
        for wrong in ["", "--timeout 0 hi", "--timeout soon hi", "--bogus hi", "hi --model", "--unsupervised hi"] {
            assert!(parse_run_args(&words(wrong)).is_err(), "{wrong}");
        }
    }

    #[tokio::test]
    async fn the_input_has_to_be_text_of_a_size_an_agent_can_read() {
        assert_eq!(read_prompt("fix it\n".as_bytes()).await.unwrap(), "fix it\n");
        let whole = std::io::repeat(b'a').take(INPUT_LIMIT);
        assert_eq!(read_prompt(whole).await.unwrap().len() as u64, INPUT_LIMIT);
        for (wrong, why) in [(vec![b' '; 3], "empty"), (vec![0xFF], "UTF-8"), (vec![b'a'; INPUT_LIMIT as usize + 1], "1 MB")] {
            let failure = read_prompt(std::io::Cursor::new(wrong)).await.unwrap_err();
            assert!(failure.exit == EXIT_USAGE && failure.message.contains(why), "{failure:?}");
        }
    }

    #[test]
    fn a_project_is_found_by_name_or_by_the_folder_around() {
        let root = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("cli")));
        let (outer, inner) = (root.join("outer"), root.join("outer/inner"));
        std::fs::create_dir_all(inner.join("src")).unwrap();
        let projects = [
            json!({ "id": "p1", "title": "Outer", "workspace_root": outer }),
            json!({ "id": "p2", "title": "In", "workspace_root": inner }),
        ];
        let found =
            |wanted: Option<&str>, here: &Path| match_project(&projects, wanted, here).map(|project| project["id"].as_str().unwrap());
        for wanted in ["p2", "in", "outer/inner", &inner.display().to_string()] {
            assert_eq!(found(Some(wanted), &root), Some("p2"), "{wanted}");
        }
        assert_eq!(found(None, &inner.join("src")), Some("p2"), "the closest one");
        assert_eq!(found(None, &outer), Some("p1"));
        assert_eq!(found(None, &root), None, "an agent must not start in a project nobody named");
        assert_eq!(found(Some("none"), &inner), None);
    }

    fn events(all: &[Value]) -> String {
        all.iter().map(|event| format!("data: {event}\n\n")).collect()
    }

    /// A server whose turn sends these chunks, and how often it was told to stop.
    async fn turn(chunks: Vec<Vec<u8>>, stays_open: bool) -> (String, Arc<AtomicUsize>) {
        let stops = Arc::new(AtomicUsize::new(0));
        let counted = stops.clone();
        let send = move || {
            let chunks = chunks.clone();
            async move {
                let body = async_stream::stream! {
                    for chunk in chunks {
                        yield Ok::<_, std::convert::Infallible>(chunk);
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    if stays_open {
                        std::future::pending::<()>().await;
                    }
                };
                ([(CONTENT_TYPE, "text/event-stream")], axum::body::Body::from_stream(body))
            }
        };
        let app = Router::new()
            .route(
                "/api/projects",
                get(|| async { axum::Json(json!({ "projects": [{ "id": "p1", "title": "App", "workspace_root": "/none" }] })) }),
            )
            .route("/api/projects/p1/threads", post(|| async { axum::Json(json!({ "thread": { "id": "t1" } })) }))
            .route("/api/projects/p1/changes", get(|| async { axum::Json(json!({ "files": [] })) }))
            .route("/api/threads/t1/message", post(send))
            .route(
                "/api/threads/t1/stop",
                post(move || async move {
                    counted.fetch_add(1, Ordering::SeqCst);
                    axum::Json(json!({}))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (url, stops)
    }

    async fn exit_of(all: &[Value]) -> i32 {
        let (url, _) = turn(vec![events(all).into_bytes()], false).await;
        try_run(&words("run --json --project p1 hi"), &url).await.unwrap()
    }

    #[tokio::test]
    async fn the_exit_code_says_how_a_run_went() {
        let (text, done) = (json!({ "type": "text_delta", "text": "Hi" }), json!({ "type": "done", "finish_reason": "stop" }));
        let error = json!({ "type": "error", "code": "x", "message": "no", "retryable": true });
        assert_eq!(exit_of(&[text.clone(), done.clone()]).await, EXIT_OK);
        assert_eq!(exit_of(&[error.clone(), text.clone(), done]).await, EXIT_OK, "another account took over");
        assert_eq!(exit_of(&[text.clone(), error]).await, EXIT_FAIL);
        assert_eq!(exit_of(&[text]).await, EXIT_FAIL, "cut off in the middle");
    }

    #[tokio::test]
    async fn only_an_agent_that_finished_ends_with_0() {
        for reason in ["stop", "end_turn", "stop_sequence", "eos"] {
            assert_eq!(exit_of(&[json!({ "type": "done", "finish_reason": reason })]).await, 0, "{reason}");
        }
        let early = ["refusal", "max_tokens", "length", "content_filter", "max_turn_requests", "doom_loop_halted", "tool_calls"];
        for reason in early.into_iter().chain(["awaiting_approval", "approval_required", "something_new", ""]) {
            assert_eq!(exit_of(&[json!({ "type": "done", "finish_reason": reason })]).await, 3, "{reason}");
        }
    }

    #[tokio::test]
    async fn a_run_that_can_not_start_fails() {
        let (url, _) = turn(vec![], false).await;
        assert_eq!(try_run(&words("run --json --project none hi"), &url).await, Some(EXIT_FAIL));
        assert_eq!(try_run(&words("run --json --bogus"), &url).await, Some(EXIT_USAGE));
        let nobody = "http://127.0.0.1:9";
        for command in ["run --json hi", "status --json", "threads --json", "diff --json", "doctor --json"] {
            assert_eq!(try_run(&words(command), nobody).await, Some(EXIT_FAIL), "{command}");
        }
        assert_eq!(try_run(&words("threads"), nobody).await, None);
    }

    #[tokio::test]
    async fn what_takes_too_long_is_stopped() {
        let (url, stops) = turn(vec![events(&[json!({ "type": "text_delta", "text": "Hm" })]).into_bytes()], true).await;
        assert_eq!(try_run(&words("run --json --project p1 --timeout 1 hi"), &url).await, Some(EXIT_TIMEOUT));
        assert_eq!(stops.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_letter_in_two_chunks_stays_whole_and_notes_leave_the_answer() {
        let all = [
            json!({ "type": "text_delta", "text": "I look first." }),
            json!({ "type": "note", "text": "I look first.", "thought": false }),
            json!({ "type": "tool_call", "id": "c1", "name": "read_file", "arguments": "{}" }),
            json!({ "type": "text_delta", "text": "Grün" }),
            json!({ "type": "done", "finish_reason": "stop" }),
        ];
        let bytes = events(&all).into_bytes();
        let middle = bytes.iter().position(|byte| *byte == 0xC3).unwrap() + 1;
        let (url, _) = turn(vec![bytes[..middle].to_vec(), bytes[middle..].to_vec()], false).await;
        let response = Client::new().post(format!("{url}/api/threads/t1/message")).send().await.unwrap();
        let opts = parse_run_args(&words("hi --quiet")).unwrap();
        assert_eq!(follow(response, &opts).await.unwrap(), ("Grün".into(), "stop".into()));
    }

    #[test]
    fn a_key_that_comes_in_pieces_is_held_until_it_is_whole() {
        let opts = parse_run_args(&words("hi --json")).unwrap();
        let mut reply = Reply::default();
        let mut held_after = |text: &str| {
            reply.take(&json!({ "type": "text_delta", "text": text }), &opts).unwrap();
            reply.held.clone()
        };
        assert_eq!(held_after("done\nkey sk-ant-12"), "key sk-ant-12");
        assert_eq!(held_after("34567890abcdef\n"), "");
        assert_eq!(held_after("-----BEGIN PRIVATE KEY-----\nabc\n"), "-----BEGIN PRIVATE KEY-----\nabc\n");
        assert_eq!(held_after("-----END PRIVATE KEY-----\n"), "");
    }
}
