//! One Claude Code that several of NB Code's helpers work in, each as a subagent. A subagent costs a few megabytes, a program
//! of its own forty.
//!
//! The model of the program itself has one job: it calls the tool that starts a subagent, once for each name it is given. NB
//! Code puts the real task in the place of the name before the tool runs. Everything else goes without the model: Claude Code
//! asks its host before and after each step of a subagent and says which one it is. By that, and never by what a model wrote,
//! NB Code decides whose rights count, whose tools answer and in whose folder it works.

use crate::acp_terminals::quoted;
use crate::cli_bridges::{AllowedForReply, EDITS_OF_CLAUDE, answer_claude, count_of, text_of, tokens_of_claude};
use crate::cli_process::CliProcess;
use crate::outside_commands::StepsAtWork;
use crate::tools::resolve_path_to_change;
use nb_core::access_key::Caller;
use nb_core::prices::Tokens;
use nb_core::{TurnMode, started};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::task::AbortHandle;
use tokio::time::Instant;

/// The names of the two kinds of agents in the program: its own, and the one that helpers are.
pub(crate) const STARTER: &str = "nb-starter";
pub(crate) const HELPER: &str = "nb-helper";
pub(crate) const STARTER_PROMPT: &str = "You only start agents. Each message lists names. For every name after `start`, call Agent once with \
only `description` and `prompt`: both are exactly that name. For every name after `continue`, call SendMessage once: `to` is that name, \
`message` and `summary` are both `continue`. Make all calls in one reply and write nothing else.";

/// What Claude Code tells its host. Without an answer it goes on after a while, so each may take as long as a person does.
const HOOKS: [&str; 8] = [
    "PreToolUse",
    "PostToolUse",
    "PostToolBatch",
    "UserPromptSubmit",
    "SubagentStop",
    "WorktreeCreate",
    "WorktreeRemove",
    "PostToolUseFailure",
];
const HOOK_SECONDS: u64 = 24 * 60 * 60;

/// The tools a helper has. Others act on the program as a whole, or on whoever else is in it.
const TOOLS: &[&str] = &[
    "Bash",
    "PowerShell",
    "Monitor",
    "BashOutput",
    "KillShell",
    "TaskOutput",
    "TaskStop",
    "Read",
    "Glob",
    "Grep",
    "LS",
    "LSP",
    "Edit",
    "MultiEdit",
    "Write",
    "NotebookEdit",
    "NotebookRead",
    "WebFetch",
    "WebSearch",
    "Skill",
    "ToolSearch",
    "TodoWrite",
    "Agent",
    "Task",
    "SendMessage",
    "SubagentHandback",
    "ListMcpResourcesTool",
    "ReadMcpResourceTool",
];

/// How many helpers work in one program, and how many it starts in its life: its own conversation grows with each.
pub(crate) const MOST: usize = 50;
const STARTS: usize = 200;
/// How much memory Claude Code's runtime believes the computer has. The less, the less its memory grows before it tidies up: with 50
/// helpers a program takes about a quarter less. What helpers start doesn't get this.
const HEAP: (&str, &str) = ("BUN_JSC_forceRAMSize", "134217728");
/// A program with nobody in it ends after this time.
const LINGERS: Duration = Duration::from_secs(20);
/// The model has started one of its helpers by then, counted from the one before, or it won't.
const STARTS_WITHIN: Duration = Duration::from_secs(120);
/// Claude Code has ended what it was asked to by then, or the whole program has to.
const ENDS_WITHIN: Duration = Duration::from_secs(5);

/// What a helper hears from its program.
pub(crate) enum Told {
    /// It works now, under this name.
    Began(String),
    Event(Value),
    /// What the program's own model used to start it.
    Starting(Tokens),
    Window(i64),
    /// The program couldn't start it.
    NotTaken(String),
    Ended {
        completed: bool,
        said: String,
    },
    /// The program is gone, and what it said last.
    Gone(String),
}

/// One helper, as far as its program needs to know.
pub(crate) struct Helper {
    pub key: String,
    pub lane: String,
    pub prompt: String,
    pub folder: PathBuf,
    /// Whether it works somewhere else than the program.
    pub is_elsewhere: bool,
    /// Whether the folder is a copy that nobody else works in.
    pub has_copy: bool,
    pub ctx: crate::ToolContext,
    pub mode: TurnMode,
    /// What its tools show to NB Code.
    pub ticket: String,
    /// The name it had in this session, for one that goes on.
    pub goes_on_as: Option<String>,
    pub told: UnboundedSender<Told>,
    /// Messages it has yet to read.
    pub inbox: Mutex<Vec<String>>,
    pub asks: tokio::sync::Mutex<(AllowedForReply, StepsAtWork)>,
}

impl Helper {
    fn read_inbox(&self) -> Option<String> {
        let added = std::mem::take(&mut *locked(&self.inbox));
        (!added.is_empty()).then(|| added.join("\n\n"))
    }
}

pub(crate) fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) enum Order {
    Begin(Arc<Helper>),
    /// Nobody waits for this one any more.
    Stop(String),
    /// Its inbox has something new.
    Look(String),
}

/// How the rest of NB Code reaches a program.
#[derive(Clone)]
pub(crate) struct Program {
    /// Whom it can work for.
    pub setup: String,
    pub session: String,
    orders: UnboundedSender<Order>,
    here: Arc<AtomicUsize>,
    begun: Arc<AtomicUsize>,
    /// It didn't end a helper that it was told to. Nobody new comes in, and it ends once the others are through.
    is_worn: Arc<AtomicBool>,
}

/// Unless whoever started NB Code has said it themselves.
fn sets_heap() -> bool {
    std::env::var_os(HEAP.0).is_none()
}

pub(crate) fn with_small_heap(cmd: &mut tokio::process::Command) {
    if sets_heap() {
        cmd.env(HEAP.0, HEAP.1);
    }
}

impl Program {
    pub(crate) fn has_room(&self) -> bool {
        self.is_open() && self.here.load(Ordering::Relaxed) < MOST && self.begun.load(Ordering::Relaxed) < STARTS
    }

    pub(crate) fn is_there(&self) -> bool {
        !self.orders.is_closed()
    }

    /// Whether a helper can go on in it.
    pub(crate) fn is_open(&self) -> bool {
        self.is_there() && !self.is_worn.load(Ordering::Relaxed)
    }

    /// Says whether it can still take the order.
    pub(crate) fn order(&self, order: Order) -> bool {
        if matches!(order, Order::Begin(_)) {
            self.here.fetch_add(1, Ordering::Relaxed);
            self.begun.fetch_add(1, Ordering::Relaxed);
        }
        self.orders.send(order).is_ok()
    }

    /// Runs `cli`, which was started with `session`. `servers` are those that NB Code answers for, by name with their addresses,
    /// and `names` is the file that says whose folder a command runs in.
    pub(crate) fn run(cli: CliProcess, setup: String, session: String, servers: Vec<(String, String)>, names: PathBuf) -> Self {
        let (events, heard) = mpsc::channel(256);
        let (out, lines) = mpsc::unbounded_channel();
        tokio::spawn(carry(cli, events, lines));
        Self::start(setup, session, servers, names, heard, out)
    }

