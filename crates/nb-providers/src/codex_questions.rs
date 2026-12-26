//! Answers what Codex asks during a reply: whether it may do something, and its own questions for the user.

use crate::cli_bridges::{LOOKING_TOOLS, TOOLS_THAT_ASK, asks_by_itself, text_of};
use crate::cli_status::texts;
use crate::codex_server::CodexServer;
use crate::outside_commands::{brings_new_files, copies_run_later, outside_copies_run};
use crate::permission::{self, Permission};
use crate::shell_policy::{approval_reason, is_covered, reason_anywhere};
use crate::tools::resolve_path_to_change;
use crate::{AskUserFn, ToolContext};
use nb_core::TurnMode;
use nb_core::outside::AtWork;
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::pin::Pin;

const SKIP: &str = "Skip";

/// What the user already allowed for the rest of the reply. NB Code remembers it, because Codex would save
/// some of it for every project, and other agents mean everything by it.
#[derive(Default)]
pub(crate) struct Allowed {
    /// How allowed commands start, and whether they may go beyond the sandbox.
    starts: Vec<(Vec<String>, bool)>,
    /// Commands allowed word for word.
    commands: HashSet<(String, bool)>,
    /// Any file in the project.
    project_files: bool,
    /// Files elsewhere, hosts, connector tools and folders, as the question named them.
    others: HashSet<String>,
}

/// What a permission is about, so that the same thing isn't asked twice.
#[derive(Clone)]
pub(crate) enum About {
    Command { step: String, text: String, start: Option<Vec<String>>, beyond: bool },
    ProjectFiles,
    Other(String),
}

impl About {
    /// Files that are really in the project count as one. A link or `..` can lead out of it, and Git starts
    /// programs that are named in its own folder.
    pub(crate) fn files(folder: &Path, paths: Vec<&str>) -> Self {
        let inside = !paths.is_empty() && paths.iter().all(|path| resolve_path_to_change(folder, path).is_ok());
        if inside { Self::ProjectFiles } else { Self::Other(format!("files {paths:?}")) }
    }
}

impl Allowed {
    pub(crate) fn covers(&self, about: &About, folder: &Path) -> bool {
        match about {
            About::Command { text, beyond, .. } => {
                let fits = |allowed_beyond: bool| allowed_beyond || !beyond;
                let starts: Vec<_> = self.starts.iter().filter(|(_, b)| fits(*b)).map(|(start, _)| start.clone()).collect();
                self.commands.iter().any(|(allowed, b)| allowed == text && fits(*b))
                    || (!starts.is_empty() && is_covered(text, folder, &starts, *beyond))
            }
            About::ProjectFiles => self.project_files,
            About::Other(name) => self.others.contains(name),
        }
    }

    pub(crate) fn add(&mut self, about: About) {
        match about {
            About::Command { text, start, beyond, .. } => {
                self.commands.insert((text, beyond));
                self.starts.extend(start.map(|start| (start, beyond)));
            }
            About::ProjectFiles => self.project_files = true,
            About::Other(name) => {
                self.others.insert(name);
            }
        }
    }
}

/// One thing to fill in for Codex.
struct Blank {
    id: String,
    text: String,
    options: Vec<String>,
    kind: String,
}

enum Ask {
    /// `always` asks even in a project that allows everything.
    Permission { wants_to: String, about: About, yes: Value, no: Value, always: bool },
    /// The command can run files that came from outside.
    Copies { wants_to: String, step: String, command: String, copies: BTreeSet<PathBuf> },
    /// The agent works with a stranger's files and wants to use a connected service.
    Service { tool: String, given: Value, yes: Value, no: Value },
    /// The thread changes nothing. Holds why the command stays undone.
    Refused(String),
    /// `answered` puts the answers into the words of the request.
    Blanks { blanks: Vec<Blank>, answered: fn(&[Blank], Vec<String>) -> Value, no_answer: Value },
}

struct Question {
    /// The request to answer. `None` for a question in a message: its answer is a message as well.
    request: Option<Value>,
    ask: Ask,
}

enum Said {
    Permission(Permission),
    Blanks(Option<Vec<String>>),
}

/// What to do now that a question is settled.
pub(crate) enum Settled {
    Answer {
        request: Value,
        answer: Value,
        words: Option<String>,
        /// The step this lets through, when it brings in files of others.
        coming: Option<(String, Vec<AtWork>)>,
    },
    /// Give Codex this as the user's next message.
    Tell(String),
    Nothing,
}

