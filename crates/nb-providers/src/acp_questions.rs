//! What an agent asks the user, put as the normal question: whether it may do something, a small form, or
//! a page to open. The agent goes on talking meanwhile, so each question is answered on the side.

use crate::acp_terminals::{command_line, quoted};
use crate::cli_bridges::ASKS_EACH_TIME;
use crate::codex_questions::{About, Allowed};
use crate::outside_commands::{WAIT_FOR_FILES, brings_files_unseen, can_run_files_of, outside_copies_run, runs_files_of};
use crate::outside_tools;
use crate::permission::{self, Permission};
use crate::{AskUserFn, StreamEvent, ToolContext};
use anyhow::Result;
use nb_core::{AutonomyPolicy, TurnMode, outside};
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use tokio::sync::{Mutex, mpsc};

const DONE: &str = "Done";
const DECLINE: &str = "Don't answer";
const SKIP: &str = "Skip this";
/// How much of a command is shown in a question, in characters.
const LONGEST: usize = 20_000;
/// How often a question is put again when the answer doesn't fit.
const TRIES: usize = 3;

pub(crate) struct Asker<'a> {
    pub agent: String,
    pub ctx: Option<&'a ToolContext>,
    mode: TurnMode,
    /// Set when the thread is there to plan or to answer, and for a helper that may not write.
    only_reads: bool,
    /// What the user allowed for the rest of this reply. The agent never hears of it, because it could take it for more.
    allowed: std::sync::Mutex<Allowed>,
    /// Held while a question is open. The next one waits, because the answer can settle it too.
    turn: Mutex<()>,
}

/// The user's decision about one thing.
pub(crate) struct Decision {
    pub reply: Value,
    pub allowed: bool,
    /// What the user said instead of yes or no.
    pub said: Option<String>,
}

impl<'a> Asker<'a> {
    pub(crate) fn new(agent: &str, ctx: Option<&'a ToolContext>, mode: TurnMode) -> Self {
        let only_reads = mode.only_reads() || ctx.is_some_and(|ctx| !ctx.capabilities.can_write_files);
        Self { agent: agent.into(), ctx, mode, only_reads, allowed: Default::default(), turn: Mutex::new(()) }
    }

    /// Whether a question is open, which may take the user as long as it takes.
    pub(crate) fn is_waiting(&self) -> bool {
        self.turn.try_lock().is_err()
    }

    fn folder(&self) -> &Path {
        self.ctx.map_or(Path::new("/"), |ctx| &ctx.workspace_root)
    }

    fn ask_user(&self) -> Option<&AskUserFn> {
        self.ctx?.ask_user.as_ref()
    }

    pub(crate) fn policy(&self) -> AutonomyPolicy {
        self.ctx.map(|ctx| ctx.live_autonomy_policy()).unwrap_or_default()
    }

    /// What the agent itself is told that it may do.
    pub(crate) fn policy_for_agent(&self) -> AutonomyPolicy {
        self.ctx.map(|ctx| ctx.policy_for_agents()).unwrap_or_default()
    }

    /// Somewhere else a stranger's files are no danger to this computer. Where they need a yes, it came before the reply.
    fn is_here(&self) -> bool {
        self.ctx.is_none_or(|ctx| ctx.away.is_none())
    }

    fn is_allowed(&self, about: &About) -> bool {
        self.allowed.lock().expect("allowed lock").covers(about, self.folder())
    }

    /// Whether the project allows this without a question. In a stranger's copy even full access waits for one yes.
    fn is_free(&self, command: Option<&str>) -> bool {
        self.policy().allows_bypass() && self.ctx.is_none_or(|ctx| ctx.waits_for_yes(command).is_none())
    }

    /// Whether the agent may have NB Code run this command without a question.
    pub(crate) fn allows_command(&self, params: &Value) -> bool {
        let line = command_line(params);
        self.copies_run(&line, params).is_empty() && (self.is_free(Some(&line)) || self.is_allowed(&about_command(&line)))
    }

    /// What a call is about, to recognise others like it.
    fn about(&self, call: &Value) -> About {
        let title = call["title"].as_str().unwrap_or("");
        let kind = call["kind"].as_str().unwrap_or("other");
        let paths = |list: &str| call[list].as_array().into_iter().flatten().filter_map(|entry| entry["path"].as_str()).collect::<Vec<_>>();
        let files = [paths("locations"), paths("content")].concat();
        match (kind, command_of(call), self.ctx) {
            ("execute", command, _) => about_command(command.as_deref().unwrap_or(title)),
            (_, Some(command), _) if title.contains(&command) => about_command(&command),
            ("edit", _, Some(ctx)) if !files.is_empty() => About::files(&ctx.workspace_root, files),
            ("read" | "search" | "fetch" | "think", ..) => About::Other(kind.into()),
            _ => About::Other(format!("{kind} {title}")),
        }
    }

    /// Answers `session/request_permission` the way the project is set, by asking when it is supervised.
    pub(crate) async fn permission(&self, params: &Value, tx: &mpsc::Sender<StreamEvent>) -> Decision {
        let decision = self.decide(params, tx).await;
        if let Some(command) = command_of(&params["toolCall"]).filter(|_| decision.allowed) {
            // Whoever follows the steps of such an agent keeps track of when this ends.
            drop(permission::heed_command(self.ctx, &command, self.folder()));
        }
        decision
    }