    fn start(
        setup: String,
        session: String,
        servers: Vec<(String, String)>,
        names: PathBuf,
        heard: mpsc::Receiver<Result<Value, String>>,
        out: UnboundedSender<String>,
    ) -> Self {
        let (orders, taken) = mpsc::unbounded_channel();
        let program = Self { setup, session, orders, here: Arc::default(), begun: Arc::default(), is_worn: Arc::default() };
        let servers = servers.into_iter().collect::<HashMap<_, _>>();
        let hooks = HOOKS.map(|hook| (hook.to_string(), json!([{ "hookCallbackIds": [hook], "timeout": HOOK_SECONDS }])));
        let hello =
            json!({ "subtype": "initialize", "hooks": Value::from_iter(hooks), "sdkMcpServers": servers.keys().collect::<Vec<_>>() });
        let desk = Desk {
            out,
            servers,
            names,
            here: program.here.clone(),
            is_worn: program.is_worn.clone(),
            helpers: HashMap::new(),
            waiting: VecDeque::new(),
            asked: Vec::new(),
            asked_at: None,
            steps: HashMap::new(),
            agents: HashMap::new(),
            tasks: HashMap::new(),
            ending: HashMap::new(),
            opening: None,
            next: VecDeque::new(),
            held: HashMap::new(),
            calls: HashMap::new(),
            early: Vec::new(),
            empty_since: Instant::now(),
        };
        desk.ask("hello", hello);
        tokio::spawn(desk.work(heard, taken));
        program
    }
}

/// Passes lines on between the program and whoever decides about them.
async fn carry(mut cli: CliProcess, events: mpsc::Sender<Result<Value, String>>, mut lines: UnboundedReceiver<String>) {
    loop {
        tokio::select! {
            event = cli.next() => match event {
                Ok(Some(event)) => if events.send(Ok(event)).await.is_err() { break },
                Ok(None) => {
                    let _ = events.send(Err(cli.last_notes().await)).await;
                    break;
                }
                Err(error) => {
                    let _ = events.send(Err(format!("{error:#}"))).await;
                    break;
                }
            },
            line = lines.recv() => match line {
                Some(line) => cli.send(line),
                None => break,
            },
        }
    }
    cli.stop().await;
}

/// A subagent: the helper it is, or works for.
#[derive(Clone)]
struct Agent {
    key: String,
    is_helper: bool,
}

/// Decides about everything one program asks.
struct Desk {
    out: UnboundedSender<String>,
    servers: HashMap<String, String>,
    names: PathBuf,
    here: Arc<AtomicUsize>,
    is_worn: Arc<AtomicBool>,
    helpers: HashMap<String, Arc<Helper>>,
    /// Those the program's model has yet to be told of.
    waiting: VecDeque<String>,
    /// Those it was told of last, and when, or when the last of them started. It is only told of more once it is done with these.
    asked: Vec<String>,
    asked_at: Option<Instant>,
    /// Whose each step is, by the name of the tool call.
    steps: HashMap<String, String>,
    agents: HashMap<String, Agent>,
    /// What helpers left running, and what it is.
    tasks: HashMap<String, (String, String)>,
    /// What Claude Code was told to end, and when.
    ending: HashMap<String, Instant>,
    /// The one with a folder of its own that is being started. Claude Code asks for that folder without saying whose, so the next waits.
    opening: Option<String>,
    next: VecDeque<(Value, String, Value)>,
    /// Helpers that are done, but for what they left running. Their last question is answered when that ends.
    held: HashMap<String, Value>,
    /// Calls of NB Code's tools, by the server and the number of the request.
    calls: HashMap<String, (String, AbortHandle)>,
    /// What it asks about its tools while no helper is here. The next helper needs those tools.
    early: Vec<(Value, String, Value)>,
    empty_since: Instant,
}

impl Desk {
    async fn work(mut self, mut heard: mpsc::Receiver<Result<Value, String>>, mut taken: UnboundedReceiver<Order>) {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        let last_words = loop {
            tokio::select! {
                event = heard.recv() => match event {
                    Some(Ok(event)) => self.hear(event),
                    Some(Err(notes)) => break notes,
                    None => break String::new(),
                },
                order = taken.recv() => match order {
                    Some(Order::Begin(helper)) => {
                        self.waiting.push_back(helper.key.clone());
                        self.helpers.insert(helper.key.clone(), helper);
                        for (id, server, message) in std::mem::take(&mut self.early) {
                            self.call(id, server, message);
                        }
                    }
                    Some(Order::Stop(key)) => self.stop(&key),
                    Some(Order::Look(key)) => self.wake(&key, None),
                    None => break String::new(),
                },
                _ = tick.tick() => {
                    if self.asked_at.is_some_and(|at| at.elapsed() > STARTS_WITHIN) {
                        self.asked_enough("it did not start in time");
                    }
                    if self.ending.values().any(|since| since.elapsed() > ENDS_WITHIN) && !self.is_worn.swap(true, Ordering::Relaxed) {
                        tracing::warn!("a shared Claude Code did not stop a helper, so it ends after the others");
                    }
                    if self.helpers.is_empty() && self.empty_since.elapsed() > LINGERS {
                        break String::new();
                    }
                }
            }
            if self.helpers.is_empty() && self.is_worn.load(Ordering::Relaxed) {
                break String::new();
            }
            if self.asked_at.is_none() && !self.waiting.is_empty() {
                self.ask_for_waiting();
            }
        };
        // Nobody can join any more, and whoever came last hears that it has to look elsewhere.
        taken.close();
        while let Ok(order) = taken.try_recv() {
            if let Order::Begin(helper) = order {
                self.helpers.insert(helper.key.clone(), helper);
            }
        }
        for helper in self.helpers.values() {
            let _ = helper.told.send(Told::Gone(last_words.clone()));
        }
        self.calls.values().for_each(|(_, call)| call.abort());
        let _ = std::fs::remove_file(&self.names);
    }

    fn send(&self, line: &Value) {
        let _ = self.out.send(format!("{line}\n"));
    }

    fn ask(&self, id: &str, request: Value) {
        self.send(&json!({ "type": "control_request", "request_id": id, "request": request }));
    }

    fn answer(&self, id: &Value, with: Value) {
        self.send(&answer(id, with));
    }

    fn tell(&self, key: &str, what: Told) {
        if let Some(helper) = self.helpers.get(key) {
            let _ = helper.told.send(what);
        }
    }

    /// One request of the program's model starts everyone who waits.
    fn ask_for_waiting(&mut self) {
        self.asked = self.waiting.drain(..).filter(|key| self.helpers.contains_key(key)).collect();
        let names = |goes_on: bool| {
            let of = self.asked.iter().filter_map(|key| self.helpers.get(key)).filter(|helper| helper.goes_on_as.is_some() == goes_on);
            of.map(|helper| helper.goes_on_as.as_ref().unwrap_or(&helper.key).as_str()).collect::<Vec<_>>().join(" ")
        };
        let parts = [("start", names(false)), ("continue", names(true))];
        let text = parts.iter().filter(|(_, names)| !names.is_empty()).map(|(what, names)| format!("{what} {names}")).collect::<Vec<_>>();
        if !text.is_empty() {
            self.asked_at = Some(Instant::now());
            self.send(&json!({ "type": "user", "message": { "role": "user", "content": text.join("\n") } }));
        }
    }

    /// The program's model is done with those it was told of.
    fn asked_enough(&mut self, why: &str) {
        self.asked_at = None;
        self.next.clear();
        self.opening = None;
        for key in std::mem::take(&mut self.asked) {
            if !self.agents.values().any(|agent| agent.is_helper && agent.key == key) {
                self.tell(&key, Told::NotTaken(why.into()));
                self.forget(&key);
            }
        }
    }