type Asking<'a> = Pin<Box<dyn Future<Output = Said> + Send + 'a>>;

/// Puts Codex's questions to the user one at a time, because a chat shows one.
pub(crate) struct CodexQuestions<'a> {
    ctx: Option<&'a ToolContext>,
    folder: PathBuf,
    /// The thread is set to change nothing.
    only_reads: bool,
    allowed: Allowed,
    /// Commands the user allowed, by step, so that running one again outside the sandbox isn't a second question.
    allowed_steps: HashSet<(String, String)>,
    waiting: VecDeque<Question>,
    open: Option<(Question, Asking<'a>)>,
}

impl<'a> CodexQuestions<'a> {
    pub(crate) fn new(ctx: Option<&'a ToolContext>, folder: &str, mode: TurnMode) -> Self {
        Self {
            ctx,
            folder: folder.into(),
            only_reads: mode.only_reads(),
            allowed: Allowed::default(),
            allowed_steps: HashSet::new(),
            waiting: VecDeque::new(),
            open: None,
        }
    }

    /// Whether the user still has something to answer.
    pub(crate) fn any_open(&self) -> bool {
        self.open.is_some() || !self.waiting.is_empty()
    }

    /// Takes a request from Codex. `changed` lists the files of a step that changes some, with their patches.
    pub(crate) fn take(&mut self, server: &mut CodexServer, message: &Value, changed: &[(String, String)]) {
        let (request, method, params) = (&message["id"], text_of(message, "method"), &message["params"]);
        // One of that name on another computer is not held to what this chat may do.
        let own = text_of(params, "serverName") == "nb_code" && self.ctx.is_none_or(|ctx| ctx.away.is_none());
        let with_strangers_files = self.ctx.is_some_and(|ctx| ctx.has_strangers_files());
        let is_free = self.ctx.is_some_and(|ctx| ctx.live_autonomy_policy().allows_bypass());
        let ask = match method {
            "item/commandExecution/requestApproval" => {
                let step = text_of(params, "itemId");
                // It asks once more for a step that its sandbox has stopped.
                server.coming.remove(step);
                match self.about_command(params) {
                    Some(ask) => ask,
                    None => {
                        let coming = permission::heed_command(self.ctx, &plain_command(text_of(params, "command")), &self.folder);
                        server.coming.insert(step.into(), coming);
                        return server.answer(request, json!({ "decision": "accept" }));
                    }
                }
            }
            "item/fileChange/requestApproval" => match self.about_files(changed, text_of(params, "reason")) {
                // There it asks for changes that are allowed elsewhere.
                Ask::Permission { about: About::ProjectFiles, yes, .. } if self.changes_strangers_files() => {
                    return server.answer(request, yes);
                }
                ask => ask,
            },
            "item/permissions/requestApproval" => about_access(params),
            "item/tool/requestUserInput" => about_questions(params),
            "mcpServer/elicitation/request" => match about_connector(params, own, self.only_reads) {
                Ok(Ask::Permission { about: About::Other(tool), yes, no, .. }) if !own && with_strangers_files => {
                    let given = params["_meta"]["tool_params"].clone();
                    Ask::Service { tool, given, yes, no }
                }
                // Those hold themselves to what this chat may do.
                Ok(Ask::Permission { yes, .. }) if own && with_strangers_files && is_free => return server.answer(request, yes),
                Ok(ask) => ask,
                Err(answer) => return server.answer(request, answer),
            },
            _ => return server.turn_down(request, method),
        };
        self.waiting.push_back(Question { request: Some(request.clone()), ask });
    }

    /// Takes the questions Codex put in a message. It works on meanwhile, and the answer is a message too.
    pub(crate) fn take_message(&mut self, questions: &Value) {
        let blanks = questions.as_array().into_iter().flatten().map(|question| Blank {
            id: String::new(),
            text: text_of(question, "title").into(),
            options: texts(&question["options"]),
            kind: String::new(),
        });
        let answered = |blanks: &[Blank], answers: Vec<String>| match &answers[..] {
            [only] => json!(only),
            _ => blanks
                .iter()
                .zip(&answers)
                .map(|(blank, answer)| format!("{}\n{answer}", blank.text))
                .collect::<Vec<_>>()
                .join("\n\n")
                .into(),
        };
        let ask = Ask::Blanks { blanks: blanks.collect(), answered, no_answer: Value::Null };
        self.waiting.push_back(Question { request: None, ask });
    }