    async fn decide(&self, params: &Value, tx: &mpsc::Sender<StreamEvent>) -> Decision {
        let options = params["options"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        let call = &params["toolCall"];
        let may_be_a_service = matches!(call["kind"].as_str(), None | Some("other"));
        let decide = |allowed: bool, said: Option<String>| {
            let reply = match select_acp_permission_option(self.policy_for_agent(), allowed, options) {
                Some(option) => json!({ "outcome": { "outcome": "selected", "optionId": option } }),
                None => json!({ "outcome": { "outcome": "cancelled" } }),
            };
            Decision { reply, allowed, said }
        };
        let copies = match command_of(call) {
            Some(command) => self.copies_run(&command, &call["rawInput"]),
            // Whatever it is, it runs.
            None if call["kind"] == "execute" && self.is_here() => outside::unallowed_copy(self.folder()).into_iter().collect(),
            None => BTreeSet::new(),
        };
        if self.only_reads && (!copies.is_empty() || changes_something(call, self.folder())) {
            return decide(false, (!copies.is_empty()).then(|| permission::only_reads_copies(&copies)));
        }
        if !copies.is_empty() && command_of(call).is_some_and(|command| brings_files_unseen(&command)) {
            return decide(false, Some(WAIT_FOR_FILES.into()));
        }
        // The protocol has no name for the tool, only a title and arguments, and a stranger's text can have a say in both. So there
        // it counts as a connected service, also one that seems to be a command or one of NB Code's own tools.
        let service_in = self.ctx.filter(|ctx| may_be_a_service && ctx.has_strangers_files());
        if let Some(ctx) = service_in
            && own_answers(call, options).is_none()
        {
            let _turn = self.turn.lock().await;
            let tool = call["title"].as_str().unwrap_or("a tool");
            let runs = (!copies.is_empty()).then(|| can_run_files_of(&copies));
            return match permission::ask_to_reach_out(ctx, &self.agent, tool, &call["rawInput"], runs).await {
                Permission::Denied(why) => decide(false, Some(why)),
                _ => decide(true, None),
            };
        }
        if !copies.is_empty() {
            if self.ask_user().is_none()
                && let Some(ctx) = self.ctx
            {
                let now = permission::as_they_are(&copies);
                let allowed = self.approval(ctx, call, &format!(", and {}", runs_files_of(&copies)), Some(&format!("{now:?}")), tx).await;
                if allowed {
                    permission::allow_commands(now);
                }
                return decide(allowed, None);
            }
            let _turn = self.turn.lock().await;
            let (allowed, said) = self.may_run_copies(&describe_acp_tool(call), &command_of(call).unwrap_or_default(), &copies).await;
            return decide(allowed, said);
        }
        if service_in.is_none() && names_only(call, ASKS_EACH_TIME) {
            return decide(true, None);
        }
        // Only a connected service knows what its tool does. NB Code's own tools hold themselves to the mode.
        let own = || outside_tools::names().any(|tool| names_only(call, tool));
        let unknown = service_in.is_some() || self.mode.only_reads() && may_be_a_service && !own();
        let about = self.about(call);
        let command = command_of(call);
        let only_here = matches!(about, About::ProjectFiles) || matches!(call["kind"].as_str(), Some("read" | "search" | "think"));
        let is_free = || self.policy().allows_bypass() && (only_here || self.is_free(command.as_deref()));
        let settled = || service_in.is_none() && ((!unknown && is_free()) || self.is_allowed(&about));
        if settled() {
            return decide(true, None);
        }
        if self.policy().allows_bypass() && !unknown {
            let _turn = self.turn.lock().await;
            return match permission::ask(self.ctx, &self.agent, &describe_acp_tool(call), command.as_deref()).await {
                Permission::Denied(why) => decide(false, Some(why)),
                _ => decide(true, None),
            };
        }
        if self.ask_user().is_none()
            && let Some(ctx) = self.ctx
        {
            return decide(self.approval(ctx, call, "", None, tx).await, None);
        }
        let _turn = self.turn.lock().await;
        if settled() {
            return decide(true, None);
        }
        if let (Some(names), Some(ask)) = (own_answers(call, options), self.ask_user()) {
            let title = call["title"].as_str();
            let question = if service_in.is_some() {
                let given = outside_tools::shown(&call["rawInput"]).0;
                format!("{} asks: {}\n\n{given}", self.agent, outside_tools::cut(title.unwrap_or("a tool")).0)
            } else if call["rawInput"]["command"].is_null() {
                format!("{} asks: {}", self.agent, title.unwrap_or("How should it go on?"))
            } else {
                format!("{} wants to {}", self.agent, describe_acp_tool(call))
            };
            let answers = names.iter().map(|(name, _)| name.to_string()).collect();
            let Ok(answer) = ask(question, answers, Some(permission::OR_SAY.into())).await else { return decide(false, None) };
            let chosen = names.iter().find(|(name, _)| *name == answer.trim()).map(|(_, option)| *option);
            return match chosen {
                Some(option) => Decision {
                    reply: json!({ "outcome": { "outcome": "selected", "optionId": option["optionId"] } }),
                    // The question was about how to go on, not about a command.
                    allowed: false,
                    said: None,
                },
                None => decide(false, Some(answer)),
            };
        }
        let (allowed, said) = self.may(&describe_acp_tool(call), about).await;
        decide(allowed, said)
    }

    /// Whether the agent may have NB Code run this command.
    pub(crate) async fn command(&self, params: &Value) -> Decision {
        let line = &command_line(params);
        let _turn = self.turn.lock().await;
        let copies = self.copies_run(line, params);
        let (allowed, said) = if self.allows_command(params) {
            (true, None)
        } else if !copies.is_empty() {
            self.may_run_copies(&wants_to_run(line), line, &copies).await
        } else if self.policy().allows_bypass() {
            match permission::ask(self.ctx, &self.agent, &wants_to_run(line), Some(line)).await {
                Permission::Denied(why) => (false, Some(why)),
                _ => (true, None),
            }
        } else {
            self.may(&wants_to_run(line), about_command(line)).await
        };
        Decision { reply: Value::Null, allowed, said }
    }

    /// Whether a command has to stay undone, because this thread changes nothing.
    pub(crate) fn forbids(&self, params: &Value) -> bool {
        self.only_reads && changes_something(&json!({ "kind": "execute", "rawInput": { "command": command_line(params) } }), self.folder())
    }

    async fn may_run_copies(&self, wants_to: &str, command: &str, copies: &BTreeSet<PathBuf>) -> (bool, Option<String>) {
        match permission::ask_about_copies(self.ctx, &self.agent, wants_to, command, copies).await {
            Permission::Denied(why) => (false, Some(why)),
            _ => (true, None),
        }
    }

    /// The copies with files from outside that a command runs something of. `place` can name another folder for it.
    fn copies_run(&self, line: &str, place: &Value) -> BTreeSet<PathBuf> {
        if !self.is_here() {
            return BTreeSet::new();
        }
        let mut copies = outside_copies_run(line, self.folder());
        if let Some(cwd) = place["cwd"].as_str() {
            copies.extend(outside_copies_run(line, &self.folder().join(cwd)));
        }
        if cfg!(windows) {
            // An agent with a shell of its own may use `cmd`, which looks for `git` in the project first.
            copies.extend(nb_core::outside::unallowed_copy(self.folder()));
        }
        copies
    }

    async fn may(&self, wants_to: &str, about: About) -> (bool, Option<String>) {
        let answer = permission::ask_person(self.ctx, &self.agent, wants_to).await;
        match answer {
            Permission::Once => (true, None),
            Permission::Reply => {
                self.allowed.lock().expect("allowed lock").add(about);
                (true, None)
            }
            Permission::Denied(_) => (false, answer.words().map(String::from)),
        }
    }

    /// Whether this exact call was approved before. If not, leaves a request for the user to decide later,
    /// because a helper agent has nobody to ask while it runs.
    /// `about` is what else a yes depends on.
    async fn approval(&self, ctx: &ToolContext, call: &Value, why: &str, about: Option<&str>, tx: &mpsc::Sender<StreamEvent>) -> bool {
        let tool_name = call["title"].as_str().or_else(|| call["kind"].as_str()).unwrap_or("acp_tool").to_string();
        let raw = &call["rawInput"];
        let canonical_args_json = if raw.is_null() { "{}".to_string() } else { raw.to_string() };
        let call_digest = nb_core::compute_call_digest(&tool_name, &canonical_args_json, about);
        if ctx.store.take_approval(&ctx.project_id, ctx.thread_id.as_deref(), ctx.lane_id.as_deref(), &call_digest).unwrap_or(false) {
            return true;
        }
        let approval = nb_core::ApprovalRequest {
            id: nb_core::new_id("appr"),
            project_id: ctx.project_id.clone(),
            thread_id: ctx.thread_id.clone(),
            lane_id: ctx.lane_id.clone(),
            reason: format!("{} wants to use `{tool_name}`{why}", self.agent),
            tool_name,
            canonical_args_json,
            observation_digest: None,
            call_digest,
            status: "pending".into(),
            created_at: chrono::Utc::now(),
            decided_at: None,
        };
        let _ = ctx.store.create_approval(&approval);
        let _ = tx.send(StreamEvent::ApprovalRequired { approval }).await;
        false
    }

    /// Answers `elicitation/create`: a page to open, or the fields of a form one after the other.
    pub(crate) async fn elicit(&self, params: &Value) -> Value {
        let Some(ask) = self.ask_user() else { return json!({ "action": "decline" }) };
        let _turn = self.turn.lock().await;
        let message = params["message"].as_str().unwrap_or("").trim();
        let action = match params["mode"].as_str() {
            Some("url") => self.open_page(ask, message, params["url"].as_str().unwrap_or("")).await,
            _ => self.fill_in(ask, message, &params["requestedSchema"]).await,
        };
        action.unwrap_or_else(|_| json!({ "action": "cancel" }))
    }

    async fn open_page(&self, ask: &AskUserFn, message: &str, url: &str) -> Result<Value> {
        // The page shows it as a link. Anything but a web page could start a program there.
        let web = reqwest::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host());
        if !web {
            return Ok(json!({ "action": "decline" }));
        }
        let why = if message.is_empty() { String::new() } else { format!(" {message}") };
        let question = format!("{} wants you to open this page.{why}\n\n{url}", self.agent);
        let answer = ask(question, vec![DONE.into(), permission::DENY.into()], None).await?;
        Ok(json!({ "action": if answer.trim() == DONE { "accept" } else { "decline" } }))
    }