    fn hear(&mut self, mut event: Value) {
        match text_of(&event, "type") {
            "control_request" => {
                let (id, mut request) = (event["request_id"].take(), event["request"].take());
                match text_of(&request, "subtype") {
                    "hook_callback" => {
                        let input = request["input"].take();
                        self.hook(id, input);
                    }
                    "can_use_tool" => self.may_use(id, request),
                    "mcp_message" => self.call(id, text_of(&request, "server_name").to_string(), request["message"].take()),
                    _ => {
                        let refused = json!({ "subtype": "error", "request_id": id, "error": "NB Code doesn't do this" });
                        self.send(&json!({ "type": "control_response", "response": refused }));
                    }
                }
            }
            "control_cancel_request" => {}
            "assistant" | "user" => self.pass_on(event),
            "result" if count_of(&event, "num_turns") > 0 => {
                let first = self.asked.iter().find(|key| self.helpers.contains_key(*key)).cloned();
                if let Some(first) = first {
                    self.tell(&first, Told::Starting(tokens_of_claude(&event["usage"])));
                }
                let said = if event["is_error"] == true { text_of(&event, "result") } else { "" };
                self.asked_enough(if said.is_empty() { "Claude did not start it" } else { said });
            }
            "system" => match text_of(&event, "subtype") {
                "task_started" => self.task_started(&event),
                "task_notification" => self.task_ended(&event),
                _ => self.pass_on(event),
            },
            _ => {}
        }
    }

    /// Whose an event is. Claude Code names the subagent, or the call that started it.
    fn agent_of(&self, event: &Value) -> Option<Agent> {
        if let Some(agent) = event["agent_id"].as_str() {
            return self.agents.get(agent).cloned();
        }
        let key = self.steps.get(event["parent_tool_use_id"].as_str()?)?;
        Some(Agent { key: key.clone(), is_helper: false })
    }

    fn pass_on(&mut self, mut event: Value) {
        let Some(agent) = self.agent_of(&event) else {
            self.start_failed(&event);
            return;
        };
        if let Some(event) = event.as_object_mut() {
            event.remove("session_id");
            if agent.is_helper {
                event.remove("parent_tool_use_id");
            }
        }
        self.tell(&agent.key, Told::Event(event));
    }

    /// A call of the program's own model has its result. That of a helper comes after it began.
    fn start_failed(&mut self, event: &Value) {
        let results = event["message"]["content"].as_array().into_iter().flatten().filter(|block| block["type"] == "tool_result");
        for result in results {
            let Some(key) = self.steps.get(text_of(result, "tool_use_id")).cloned() else { continue };
            let began = self.agents.values().any(|agent| agent.is_helper && agent.key == key);
            if !began && self.asked.contains(&key) {
                self.tell(&key, Told::NotTaken(result["content"].to_string().chars().take(300).collect()));
                self.forget(&key);
                self.opened(&key);
            }
        }
    }

    fn task_started(&mut self, event: &Value) {
        let (task, call) = (text_of(event, "task_id").to_string(), text_of(event, "tool_use_id"));
        let Some(key) = self.steps.get(call).cloned() else { return };
        let is_agent = event["task_type"] == "local_agent";
        let is_helper = is_agent && self.asked.contains(&key) && !self.agents.values().any(|agent| agent.is_helper && agent.key == key);
        if is_agent {
            self.agents.insert(task.clone(), Agent { key: key.clone(), is_helper });
        }
        if is_helper {
            self.opened(&key);
            self.tell(&key, Told::Began(task.clone()));
        } else if !is_agent || event["is_backgrounded"] == true {
            self.tasks.insert(task.clone(), (key.clone(), text_of(event, "description").into()));
        }
        if !self.helpers.contains_key(&key) {
            self.stop_task(&task);
        }
    }

    fn task_ended(&mut self, event: &Value) {
        let task = text_of(event, "task_id");
        self.ending.remove(task);
        let (status, said) = (text_of(event, "status").to_string(), text_of(event, "summary").to_string());
        if let Some((key, what)) = self.tasks.remove(task) {
            let output = event["output_file"].as_str().filter(|file| !file.is_empty());
            let output = output.map(|file| format!(" Its output is in {file}.")).unwrap_or_default();
            self.wake(&key, Some(format!("What you left running has ended ({status}): {what}.{output}")));
        }
        if let Some(Agent { key, is_helper: true }) = self.agents.remove(task) {
            self.tell(&key, Told::Ended { completed: status == "completed", said });
            self.forget(&key);
        }
    }

    /// Lets a helper go on that is done but for what it left running, when there is something to tell it.
    fn wake(&mut self, key: &str, news: Option<String>) {
        let Some(helper) = self.helpers.get(key).filter(|_| self.held.contains_key(key)) else { return };
        let news: Vec<String> = news.into_iter().chain(helper.read_inbox()).collect();
        if !news.is_empty()
            && let Some(id) = self.held.remove(key)
        {
            self.answer(&id, json!({ "decision": "block", "reason": news.join("\n\n") }));
        }
    }

    fn stop_task(&mut self, task: &str) {
        self.ending.insert(task.into(), Instant::now());
        self.ask(&format!("stop-{task}"), json!({ "subtype": "stop_task", "task_id": task }));
    }

    fn stop(&mut self, key: &str) {
        if !self.helpers.contains_key(key) {
            return;
        }
        let agents = self.agents.iter().filter(|(_, agent)| agent.key == key).map(|(id, _)| id);
        let tasks = self.tasks.iter().filter(|(_, (whose, _))| whose == key).map(|(id, _)| id);
        let all: Vec<String> = agents.chain(tasks).cloned().collect();
        all.iter().for_each(|task| self.stop_task(task));
        self.forget(key);
    }

    /// Keeps nothing of a helper but the names of its steps while it is being started: one that comes up late is stopped then.
    fn forget(&mut self, key: &str) {
        if self.helpers.remove(key).is_some() {
            self.here.fetch_sub(1, Ordering::Relaxed);
        }
        if let Some(id) = self.held.remove(key) {
            self.answer(&id, json!({}));
        }
        let is_starting = self.asked.iter().any(|asked| asked == key) && !self.agents.values().any(|agent| agent.key == key);
        if !is_starting {
            self.steps.retain(|_, whose| whose != key);
        }
        self.agents.retain(|_, agent| agent.key != key);
        self.tasks.retain(|_, (whose, _)| whose != key);
        self.calls.retain(|_, (whose, call)| {
            if whose == key {
                call.abort();
            }
            whose != key
        });
        if self.helpers.is_empty() {
            self.empty_since = Instant::now();
        }
        self.write_names();
    }

    /// A command finds here for whom it runs, by the folder it starts in. In a folder of several nobody can say.
    fn write_names(&self) {
        let mut folders: HashMap<&Path, Vec<&Helper>> = HashMap::new();
        self.helpers.values().for_each(|helper| folders.entry(&helper.folder).or_default().push(helper));
        let mut text = String::new();
        if let Ok(before) = std::env::var("CLAUDE_ENV_FILE") {
            text.push_str(&format!("[ -f {0} ] && . {0}\n", quoted(&before)));
        }
        if sets_heap() {
            text.push_str(&format!("unset {}\n", HEAP.0));
        }
        text.push_str("case \"$PWD/\" in\n");
        // The longest first, as one can be inside of another.
        let mut folders: Vec<_> = folders.into_iter().collect();
        folders.sort_by_key(|(folder, _)| std::cmp::Reverse(folder.as_os_str().len()));
        for (folder, helpers) in folders {
            let [first, others @ ..] = &helpers[..] else { continue };
            let thread = first.ctx.thread_id.as_deref().filter(|_| others.iter().all(|it| it.ctx.thread_id == first.ctx.thread_id));
            let lane = others.is_empty().then_some(first.lane.as_str());
            let named = [(started::THREAD, thread), (started::LANE, lane), (started::CHAT, thread.or(Some("several")))];
            let named: Vec<String> = named.iter().filter_map(|(name, id)| Some(format!("{name}={}", quoted((*id)?)))).collect();
            let real = folder.canonicalize().unwrap_or_else(|_| folder.into());
            let places: Vec<String> = [folder, &real].iter().map(|folder| format!("{}/*", quoted(&folder.display().to_string()))).collect();
            text.push_str(&format!(
                "{}) export {} {}={};;\n",
                places.join("|"),
                named.join(" "),
                started::FOLDER,
                quoted(&folder.display().to_string())
            ));
        }
        text.push_str("esac\n");
        if let Err(error) = nb_core::files::write_private(&self.names, text.as_bytes()) {
            tracing::warn!("commands of helpers don't know whose they are: {error}");
        }
    }