    /// Drops the questions of a finished turn. Those Codex put in a message can still be answered.
    pub(crate) fn turn_ended(&mut self) {
        self.waiting.retain(|question| question.request.is_none());
        if self.open.as_ref().is_some_and(|(question, _)| question.request.is_some()) {
            self.open = None;
        }
    }

    /// Drops a question Codex no longer waits for.
    pub(crate) fn withdraw(&mut self, request: &Value) {
        self.waiting.retain(|question| question.request.as_ref() != Some(request));
        if self.open.as_ref().is_some_and(|(question, _)| question.request.as_ref() == Some(request)) {
            self.open = None;
        }
    }

    /// Waits until the user settles a question, for ever when there is none. Giving up on it early loses nothing.
    pub(crate) async fn settled(&mut self) -> Settled {
        let said = loop {
            if let Some((_, asking)) = &mut self.open {
                break asking.await;
            }
            let Some(question) = self.waiting.pop_front() else {
                std::future::pending::<()>().await;
                continue;
            };
            // An answer since then may have settled this one too.
            if let Ask::Permission { about, .. } = &question.ask
                && self.allowed.covers(about, &self.folder)
            {
                self.open = Some((question, Box::pin(std::future::ready(Said::Permission(Permission::Once)))));
                continue;
            }
            let asking = put(&question.ask, self.ctx);
            self.open = Some((question, asking));
        };
        let Some((question, _)) = self.open.take() else { return Settled::Nothing };
        let mut coming = None;
        let (answer, words) = match (question.ask, said) {
            (Ask::Permission { about, yes, no, .. }, Said::Permission(permission)) => {
                let words = permission.words().map(String::from);
                if let About::Command { step, text, .. } = &about
                    && !matches!(permission, Permission::Denied(_))
                {
                    self.allowed_steps.insert((step.clone(), text.clone()));
                    coming = Some((step.clone(), permission::heed_command(self.ctx, text, &self.folder)));
                }
                match permission {
                    Permission::Denied(_) => (no, words),
                    Permission::Once => (yes, None),
                    Permission::Reply => {
                        self.allowed.add(about);
                        (yes, None)
                    }
                }
            }
            (Ask::Copies { .. } | Ask::Refused(_), Said::Permission(Permission::Denied(why))) => {
                (json!({ "decision": "decline" }), Some(why))
            }
            (Ask::Copies { step, command, .. }, _) => {
                coming = Some((step, permission::heed_command(self.ctx, &command, &self.folder)));
                (json!({ "decision": "accept" }), None)
            }
            (Ask::Refused(_), _) => (json!({ "decision": "decline" }), None),
            (Ask::Service { no, .. }, Said::Permission(Permission::Denied(why))) => (no, Some(why)),
            (Ask::Service { yes, .. }, _) => (yes, None),
            (Ask::Blanks { blanks, answered, .. }, Said::Blanks(Some(answers))) => (answered(&blanks, answers), None),
            (Ask::Blanks { no_answer, .. }, _) => (no_answer, None),
            (Ask::Permission { no, .. }, _) => (no, None),
        };
        match (question.request, answer) {
            (Some(request), answer) => Settled::Answer { request, answer, words, coming },
            (None, Value::String(answer)) => Settled::Tell(answer),
            (None, _) => Settled::Nothing,
        }
    }