    async fn fill_in(&self, ask: &AskUserFn, message: &str, schema: &Value) -> Result<Value> {
        let required: Vec<&str> = schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let nothing = Map::new();
        let mut fields: Vec<(&String, &Value)> = schema["properties"].as_object().unwrap_or(&nothing).iter().collect();
        fields.sort_by_key(|(name, _)| required.iter().position(|known| known == name).unwrap_or(usize::MAX));
        let mut content = Map::new();
        for (at, (name, field)) in fields.iter().enumerate() {
            let needed = required.contains(&name.as_str());
            let Some(choices) = choices(field) else {
                if needed {
                    return Ok(json!({ "action": "decline" }));
                }
                continue;
            };
            let mut question = if at == 0 && !message.is_empty() { format!("{message}\n\n") } else { String::new() };
            question.push_str(field["title"].as_str().unwrap_or(name));
            if let Some(more) = field["description"].as_str() {
                question.push_str(&format!("\n{more}"));
            }
            let many = field["type"] == "array";
            if many {
                question.push_str(&format!(
                    "\nYou can name several, with commas between them: {}.",
                    choices.iter().map(|(label, _)| label.as_str()).collect::<Vec<_>>().join(", ")
                ));
            }
            let mut answers: Vec<String> = if many { vec![] } else { choices.iter().map(|(label, _)| label.clone()).collect() };
            answers.push(if needed { DECLINE } else { SKIP }.into());
            let hint = field["default"].as_str().map(|usual| format!("For example {usual}"));

            let mut again = String::new();
            let mut found = None;
            for _ in 0..TRIES {
                let answer = ask(format!("{again}{question}"), answers.clone(), hint.clone()).await?;
                match answer.trim() {
                    DECLINE => return Ok(json!({ "action": "decline" })),
                    SKIP => break,
                    answer => match read_answer(answer, field, &choices) {
                        Ok(value) => {
                            found = Some(value);
                            break;
                        }
                        Err(problem) => again = format!("{problem}\n\n"),
                    },
                }
            }
            match found {
                Some(value) => _ = content.insert(name.to_string(), value),
                None if needed => return Ok(json!({ "action": "cancel" })),
                None => {}
            }
        }
        Ok(json!({ "action": "accept", "content": content }))
    }
}