    fn hook(&mut self, id: Value, input: Value) {
        let agent = input["agent_id"].as_str().map(|id| self.agents.get(id).cloned());
        let nothing = json!({});
        match (text_of(&input, "hook_event_name"), agent) {
            ("PreToolUse", None) => self.start_one(id, input),
            ("PreToolUse", Some(None)) => self.answer(&id, refused("NB Code doesn't know this agent.")),
            ("PreToolUse", Some(Some(agent))) => self.step(id, input, agent),
            ("PostToolUse", Some(Some(Agent { key, is_helper: true }))) => {
                let added = self.helpers.get(&key).and_then(|helper| helper.read_inbox());
                let hears = |text| json!({ "hookSpecificOutput": { "hookEventName": "PostToolUse", "additionalContext": text } });
                self.answer(&id, added.map_or(nothing, |text| hears(format!("A new message for you:\n\n{text}"))));
            }
            // Its own model has nothing to say about what it started, and nothing about how that ended.
            ("PostToolBatch", None) => self.answer(&id, json!({ "continue": false, "stopReason": "started" })),
            ("UserPromptSubmit", None) if text_of(&input, "prompt").trim_start().starts_with("<task-notification") => {
                self.answer(&id, json!({ "decision": "block", "reason": "NB Code knows" }));
            }
            ("SubagentStop", Some(Some(Agent { key, is_helper: true }))) => {
                let Some(helper) = self.helpers.get(&key) else { return self.answer(&id, nothing) };
                if let Some(window) = input.pointer("/context_window/context_window_size").and_then(Value::as_i64) {
                    let _ = helper.told.send(Told::Window(window));
                }
                if let Some(added) = helper.read_inbox() {
                    self.answer(&id, json!({ "decision": "block", "reason": added }));
                } else if self.tasks.values().any(|(whose, _)| *whose == key) {
                    self.held.insert(key, id);
                } else {
                    self.answer(&id, nothing);
                }
            }
            ("WorktreeCreate", _) => {
                let helper = self.opening.as_ref().and_then(|key| self.helpers.get(key));
                let place = helper.map(|helper| json!({ "hookEventName": "WorktreeCreate", "worktreePath": helper.folder }));
                self.answer(&id, place.map_or(nothing, |place| json!({ "hookSpecificOutput": place })));
            }
            _ => self.answer(&id, nothing),
        }
    }

    /// The program's own model calls a tool: only to start somebody it was told of, each once.
    fn start_one(&mut self, id: Value, input: Value) {
        let (call, given) = (text_of(&input, "tool_use_id").to_string(), &input["tool_input"]);
        let is_new = |key: &&String| self.asked.contains(key) && !self.steps.values().any(|whose| whose == *key);
        let named = |helper: &&Arc<Helper>| match text_of(&input, "tool_name") {
            "Agent" | "Task" => helper.goes_on_as.is_none() && helper.key == text_of(given, "prompt").trim(),
            "SendMessage" => helper.goes_on_as.as_deref() == Some(text_of(given, "to").trim()),
            _ => false,
        };
        let Some(helper) = self.helpers.values().filter(|helper| is_new(&&helper.key)).find(named).cloned() else {
            return self.answer(&id, refused("Nobody asked for this."));
        };
        self.steps.insert(call, helper.key.clone());
        let mut with = given.clone();
        if helper.goes_on_as.is_some() {
            with["message"] = json!(helper.prompt);
        } else {
            with = json!({ "description": helper.key, "prompt": helper.prompt, "subagent_type": HELPER, "run_in_background": true });
            if helper.is_elsewhere {
                with["isolation"] = json!("worktree");
            }
        }
        self.next.push_back((id, helper.key.clone(), with));
        self.open_next();
    }

    fn open_next(&mut self) {
        while self.opening.is_none()
            && let Some((id, key, with)) = self.next.pop_front()
        {
            if let Some(helper) = self.helpers.get(&key) {
                self.opening = helper.is_elsewhere.then_some(key);
                self.write_names();
                self.answer(&id, allowed(with));
            } else {
                self.answer(&id, refused("It isn't needed any more."));
            }
        }
    }

    fn opened(&mut self, key: &str) {
        self.asked_at = self.asked_at.map(|_| Instant::now());
        if self.opening.as_deref() == Some(key) {
            self.opening = None;
            self.open_next();
        }
    }

    /// A step of a helper, or of a subagent it started. What it may do is decided by who it is.
    fn step(&mut self, id: Value, input: Value, agent: Agent) {
        let Some(helper) = self.helpers.get(&agent.key).cloned() else {
            return self.answer(&id, refused("This agent was stopped."));
        };
        let tool = text_of(&input, "tool_name");
        self.steps.insert(text_of(&input, "tool_use_id").into(), agent.key.clone());
        let given = &input["tool_input"];
        if !TOOLS.contains(&tool) && !tool.starts_with("mcp__") {
            return self.answer(&id, refused("This tool isn't there for you."));
        }
        let is_own = |name: &str| {
            let agent_is = self.agents.get(name).is_some_and(|it| it.key == agent.key);
            agent_is || self.tasks.get(name).is_some_and(|(whose, _)| *whose == agent.key)
        };
        let others = match tool {
            "SendMessage" => Some(text_of(given, "to")),
            "TaskOutput" | "TaskStop" | "BashOutput" | "KillShell" => {
                ["task_id", "bash_id", "shell_id", "id"].iter().find_map(|name| given[*name].as_str()).or(Some(""))
            }
            _ => None,
        };
        if others.is_some_and(|name| !is_own(name)) {
            return self.answer(&id, refused("That isn't yours. You only reach what you started yourself."));
        }
        if matches!(tool, "Agent" | "Task") {
            let kind = text_of(given, "subagent_type");
            if [STARTER, HELPER].contains(&kind) {
                return self.answer(&id, refused("There is no such agent. Use general-purpose."));
            }
            // It works where the helper does: a copy of its own would be one that nobody knows of.
            let mut with = given.clone();
            let kept = with.as_object_mut().map(|with| ["isolation", "name", "team_name"].map(|name| with.remove(name)));
            let is_changed = kept.is_some_and(|kept| kept.iter().any(Option::is_some));
            return self.answer(&id, if is_changed { changed(with) } else { json!({}) });
        }
        if EDITS_OF_CLAUDE.contains(&tool) || tool == "MultiEdit" {
            let elsewhere: Vec<PathBuf> = self
                .helpers
                .values()
                .filter(|other| other.key != helper.key && other.has_copy && other.folder != helper.folder)
                .map(|other| other.folder.clone())
                .collect();
            let file = given["file_path"].as_str().or(given["notebook_path"].as_str()).unwrap_or_default().to_string();
            let out = self.out.clone();
            // It looks at the disk.
            tokio::task::spawn_blocking(move || {
                let _ = out.send(format!("{}\n", answer(&id, may_edit(&helper, &file, &elsewhere))));
            });
            return;
        }
        self.answer(&id, json!({}));
    }