    /// `None` when the command may just run.
    fn about_command(&self, params: &Value) -> Option<Ask> {
        let command = plain_command(text_of(params, "command"));
        let step = text_of(params, "itemId").to_string();
        let host = text_of(&params["networkApprovalContext"], "host");
        let typed = params["kind"] == "writeStdin";
        let reason = text_of(params, "reason");
        let beyond = !reason.is_empty() || !host.is_empty() || params["additionalPermissions"].is_object();
        let again = self.allowed_steps.contains(&(step.clone(), command.clone()));
        // One that waits can bring in files before this runs.
        let brings = |question: &Question| match &question.ask {
            Ask::Copies { command, .. } | Ask::Permission { about: About::Command { text: command, .. }, .. } => brings_new_files(command),
            _ => false,
        };
        let mut waiting = self.open.iter().map(|(open, _)| open).chain(&self.waiting);
        let mut copies = match waiting.any(brings) {
            true => copies_run_later(&command, &self.folder),
            false => outside_copies_run(&command, &self.folder),
        };
        if let Some(cwd) = params["cwd"].as_str() {
            copies.extend(outside_copies_run(&command, &self.folder.join(cwd)));
        }
        // Somewhere else a stranger's files are no danger to this computer. Where they need a yes, it came before the reply.
        let is_here = self.ctx.is_none_or(|ctx| ctx.away.is_none());
        if !is_here {
            copies.clear();
        }
        // There it asks for commands that its sandbox is enough for elsewhere.
        let ask_why = if is_here { approval_reason } else { reason_anywhere };
        let why = ask_why(&command, &self.folder, self.changes_strangers_files());
        if self.only_reads && (why.is_some() || !copies.is_empty()) {
            return Some(Ask::Refused(if copies.is_empty() {
                permission::ONLY_READS.into()
            } else {
                permission::only_reads_copies(&copies)
            }));
        }
        let harmless = !beyond && why.is_none();
        if copies.is_empty() && !typed && host.is_empty() && (again || harmless) {
            return None;
        }
        let wants_to = if !host.is_empty() && command.is_empty() {
            format!("connect to {host}")
        } else if !host.is_empty() {
            format!("connect to {host} and run this command:\n\n{command}")
        } else if typed {
            format!("type this into a running command:\n\n{command}")
        } else if beyond {
            format!("go beyond its limits{} and run this command:\n\n{command}", because(reason))
        } else {
            format!("run this command:\n\n{command}")
        };
        if !copies.is_empty() {
            return Some(Ask::Copies { wants_to, step, command, copies });
        }
        let about = if host.is_empty() {
            // For a line with several commands Codex names only the first, so each one is checked later on.
            let start = Some(texts(&params["proposedExecpolicyAmendment"]));
            let start = start.filter(|start| !typed && start.first().is_some_and(|program| !program.contains(std::path::is_separator)));
            About::Command { step, text: command, start, beyond }
        } else {
            About::Other(format!("host {host}"))
        };
        Some(Ask::Permission { wants_to, about, yes: json!({ "decision": "accept" }), no: json!({ "decision": "decline" }), always: false })
    }

    /// Whether it may change files without a question in a copy where it asks for everything.
    fn changes_strangers_files(&self) -> bool {
        !self.only_reads
            && self
                .ctx
                .is_some_and(|c| c.is_in_strangers_copy() && (c.ask_user.is_none() || c.live_autonomy_policy().allows_mutating_shell()))
    }

    fn about_files(&self, changed: &[(String, String)], reason: &str) -> Ask {
        let short = |path: &str| Path::new(path).strip_prefix(&self.folder).unwrap_or(Path::new(path)).display().to_string();
        let share = SHOWN_LINES / changed.len().clamp(1, SHOWN_FILES);
        let what = match changed {
            [] => "files".into(),
            [(path, _)] => short(path),
            _ => format!("{} files", changed.len()),
        };
        let mut shown: Vec<String> = match changed {
            [(_, patch)] => vec![excerpt(patch, share)],
            _ => changed.iter().take(SHOWN_FILES).map(|(path, patch)| format!("{}\n{}", short(path), excerpt(patch, share))).collect(),
        };
        if changed.len() > SHOWN_FILES {
            shown.push(format!("… and {} more files", changed.len() - SHOWN_FILES));
        }
        let shown = shown.join("\n");
        let colon = if shown.trim().is_empty() { "" } else { ":\n\n" };
        let wants_to = format!("change {what}{}{colon}{}", because(reason), shown.trim_end());
        let about = About::files(&self.folder, changed.iter().map(|(path, _)| path.as_str()).collect());
        Ask::Permission { wants_to, about, yes: json!({ "decision": "accept" }), no: json!({ "decision": "decline" }), always: false }
    }
}