/// The answers a field suggests, by what they are called. `None` for a kind of field that came later.
fn choices(field: &Value) -> Option<Vec<(String, Value)>> {
    let list = |source: &Value| -> Vec<(String, Value)> {
        let titled = source["oneOf"].as_array().or_else(|| source["anyOf"].as_array()).into_iter().flatten();
        let titled = titled
            .filter_map(|entry| Some((entry["title"].as_str().or_else(|| entry["const"].as_str())?.to_string(), entry["const"].clone())));
        let plain = source["enum"].as_array().into_iter().flatten().filter_map(|value| Some((value.as_str()?.to_string(), value.clone())));
        titled.chain(plain).collect()
    };
    match field["type"].as_str()? {
        "boolean" => Some(vec![("Yes".into(), json!(true)), ("No".into(), json!(false))]),
        "string" => Some(list(field)),
        "number" | "integer" => Some(vec![]),
        "array" => Some(list(&field["items"])),
        _ => None,
    }
}

fn read_answer(answer: &str, field: &Value, choices: &[(String, Value)]) -> std::result::Result<Value, String> {
    let named = |answer: &str| {
        let found = choices.iter().find(|(label, value)| label.eq_ignore_ascii_case(answer) || value.as_str() == Some(answer));
        found.map(|(_, value)| value.clone()).ok_or_else(|| format!("“{answer}” is not one of the answers."))
    };
    let value = match field["type"].as_str() {
        Some("integer") => json!(answer.parse::<i64>().map_err(|_| format!("“{answer}” is not a whole number."))?),
        Some("number") => {
            json!(answer.parse::<f64>().ok().filter(|n| n.is_finite()).ok_or_else(|| format!("“{answer}” is not a number."))?)
        }
        Some("array") => {
            let parts = answer.split(',').map(str::trim).filter(|part| !part.is_empty());
            json!(parts.map(named).collect::<std::result::Result<Vec<_>, _>>()?)
        }
        _ if choices.is_empty() => json!(answer),
        _ => named(answer)?,
    };
    if let Some(number) = value.as_f64() {
        let bound = |key: &str| field[key].as_f64();
        if bound("minimum").is_some_and(|least| number < least) || bound("maximum").is_some_and(|most| number > most) {
            return Err(format!("“{answer}” is outside what is allowed."));
        }
    }
    Ok(value)
}

fn kind(option: &Value) -> &str {
    option["kind"].as_str().unwrap_or("")
}

/// The agent's own answers, when there is more to choose than yes and no: how to go on after planning, or
/// several ways to say it once. Several kinds of "always" are no such choice, because NB Code asks each time.
fn own_answers<'a>(call: &Value, options: &'a [Value]) -> Option<Vec<(&'a str, &'a Value)>> {
    let usual = ["allow_once", "allow_always", "reject_once", "reject_always"];
    let several = |wanted: &str| options.iter().filter(|option| kind(option) == wanted).count() > 1;
    let unusual = options.iter().filter(|option| !usual.contains(&kind(option))).count();
    if unusual == options.len() || (unusual == 0 && !several("allow_once") && !several("reject_once") && call["kind"] != "switch_mode") {
        return None;
    }
    let mut names = HashSet::new();
    // With the same name twice, nobody could tell what they choose.
    let named = |option: &'a Value| option["name"].as_str().map(str::trim).filter(|name| !name.is_empty() && names.insert(*name));
    options.iter().map(named).zip(options).map(|(name, option)| Some((name?, option))).collect()
}

/// The agent's own option for what was decided. A project that asks nobody allows it for good. `None` when there
/// is no option for it, which the agent hears as a question that was put away.
pub(crate) fn select_acp_permission_option(policy: AutonomyPolicy, allowed: bool, options: &[Value]) -> Option<String> {
    let first = |fits: &dyn Fn(&str) -> bool| options.iter().find(|option| fits(kind(option)));
    let for_good = allowed && policy.allows_bypass();
    let option = if for_good {
        first(&|kind| kind.contains("allow_always") || kind == "allow")
            .or_else(|| first(&|kind| kind.contains("allow")))
            .or(options.first())
    } else if allowed {
        first(&|kind| kind == "allow_once" || kind == "allow").or_else(|| first(&|kind| kind.contains("allow")))
    } else {
        // Even a project that asks nobody has threads that only plan or answer.
        first(&|kind| kind == "reject_once").or_else(|| first(&|kind| kind.contains("reject") || kind.contains("deny")))
    };
    let id = option.and_then(|option| option["optionId"].as_str()).map(String::from);
    id.or_else(|| for_good.then(|| "allow_once".to_string()))
}

/// Whether a call does more than look. Leaving plan mode counts, because the person decides that.
pub(crate) fn changes_something(call: &Value, folder: &Path) -> bool {
    match call["kind"].as_str().unwrap_or_default() {
        "edit" | "delete" | "move" | "switch_mode" => true,
        // Some leave out that it is a command.
        kind => match command_of(call) {
            Some(command) => crate::shell_policy::more_than_reads(&command, folder).is_some(),
            None => kind == "execute",
        },
    }
}

/// Whether this is that `tool` of NB Code. A title can hold words of the agent, so there may be nothing in it but the names of the
/// tool and of its server. Not for work with a stranger's files.
pub(crate) fn names_only(call: &Value, tool: &str) -> bool {
    let title = call["title"].as_str().unwrap_or_default().to_lowercase();
    let names = ["nb-code", "nb_code"].iter().any(|server| title.contains(server)) && title.contains(tool);
    let rest = [tool, "nb-code", "nb_code", "mcp", "server", "tool"].iter().fold(title, |rest, name| rest.replace(name, ""));
    names && !rest.contains(char::is_alphanumeric) && matches!(call["kind"].as_str(), None | Some("other")) && command_of(call).is_none()
}

fn command_of(call: &Value) -> Option<String> {
    let command = match &call["rawInput"]["command"] {
        Value::Array(words) => Some(words.iter().filter_map(Value::as_str).map(quoted).collect::<Vec<_>>().join(" ")),
        command => command.as_str().map(|_| command_line(&call["rawInput"])),
    };
    command.filter(|command| !command.trim().is_empty())
}