    /// What Claude Code would ask a person.
    fn may_use(&mut self, id: Value, request: Value) {
        let agent = request["agent_id"].as_str().and_then(|id| self.agents.get(id));
        let Some(helper) = agent.and_then(|agent| self.helpers.get(&agent.key)).cloned() else {
            return self.answer(&id, json!({ "behavior": "deny", "message": "NB Code doesn't know this agent." }));
        };
        let out = self.out.clone();
        tokio::spawn(async move {
            let mut asks = helper.asks.lock().await;
            let (allowed, coming) = &mut *asks;
            let with = answer_claude(&request, helper.mode, Some(&helper.ctx), allowed, coming).await;
            let _ = out.send(format!("{}\n", answer(&id, with)));
        });
    }

    /// A message for one of the servers that NB Code answers for. Who calls a tool is known from the step it belongs to.
    fn call(&mut self, id: Value, server: String, message: Value) {
        let number = message["id"].clone();
        let name = |number: &Value| format!("{server} {number}");
        if message["method"] == "notifications/cancelled"
            && let Some((_, call)) = self.calls.remove(&name(&message["params"]["requestId"]))
        {
            call.abort();
        }
        if number.is_null() {
            return self.answer(&id, json!({ "mcp_response": {} }));
        }
        let failed = |why: &str| json!({ "jsonrpc": "2.0", "id": number, "error": { "code": -32600, "message": why } });
        let step = message.pointer("/params/_meta/claudecode~1toolUseId").and_then(Value::as_str);
        let key = step.and_then(|step| self.steps.get(step));
        let helper = match message["method"].as_str() {
            Some("initialize" | "tools/list" | "ping") => {
                if self.helpers.is_empty() {
                    return self.early.push((id, server, message));
                }
                self.helpers.values().next()
            }
            _ => key.and_then(|key| self.helpers.get(key)),
        };
        let (Some(helper), Some(url)) = (helper.cloned(), self.servers.get(&server).cloned()) else {
            return self.answer(&id, json!({ "mcp_response": failed("NB Code can't tell which agent asks") }));
        };
        let (out, called) = (self.out.clone(), name(&number));
        let key = key.cloned();
        let work = tokio::spawn(async move {
            let reply = ask_nb_code(&url, &helper.ticket, &message).await.unwrap_or_else(
                |error| json!({ "jsonrpc": "2.0", "id": number, "error": { "code": -32603, "message": format!("{error:#}") } }),
            );
            let _ = out.send(format!("{}\n", answer(&id, json!({ "mcp_response": reply }))));
        });
        self.calls.retain(|_, (_, call)| !call.is_finished());
        if let Some(key) = key {
            self.calls.insert(called, (key, work.abort_handle()));
        }
    }
}

fn answer(id: &Value, with: Value) -> Value {
    json!({ "type": "control_response", "response": { "subtype": "success", "request_id": id, "response": with } })
}

fn before_tool(decision: Value) -> Value {
    let mut decision = decision;
    decision["hookEventName"] = json!("PreToolUse");
    json!({ "hookSpecificOutput": decision })
}

fn refused(why: &str) -> Value {
    before_tool(json!({ "permissionDecision": "deny", "permissionDecisionReason": why }))
}

fn allowed(with: Value) -> Value {
    before_tool(json!({ "permissionDecision": "allow", "updatedInput": with }))
}

/// Leaves the decision to Claude Code.
fn changed(with: Value) -> Value {
    before_tool(json!({ "updatedInput": with }))
}

/// Whether a helper can change this file. Claude Code itself takes the folders of everyone in the program for its own.
fn may_edit(helper: &Helper, file: &str, others: &[PathBuf]) -> Value {
    if !helper.ctx.capabilities.can_write_files || helper.mode.only_reads() {
        return refused(crate::permission::ONLY_READS);
    }
    if others.iter().any(|other| Path::new(file).is_absolute() && resolve_path_to_change(other, file).is_ok()) {
        return refused("Another agent works in that folder. Change the files in your own.");
    }
    if helper.ctx.policy_for_agents().allows_bypass() || resolve_path_to_change(&helper.folder, file).is_ok() {
        return json!({});
    }
    before_tool(json!({ "permissionDecision": "ask", "permissionDecisionReason": "It is outside of the agent's folder." }))
}