/// Asks the user. The future owns what it needs, so the question itself can be dropped at any time.
fn put<'a>(ask: &Ask, ctx: Option<&'a ToolContext>) -> Asking<'a> {
    match ask {
        Ask::Permission { wants_to, always, about, .. } => {
            let (wants_to, always) = (wants_to.clone(), *always);
            let command = if let About::Command { text, .. } = about { Some(text.clone()) } else { None };
            Box::pin(async move {
                let answer = if always {
                    permission::ask_person(ctx, "Codex", &wants_to).await
                } else {
                    permission::ask(ctx, "Codex", &wants_to, command.as_deref()).await
                };
                Said::Permission(answer)
            })
        }
        Ask::Copies { wants_to, command, copies, .. } => {
            let (wants_to, command, copies) = (wants_to.clone(), command.clone(), copies.clone());
            Box::pin(async move { Said::Permission(permission::ask_about_copies(ctx, "Codex", &wants_to, &command, &copies).await) })
        }
        Ask::Service { tool, given, .. } => {
            let (tool, given) = (tool.clone(), given.clone());
            Box::pin(async move {
                let Some(ctx) = ctx else { return Said::Permission(Permission::Denied(String::new())) };
                Said::Permission(permission::ask_to_reach_out(ctx, "Codex", &tool, &given, None).await)
            })
        }
        Ask::Refused(why) => Box::pin(std::future::ready(Said::Permission(Permission::Denied(why.clone())))),
        Ask::Blanks { blanks, .. } => {
            let asked: Vec<_> = blanks.iter().map(|blank| (blank.text.clone(), blank.options.clone())).collect();
            Box::pin(async move { Said::Blanks(fill(ctx.and_then(|c| c.ask_user.as_ref()), asked).await) })
        }
    }
}

async fn fill(ask_user: Option<&AskUserFn>, asked: Vec<(String, Vec<String>)>) -> Option<Vec<String>> {
    let mut answers = Vec::new();
    for (text, options) in asked {
        answers.push(ask_user?(text, options, None).await.ok()?);
    }
    Some(answers)
}

/// Codex wants to use the network, or folders it can't use so far.
fn about_access(params: &Value) -> Ask {
    let wanted = &params["permissions"];
    let mut parts = Vec::new();
    if wanted["network"]["enabled"] == true {
        parts.push("use the network".to_string());
    }
    let entries = wanted["fileSystem"]["entries"].as_array().into_iter().flatten();
    for (access, verb) in [("write", "change files in"), ("read", "read")] {
        let paths: Vec<String> = entries
            .clone()
            .filter(|entry| entry["access"] == access)
            .map(|entry| match (entry["path"]["path"].as_str(), entry["path"]["pattern"].as_str()) {
                (Some(path), _) | (_, Some(path)) => path.to_string(),
                _ if entry["path"]["value"]["kind"] == "root" => "any folder".into(),
                _ => entry["path"]["value"]["kind"].as_str().unwrap_or("a folder it did not name").replace('_', " "),
            })
            .collect();
        if !paths.is_empty() {
            parts.push(format!("{verb} {}", paths.join(", ")));
        }
    }
    if parts.is_empty() {
        parts.push("go beyond its limits".into());
    }
    Ask::Permission {
        wants_to: format!("{}{}", parts.join(" and "), because(text_of(params, "reason"))),
        about: About::Other(format!("access {wanted}")),
        // Codex forgets it at the end of the reply.
        yes: json!({ "permissions": wanted, "scope": "turn" }),
        no: json!({ "permissions": {}, "scope": "turn" }),
        always: false,
    }
}

/// Questions of Codex's own, which it waits for.
fn about_questions(params: &Value) -> Ask {
    let blanks = params["questions"].as_array().into_iter().flatten().map(|question| {
        // Answers are kept in the chat, which is no place for a password.
        let secret = if question["isSecret"] == true {
            " (Don't type a password or key here. Ask Codex to request it securely instead.)"
        } else {
            ""
        };
        Blank {
            id: text_of(question, "id").into(),
            text: format!("{}{secret}", text_of(question, "question")),
            options: question["options"].as_array().into_iter().flatten().map(|option| text_of(option, "label").into()).collect(),
            kind: String::new(),
        }
    });
    let answered = |blanks: &[Blank], answers: Vec<String>| {
        let answers = blanks.iter().zip(answers).map(|(blank, answer)| (blank.id.clone(), json!({ "answers": [answer] })));
        json!({ "answers": answers.collect::<Map<_, _>>() })
    };
    Ask::Blanks { blanks: blanks.collect(), answered, no_answer: json!({ "answers": {} }) }
}