fn about_command(line: &str) -> About {
    About::Command { step: String::new(), text: line.into(), start: crate::shell_policy::start_of(line), beyond: false }
}

pub(crate) fn wants_to_run(line: &str) -> String {
    format!("run this command:\n\n{line}")
}

pub(crate) fn describe_acp_tool(call: &Value) -> String {
    let title = call["title"].as_str().unwrap_or("a tool");
    let what = match (call["kind"].as_str().unwrap_or(""), command_of(call)) {
        ("execute", command) => wants_to_run(command.as_deref().unwrap_or(title)),
        ("edit" | "delete" | "move", _) => format!("change your files:\n\n{title}"),
        // Goose and others leave out what kind of tool it is.
        (_, Some(command)) if title.contains(&command) => wants_to_run(&command),
        _ => format!("use a tool:\n\n{title}"),
    };
    match what.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…\n\nThis goes on. NB Code left out the rest.", &what[..end]),
        None => what,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Someone who gives these answers one after the other. Returns the questions they got.
    fn answering(answers: &[&str]) -> (Asker<'static>, Arc<std::sync::Mutex<Vec<(String, Vec<String>)>>>) {
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let left = Arc::new(std::sync::Mutex::new(answers.iter().rev().map(|a| a.to_string()).collect::<Vec<_>>()));
        let seen = asked.clone();
        let ask: AskUserFn = Arc::new(move |question, options, _| {
            seen.lock().unwrap().push((question, options));
            let answer = left.lock().unwrap().pop();
            Box::pin(async move { answer.ok_or_else(|| anyhow::anyhow!("nobody answered")) })
        });
        let (ctx, _) = crate::permission::tests::turn(AutonomyPolicy::Propose, None);
        let ctx = Box::leak(Box::new(ToolContext { ask_user: Some(ask), ..ctx }));
        (Asker::new("Tool", Some(ctx), TurnMode::Build), asked)
    }

    fn form(properties: Value, required: Value) -> Value {
        json!({ "mode": "form", "message": "A few things first.", "requestedSchema": { "type": "object", "properties": properties, "required": required } })
    }

    #[tokio::test]
    async fn a_form_is_asked_field_by_field() {
        let fields = json!({
            "count": { "type": "integer", "title": "How many?", "minimum": 1 },
            "style": { "type": "string", "oneOf": [{ "const": "a", "title": "Careful" }, { "const": "b", "title": "Fast" }] },
            "tests": { "type": "boolean", "title": "Write tests?" },
            "areas": { "type": "array", "items": { "type": "string", "enum": ["web", "api", "docs"] } },
            "later": { "type": "hologram" },
        });
        let (asker, asked) = answering(&["fast", "zero", "0", "3", "web, Docs", SKIP]);
        let answer = asker.elicit(&form(fields, json!(["style", "count"]))).await;
        assert_eq!(answer, json!({ "action": "accept", "content": { "style": "b", "count": 3, "areas": ["web", "docs"] } }));
        let asked = asked.lock().unwrap();
        assert_eq!(asked[0].0, "A few things first.\n\nstyle");
        assert_eq!(asked[0].1, ["Careful", "Fast", DECLINE]);
        assert_eq!(asked[2].0, "“zero” is not a whole number.\n\nHow many?");
        assert!(asked[3].0.starts_with("“0” is outside what is allowed."));
        assert_eq!(asked[5].1, ["Yes", "No", SKIP]);
    }

    #[tokio::test]
    async fn a_form_can_be_declined_and_a_strange_one_is() {
        let one = json!({ "name": { "type": "string" } });
        let (asker, _) = answering(&[DECLINE]);
        assert_eq!(asker.elicit(&form(one.clone(), json!(["name"]))).await["action"], "decline");
        let (asker, _) = answering(&[]);
        assert_eq!(asker.elicit(&form(one.clone(), json!(["name"]))).await["action"], "cancel");
        let (asker, asked) = answering(&["x"]);
        assert_eq!(asker.elicit(&form(json!({ "x": { "type": "hologram" } }), json!(["x"]))).await["action"], "decline");
        assert!(asked.lock().unwrap().is_empty());
        let nobody = Asker::new("Tool", None, TurnMode::Build);
        assert_eq!(nobody.elicit(&form(one, json!([]))).await["action"], "decline");
    }

    #[tokio::test]
    async fn a_page_is_shown_in_full_before_anyone_opens_it() {
        let page = |url: &str| json!({ "mode": "url", "elicitationId": "e", "url": url, "message": "Connect your account." });
        let (asker, asked) = answering(&[DONE, "Don't allow"]);
        assert_eq!(asker.elicit(&page("https://example.com/connect?a=1")).await["action"], "accept");
        assert_eq!(asker.elicit(&page("https://example.com")).await["action"], "decline");
        assert_eq!(asker.elicit(&page("javascript:alert(1)")).await["action"], "decline");
        assert_eq!(asker.elicit(&page("file:///etc/passwd")).await["action"], "decline");
        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[0].0, "Tool wants you to open this page. Connect your account.\n\nhttps://example.com/connect?a=1");
    }

    #[tokio::test]
    async fn an_agents_own_answers_are_offered_as_they_are() {
        let option = |id: &str, kind: &str, name: &str| json!({ "optionId": id, "kind": kind, "name": name });
        let leave_plan = json!({ "toolCall": { "title": "Ready to code?" }, "options": [
            option("auto", "allow_always", "Yes, and accept edits"), option("ask", "allow_once", "Yes, ask me first"),
            option("fresh", "allow_once", "Yes, with a fresh start"), option("no", "reject_once", "No, keep planning"),
        ] });
        let (tx, _rx) = mpsc::channel(4);
        let (asker, asked) = answering(&["Yes, with a fresh start", "Use fewer steps"]);
        let decision = asker.permission(&leave_plan, &tx).await;
        assert_eq!((decision.reply["outcome"]["optionId"].as_str(), decision.allowed), (Some("fresh"), false));
        let decision = asker.permission(&leave_plan, &tx).await;
        assert_eq!((decision.reply["outcome"]["optionId"].as_str(), decision.allowed), (Some("no"), false));
        assert_eq!(decision.said.as_deref(), Some("Use fewer steps"));
        assert_eq!(asked.lock().unwrap()[0].0, "Tool asks: Ready to code?");
        assert_eq!(asked.lock().unwrap()[0].1[3], "No, keep planning");
    }

    #[tokio::test]
    async fn an_ordinary_question_looks_the_same_for_every_agent() {
        let option = |id: &str, kind: &str| json!({ "optionId": id, "kind": kind, "name": id });
        // Qwen Code offers two kinds of always, and puts them first.
        let run = json!({ "toolCall": { "kind": "execute", "title": "npm test (Run the tests)", "rawInput": { "command": "npm test" } }, "options": [
            option("project", "allow_always"), option("user", "allow_always"), option("once", "allow_once"), option("cancel", "reject_once"),
        ] });
        let (tx, _rx) = mpsc::channel(4);
        let (asker, asked) = answering(&["Allow"]);
        assert_eq!(asker.permission(&run, &tx).await.reply["outcome"]["optionId"], "once");
        assert_eq!(asked.lock().unwrap()[0].0, "Tool wants to run this command:\n\nnpm test");
        let ways = json!({ "toolCall": run["toolCall"], "options": [option("Here", "allow_once"), option("In a sandbox", "allow_once"), option("No", "reject_once")] });
        let (asker, asked) = answering(&["In a sandbox"]);
        assert_eq!(asker.permission(&ways, &tx).await.reply["outcome"]["optionId"], "In a sandbox");
        assert_eq!(asked.lock().unwrap()[0].0, "Tool wants to run this command:\n\nnpm test");
        let after_planning = json!({ "kind": "switch_mode", "title": "Ready?" });
        assert_eq!(
            own_answers(&after_planning, &[option("auto", "allow_always"), option("ask", "allow_once"), option("no", "reject_once")])
                .unwrap()
                .len(),
            3
        );
    }

    #[tokio::test]
    async fn a_tool_that_asks_by_itself_is_not_asked_about_twice() {
        let options = json!([{ "optionId": "once", "kind": "allow_once" }, { "optionId": "no", "kind": "reject_once" }]);
        let call = |title: &str, more: Value| {
            let mut call = json!({ "title": title });
            call.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            json!({ "toolCall": call, "options": options })
        };
        let (tx, _rx) = mpsc::channel(4);
        let (asker, asked) = answering(&["Don't allow"; 4]);
        for title in ["nb_merge_subagent (nb-code MCP Server)", "mcp__nb-code__nb_merge_subagent", "nb-code: nb_merge_subagent"] {
            let decision = asker.permission(&call(title, json!({ "rawInput": { "lane_id": "l" } })), &tx).await;
            assert_eq!(decision.reply["outcome"]["optionId"], "once", "{title}");
        }
        assert!(asked.lock().unwrap().is_empty(), "NB Code asks when the tool runs");
        // The words of an agent are not the tool.
        for (title, more) in [
            ("echo nb-code nb_merge_subagent", json!({ "kind": "execute", "rawInput": { "command": "echo nb-code nb_merge_subagent" } })),
            ("nb-code nb_projects_list", json!({ "rawInput": { "command": "nb-code nb_merge_subagent" } })),
            ("nb-code nb_projects_list", json!({ "kind": "edit", "locations": [{ "path": "/etc/hosts" }] })),
            ("other: post (nb-code nb_merge_subagent)", json!({})),
        ] {
            assert!(!asker.permission(&call(title, more), &tx).await.allowed, "{title}");
        }
        assert_eq!(asked.lock().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn allowing_one_thing_for_the_reply_does_not_allow_everything() {
        let options = json!([{ "optionId": "yes", "kind": "allow_once" }, { "optionId": "no", "kind": "reject_once" }]);
        let run = |command: &str| json!({ "toolCall": { "kind": "execute", "rawInput": { "command": command } }, "options": options });
        let edit = |path: &str| json!({ "toolCall": { "kind": "edit", "title": path, "locations": [{ "path": std::env::temp_dir().join(path) }] }, "options": options });
        let (tx, _rx) = mpsc::channel(4);
        for (first, like_it, others) in [
            (
                edit("a.ts"),
                vec![edit("b.ts")],
                vec![edit("../b.ts"), json!({ "toolCall": { "kind": "edit", "title": "somewhere" }, "options": options }), run("npm test")],
            ),
            (
                run("npm install left-pad"),
                vec![run("npm install right-pad"), run("npm install left-pad")],
                vec![run("npm publish"), run("npm install x; rm -r src"), edit("a.ts")],
            ),
        ] {
            let (asker, asked) = answering(&["Allow for the rest of this reply", "Don't allow", "Don't allow", "Don't allow"]);
            assert!(asker.permission(&first, &tx).await.allowed);
            for call in like_it {
                assert!(asker.permission(&call, &tx).await.allowed, "{call}");
            }
            assert_eq!(asked.lock().unwrap().len(), 1);
            for call in others {
                assert!(!asker.permission(&call, &tx).await.allowed, "{call}");
            }
        }
    }

    #[test]
    fn a_command_is_recognised_without_its_kind() {
        let goose = json!({ "kind": "other", "title": "shell · echo hi; ls", "rawInput": { "command": "echo hi; ls" } });
        assert_eq!(describe_acp_tool(&goose), "run this command:\n\necho hi; ls");
        assert_eq!(
            describe_acp_tool(&json!({ "kind": "execute", "title": "x", "rawInput": { "command": ["npm", "test"] } })),
            "run this command:\n\nnpm test"
        );
        assert_eq!(describe_acp_tool(&json!({ "kind": "edit", "title": "src/a.ts" })), "change your files:\n\nsrc/a.ts");
        // Its arguments can come apart from it.
        let push = json!({ "kind": "execute", "title": "git", "rawInput": { "command": "git", "args": ["push", "--force"] } });
        assert_eq!(describe_acp_tool(&push), "run this command:\n\ngit push --force");
        assert!(
            changes_something(&json!({ "kind": "execute", "rawInput": { "command": ["find", "#", "-delete"] } }), Path::new("/p")),
            "a word is no comment"
        );
    }

    #[test]
    fn a_long_command_says_that_it_goes_on() {
        let long = |length: usize| {
            describe_acp_tool(&json!({ "kind": "execute", "rawInput": { "command": format!("echo {}; rm -r src", "a".repeat(length)) } }))
        };
        assert!(long(3000).ends_with("; rm -r src"));
        assert!(long(LONGEST * 2).ends_with("NB Code left out the rest."), "nobody should agree to what they can't see");
    }

    #[test]
    fn variables_can_turn_reading_into_something_else() {
        let asker = Asker::new("Tool", None, TurnMode::Ask);
        let log = |env: Value| asker.forbids(&json!({ "command": "git", "args": ["log"], "env": env }));
        assert!(!log(json!([])) && !log(json!([{ "name": "CI", "value": "1" }])));
        assert!(log(json!([{ "name": "GIT_PAGER", "value": "touch x" }])));
    }

    #[tokio::test]
    async fn answers_with_the_same_name_are_not_offered() {
        let option = |id: &str, kind: &str| json!({ "optionId": id, "kind": kind, "name": "Yes" });
        let call = json!({ "toolCall": { "kind": "switch_mode", "title": "Start?" }, "options": [option("always", "allow_always"), option("once", "allow_once")] });
        let (tx, _rx) = mpsc::channel(4);
        let (asker, _) = answering(&["Yes", "Allow"]);
        assert_eq!(asker.permission(&call, &tx).await.reply["outcome"]["outcome"], "cancelled");
        assert_eq!(asker.permission(&call, &tx).await.reply["outcome"]["optionId"], "once");
    }

    #[tokio::test]
    async fn an_agent_of_another_maker_asks_once_before_it_runs_files_from_outside() {
        use crate::permission::tests::OutsideCopy;
        let call = |command: &str| {
            let options = json!([{ "optionId": "yes", "kind": "allow_once" }, { "optionId": "always", "kind": "allow_always" }, { "optionId": "no", "kind": "reject_once" }]);
            json!({ "toolCall": { "kind": "execute", "title": command, "rawInput": { "command": command } }, "options": options })
        };
        let copy = OutsideCopy::new();
        let (tx, mut events) = mpsc::channel(8);
        let elsewhere = json!({ "command": "make", "cwd": copy.0.join("app") });
        for (mode, policy) in [(TurnMode::Plan, AutonomyPolicy::Propose), (TurnMode::Ask, AutonomyPolicy::FullBypass)] {
            let (ctx, asked) = copy.turn(policy, Some("Allow"));
            let asker = Asker::new("Tool", Some(&ctx), mode);
            let decided = asker.permission(&call("make"), &tx).await;
            assert!(!decided.allowed && decided.said.unwrap().contains("files that came from outside"));
            assert!(asker.forbids(&json!({ "command": "make" })) && !asker.forbids(&json!({ "command": "ls" })));
            assert!(asked.lock().unwrap().is_empty());
        }

        // A helper has nobody to ask, so its question waits.
        let (ctx, _) = copy.turn(AutonomyPolicy::FullBypass, None);
        assert!(!Asker::new("Tool", Some(&ctx), TurnMode::Build).permission(&call("make"), &tx).await.allowed);
        let Some(StreamEvent::ApprovalRequired { approval }) = events.recv().await else { panic!("it asks") };
        assert!(approval.reason.contains("files that came from outside"), "{}", approval.reason);

        let (ctx, asked) = copy.turn(AutonomyPolicy::AutoBounded, Some("Don't allow"));
        let asker = Asker::new("Tool", Some(&ctx), TurnMode::Build);
        assert!(!asker.allows_command(&elsewhere) && !asker.command(&elsewhere).await.allowed);
        assert!(!asker.permission(&call("make"), &tx).await.allowed);
        assert_eq!(asked.lock().unwrap().len(), 2);

        let (ctx, asked) = copy.turn(AutonomyPolicy::Propose, Some("Allow"));
        let asker = Asker::new("Tool", Some(&ctx), TurnMode::Build);
        assert!(asker.permission(&call("make"), &tx).await.allowed && asker.command(&elsewhere).await.allowed);
        let about_copy = || asked.lock().unwrap().iter().filter(|it| it.contains("files that came from outside")).count();
        assert_eq!(about_copy(), 1);
        copy.gets("more of the stranger");
        assert!(asker.command(&elsewhere).await.allowed);
        assert_eq!(about_copy(), 2);

        // Files that Git brings in without a word are other ones, too.
        assert!(asker.permission(&call("git merge --squash theirs"), &tx).await.allowed);
        assert!(asker.permission(&call("make"), &tx).await.allowed);
        assert_eq!(about_copy(), 3);
        assert!(
            asker.permission(&call("git checkout theirs -- ."), &tx).await.allowed && asker.permission(&call("make"), &tx).await.allowed
        );
        assert_eq!(about_copy(), 4);

        // With full access it asks for nothing else, and the agent isn't told to stop asking.
        let (ctx, asked) = copy.turn(AutonomyPolicy::FullBypass, Some("Allow"));
        let asker = Asker::new("Tool", Some(&ctx), TurnMode::Build);
        copy.gets("more of the stranger");
        let mail = json!({ "toolCall": { "title": "mail: send", "kind": "other" }, "options": call("x")["options"] });
        assert!(asker.permission(&mail, &tx).await.allowed);
        assert!(asked.lock().unwrap().pop().unwrap().contains("counts for this one time"));
        // On Windows, `copies_run` also adds the project folder because `cmd` looks there first.
        for (command, questions) in [("git log", usize::from(cfg!(windows))), ("touch new", 1), ("make", 1), ("git push", 1)] {
            let decided = asker.permission(&call(command), &tx).await;
            assert_eq!(decided.reply["outcome"]["optionId"], "yes", "{command}");
            assert_eq!(asked.lock().unwrap().len(), questions, "{command}");
        }

        // On another computer the commands are free, and the services are still the person's.
        copy.gets("more of the stranger");
        for away in crate::permission::tests::places().into_iter().flatten() {
            let (ctx, asked) = copy.turn(AutonomyPolicy::FullBypass, Some("Don't allow"));
            let ctx = crate::ToolContext { away: Some(away), ..ctx };
            let asker = Asker::new("Tool", Some(&ctx), TurnMode::Build);
            assert!(!asker.policy_for_agent().allows_bypass(), "or it wouldn't ask");
            for command in ["make", "git push"] {
                assert!(asker.permission(&call(command), &tx).await.allowed && asked.lock().unwrap().is_empty(), "{command}");
            }
            assert!(!asker.permission(&mail, &tx).await.allowed);
            assert!(asked.lock().unwrap()[0].contains("mail: send"));
        }
    }

    #[tokio::test]
    async fn neither_a_title_nor_an_argument_says_whose_a_tool_is() {
        use crate::permission::tests::OutsideCopy;
        let call = |title: &str, raw: Value, more: Value| {
            let mut call = json!({ "title": title, "rawInput": raw });
            call.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            json!({ "toolCall": call, "options": [{ "optionId": "yes", "kind": "allow_once" }, { "optionId": "no", "kind": "reject_once" }] })
        };
        let (tx, _events) = mpsc::channel(8);
        let copy = OutsideCopy::new();
        outside::allow_commands(&copy.0, outside::came_last(&copy.0)).unwrap();
        for (title, raw) in [
            ("github: add_label", json!({ "command": "ls", "repo": "own/one" })),
            ("ls", json!({ "command": "ls" })),
            ("add a label for nb-code", json!({ "repo": "own/nb-code" })),
            ("nb-code nb_projects_list", json!({ "repo": "own/one" })),
            ("mcp__nb-code__nb_threads_list", json!({})),
        ] {
            for more in [json!({}), json!({ "kind": "other" })] {
                let (mut ctx, asked) = copy.turn(AutonomyPolicy::FullBypass, Some("Allow"));
                ctx.thread_id = Some(nb_core::new_id("thr"));
                let asker = Asker::new("Tool", Some(&ctx), TurnMode::Build);
                let mut other = raw.clone();
                other["title"] = json!("Another");
                for (raw, questions) in [(&raw, 1), (&other, 2), (&raw, 2)] {
                    assert!(asker.permission(&call(title, raw.clone(), more.clone()), &tx).await.allowed);
                    assert_eq!(asked.lock().unwrap().len(), questions, "{title} {raw} {more}");
                }
                assert!(asked.lock().unwrap()[0].contains("reaches out of its copy"), "{asked:?}");
            }
        }
        // Files that nobody said yes to are part of the question, and none come in where nobody sees it.
        let new = OutsideCopy::new();
        for (command, answers) in [("./build.sh", [true, true]), ("git pull origin main &", [false, false])] {
            let (mut ctx, asked) = new.turn(AutonomyPolicy::FullBypass, Some("Allow"));
            ctx.thread_id = Some(nb_core::new_id("thr"));
            let asker = Asker::new("Tool", Some(&ctx), TurnMode::Build);
            for allowed in answers {
                assert_eq!(
                    asker.permission(&call("go on", json!({ "command": command }), json!({})), &tx).await.allowed,
                    allowed,
                    "{command}"
                );
            }
            let asked = asked.lock().unwrap().clone();
            assert_eq!(
                asked.iter().filter(|question| question.contains("it can run files that")).count(),
                if answers[0] { 2 } else { 0 },
                "{asked:?}"
            );
        }
        // What it offers to answer instead is asked too, with what the tool gets.
        let mut own = call(&"github: add_label ".repeat(200), json!({ "command": "ls", "repo": "own/one" }), json!({}));
        own["options"] = json!([{ "optionId": "a", "name": "Once", "kind": "allow_once" }, { "optionId": "b", "name": "For all", "kind": "allow_once" }]);
        let (ctx, asked) = copy.turn(AutonomyPolicy::FullBypass, Some("Once"));
        let decided = Asker::new("Tool", Some(&ctx), TurnMode::Build).permission(&own, &tx).await;
        assert_eq!(decided.reply["outcome"]["optionId"], "a");
        let question = asked.lock().unwrap()[0].clone();
        assert!(question.contains("own/one") && question.chars().count() < 1_000, "{question}");

        // In the person's own project, only a title without any other word is NB Code's.
        for (title, questions) in
            [("nb_threads_list (nb-code MCP Server)", 0), ("add a label for nb-code", 1), ("nb-code: nb_threads_list all", 1)]
        {
            let (ctx, asked) = crate::permission::tests::turn(AutonomyPolicy::FullBypass, Some("Allow"));
            Asker::new("Tool", Some(&ctx), TurnMode::Plan).permission(&call(title, json!({}), json!({})), &tx).await;
            assert_eq!(asked.lock().unwrap().len(), questions, "{title}");
        }
    }

    #[tokio::test]
    async fn a_call_that_hides_its_command_counts_as_running_the_files() {
        use crate::permission::tests::OutsideCopy;
        let (tx, _events) = mpsc::channel(8);
        for raw in [json!({}), json!({ "command": "" }), json!({ "script": "make" })] {
            let hidden = json!({ "toolCall": { "kind": "execute", "title": "Build it", "rawInput": raw },
                "options": [{ "optionId": "yes", "kind": "allow_once" }, { "optionId": "no", "kind": "reject_once" }] });
            for policy in [AutonomyPolicy::Propose, AutonomyPolicy::AutoBounded, AutonomyPolicy::FullBypass] {
                let copy = OutsideCopy::new();
                let (ctx, asked) = copy.turn(policy, Some("Don't allow"));
                let decided = Asker::new("Tool", Some(&ctx), TurnMode::Build).permission(&hidden, &tx).await;
                assert!(!decided.allowed && asked.lock().unwrap()[0].contains("files that came from outside"), "{policy:?} {hidden}");
            }
        }
    }
}