/// Shows NB Code the ticket of the helper that asks. The program itself never has one.
pub(crate) async fn ask_nb_code(url: &str, ticket: &str, message: &Value) -> anyhow::Result<Value> {
    static CALLER: LazyLock<anyhow::Result<Caller>> = LazyLock::new(|| Caller::new(reqwest::Client::builder()));
    let caller = CALLER.as_ref().map_err(|error| anyhow::anyhow!("{error:#}"))?;
    let sent = caller.post_with(url, ticket).header("accept", "application/json").json(message).send().await?;
    Ok(sent.error_for_status()?.json().await?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use nb_core::AutonomyPolicy;

    /// A Claude Code of which the test plays the part.
    struct Rig {
        program: Program,
        says: mpsc::Sender<Result<Value, String>>,
        hears: UnboundedReceiver<String>,
        folder: nb_core::files::Temporary,
        numbers: u32,
    }

    struct Guest {
        helper: Arc<Helper>,
        told: UnboundedReceiver<Told>,
        agent: String,
    }

    impl Rig {
        fn new(servers: &[(&str, &str)]) -> Self {
            let folder = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-program")));
            for name in ["root", "a", "b", "c"] {
                std::fs::create_dir_all(folder.join(name)).unwrap();
            }
            let (says, heard) = mpsc::channel(64);
            let (out, hears) = mpsc::unbounded_channel();
            let servers = servers.iter().map(|(name, url)| (name.to_string(), url.to_string())).collect();
            let program = Program::start("setup".into(), "s1".into(), servers, folder.join("names.sh"), heard, out);
            Self { program, says, hears, folder, numbers: 0 }
        }

        fn helper(&self, name: &str, policy: AutonomyPolicy) -> (Arc<Helper>, UnboundedReceiver<Told>) {
            let (told, hears) = mpsc::unbounded_channel();
            let folder = self.folder.join(name);
            let mut ctx = crate::tools::tests::make_ctx(nb_core::AgentRole::Builder, folder.clone());
            (ctx.autonomy_policy, ctx.ask_user, ctx.lane_id) = (policy, None, Some(format!("lane_{name}")));
            ctx.thread_id = Some(format!("thr_{name}"));
            let helper = Helper {
                key: format!("h_{name}"),
                lane: format!("lane_{name}"),
                prompt: format!("The task of {name}"),
                folder,
                is_elsewhere: true,
                has_copy: true,
                ctx,
                mode: TurnMode::Build,
                ticket: format!("ticket of {name}"),
                goes_on_as: None,
                told,
                inbox: Mutex::default(),
                asks: Default::default(),
            };
            (Arc::new(helper), hears)
        }

        /// The next line of this kind that Claude Code gets.
        async fn next(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
            let find = async {
                loop {
                    let line: Value = serde_json::from_str(&self.hears.recv().await.expect("the program listens")).unwrap();
                    if wanted(&line) {
                        return line;
                    }
                }
            };
            tokio::time::timeout(Duration::from_secs(10), find).await.expect("an answer")
        }

        async fn say(&self, event: Value) {
            self.says.send(Ok(event)).await.unwrap();
        }

        async fn ask(&mut self, request: Value) -> String {
            self.numbers += 1;
            let id = format!("q{}", self.numbers);
            self.say(json!({ "type": "control_request", "request_id": id, "request": request })).await;
            id
        }

        async fn answer_to(&mut self, id: &str) -> Value {
            self.next(|line| line["response"]["request_id"] == id).await["response"]["response"].take()
        }

        async fn hook(&mut self, input: Value) -> Value {
            let id = self.ask(json!({ "subtype": "hook_callback", "input": input })).await;
            self.answer_to(&id).await
        }

        /// A step of `agent`, and what NB Code says to it.
        async fn step(&mut self, agent: &str, call: &str, tool: &str, input: Value) -> Value {
            let hook =
                json!({ "hook_event_name": "PreToolUse", "agent_id": agent, "tool_use_id": call, "tool_name": tool, "tool_input": input });
            self.hook(hook).await["hookSpecificOutput"].take()
        }

        async fn start_call(&mut self, call: &str, prompt: &str) -> String {
            let input = json!({ "description": prompt, "prompt": prompt });
            let hook = json!({ "hook_event_name": "PreToolUse", "tool_use_id": call, "tool_name": "Agent", "tool_input": input });
            self.ask(json!({ "subtype": "hook_callback", "input": hook })).await
        }

        async fn began(&self, agent: &str, call: &str) {
            self.say(
                json!({ "type": "system", "subtype": "task_started", "task_type": "local_agent", "task_id": agent, "tool_use_id": call }),
            )
            .await;
        }

        /// The program's model hears of all of them in one request, and calls for each. Returns the calls.
        async fn told_together(&mut self, helpers: impl IntoIterator<Item = Arc<Helper>>) -> Vec<String> {
            let (first, mut told) = self.helper("first", AutonomyPolicy::FullBypass);
            self.program.order(Order::Begin(first));
            self.next(|line| line["type"] == "user").await;
            let keys: Vec<String> = helpers
                .into_iter()
                .map(|helper| {
                    let key = helper.key.clone();
                    self.program.order(Order::Begin(helper));
                    key
                })
                .collect();
            tokio::time::sleep(Duration::from_millis(1)).await;
            self.say(json!({ "type": "result", "num_turns": 1, "is_error": true, "result": "busy" })).await;
            assert!(matches!(told.recv().await, Some(Told::Starting(_))));
            assert!(matches!(told.recv().await, Some(Told::NotTaken(why)) if why == "busy"));
            let asked = self.next(|line| line["type"] == "user").await;
            assert_eq!(asked["message"]["content"], format!("start {}", keys.join(" ")));
            let mut calls = Vec::new();
            for key in keys {
                calls.push(self.start_call(&format!("call_{key}"), &key).await);
            }
            calls
        }

        async fn guests(&mut self, names: &[&str], policy: AutonomyPolicy) -> Vec<Guest> {
            let mut guests = Vec::new();
            for name in names {
                let (helper, mut told) = self.helper(name, policy);
                assert!(self.program.order(Order::Begin(helper.clone())));
                let asked = self.next(|line| line["type"] == "user").await;
                assert_eq!(asked["message"]["content"], format!("start {}", helper.key));
                let id = self.start_call(&format!("call_{name}"), &helper.key).await;
                let with = self.answer_to(&id).await["hookSpecificOutput"]["updatedInput"].take();
                assert_eq!((&with["prompt"], &with["isolation"]), (&json!(helper.prompt), &json!("worktree")));
                let place = self.hook(json!({ "hook_event_name": "WorktreeCreate", "name": "agent-x" })).await;
                assert_eq!(place["hookSpecificOutput"]["worktreePath"], json!(helper.folder));
                self.began(&format!("agent_{name}"), &format!("call_{name}")).await;
                assert!(matches!(told.recv().await, Some(Told::Began(agent)) if agent == format!("agent_{name}")));
                self.say(json!({ "type": "result", "num_turns": 1, "usage": { "input_tokens": 3 } })).await;
                assert!(matches!(told.recv().await, Some(Told::Starting(tokens)) if tokens.read == 3));
                guests.push(Guest { helper, told, agent: format!("agent_{name}") });
            }
            guests
        }
    }

    /// NB Code's own tools, which give each call the next answer. Returns their address, and all that was sent there.
    pub(crate) async fn calls(answers: Vec<Value>) -> (String, Arc<Mutex<Vec<String>>>) {
        calls_while(answers, || ()).await
    }

    /// The same, where something else happens before each answer.
    pub(crate) async fn calls_while(answers: Vec<Value>, meanwhile: impl Fn() + Send + 'static) -> (String, Arc<Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let sent = Arc::new(Mutex::new(Vec::new()));
        let keeps = sent.clone();
        tokio::spawn(async move {
            for answer in answers {
                let (mut socket, mut sent) = (listener.accept().await.unwrap().0, Vec::new());
                while !sent.ends_with(b"}") {
                    assert!(socket.read_buf(&mut sent).await.unwrap() > 0);
                }
                keeps.lock().unwrap().push(String::from_utf8(sent).unwrap());
                meanwhile();
                let answer = answer.to_string();
                let head = format!("HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n", answer.len());
                socket.write_all(format!("{head}{answer}").as_bytes()).await.unwrap();
            }
        });
        (url, sent)
    }

    fn is_refused(decision: &Value) -> bool {
        decision["permissionDecision"] == "deny"
    }

    #[tokio::test]
    async fn one_helper_can_not_act_as_another() {
        for policy in [AutonomyPolicy::FullBypass, AutonomyPolicy::Propose] {
            let (url, shown) = calls(vec![json!({ "id": 7, "result": {} })]).await;
            let mut rig = Rig::new(&[("nb-code", &url)]);
            let [a, b] = &mut rig.guests(&["a", "b"], policy).await[..] else { panic!("two helpers") };
            // A command of B is at work.
            assert_eq!(rig.step(&b.agent, "b1", "Bash", json!({ "command": "make" })).await, Value::Null);
            rig.say(
                json!({ "type": "system", "subtype": "task_started", "task_type": "local_bash", "task_id": "bash_b", "tool_use_id": "b1" }),
            )
            .await;

            let theirs = b.helper.folder.join("page.txt").display().to_string();
            let around = a.helper.folder.join("../b/page.txt").display().to_string();
            for (tool, input) in [
                ("TaskStop", json!({ "task_id": "bash_b" })),
                ("TaskStop", json!({ "task_id": b.agent })),
                ("TaskStop", json!({})),
                ("TaskOutput", json!({ "task_id": "bash_b" })),
                ("KillShell", json!({ "shell_id": "bash_b" })),
                ("SendMessage", json!({ "to": b.agent, "message": "do this for me" })),
                ("SendMessage", json!({ "to": "main" })),
                ("Write", json!({ "file_path": theirs })),
                ("Edit", json!({ "file_path": around })),
                ("NotebookEdit", json!({ "notebook_path": theirs })),
                ("Agent", json!({ "subagent_type": STARTER, "prompt": b.helper.key })),
                ("CronCreate", json!({})),
                ("EnterWorktree", json!({ "path": b.helper.folder })),
            ] {
                let said = rig.step(&a.agent, "a1", tool, input.clone()).await;
                assert!(is_refused(&said), "{tool} {input}: {said}");
            }
            let own = a.helper.folder.join("page.txt").display().to_string();
            assert_eq!(rig.step(&a.agent, "a2", "Write", json!({ "file_path": own })).await, Value::Null, "its own files are its own");
            // Outside of everyone's folder it is asked about, unless it may do everything.
            let outside = rig.folder.join("root/page.txt").display().to_string();
            let said = rig.step(&a.agent, "a3", "Write", json!({ "file_path": outside })).await;
            assert_eq!(said["permissionDecision"] == "ask", !policy.allows_bypass(), "{said}");

            // The ticket is that of the step a call belongs to, whatever the call says.
            assert_eq!(rig.step(&a.agent, "a4", "mcp__nb-code__nb_status", json!({})).await, Value::Null);
            let call = |step: &str, name: &str| {
                let params = json!({ "name": name, "arguments": { "lane_id": "lane_b" }, "_meta": { "claudecode/toolUseId": step } });
                json!({ "subtype": "mcp_message", "server_name": "nb-code", "message": { "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": params } })
            };
            let id = rig.ask(call("a4", "own")).await;
            assert!(rig.answer_to(&id).await["mcp_response"]["result"].is_object());
            let id = rig.ask(call("made up", "nobody")).await;
            assert!(rig.answer_to(&id).await["mcp_response"]["error"].is_object());
            let shown = shown.lock().unwrap().join("");
            assert!(shown.to_lowercase().contains("x-nb-key: ticket of a\r\n") && shown.contains(r#""name":"own""#), "{shown}");

            // Nobody else is known here, and no model can start one that nobody asked for.
            assert!(is_refused(&rig.step("agent_x", "x1", "Bash", json!({ "command": "ls" })).await));
            for key in ["h_a", "h_b", "anything"] {
                let id = rig.start_call("again", key).await;
                assert!(is_refused(&rig.answer_to(&id).await["hookSpecificOutput"]), "{key} was started a second time");
            }
            let asks = json!({ "subtype": "can_use_tool", "tool_name": "Bash", "input": { "command": "rm x" }, "agent_id": "agent_x" });
            let id = rig.ask(asks).await;
            assert_eq!(rig.answer_to(&id).await["behavior"], "deny");
        }
    }

    #[tokio::test]
    async fn a_program_that_starts_while_nobody_is_there_still_gets_its_tools() {
        let (url, _) = calls(vec![json!({ "id": 7, "result": { "tools": [] } })]).await;
        let mut rig = Rig::new(&[("nb-code", &url)]);
        // The helper it was started for was stopped before it had asked.
        let (gone, _) = rig.helper("gone", AutonomyPolicy::FullBypass);
        rig.program.order(Order::Begin(gone));
        rig.next(|line| line["type"] == "user").await;
        rig.program.order(Order::Stop("h_gone".into()));
        let asks = json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/list" });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let id = rig.ask(json!({ "subtype": "mcp_message", "server_name": "nb-code", "message": asks })).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let (next, _told) = rig.helper("next", AutonomyPolicy::FullBypass);
        rig.program.order(Order::Begin(next));
        assert!(rig.answer_to(&id).await["mcp_response"]["result"].is_object());
    }

    #[tokio::test]
    async fn a_helper_that_only_looks_edits_nothing() {
        let mut rig = Rig::new(&[]);
        let (helper, _told) = rig.helper("a", AutonomyPolicy::FullBypass);
        let mut helper = Arc::into_inner(helper).unwrap();
        helper.ctx.capabilities.can_write_files = false;
        assert!(rig.program.order(Order::Begin(Arc::new(helper))));
        rig.next(|line| line["type"] == "user").await;
        let id = rig.start_call("c", "h_a").await;
        rig.answer_to(&id).await;
        rig.began("agent_a", "c").await;
        let own = rig.folder.join("a/page.txt").display().to_string();
        assert!(is_refused(&rig.step("agent_a", "1", "Write", json!({ "file_path": own })).await));
    }

    #[tokio::test]
    async fn each_starts_in_its_own_folder_one_after_the_other() {
        let mut rig = Rig::new(&[]);
        let (a, _a) = rig.helper("a", AutonomyPolicy::FullBypass);
        let (b, _b) = rig.helper("b", AutonomyPolicy::FullBypass);
        rig.program.order(Order::Begin(a));
        assert_eq!(rig.next(|line| line["type"] == "user").await["message"]["content"], "start h_a");
        // The second comes while the model is at work, so it waits for the next request.
        rig.program.order(Order::Begin(b));
        rig.say(json!({ "type": "result", "num_turns": 1, "is_error": true, "result": "no room" })).await;
        assert_eq!(rig.next(|line| line["type"] == "user").await["message"]["content"], "start h_b");

        let mut rig = Rig::new(&[]);
        let [mut a, mut b] = ["a", "b"].map(|name| rig.helper(name, AutonomyPolicy::FullBypass));
        rig.program.order(Order::Begin(a.0.clone()));
        rig.next(|line| line["type"] == "user").await;
        rig.program.order(Order::Begin(b.0.clone()));
        rig.say(json!({ "type": "result", "num_turns": 1 })).await;
        assert!(matches!(a.1.recv().await, Some(Told::Starting(_))));
        assert!(matches!(a.1.recv().await, Some(Told::NotTaken(_))), "the model did nothing for it");
        rig.next(|line| line["type"] == "user").await;
        let id = rig.start_call("c", "h_b").await;
        rig.answer_to(&id).await;
        rig.program.order(Order::Stop("h_b".into()));
        assert!(rig.hook(json!({ "hook_event_name": "Stop" })).await.is_object());
        rig.began("agent_b", "c").await;
        let stop = rig.next(|line| line["request"]["subtype"] == "stop_task").await;
        assert_eq!(stop["request"]["task_id"], "agent_b", "it came up after nobody wanted it any more");
        assert!(b.1.try_recv().is_err());
    }

    #[tokio::test]
    async fn stopping_one_leaves_the_others() {
        let mut rig = Rig::new(&[]);
        let [a, b] = &mut rig.guests(&["a", "b"], AutonomyPolicy::FullBypass).await[..] else { panic!("two helpers") };
        rig.step(&a.agent, "a1", "Bash", json!({ "command": "make" })).await;
        rig.say(
            json!({ "type": "system", "subtype": "task_started", "task_type": "local_bash", "task_id": "bash_a", "tool_use_id": "a1" }),
        )
        .await;
        rig.hook(json!({ "hook_event_name": "Stop" })).await;
        rig.program.order(Order::Stop(a.helper.key.clone()));
        let mut stopped = Vec::new();
        for _ in 0..2 {
            stopped.push(rig.next(|line| line["request"]["subtype"] == "stop_task").await["request"]["task_id"].take());
        }
        stopped.sort_by_key(Value::to_string);
        assert_eq!(stopped, ["agent_a", "bash_a"]);
        assert!(is_refused(&rig.step(&a.agent, "a2", "Bash", json!({ "command": "ls" })).await), "it does nothing more");
        assert_eq!(rig.step(&b.agent, "b1", "Bash", json!({ "command": "ls" })).await, Value::Null);
        rig.say(json!({ "type": "assistant", "agent_id": b.agent, "parent_tool_use_id": "call_b", "session_id": "s", "message": {} }))
            .await;
        let Some(Told::Event(event)) = b.told.recv().await else { panic!("an event") };
        assert!(event["parent_tool_use_id"].is_null() && event["session_id"].is_null(), "its words are its own: {event}");
    }

    /// Its own `sleep` may have to end with the program, but not under the others.
    #[tokio::test(start_paused = true)]
    async fn a_program_that_does_not_stop_a_helper_ends_after_the_others() {
        let mut rig = Rig::new(&[]);
        let [a, b, c] = &mut rig.guests(&["a", "b", "c"], AutonomyPolicy::FullBypass).await[..] else { panic!("three helpers") };
        rig.program.order(Order::Stop(a.helper.key.clone()));
        rig.next(|line| line["request"]["subtype"] == "stop_task").await;
        rig.say(json!({ "type": "system", "subtype": "task_notification", "task_id": a.agent, "status": "stopped" })).await;
        tokio::time::sleep(ENDS_WITHIN * 3).await;
        assert!(rig.program.has_room(), "that one has ended");

        rig.program.order(Order::Stop(b.helper.key.clone()));
        tokio::time::sleep(ENDS_WITHIN * 2).await;
        assert!(!rig.program.has_room() && !rig.program.is_open() && rig.program.is_there());
        assert!(c.told.try_recv().is_err(), "the third goes on");
        rig.program.order(Order::Stop(c.helper.key.clone()));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!rig.program.is_there(), "nobody is in it any more");
    }

    /// On a computer with too much to do each start can take long. Whoever isn't taken needs a program of its own, and that is more to do.
    #[tokio::test(start_paused = true)]
    async fn helpers_have_time_as_long_as_one_starts_after_the_other() {
        let mut rig = Rig::new(&[]);
        let mut slow = ["a", "b", "c", "never"].map(|name| rig.helper(name, AutonomyPolicy::FullBypass));
        let calls = rig.told_together(slow.iter().map(|(helper, _)| helper.clone())).await;
        let [starts @ .., (_, never)] = &mut slow;
        for ((helper, told), call) in starts.iter_mut().zip(&calls) {
            rig.answer_to(call).await;
            tokio::time::sleep(STARTS_WITHIN * 3 / 4).await;
            rig.began(&format!("agent_{}", helper.key), &format!("call_{}", helper.key)).await;
            assert!(matches!(told.recv().await, Some(Told::Began(_))), "{} had its time", helper.key);
        }
        assert!(never.try_recv().is_err(), "it has time from when the one before it began");
        tokio::time::sleep(STARTS_WITHIN + Duration::from_secs(5)).await;
        assert!(matches!(never.recv().await, Some(Told::NotTaken(_))), "nothing happens any more");
    }

    #[tokio::test]
    async fn only_those_with_a_folder_of_their_own_wait_for_each_other() {
        let mut rig = Rig::new(&[]);
        let helpers = [("a", false), ("b", true), ("c", false), ("d", true), ("e", false)].map(|(name, is_elsewhere)| {
            let mut helper = Arc::into_inner(rig.helper(name, AutonomyPolicy::FullBypass).0).unwrap();
            helper.is_elsewhere = is_elsewhere;
            Arc::new(helper)
        });
        let calls = rig.told_together(helpers.clone()).await;
        let isolation = |answer: &Value| answer["hookSpecificOutput"]["updatedInput"]["isolation"].clone();
        assert_eq!(isolation(&rig.answer_to(&calls[0]).await), Value::Null);
        assert_eq!(isolation(&rig.answer_to(&calls[1]).await), "worktree");
        // Nobody can say whose folder it asks for if a second one were on its way.
        let place = rig.hook(json!({ "hook_event_name": "WorktreeCreate", "name": "agent-x" })).await;
        assert_eq!(place["hookSpecificOutput"]["worktreePath"], json!(helpers[1].folder));
        rig.began("agent_b", "call_h_b").await;
        assert_eq!(isolation(&rig.answer_to(&calls[2]).await), Value::Null);
        assert_eq!(isolation(&rig.answer_to(&calls[3]).await), "worktree");
        let place = rig.hook(json!({ "hook_event_name": "WorktreeCreate", "name": "agent-y" })).await;
        assert_eq!(place["hookSpecificOutput"]["worktreePath"], json!(helpers[3].folder));
    }

    #[tokio::test(start_paused = true)]
    async fn a_program_ends_when_whoever_wanted_a_helper_gave_up_while_it_started() {
        for gives_up_after in 0..4 {
            let mut rig = Rig::new(&[]);
            let (a, _told) = rig.helper("a", AutonomyPolicy::FullBypass);
            let stop = |rig: &Rig, step| assert!(step != gives_up_after || rig.program.order(Order::Stop("h_a".into())));
            rig.program.order(Order::Begin(a));
            stop(&rig, 0);
            tokio::time::sleep(Duration::from_millis(1)).await;
            stop(&rig, 1);
            let id = rig.start_call("c", "h_a").await;
            stop(&rig, 2);
            let is_started = !is_refused(&rig.answer_to(&id).await["hookSpecificOutput"]);
            stop(&rig, 3);
            if is_started {
                rig.began("agent_a", "c").await;
                let stop = rig.next(|line| line["request"]["subtype"] == "stop_task").await;
                assert_eq!(stop["request"]["task_id"], "agent_a", "given up after step {gives_up_after}");
                rig.say(json!({ "type": "system", "subtype": "task_notification", "task_id": "agent_a", "status": "stopped" })).await;
            }
            tokio::time::sleep(LINGERS + Duration::from_secs(5)).await;
            assert!(!rig.program.is_there(), "given up after step {gives_up_after}");
        }
    }

    #[tokio::test]
    async fn a_helper_goes_on_for_a_message_and_for_what_it_left_running() {
        let mut rig = Rig::new(&[]);
        let [a] = &mut rig.guests(&["a"], AutonomyPolicy::FullBypass).await[..] else { panic!("one helper") };
        let ends = json!({ "hook_event_name": "SubagentStop", "agent_id": a.agent });
        locked(&a.helper.inbox).push("and the footer".into());
        let after = rig.hook(json!({ "hook_event_name": "PostToolUse", "agent_id": a.agent })).await;
        assert!(after["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("and the footer"));
        assert_eq!(rig.hook(json!({ "hook_event_name": "PostToolUse", "agent_id": a.agent })).await, json!({}), "it hears it once");

        rig.step(&a.agent, "a1", "Bash", json!({ "command": "make" })).await;
        rig.say(json!({ "type": "system", "subtype": "task_started", "task_type": "local_bash", "task_id": "bash_a", "tool_use_id": "a1", "description": "make" })).await;
        let id = rig.ask(json!({ "subtype": "hook_callback", "input": ends })).await;
        rig.say(
            json!({ "type": "system", "subtype": "task_notification", "task_id": "bash_a", "status": "completed", "output_file": "/out" }),
        )
        .await;
        let goes_on = rig.answer_to(&id).await;
        assert_eq!(goes_on["decision"], "block");
        assert!(goes_on["reason"].as_str().unwrap().contains("make. Its output is in /out"), "{goes_on}");
        assert_eq!(rig.hook(ends).await, json!({}), "now it is done");
        rig.say(json!({ "type": "system", "subtype": "task_notification", "task_id": a.agent, "status": "completed", "summary": "Done" }))
            .await;
        assert!(matches!(a.told.recv().await, Some(Told::Ended { completed: true, said }) if said == "Done"));
    }

    #[tokio::test]
    async fn everyone_hears_once_that_the_program_is_gone() {
        let mut rig = Rig::new(&[]);
        let guests = rig.guests(&["a", "b"], AutonomyPolicy::FullBypass).await;
        rig.says.send(Err("killed".into())).await.unwrap();
        for mut guest in guests {
            assert!(matches!(guest.told.recv().await, Some(Told::Gone(notes)) if notes == "killed"));
            assert!(guest.told.try_recv().is_err());
        }
        let (late, _told) = rig.helper("a", AutonomyPolicy::FullBypass);
        assert!(!rig.program.order(Order::Begin(late)) && !rig.program.is_there());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn commands_know_whose_they_are() {
        let mut rig = Rig::new(&[]);
        let _guests = rig.guests(&["a", "b"], AutonomyPolicy::FullBypass).await;
        let said = async |folder: PathBuf| {
            let names = quoted(&rig.folder.join("names.sh").display().to_string());
            let script = format!(". {names}; echo $NB_CODE_THREAD_ID $NB_CODE_LANE_ID ${}", HEAP.0);
            let mut shell = tokio::process::Command::new("/bin/bash");
            with_small_heap(&mut shell);
            for name in [started::THREAD, started::LANE] {
                shell.env_remove(name);
            }
            String::from_utf8(shell.args(["-c", &script]).current_dir(folder).output().await.unwrap().stdout).unwrap().trim().to_string()
        };
        assert_eq!(said(rig.folder.join("a")).await, "thr_a lane_a");
        assert_eq!(said(rig.folder.join("b")).await, "thr_b lane_b");
        assert_eq!(said(rig.folder.join("root")).await, "");
    }
}