/// A connector wants something. `Err` holds the answer when there is nothing to ask.
fn about_connector(params: &Value, own: bool, only_reads: bool) -> Result<Ask, Value> {
    let server = text_of(params, "serverName");
    let message = text_of(params, "message");
    let accepted = json!({ "action": "accept", "content": {}, "_meta": null });
    let declined = json!({ "action": "decline", "content": null, "_meta": null });
    let details = &params["_meta"];
    if details["codex_approval_kind"] == "mcp_tool_call" {
        // Codex 0.150 names it only in the message: Allow the … MCP server to run tool "…"?
        let tool = details["tool_name"].as_str().or(message.split('"').nth(1)).unwrap_or_default();
        if own && only_reads && !LOOKING_TOOLS.contains(&tool) && !TOOLS_THAT_ASK.contains(&tool) {
            return Err(declined);
        }
        if own && asks_by_itself(tool) {
            return Err(accepted);
        }
        let given = &details["tool_params"];
        let given = if given.as_object().is_none_or(Map::is_empty) {
            String::new()
        } else {
            format!(": {}", clipped(&permission::describe_arguments(given), 1200))
        };
        return Ok(Ask::Permission {
            wants_to: format!("use {} → {}{given}", server.replace('_', " "), tool.replace('_', " ")),
            about: About::Other(format!("tool {server}/{tool}")),
            yes: accepted,
            no: declined,
            // Only the connected service knows what its tool does.
            always: only_reads && !own,
        });
    }
    if params["mode"] == "url" {
        let text = format!("{server} asks you to open this page before it goes on: {}\n\n{message}", text_of(params, "url"));
        let blank = Blank { id: String::new(), text, options: vec!["Done".into(), SKIP.into()], kind: String::new() };
        let answered = |_: &[Blank], answers: Vec<String>| {
            let action = if answers.iter().any(|answer| answer == SKIP) { "decline" } else { "accept" };
            json!({ "action": action, "content": null, "_meta": null })
        };
        return Ok(Ask::Blanks { blanks: vec![blank], answered, no_answer: declined });
    }
    let fields = params["requestedSchema"]["properties"].as_object();
    let mut blanks: Vec<Blank> = fields
        .into_iter()
        .flatten()
        .map(|(id, field)| {
            let kind = text_of(field, "type").to_string();
            let label = [text_of(field, "title"), text_of(field, "description"), id].into_iter().find(|label| !label.is_empty());
            let options = if kind == "boolean" { vec!["Yes".into(), "No".into()] } else { texts(&field["enum"]) };
            Blank { id: id.clone(), text: format!("{server}: {}", label.unwrap_or_default()), options, kind }
        })
        .collect();
    match blanks.first_mut() {
        Some(first) => first.text = format!("{message}\n\n{}", first.text),
        // Nothing to fill in: it only wants a yes.
        None => blanks.push(Blank {
            id: String::new(),
            text: format!("{server}: {message}"),
            options: vec!["Yes".into(), SKIP.into()],
            kind: String::new(),
        }),
    }
    let answered = |blanks: &[Blank], answers: Vec<String>| {
        if answers.iter().any(|answer| answer == SKIP) {
            return json!({ "action": "decline", "content": null, "_meta": null });
        }
        let filled = blanks.iter().zip(answers).filter(|(blank, _)| !blank.id.is_empty()).map(|(blank, answer)| {
            let value = match blank.kind.as_str() {
                "boolean" => json!(answer.eq_ignore_ascii_case("yes")),
                "integer" | "number" => serde_json::from_str(answer.trim()).unwrap_or(Value::String(answer)),
                _ => Value::String(answer),
            };
            (blank.id.clone(), value)
        });
        json!({ "action": "accept", "content": filled.collect::<Map<_, _>>(), "_meta": null })
    };
    Ok(Ask::Blanks { blanks, answered, no_answer: declined })
}

/// How much of a change a question shows. The step above it has all of it.
const SHOWN_LINES: usize = 120;
const SHOWN_FILES: usize = 20;

/// The first `lines` lines of a patch, and how many are missing.
fn excerpt(patch: &str, lines: usize) -> String {
    let missing = patch.lines().count().saturating_sub(lines);
    let mut shown: Vec<String> = patch.lines().take(lines).map(|line| clipped(line, 300)).collect();
    if missing > 0 {
        shown.push(format!("… and {missing} more line{}", if missing == 1 { "" } else { "s" }));
    }
    shown.join("\n")
}

/// Codex's reason in brackets, on one line so that the command below it stays apart.
fn because(reason: &str) -> String {
    if reason.is_empty() {
        String::new()
    } else if reason.starts_with("command failed") {
        ", because it failed within them,".into()
    } else {
        format!(" (“{}”)", clipped(&reason.split_whitespace().collect::<Vec<_>>().join(" "), 200))
    }
}

fn clipped(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.into(),
    }
}

/// The command without the shell Codex wraps it in: `/bin/zsh -lc 'npm test'` is `npm test`.
pub(crate) fn plain_command(command: &str) -> String {
    let script = [" -lc ", " -c "].iter().find_map(|option| command.split_once(option));
    script
        .filter(|(shell, _)| !shell.contains(char::is_whitespace))
        .and_then(|(_, script)| one_word(script))
        .unwrap_or_else(|| command.into())
}

/// What a shell makes of `quoted`, if that is a single word.
fn one_word(quoted: &str) -> Option<String> {
    let mut word = String::new();
    let mut chars = quoted.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => loop {
                match chars.next()? {
                    '\'' => break,
                    inside => word.push(inside),
                }
            },
            '"' => loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => match chars.next()? {
                        escaped @ ('$' | '`' | '"' | '\\') => word.push(escaped),
                        '\n' => {}
                        other => word.extend(['\\', other]),
                    },
                    inside => word.push(inside),
                }
            },
            '\\' => word.push(chars.next()?),
            c if c.is_whitespace() || "$`;&|<>()".contains(c) => return None,
            c => word.push(c),
        }
    }
    Some(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn only_files_that_are_really_in_the_project_are_allowed_together() {
        let root = std::env::temp_dir().join(nb_core::new_id("nb-together"));
        let project = root.join("project");
        std::fs::create_dir_all(project.join(".git/hooks")).unwrap();
        std::os::unix::fs::symlink(&root, project.join("out")).unwrap();
        let path = |name: &str| project.join(name).display().to_string();
        let mut allowed = Allowed::default();
        allowed.add(About::files(&project, vec![&path("src/a.ts")]));
        let covered = |name: &str| allowed.covers(&About::files(&project, vec![&path("src/b.ts"), &path(name)]), &project);
        assert!(covered("new/c.ts"));
        for elsewhere in ["../other/a.ts", "out/a.ts", ".git/hooks/pre-commit"] {
            assert!(!covered(elsewhere), "{elsewhere}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_yes_does_not_count_for_what_a_waiting_command_brings_in() {
        let copy = permission::tests::OutsideCopy::new();
        nb_core::outside::allow_commands(&copy.0, nb_core::outside::came_last(&copy.0)).unwrap();
        let asks_for_make = |waits: &str| {
            let mut questions = CodexQuestions::new(None, &copy.0.display().to_string(), TurnMode::Build);
            let ask = Ask::Copies { wants_to: String::new(), step: "1".into(), command: waits.into(), copies: BTreeSet::new() };
            questions.waiting.push_back(Question { request: Some(json!("q1")), ask });
            matches!(questions.about_command(&json!({ "itemId": "2", "command": "make" })), Some(Ask::Copies { .. }))
        };
        assert!(asks_for_make("git merge --squash theirs"));
        assert!(!asks_for_make("make test"));
    }

    #[test]
    fn a_question_about_files_shows_the_change_itself() {
        let questions = CodexQuestions::new(None, "/p", TurnMode::Build);
        let asks = |changed: &[(&str, String)]| {
            let changed: Vec<_> = changed.iter().map(|(path, patch)| (path.to_string(), patch.clone())).collect();
            match questions.about_files(&changed, "") {
                Ask::Permission { wants_to, .. } => wants_to,
                _ => unreachable!(),
            }
        };
        assert_eq!(asks(&[("/p/src/a.ts", "@@ -1 +1 @@\n-a\n+b\n".into())]), "change src/a.ts:\n\n@@ -1 +1 @@\n-a\n+b");
        assert_eq!(asks(&[("/p/logo.png", String::new())]), "change logo.png");
        assert_eq!(asks(&[("/p/a.ts", "+1\n".into()), ("/etc/hosts", "-2\n".into())]), "change 2 files:\n\na.ts\n+1\n/etc/hosts\n-2");
        assert_eq!(asks(&[]), "change files");
        // However much changes, every file up to the limit is named.
        let long = "+x\n".repeat(500);
        let many: Vec<_> = (0..25).map(|n| (["/p/a", "/p/b", "/p/c", "/p/d", "/p/e"][n % 5], long.clone())).collect();
        let asked = asks(&many);
        assert_eq!(asked.matches("… and 494 more lines").count(), 20);
        assert!(asked.ends_with("… and 5 more files"), "{asked}");
    }
}
