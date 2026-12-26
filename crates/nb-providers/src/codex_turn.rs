//! Runs one reply through Codex's app server, which takes messages and asks questions while it works.

use crate::ToolContext;
use crate::cli_bridges::{
    self, STEER_CHECK, asks_for_each_command, codex_effort, codex_home, codex_nb_mcp_server, failure, has_own_server, last_user_message,
    looks_in_a_copy, may_write, recent_messages, say_session_gone, session_to_resume, text_of,
};
use crate::cli_process::policy_of;
use crate::codex_events::CodexEvents;
use crate::codex_questions::{CodexQuestions, Settled};
use crate::codex_server::{self, CodexServer, Ended, Refused, TooOld, answer_to};
use crate::sandbox::SandboxPolicy;
use crate::seal::Seal;
use crate::types::*;
use anyhow::{Context, Result};
use nb_core::goals::GoalCheck;
use nb_core::{AgentCli, ProviderInstanceConfig, TurnMode};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// What a project's supervision setting is in Codex's own terms.
struct Limits {
    approval: Value,
    sandbox: Value,
}

impl Limits {
    fn of(req: &ModelRequest, ctx: Option<&ToolContext>) -> Self {
        // On another computer its commands stay as free as they are, and it passes on what connectors ask anyway.
        let policy = ctx.map(|c| if c.away.is_some() { c.live_autonomy_policy() } else { c.policy_for_agents() }).unwrap_or_default();
        let attended = ctx.is_some_and(|c| c.ask_user.is_some());
        // Codex then asks nothing itself, but still passes on what connectors ask.
        let connectors_only = json!({ "granular": { "mcp_elicitations": true, "rules": false, "sandbox_approval": false } });
        let project = |network: bool| json!({ "type": "workspaceWrite", "networkAccess": network });
        let (approval, sandbox) = if looks_in_a_copy(req, ctx) {
            (connectors_only, project(policy.allows_bypass()))
        } else if !may_write(req, ctx) {
            (connectors_only, json!({ "type": "readOnly" }))
        } else if policy.allows_bypass() {
            (connectors_only, json!({ "type": "dangerFullAccess" }))
        } else if !attended {
            // Not "never": Codex would then refuse NB Code's own tools too, which a helper needs to lead others.
            (connectors_only, project(false))
        } else if policy.allows_mutating_shell() {
            (json!("on-request"), project(false))
        } else {
            // Every command is the user's decision here, so the ones they allow may use the network.
            (json!("untrusted"), project(true))
        };
        // Codex runs what it takes for harmless by its name alone. That can be a new file, so nothing of it gets out.
        let (approval, sandbox) = match asks_for_each_command(ctx, &req.cwd) {
            true if sandbox["type"] == "workspaceWrite" => (json!("untrusted"), project(false)),
            true => (json!("untrusted"), sandbox),
            false => (approval, sandbox),
        };
        // Then NB Code holds all of Codex. Its own sandbox would let it read keys, and macOS starts none inside of another.
        let is_held = ctx.is_some_and(|c| c.live_sandbox_mode().is_active());
        Self { approval, sandbox: if is_held { json!({ "type": "dangerFullAccess" }) } else { sandbox } }
    }
}

/// The sandbox of the chat, when it has one. In a reply that changes nothing the project is closed too, which otherwise
/// Codex sees to.
fn held(req: &ModelRequest, ctx: Option<&ToolContext>) -> Option<ToolContext> {
    let mut held = ctx.filter(|c| c.live_sandbox_mode().is_active())?.clone();
    if !may_write(req, ctx) && !looks_in_a_copy(req, ctx) {
        held.seal = Some(Seal { closed: vec![req.cwd.clone().into()], ..Default::default() });
    }
    Some(held)
}

/// Drives Codex with the user's own login, or the server set up for this provider.
pub async fn run_codex_turn(
    provider: &ProviderInstanceConfig,
    req: ModelRequest,
    tool_ctx: Option<ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
) -> Result<TurnOutcome> {
    let ctx = tool_ctx.as_ref();
    let full_access = ctx.is_some_and(|c| c.has_full_access());
    let error = match Reply::open(provider, &req, ctx, ctx.and_then(|c| c.thread_id.as_deref()), full_access, None, &tx).await {
        Ok(reply) => return reply.run().await,
        Err(error) => error,
    };
    match error.downcast::<TooOld>() {
        Ok(old) if ctx.is_some_and(|c| c.has_strangers_files() && c.live_sandbox_mode().is_active()) => {
            anyhow::bail!("{old}, and can't run on files that came from outside in the sandbox. Update Codex")
        }
        Ok(old) if ctx.is_some_and(|c| c.live_sandbox_mode().is_active()) => {
            anyhow::bail!("{old}, and can't run in the sandbox of this chat. Update Codex, or turn off the sandbox")
        }
        // `codex exec` can't leave its tools out, and what a single question is about may come from a stranger.
        Ok(old) if ctx.is_none() => anyhow::bail!("{old}. Update Codex to use it for this"),
        Ok(old) => cli_bridges::run_codex_exec_turn(provider, req, tool_ctx, tx, &old).await,
        Err(error) => Err(explained(provider, error, &tx).await),
    }
}

/// Has Codex summarise its memory of a thread to make room. Returns `None` when it has none that could be.
pub async fn compact_codex_session(
    provider: &ProviderInstanceConfig,
    req: &ModelRequest,
    thread: &str,
    full_access: bool,
    sandbox: SandboxPolicy,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<Option<TurnOutcome>> {
    let full_access = full_access && !nb_core::outside::is_strangers(Path::new(&req.cwd));
    let mut reply = match Reply::open(provider, req, None, Some(thread), full_access, Some(sandbox), tx).await {
        Ok(reply) if reply.resumed => reply,
        Ok(reply) => {
            reply.server.stop().await;
            return Ok(None);
        }
        Err(error) if error.is::<TooOld>() => return Ok(None),
        Err(error) => return Err(explained(provider, error, tx).await),
    };
    reply.unread.clear();
    reply.compacting = true;
    let id = reply.server.request("thread/compact/start", json!({ "threadId": reply.session }));
    reply.sent.insert(id, Sent::Compaction);
    reply.run().await.map(Some)
}

/// Puts what Codex said into words for the user. Errors of NB Code's own already are.
async fn explained(provider: &ProviderInstanceConfig, error: anyhow::Error, tx: &mpsc::Sender<StreamEvent>) -> anyhow::Error {
    match provider.driver.cli() {
        Some(cli) if error.is::<Ended>() || error.is::<Refused>() => failure(&cli, FAILED, &error.to_string(), false, false, tx).await,
        _ => error,
    }
}

const FAILED: &str = "codex_cli_failed";

/// How long to wait for the next turn towards a goal.
const NEXT_TURN: Duration = Duration::from_secs(20);

/// Something to tell Codex.
struct Message {
    text: String,
    /// How many messages of the inbox it is made of. They stay there until Codex reads them.
    from_inbox: usize,
}

impl Message {
    fn own(text: String) -> Self {
        Self { text, from_inbox: 0 }
    }
}

/// A request whose answer comes later.
enum Sent {
    Start,
    Goal,
    Compaction,
    /// Holds the message and its id, in case the turn ends before Codex reads it.
    Steer(String, Message),
}

struct Reply<'a> {
    server: CodexServer,
    /// Where Codex runs, when that isn't this computer.
    away: Option<crate::away::Away>,
    only_sent: bool,
    cli: AgentCli,
    req: &'a ModelRequest,
    tx: &'a mpsc::Sender<StreamEvent>,
    started: Instant,
    limits: Limits,
    effort: Option<&'static str>,
    session: String,
    setup: Value,
    /// The thread in NB Code. `None` for a helper, which ends with its reply.
    chat: Option<String>,
    /// Asked something without a chat, so Codex has no tools.
    is_single_question: bool,
    /// Whether the session knows the conversation so far.
    resumed: bool,
    /// The turn Codex works on. A reply has several when messages arrive between them.
    turn: Option<String>,
    /// The turn that ended last, and whether Codex broke it off.
    ended: String,
    interrupted: bool,
    sent: HashMap<i64, Sent>,
    /// Messages Codex has not had yet.
    unread: Vec<Message>,
    /// How many messages of the inbox each one is made of that Codex has yet to read.
    unheard: HashMap<String, usize>,
    /// The running turn takes no messages, so they wait for the next one.
    deaf: bool,
    /// The goal to give Codex once it works on the message.
    goal: Option<String>,
    /// Codex goes on with one turn after another until its goal is reached.
    has_goal: bool,
    /// What Codex called the state of the goal last.
    goal_status: String,
    /// The goal may not go on, whatever Codex thinks: it reached its limit, or the person paused or changed it.
    goal_ended: bool,
    /// When the last turn ended.
    idle_since: Instant,
    /// Codex shortens its memory of the conversation, in a turn of its own.
    compacting: bool,
    events: CodexEvents,
    questions: CodexQuestions<'a>,
    /// Nobody has to allow NB Code's tools to lead other agents here.
    leads: bool,
    outcome: TurnOutcome,
    failure: Option<String>,
}

impl<'a> Reply<'a> {
    async fn open(
        provider: &ProviderInstanceConfig,
        req: &'a ModelRequest,
        ctx: Option<&'a ToolContext>,
        thread: Option<&str>,
        full_access: bool,
        sandbox: Option<SandboxPolicy>,
        tx: &'a mpsc::Sender<StreamEvent>,
    ) -> Result<Self> {
        let started = Instant::now();
        let limits = Limits::of(req, ctx);
        let mut config = json!({ "tools.update_plan.enabled": true });
        // Not whether they may change anything: that differs from one message to the next, and the server goes on.
        // `CodexQuestions` holds them to it.
        // In the sandbox it does not go on, because that can't change while it runs.
        let held = held(req, ctx);
        let mut caller = match held {
            Some(_) => cli_bridges::caller_in_sandbox(ctx, req.mode),
            None => cli_bridges::caller(ctx, TurnMode::Build),
        };
        if ctx.is_none() {
            caller.extend(thread.map(|id| ("NB_CODE_THREAD_ID", id.to_string())));
        }
        let away = ctx.and_then(|c| c.away.as_ref());
        let is_single_question = ctx.is_none() && thread.is_none();
        // NB Code's own tools act on this computer, so an agent on another one doesn't get them.
        if away.is_none()
            && !is_single_question
            && let Some(nb_code) = codex_nb_mcp_server(&caller)
        {
            config["mcp_servers.nb_code"] = nb_code;
        }
        if let Some(window) = req.context_window_override {
            config["model_context_window"] = json!(window);
        }
        // What a session keeps from when it was opened. The rest goes with each turn.
        let folder = Path::new(&req.cwd);
        let there = away.map_or_else(|| req.cwd.clone(), |away| away.path_there(folder));
        let kept_off = if full_access { Vec::new() } else { nb_core::git::for_an_agent(nb_core::git::left_out(folder)).await };
        let mut setup = json!({ "provider": provider, "cwd": req.cwd, "config": config, "kept_off": kept_off });
        setup["is_strangers"] = json!(nb_core::outside::is_strangers(folder));
        setup["sandbox"] = json!(held.as_ref().map(|held| (held.sandbox_setup(), held.seal.as_ref().map(|seal| &seal.closed))));
        let sandbox = held.as_ref().map(|held| policy_of(held, &req.cwd)).or(sandbox);
        let earlier = session_to_resume(req);
        setup["session"] = json!(earlier);
        // Nothing is left running on another computer after a reply.
        let chat = thread.map(String::from).filter(|_| req.lane_id.is_none() && away.is_none());
        let kept = match &chat {
            Some(chat) => codex_server::take(chat, &setup).await,
            None => None,
        };
        let is_open = kept.is_some();
        let mut server = match kept {
            Some(server) => server,
            None => CodexServer::start(provider, folder, !full_access, &caller, sandbox, away).await?,
        };
        let _ = tx
            .send(StreamEvent::Meta {
                provider_id: provider.id.clone(),
                model: req.model.clone(),
                node: Some("codex".into()),
                endpoint: (!has_own_server(provider)).then(|| "api.openai.com".into()),
            })
            .await;
        if is_single_question {
            leave_out_tools(&mut server, &req.cwd, &mut config).await?;
        }
        let (session, resumed) = match earlier {
            Some(id) if is_open => (id, true),
            earlier => open_session(&mut server, req, &there, &limits, config, earlier, tx).await?,
        };
        setup["session"] = json!(session);
        let message = last_user_message(req);
        let history = if resumed { String::new() } else { recent_messages(req) };
        let first = if history.is_empty() { message.to_string() } else { format!("{history}\n\n---\nUser request:\n{message}") };
        Ok(Self {
            server,
            away: away.cloned(),
            cli: provider.driver.cli().context("Codex has a command")?,
            tx,
            started,
            limits,
            effort: codex_effort(&req.effort, &req.model, codex_home(provider).as_deref()),
            is_single_question,
            only_sent: crate::tools::only_sent(ctx),
            resumed,
            turn: None,
            ended: String::new(),
            interrupted: false,
            sent: HashMap::new(),
            unread: vec![Message::own(first)],
            unheard: HashMap::new(),
            deaf: false,
            goal: req.goal.as_ref().map(|goal| goal.text.clone()),
            has_goal: false,
            goal_status: String::new(),
            goal_ended: false,
            idle_since: started,
            compacting: false,
            events: CodexEvents::default(),
            questions: CodexQuestions::new(ctx, &there, req.mode),
            leads: !req.mode.only_reads() && cli_bridges::leads_or_is_led(ctx),
            outcome: TurnOutcome { node: Some("codex".into()), provider_session_id: Some(session.clone()), ..Default::default() },
            session,
            setup,
            chat,
            failure: None,
            req,
        })
    }

    async fn run(mut self) -> Result<TurnOutcome> {
        self.deliver().await?;
        while !self.is_over() {
            tokio::select! {
                message = self.server.next() => match message? {
                    Some(message) => self.read(message).await,
                    None => self.failure = Some(self.server.last_words().await),
                },
                settled = self.questions.settled() => self.settle(settled),
                () = tokio::time::sleep(STEER_CHECK) => {}
            }
            self.take_added();
            if self.failure.is_none() {
                self.deliver().await?;
            }
        }
        self.outcome.goal = self.goal_check();
        let reason = if self.interrupted { "interrupted" } else { "stop" };
        if self.failure.is_some() || self.goal_ended {
            // Codex may be in its next turn towards the goal already, where nobody would see it.
            tokio::spawn(self.server.stop());
            // What the user said to a question goes where their other unread messages are, so that none is lost.
            if let Some(inbox) = &self.req.steering_inbox {
                let answers = self.unread.into_iter().filter(|message| message.from_inbox == 0).map(|message| message.text);
                let mut inbox = inbox.lock().expect("steering inbox lock");
                answers.for_each(|answer| inbox.push("", answer));
            }
            if let Some(detail) = self.failure {
                return Err(failure(&self.cli, FAILED, &detail, false, true, self.tx).await);
            }
            self.outcome.done(reason, self.started, self.tx).await;
            return Ok(self.outcome);
        }
        if self.has_goal {
            // It must not start again by itself where nobody sees it.
            let _ = self.server.call("thread/goal/set", json!({ "threadId": self.session, "status": "paused" })).await;
        }
        match self.chat {
            Some(chat) => codex_server::keep(self.server, chat, self.session, self.setup, self.events.helpers()),
            None => drop(tokio::spawn(self.server.stop())),
        }
        self.outcome.done(reason, self.started, self.tx).await;
        Ok(self.outcome)
    }

    fn is_over(&self) -> bool {
        let working = self.turn.is_some() || !self.sent.is_empty() || !self.unread.is_empty() || self.questions.any_open();
        // The next turn for a goal starts within milliseconds. When none comes, Codex has given up on it.
        let goes_on = self.compacting || (self.has_goal && self.idle_since.elapsed() < NEXT_TURN);
        self.failure.is_some() || self.goal_ended || !(working || goes_on)
    }

    /// How the goal stands at the end of the reply. `None` when Codex doesn't say, so NB Code checks it.
    fn goal_check(&self) -> Option<GoalCheck> {
        self.req.goal.as_ref()?;
        let said = in_short(self.outcome.last_words());
        match self.goal_status.as_str() {
            "complete" => Some(GoalCheck::Met(said)),
            "blocked" => Some(GoalCheck::NeedsPerson(said)),
            _ => self.goal_ended.then_some(GoalCheck::NotMet(said)),
        }
    }

    /// Picks up what the user has added since the last look.
    fn take_added(&mut self) {
        let Some(inbox) = &self.req.steering_inbox else { return };
        let added = inbox.lock().expect("steering inbox lock").give();
        self.unread.extend(added.into_iter().map(|message| Message { text: message.text, from_inbox: 1 }));
    }

    /// Codex has read a message. What it wrote before that stays above it.
    async fn heard(&mut self, id: &str) {
        let read = self.unheard.remove(id).unwrap_or(0);
        if read == 0 {
            return;
        }
        if let Some(inbox) = &self.req.steering_inbox {
            inbox.lock().expect("steering inbox lock").read(read);
        }
        self.outcome.keep_reply();
        let _ = self.tx.send(StreamEvent::SteerApplied { messages: read }).await;
    }

    /// Hands Codex the messages it hasn't had: into the turn it works on, or as a new one.
    async fn deliver(&mut self) -> Result<()> {
        if self.unread.is_empty() || self.deaf || self.sent.values().any(|sent| matches!(sent, Sent::Start)) {
            return Ok(());
        }
        if let Some(turn) = self.turn.clone() {
            for message in std::mem::take(&mut self.unread) {
                let name = nb_core::new_id("msg");
                self.unheard.insert(name.clone(), message.from_inbox);
                let input = input(&message.text, self.away.as_ref(), self.only_sent).await?;
                let steer = json!({ "threadId": self.session, "expectedTurnId": turn, "clientUserMessageId": name, "input": input });
                let id = self.server.request("turn/steer", steer);
                self.sent.insert(id, Sent::Steer(name, message));
            }
            return Ok(());
        }
        let name = nb_core::new_id("msg");
        self.unheard.insert(name.clone(), self.unread.iter().map(|message| message.from_inbox).sum());
        let text = std::mem::take(&mut self.unread).into_iter().map(|message| message.text).collect::<Vec<_>>().join("\n\n");
        let mut start = json!({
            "threadId": self.session,
            "clientUserMessageId": name,
            "input": input(&text, self.away.as_ref(), self.only_sent).await?,
            "approvalPolicy": self.limits.approval,
            "approvalsReviewer": "user",
            "sandboxPolicy": self.limits.sandbox,
            // Codex goes on with the speed and the mode of the turn before, so the usual ones are said as well.
            "serviceTier": Some(&self.req.speed).filter(|speed| !speed.is_empty()),
        });
        if !self.req.model.is_empty() {
            start["model"] = json!(self.req.model);
        }
        if let Some(effort) = self.effort {
            start["effort"] = json!(effort);
            let mode = if self.req.mode == TurnMode::Plan { "plan" } else { "default" };
            // These win over the two above. Without instructions Codex takes its own for the mode.
            let settings = json!({ "model": self.req.model, "reasoning_effort": effort, "developer_instructions": null });
            start["collaborationMode"] = json!({ "mode": mode, "settings": settings });
        }
        let id = self.server.request("turn/start", start);
        self.sent.insert(id, Sent::Start);
        Ok(())
    }

    fn settle(&mut self, settled: Settled) {
        match settled {
            Settled::Answer { request, answer, words, coming } => {
                self.server.coming.extend(coming);
                self.server.answer(&request, answer);
                // Codex only hears yes or no, so what the user said instead follows as a message.
                self.unread.extend(words.map(Message::own));
            }
            Settled::Tell(answer) => self.unread.push(Message::own(answer)),
            Settled::Nothing => {}
        }
    }

    async fn read(&mut self, message: Value) {
        let (method, params) = (text_of(&message, "method"), &message["params"]);
        if method.is_empty() {
            return self.read_answer(&message);
        }
        if message.get("id").is_some() {
            if self.leads && method == "mcpServer/elicitation/request" && leads_other_agents(params) {
                return self.server.answer(&message["id"], json!({ "action": "accept", "content": {}, "_meta": null }));
            }
            let changed = self.events.changed_by(text_of(params, "itemId"));
            return self.questions.take(&mut self.server, &message, changed);
        }
        if method == "serverRequest/resolved" {
            return self.questions.withdraw(&params["requestId"]);
        }
        // `TOOL_FEATURES` can't name what a newer Codex brings.
        if self.is_single_question && method == "item/started" && !ONLY_SAYS.contains(&text_of(&params["item"], "type")) {
            return self.failure = Some("it wanted to use a tool, and this question comes without any.".into());
        }
        // Helpers Codex starts report under sessions of their own.
        if params["threadId"].as_str().is_some_and(|thread| thread != self.session) {
            return;
        }
        match method {
            "turn/started" => {
                self.turn = params["turn"]["id"].as_str().map(String::from);
                self.deaf = false;
                // Told right away, because a reply can be stopped at any moment.
                let _ = self.tx.send(StreamEvent::Session { id: self.session.clone(), turn: self.turn.clone() }).await;
            }
            "turn/completed" => {
                self.turn = None;
                self.ended = text_of(&params["turn"], "id").into();
                self.interrupted = params["turn"]["status"] == "interrupted";
                self.deaf = false;
                self.compacting = false;
                self.idle_since = Instant::now();
                if self.has_goal {
                    // Codex has no limits of its own. A goal it set itself, without the thread having one, has none at all.
                    let said = in_short(self.outcome.last_words());
                    self.goal_ended = !self.req.goal.as_ref().is_some_and(|goal| (goal.go_on)(&said));
                }
                if self.has_goal && !self.goal_ended {
                    self.events.goes_on();
                }
                self.questions.turn_ended();
                if params["turn"]["status"] == "failed" {
                    self.failure = Some(reason(&params["turn"]["error"]));
                }
            }
            // A refused login stays refused, however often Codex tries.
            "error" if is_refused_login(&params["error"]) => self.failure = Some(reason(&params["error"])),
            "thread/goal/updated" => {
                self.goal_status = text_of(&params["goal"], "status").into();
                self.has_goal = self.goal_status == "active";
                self.idle_since = Instant::now();
            }
            "thread/goal/cleared" => {
                self.goal_status.clear();
                self.has_goal = false;
            }
            "item/started" if params["item"]["type"] == "userMessage" => self.heard(text_of(&params["item"], "clientId")).await,
            // What a resumed session had used before.
            "thread/tokenUsage/updated" if self.turn.is_none() && self.ended.is_empty() => {}
            _ => {
                if let Some(questions) = self.events.read(method, params, &mut self.outcome, self.tx).await {
                    self.questions.take_message(&questions);
                }
            }
        }
    }

    fn read_answer(&mut self, message: &Value) {
        let Some(id) = message["id"].as_i64() else { return };
        let (Some(sent), Some(answer)) = (self.sent.remove(&id), answer_to(id, message)) else { return };
        match (sent, answer) {
            (Sent::Start, Ok(started)) => {
                self.turn = started["turn"]["id"].as_str().filter(|id| *id != self.ended).map(String::from);
                if let Some(goal) = self.goal.take() {
                    // Now rather than earlier, so that the first turn is about the message itself.
                    let goal = json!({ "threadId": self.session, "objective": goal, "status": "active" });
                    let id = self.server.request("thread/goal/set", goal);
                    self.sent.insert(id, Sent::Goal);
                }
            }
            (Sent::Compaction, Err(error)) => self.failure = Some(error.to_string()),
            (Sent::Goal | Sent::Compaction, Ok(_)) => {}
            // The message itself is on its way, so this costs only the going on.
            (Sent::Goal, Err(error)) => tracing::warn!("Codex did not take the goal: {error}"),
            (Sent::Start, Err(error)) => self.failure = Some(error.to_string()),
            (Sent::Steer(..), Ok(_)) => {}
            (Sent::Steer(name, message), Err(_)) => {
                // Too late for this turn, or it is one that can't be talked to.
                self.deaf = self.turn.is_some();
                self.unheard.remove(&name);
                self.unread.push(message);
            }
        }
    }
}

/// Whether Codex asks about one of NB Code's tools to lead other agents.
fn leads_other_agents(params: &Value) -> bool {
    let details = &params["_meta"];
    // Codex 0.150 names the tool only in the message: Allow the … MCP server to run tool "…"?
    let tool = details["tool_name"].as_str().or(text_of(params, "message").split('"').nth(1)).unwrap_or_default();
    details["codex_approval_kind"] == "mcp_tool_call" && params["serverName"] == "nb_code" && cli_bridges::is_orchestration_tool(tool)
}

/// The first words of what Codex wrote, which stand for its check: it says how the goal is, but not why.
fn in_short(said: &str) -> String {
    let line =
        said.lines().map(|line| line.trim().trim_start_matches(['#', '*', '-', '>', ' '])).find(|line| !line.is_empty()).unwrap_or("");
    let line = line.replace(['*', '`'], "");
    if line.chars().count() <= 200 { line } else { format!("{}…", line.chars().take(199).collect::<String>().trim_end()) }
}

/// The steps of a reply that only consist of words.
const ONLY_SAYS: [&str; 5] = ["userMessage", "agentMessage", "reasoning", "plan", "contextCompaction"];

/// What gives Codex tools of its own. A version that doesn't know one of them passes over it.
const TOOL_FEATURES: [&str; 17] = [
    "apps",
    "browser_use",
    "browser_use_external",
    "code_mode_host",
    "computer_use",
    "goals",
    "hooks",
    "image_generation",
    "in_app_browser",
    "js_repl",
    "multi_agent",
    "plugins",
    "remote_plugin",
    "shell_tool",
    "tool_suggest",
    "unified_exec",
    "view_image",
];

/// A single question brings everything it is about, some of it from people nobody knows. So Codex answers it without
/// commands, the web and the services its owner connected: words in a diff could have it read a file and send it away.
async fn leave_out_tools(server: &mut CodexServer, cwd: &str, config: &mut Value) -> Result<()> {
    let own = server
        .call("config/read", json!({ "includeLayers": false, "cwd": cwd }))
        .await
        .context("Codex did not say what it is connected to")?;
    let servers = own["config"]["mcp_servers"].as_object().into_iter().flatten();
    config["mcp_servers"] = servers.map(|(name, _)| (name.clone(), json!({ "enabled": false }))).collect::<Map<_, _>>().into();
    config["features"] = TOOL_FEATURES.iter().map(|name| (name.to_string(), json!(false))).collect::<Map<_, _>>().into();
    config["web_search"] = json!("disabled");
    Ok(())
}

/// Opens the earlier session or a new one. Returns its id and whether it knows the conversation.
async fn open_session(
    server: &mut CodexServer,
    req: &ModelRequest,
    folder: &str,
    limits: &Limits,
    config: Value,
    earlier: Option<String>,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<(String, bool)> {
    let account = server.call("account/read", json!({ "refreshToken": false })).await?;
    if account["requiresOpenaiAuth"] == true && account["account"].is_null() {
        return Err(Ended("Not logged in".into()).into());
    }
    let mut settings = json!({
        "cwd": folder,
        "approvalPolicy": limits.approval,
        "approvalsReviewer": "user",
        // One that may write would make Codex note in its own settings that the user trusts this folder, and start the
        // programs the project names. Each turn brings the limits it really has.
        "sandbox": "read-only",
        "config": config,
    });
    if !req.model.is_empty() {
        settings["model"] = json!(req.model);
    }
    if let Some(id) = earlier {
        let mut resume = settings.clone();
        let (session, turn) = SessionPoint::split(&id);
        resume["threadId"] = json!(session);
        resume["excludeTurns"] = json!(true);
        if let Some(turn) = turn {
            // The session goes on after this turn in another thread, or did before a rewind.
            resume["lastTurnId"] = json!(turn);
            resume["deferGoalContinuation"] = json!(true);
        }
        if turn.is_none() {
            clear_goal(server, session).await;
        }
        if let Some(session) = reopen(server, if turn.is_some() { "thread/fork" } else { "thread/resume" }, resume).await? {
            if turn.is_some() {
                clear_goal(server, &session).await;
            }
            return Ok((session, true));
        }
        say_session_gone("Codex", tx).await;
    }
    settings["developerInstructions"] = json!(req.system_prompt);
    let opened = server.call("thread/start", settings).await?;
    Ok((opened["thread"]["id"].as_str().context("Codex did not name its session")?.to_string(), false))
}

/// Forgets a goal that was stopped halfway. Codex would go on with it as soon as the session is open.
async fn clear_goal(server: &mut CodexServer, session: &str) {
    // Fails when there is none, or in a Codex without goals.
    let _ = server.call("thread/goal/clear", json!({ "threadId": session })).await;
}

/// Opens an earlier session or a copy of it. Returns its id, or `None` when Codex doesn't have it any more.
async fn reopen(server: &mut CodexServer, method: &str, params: Value) -> Result<Option<String>> {
    let started = Instant::now();
    loop {
        let refusal = match server.call(method, params.clone()).await {
            Ok(opened) => return Ok(Some(opened["thread"]["id"].as_str().context("Codex did not name its session")?.to_string())),
            Err(error) if error.is::<Refused>() => error.to_string(),
            Err(error) => return Err(error),
        };
        if !refusal.contains("active writer") {
            tracing::warn!("Codex could not reopen a session: {refusal}");
            return Ok(None);
        }
        // Usually the server of the last reply, which is about to be gone. Starting over would lose the conversation.
        if started.elapsed() > CLOSING {
            let text = "this conversation is open in another Codex window. Close it there, then send your message again.";
            return Err(Refused(text.into()).into());
        }
        tokio::time::sleep(STEER_CHECK).await;
    }
}

/// How long the last server of a session may take to let go of it.
const CLOSING: Duration = Duration::from_secs(5);

/// A message with its pictures attached.
async fn input(text: &str, away: Option<&crate::away::Away>, only_sent: bool) -> Result<Value> {
    let message = text.to_string();
    let images = move || crate::multimodal::extract_attached_media_paths(&message, only_sent).0;
    let images = tokio::task::spawn_blocking(images).await?;
    let there = |path: &std::path::PathBuf| away.map_or_else(|| path.to_string_lossy().into_owned(), |away| away.path_there(path));
    let images = images.iter().map(|path| json!({ "type": "localImage", "path": there(path) }));
    Ok(std::iter::once(json!({ "type": "text", "text": text })).chain(images).collect())
}

fn is_refused_login(error: &Value) -> bool {
    let info = &error["codexErrorInfo"];
    info == "unauthorized" || info.as_object().is_some_and(|kinds| kinds.values().any(|kind| kind["httpStatusCode"] == 401))
}

/// Why a turn failed, in Codex's words.
fn reason(error: &Value) -> String {
    let message = text_of(error, "message");
    let details = text_of(error, "additionalDetails");
    let said = if details.is_empty() || message.contains(details) { message.to_string() } else { format!("{message}: {details}") };
    if is_refused_login(error) && !said.contains("401") { format!("401 Unauthorized: {said}") } else { said }
}

#[cfg(test)]
// Most of these run a shell script in place of the real tool.
#[cfg_attr(not(unix), allow(unused_imports, dead_code))]
mod tests {
    use super::*;
    use crate::cli_bridges::tests::{Fake, error_code, request, text_sent};
    use crate::permission::tests::turn;
    use crate::types::tests::noted;
    use nb_core::AutonomyPolicy::{AutoBounded, FullBypass, Propose};
    use nb_core::ProviderDriverKind::{ClaudeCli, CodexCli, CursorCli, GrokAcp};

    /// Says what the real app server says, in Bash. `hear` reads one message and keeps it in the file `heard`.
    const SERVER: &str = r#"[ "$1" = app-server ] || exit 9
hear() {
  read -r line || exit 0; echo "$line" >> heard; id=${line#*'"id":'}; id=${id%%,*}
  name=${line#*'"clientUserMessageId":"'}; name=${name%%'"'*}
  case "$line" in *'"thread/goal/clear"'*) reply '{"cleared":false}'; hear;;
    *'"config/read"'*) reply '{"config":{"mcp_servers":{"mail":{"command":"mail"},"web-fetch":{"url":"https://a.test"}}}}'; hear;; esac
}
reply() { echo "{\"id\":$id,\"result\":$1}"; }
note() { echo "{\"method\":\"$1\",\"params\":{\"threadId\":\"s1\",\"turnId\":\"t1\",$2}}"; }
begin() { note turn/started "\"turn\":{\"id\":\"$1\"}"; }
end() { note turn/completed "\"turn\":{\"id\":\"$1\",\"status\":\"completed\"}"; }
reads() { note item/started "\"item\":{\"type\":\"userMessage\",\"id\":\"u\",\"clientId\":\"$name\"}"; }
text() { note item/completed "\"item\":{\"type\":\"agentMessage\",\"id\":\"$1\",\"text\":\"$2\"}"; }
hear; reply '{"userAgent":"nb_code/0.179.0 (Linux)"}'; hear
[ -n "$account" ] || account='{"account":{"type":"chatgpt"},"requiresOpenaiAuth":true}'
hear; reply "$account"
"#;
    const OPEN: &str = "hear; reply '{\"thread\":{\"id\":\"s1\"}}'; hear; reply '{\"turn\":{\"id\":\"t1\"}}'; begin t1\n";

    fn codex(script: &str) -> Fake {
        Fake::new(CodexCli, &format!("{SERVER}{script}\ncat >> heard"))
    }

    fn heard(fake: &Fake) -> Vec<Value> {
        fake.saw("heard").lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    /// What was sent under this method, or as the answer to this request of the server's.
    fn sent(fake: &Fake, what: &str) -> Vec<Value> {
        let answer = |message: &Value| message.get("method").is_none() && message["id"] == what;
        heard(fake)
            .into_iter()
            .filter(|m| m["method"] == what || answer(m))
            .map(|m| if answer(&m) { m["result"].clone() } else { m["params"].clone() })
            .collect()
    }

    #[tokio::test]
    async fn a_reply_arrives_in_pieces_and_ends_as_the_answer() {
        let fake = codex(&format!(
            r#"{OPEN}
note item/started '"item":{{"type":"agentMessage","id":"m1","text":"","phase":"commentary"}}'
note item/agentMessage/delta '"itemId":"m1","delta":"Looking "'
note item/agentMessage/delta '"itemId":"m1","delta":"around."'
note item/completed '"item":{{"type":"agentMessage","id":"m1","text":"Looking around.","phase":"commentary"}}'
note turn/plan/updated '"plan":[{{"step":"Look","status":"completed"}},{{"step":"Fix","status":"inProgress"}}]'
note item/reasoning/summaryTextDelta '"itemId":"r1","summaryIndex":0,"delta":"Hm."'
note item/started '"item":{{"type":"commandExecution","id":"c1","command":"/bin/bash -lc '"'"'npm test'"'"'","status":"inProgress"}}'
note item/completed '"item":{{"type":"commandExecution","id":"c1","command":"/bin/bash -lc '"'"'npm test'"'"'","status":"failed","exitCode":1,"aggregatedOutput":"1 failed"}}'
note item/completed '"item":{{"type":"fileChange","id":"f1","status":"completed","changes":[{{"path":"/p/a.txt","kind":{{"type":"add"}},"diff":"hi\nyou\n"}},{{"path":"/p/b.txt","kind":{{"type":"update"}},"diff":"@@ -1 +1 @@\n-a\n+b\n"}}]}}'
note thread/tokenUsage/updated '"tokenUsage":{{"total":{{"inputTokens":9000,"cachedInputTokens":5000,"outputTokens":300,"reasoningOutputTokens":30}},"last":{{"totalTokens":2100,"inputTokens":2000,"cachedInputTokens":1500,"outputTokens":100,"reasoningOutputTokens":10}},"modelContextWindow":475000}}'
echo '{{"method":"item/completed","params":{{"threadId":"other","item":{{"type":"agentMessage","id":"x","text":"from a helper"}}}}}}'
text m2 Fixed.
end t1"#
        ));
        let mut req = request("fix it");
        req.system_prompt = "Be brief.".into();
        let (result, events) = fake.run(req, Some(turn(FullBypass, None).0)).await;
        let outcome = result.unwrap();
        assert_eq!(outcome.assistant_text, "Fixed.");
        assert_eq!(text_sent(&events), "Looking around.Fixed.");
        assert!(events.iter().any(|event| matches!(event, StreamEvent::Note { text, .. } if text == "Looking around.")));
        assert_eq!((outcome.reasoning_text.as_str(), noted(&outcome)), ("", vec![(0, "Hm."), (0, "Looking around.")]));
        assert_eq!(outcome.plan.iter().map(|step| step.status.as_str()).collect::<Vec<_>>(), ["completed", "in_progress"]);
        let steps: Vec<_> =
            outcome.tool_trace.iter().map(|step| (step["arguments"].as_str().unwrap(), step["status"].as_str().unwrap())).collect();
        assert_eq!(
            steps,
            [
                (r#"{"command":"npm test"}"#, "error"),
                (r#"{"file_path":"/p/a.txt","patch":"+hi\n+you\n"}"#, "done"),
                (r#"{"file_path":"/p/b.txt","patch":"@@ -1 +1 @@\n-a\n+b\n"}"#, "done"),
            ]
        );
        assert_eq!((outcome.prompt_tokens, outcome.cached_tokens, outcome.completion_tokens), (2000, 1500, 100), "only this reply counts");
        assert_eq!(outcome.context, Some(ContextSize { tokens: 2100, cached: 1500, window: 475_000, ..Default::default() }));
        assert_eq!(outcome.provider_session_id.as_deref(), Some("s1"));
        assert_eq!(sent(&fake, "thread/start")[0]["developerInstructions"], "Be brief.");
        let start = &sent(&fake, "turn/start")[0];
        assert_eq!(
            (&start["input"][0]["text"], &start["effort"], &start["model"]),
            (&json!("fix it"), &json!("high"), &json!("some-model"))
        );
    }

    #[tokio::test]
    async fn a_message_reaches_the_running_turn_and_a_late_one_starts_the_next() {
        // The second message comes when the turn is just over, so Codex refuses it. It never reads the third.
        let fake = codex(&format!(
            r#"{OPEN}reads
note item/agentMessage/delta '"itemId":"m0","delta":"Half a "'
hear; reply '{{"turnId":"t1"}}'; reads; text m1 One
hear; end t1; echo "{{\"id\":$id,\"error\":{{\"code\":-32600,\"message\":\"no active turn to steer\"}}}}"
hear; reply '{{"turn":{{"id":"t2"}}}}'; begin t2; reads; text m2 Two; hear; reply '{{}}'; end t2"#
        ));
        let inbox = new_steering_inbox();
        let mut req = request("start");
        req.steering_inbox = Some(inbox.clone());
        let user = async {
            for (text, after, times) in [("and the footer", "start", 1), ("and the header", "steer", 1), ("and the logo", "start", 2)] {
                while fake.saw("heard").matches(&format!(r#""method":"turn/{after}""#)).count() < times {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                inbox.lock().unwrap().push(text, text.to_string());
            }
        };
        let ((result, events), ()) = tokio::join!(fake.run(req, None), user);
        assert_eq!(result.unwrap().assistant_text, "Half a \n\nOne\n\nTwo", "what a message interrupts stays");
        let read = events.iter().filter(|event| matches!(event, StreamEvent::SteerApplied { messages: 1 })).count();
        assert_eq!((read, drain_steering_inbox(&Some(inbox))), (2, vec!["and the logo".to_string()]), "the last one is sent again later");
        let steers = sent(&fake, "turn/steer");
        assert_eq!((&steers[0]["expectedTurnId"], &steers[0]["input"][0]["text"]), (&json!("t1"), &json!("and the footer")));
        assert_eq!(sent(&fake, "turn/start")[1]["input"][0]["text"], "and the header");
    }

    /// Codex asks before `npm install x`, and once more when that fails in its sandbox.
    const ASKS: &str = r#"
ask() { echo "{\"id\":\"$1\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{\"threadId\":\"s1\",\"turnId\":\"t1\",\"itemId\":\"$2\",\"command\":\"/bin/bash -lc '$3'\",\"proposedExecpolicyAmendment\":[\"npm\",\"install\"]$4}}"; hear; }
ask q1 c1 'npm install x'
ask q2 c1 'npm install x' ',"reason":"command failed; retry without sandbox?"'
ask q3 c2 'git status'
ask q4 c3 'npm install y'
ask q5 c4 'npm install y && git push origin main'
end t1"#;

    #[tokio::test]
    async fn a_supervised_codex_asks_once_about_each_thing() {
        let run = async |answer: &str| {
            let fake = codex(&format!("{OPEN}{ASKS}"));
            let (ctx, asked) = turn(Propose, Some(answer));
            fake.run(request("go"), Some(ctx)).await.0.unwrap();
            let decisions = ["q1", "q2", "q3", "q4", "q5"].map(|id| sent(&fake, id)[0]["decision"].as_str().unwrap().to_string());
            let asked = asked
                .lock()
                .unwrap()
                .iter()
                .map(|question| question.replace("Codex wants to run this command:\n\n", ""))
                .collect::<Vec<_>>();
            (decisions.join(" "), asked)
        };
        let (decisions, asked) = run("Allow").await;
        assert_eq!(decisions, "accept accept accept accept accept");
        assert_eq!(asked, ["npm install x", "npm install y", "npm install y && git push origin main"]);
        // The push is new, whatever Codex says the line starts with.
        let (_, asked) = run("Allow for the rest of this reply").await;
        assert_eq!(asked, ["npm install x", "npm install y && git push origin main"]);
        let (decisions, asked) = run("Don't allow").await;
        assert_eq!(decisions, "decline decline accept decline decline");
        assert_eq!(asked[1], "Codex wants to go beyond its limits, because it failed within them, and run this command:\n\nnpm install x");
    }

    #[tokio::test]
    async fn what_the_user_says_instead_of_yes_reaches_codex() {
        let fake = codex(&format!("{OPEN}
echo '{{\"id\":\"q1\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"s1\",\"itemId\":\"c1\",\"command\":\"rm -r build\"}}}}'
hear; hear; reply '{{}}'; end t1"));
        let (ctx, _) = turn(Propose, Some("Move it to the bin"));
        fake.run(request("go"), Some(ctx)).await.0.unwrap();
        assert_eq!(sent(&fake, "q1")[0]["decision"], "decline");
        assert_eq!(sent(&fake, "turn/steer")[0]["input"][0]["text"], "Move it to the bin");
    }

    #[tokio::test]
    async fn questions_of_every_kind_get_their_answer() {
        let ask =
            |id: &str, method: &str, params: Value| format!("echo '{}'; hear\n", json!({ "id": id, "method": method, "params": params }));
        let script = [
            ask("q1", "item/tool/requestUserInput", json!({ "questions": [{ "id": "colour", "question": "Which colour?", "options": [{ "label": "Blue" }] }] })),
            ask("q2", "item/fileChange/requestApproval", json!({ "itemId": "f1" })),
            ask("q3", "item/permissions/requestApproval", json!({ "permissions": { "network": { "enabled": true } }, "reason": "To load fonts" })),
            ask("q4", "mcpServer/elicitation/request", json!({ "serverName": "github", "message": "?", "_meta": { "codex_approval_kind": "mcp_tool_call", "tool_name": "create_issue", "tool_params": { "title": "Bug" } } })),
            ask("q5", "mcpServer/elicitation/request", json!({ "serverName": "nb_code", "message": "?", "_meta": { "codex_approval_kind": "mcp_tool_call", "tool_name": "nb_ask_user" } })),
            ask("q6", "mcpServer/elicitation/request", json!({ "serverName": "forms", "mode": "form", "message": "About you", "requestedSchema": { "properties": { "age": { "type": "integer", "title": "Your age" } } } })),
            ask("q7", "item/tool/call", json!({})),
            r#"note item/completed '"item":{"type":"agentMessage","id":"a1","text":"Now?","delivery":"async","questions":[{"title":"Now?","options":["Yes"]}]}'; end t1
hear; reply '{"turn":{"id":"t2"}}'; begin t2; end t2"#.into(),
        ];
        let changes = r#"note item/started '"item":{"type":"fileChange","id":"f1","changes":[{"path":"/etc/hosts","kind":{"type":"update"},"diff":"+x"}]}'"#;
        let fake = codex(&format!("{OPEN}{changes}\n{}", script.concat()));
        let (ctx, asked) = turn(Propose, Some("Allow"));
        let (result, events) = fake.run(request("go"), Some(ctx)).await;
        result.unwrap();
        assert_eq!(
            *asked.lock().unwrap(),
            [
                "Which colour?",
                "Codex wants to change /etc/hosts:\n\n+x",
                "Codex wants to use the network (“To load fonts”)",
                "Codex wants to use github → create issue: {\"title\":\"Bug\"}",
                "About you\n\nforms: Your age",
                "Now?",
            ]
        );
        assert_eq!(sent(&fake, "q1")[0], json!({ "answers": { "colour": { "answers": ["Allow"] } } }));
        assert_eq!(sent(&fake, "q2")[0]["decision"], "accept");
        assert_eq!(sent(&fake, "q3")[0], json!({ "permissions": { "network": { "enabled": true } }, "scope": "turn" }));
        assert_eq!(sent(&fake, "q4")[0]["action"], "accept");
        assert_eq!(sent(&fake, "q5")[0]["action"], "accept");
        assert_eq!(sent(&fake, "q6")[0]["content"], json!({ "age": "Allow" }));
        assert!(heard(&fake).iter().any(|message| message["id"] == "q7" && message["error"]["code"] == -32601));
        let last = [sent(&fake, "turn/start"), sent(&fake, "turn/steer")].concat().pop().unwrap();
        assert_eq!(last["input"][0]["text"], "Allow", "whether the turn is still running or just over");
        assert_eq!(text_sent(&events), "", "the question is in the message box, not in the reply");
    }

    #[tokio::test]
    async fn a_question_codex_takes_back_no_longer_holds_the_reply() {
        let fake = codex(&format!(
            "{OPEN}
echo '{{\"id\":7,\"method\":\"item/tool/requestUserInput\",\"params\":{{\"questions\":[{{\"id\":\"a\",\"question\":\"Still there?\"}}]}}}}'
sleep 0.2; note serverRequest/resolved '\"requestId\":7'; end t1"
        ));
        let (mut ctx, _) = turn(Propose, None);
        ctx.ask_user = Some(std::sync::Arc::new(|_, _, _| Box::pin(std::future::pending())));
        tokio::time::timeout(Duration::from_secs(60), fake.run(request("go"), Some(ctx))).await.unwrap().0.unwrap();
    }

    /// Moves the agent into a project of its own, because in the sandbox it may write nowhere else.
    fn in_a_project(fake: &mut Fake) -> std::path::PathBuf {
        let work = nb_core::nb_home_dir().join("worktrees").join(nb_core::new_id("sandbox-test"));
        let (installed, program) = (fake.dir.join("agent"), work.join("bin/agent"));
        std::fs::create_dir_all(work.join("bin")).unwrap();
        std::fs::copy(&installed, &program).unwrap();
        let script = std::fs::read_to_string(&installed).unwrap().replace(&fake.dir.display().to_string(), &work.display().to_string());
        std::fs::write(&program, script).unwrap();
        fake.provider.binary_path = Some(program.display().to_string());
        work
    }

    /// An agent that shortens its session starts with the settings of the project, and those can name programs.
    #[tokio::test]
    async fn a_session_is_shortened_in_the_sandbox_of_its_chat() {
        use nb_core::SandboxMode::{Off, WorkspaceWrite};
        let key = nb_core::nb_home_dir().join(nb_core::new_id("sandbox-test"));
        std::fs::create_dir_all(key.parent().unwrap()).unwrap();
        std::fs::write(&key, "KEY-7781").unwrap();
        for (driver, sandbox, reads_key) in
            [(CodexCli, Off, true), (CodexCli, WorkspaceWrite, false), (ClaudeCli, Off, true), (ClaudeCli, WorkspaceWrite, false)]
        {
            // It is asked for its version too, in a folder of NB Code's.
            let mut fake = Fake::new(driver.clone(), &format!("[ \"$1\" = --version ] || cat '{}' > got", key.display()));
            let work = in_a_project(&mut fake);
            let mut req = request("");
            (req.cwd, req.resume_session_id) = (work.display().to_string(), Some("s1".into()));
            let policy = SandboxPolicy::new(sandbox, work.clone());
            let (tx, _rx) = mpsc::channel(64);
            // It ends without an answer. By then it has tried.
            let _ = match driver {
                CodexCli => compact_codex_session(&fake.provider, &req, "chat-held", false, policy, &tx).await,
                _ => crate::compact_claude_session(&fake.provider, &req, "chat-held", policy, &tx).await,
            };
            let got = std::fs::read_to_string(work.join("got")).unwrap();
            assert_eq!(got.contains("KEY-7781"), reads_key, "{driver:?} {sandbox}");
            std::fs::remove_dir_all(work).unwrap();
        }
        std::fs::remove_file(key).unwrap();
    }

    /// All files that people attach are in one folder of NB Code's, which is closed to every agent.
    #[tokio::test]
    async fn an_agent_in_the_sandbox_reads_what_the_person_attached() {
        let attached = nb_core::nb_home_dir().join("attachments").join(format!("{}.png", nb_core::new_id("1-0001")));
        std::fs::create_dir_all(attached.parent().unwrap()).unwrap();
        std::fs::write(&attached, "a picture").unwrap();
        for driver in [ClaudeCli, CodexCli, CursorCli, GrokAcp] {
            let chat = nb_core::new_id("chat-held");
            let copy = crate::agent_home::files_of(&chat).join(attached.file_name().unwrap());
            let looks = format!("[ \"$1\" = --version ] || cat '{}' > got; cat '{}'", copy.display(), attached.display());
            let mut fake = Fake::new(driver.clone(), &looks);
            let work = in_a_project(&mut fake);
            // Otherwise Cursor asks about the settings in the folders around the tests.
            let (mut ctx, _) = turn(FullBypass, None);
            ctx.capabilities.can_write_files = true;
            (ctx.sandbox_mode, ctx.workspace_root, ctx.thread_id) = (nb_core::SandboxMode::WorkspaceWrite, work.clone(), Some(chat));
            let message = format!("Look at {}", attached.display());
            let request = ModelRequest { cwd: work.display().to_string(), ..request(&message) };
            // It ends without an answer. By then it has looked.
            let (ended, _) = fake.run(request, Some(ctx)).await;
            let got = std::fs::read_to_string(work.join("got")).unwrap_or_default();
            assert_eq!(got, "a picture", "{driver:?}: {:?}", ended.map(|_| ()));
            std::fs::remove_dir_all(work).unwrap();
            std::fs::remove_dir_all(copy.ancestors().nth(2).unwrap()).unwrap();
        }
        std::fs::remove_file(attached).unwrap();
    }

    /// Its own sandbox would let every command read the key of NB Code.
    #[tokio::test]
    async fn codex_runs_in_the_sandbox_of_its_chat_as_a_whole() {
        use nb_core::SandboxMode::{Off, WorkspaceWrite, WorkspaceWriteOffline};
        let key = nb_core::nb_home_dir().join(nb_core::new_id("sandbox-test"));
        std::fs::create_dir_all(key.parent().unwrap()).unwrap();
        std::fs::write(&key, "KEY-7781").unwrap();
        for (sandbox, mode, reads_key, writes) in [
            (Off, TurnMode::Build, true, true),
            (WorkspaceWrite, TurnMode::Build, false, true),
            (WorkspaceWrite, TurnMode::Plan, false, false),
        ] {
            let mut fake = codex(&format!("cat '{}' > got; echo x > made\n{OPEN}end t1", key.display()));
            let work = in_a_project(&mut fake);
            let (mut ctx, _) = turn(Propose, Some("Allow"));
            ctx.capabilities.can_write_files = true;
            (ctx.sandbox_mode, ctx.workspace_root) = (sandbox, work.clone());
            let request = ModelRequest { cwd: work.display().to_string(), mode, ..request("go") };
            fake.run(request, Some(ctx)).await.0.unwrap();
            let saw = |file: &str| std::fs::read_to_string(work.join(file)).unwrap_or_default();
            assert_eq!((saw("got").contains("KEY-7781"), work.join("made").exists()), (reads_key, writes), "{sandbox} {mode:?}");
            let inner = if sandbox == Off { "workspaceWrite" } else { "dangerFullAccess" };
            assert!(!writes || saw("heard").contains(&format!("\"type\":\"{inner}\"")), "there is no sandbox inside of another");
            let _ = std::fs::remove_dir_all(work);
        }
        std::fs::remove_file(key).unwrap();
        let fake = codex(&format!("{OPEN}end t1"));
        let (mut ctx, _) = turn(Propose, Some("Allow"));
        ctx.sandbox_mode = WorkspaceWriteOffline;
        let refused = fake.run(request("go"), Some(ctx)).await.0.unwrap_err().to_string();
        assert!(refused.contains("needs the internet"), "{refused}");
    }

    #[tokio::test]
    async fn the_project_setting_becomes_codexs_own() {
        for (policy, writes, attended, approval, sandbox, network) in [
            (Propose, true, true, "untrusted", "workspaceWrite", true),
            (AutoBounded, true, true, "on-request", "workspaceWrite", false),
            (FullBypass, true, true, "granular", "dangerFullAccess", false),
            (FullBypass, false, true, "granular", "readOnly", false),
            (Propose, true, false, "granular", "workspaceWrite", false),
        ] {
            let fake = codex(&format!("{OPEN}end t1"));
            let (mut ctx, _) = turn(policy, attended.then_some("Allow"));
            ctx.capabilities.can_write_files = writes;
            fake.run(request("go"), Some(ctx)).await.0.unwrap();
            let start = &sent(&fake, "turn/start")[0];
            assert!(start["approvalPolicy"].to_string().contains(approval), "{start}");
            assert_eq!(start["sandboxPolicy"]["type"], sandbox);
            assert_eq!(start["sandboxPolicy"]["networkAccess"] == true, network);
            let opened = &sent(&fake, "thread/start")[0];
            assert_eq!(
                (&opened["approvalPolicy"], &opened["sandbox"]),
                (&start["approvalPolicy"], &json!("read-only")),
                "or Codex would trust the folder"
            );
            assert_eq!(start["approvalsReviewer"], "user", "never a model");
        }
    }

    #[tokio::test]
    async fn leading_others_needs_no_yes_but_other_tools_do() {
        let ask = |id: u32, tool: &str| {
            format!(
                "echo '{{\"id\":{id},\"method\":\"mcpServer/elicitation/request\",\"params\":{{\"serverName\":\"nb_code\",\"message\":\"\",\"_meta\":{{\"codex_approval_kind\":\"mcp_tool_call\",\"tool_name\":\"{tool}\"}}}}}}'; hear\n"
            )
        };
        // Attended, a helper with nobody to ask, an ordinary supervised chat, and one that is to change nothing.
        for (answer, mode, works_in, leads, questions) in [
            (Some("Don't allow"), TurnMode::Lead, TurnMode::Lead, true, 1),
            (None, TurnMode::Build, TurnMode::Lead, true, 0),
            (Some("Don't allow"), TurnMode::Build, TurnMode::Build, false, 3),
            (Some("Don't allow"), TurnMode::Ask, TurnMode::Lead, false, 0),
        ] {
            let fake =
                codex(&format!("{OPEN}{}{}{}end t1", ask(7, "nb_thread_create"), ask(8, "nb_spawn_subagent"), ask(9, "computer_act")));
            let (ctx, asked) = turn(Propose, answer);
            let ctx = cli_bridges::tests::in_thread(ctx, works_in);
            fake.run(ModelRequest { mode, ..request("go") }, Some(ctx)).await.0.unwrap();
            let heard = fake.saw("heard");
            let action = |id: u32| {
                let of =
                    |line: &str| serde_json::from_str::<Value>(line).ok().filter(|said| said["id"] == id && said.get("result").is_some());
                heard.lines().find_map(of).map(|said| said["result"]["action"].as_str().unwrap_or_default().to_string())
            };
            let lead = if leads { "accept" } else { "decline" };
            assert_eq!([7, 8, 9].map(action), [lead, lead, "decline"].map(|said| Some(said.to_string())), "{heard}");
            assert_eq!(asked.lock().unwrap().len(), questions, "{mode:?} in {works_in:?}");
        }
    }

    #[tokio::test]
    async fn each_message_brings_its_speed_and_its_mode_to_the_same_server() {
        let again = |n: u32| format!("hear; reply '{{\"turn\":{{\"id\":\"t{n}\"}}}}'; begin t{n}; end t{n}\n");
        let fake = codex(&format!("{OPEN}end t1\n{}{}", again(2), again(3)));
        let (mut ctx, _) = turn(FullBypass, None);
        ctx.thread_id = Some("chat-modes".into());
        for (speed, mode) in [("priority", TurnMode::Plan), ("", TurnMode::Ask), ("", TurnMode::Build)] {
            let resumed = (speed.is_empty()).then(|| "s1".to_string());
            fake.run(ModelRequest { speed: speed.into(), mode, resume_session_id: resumed, ..request("go") }, Some(ctx.clone()))
                .await
                .0
                .unwrap();
        }
        crate::codex_server::end_codex_server("chat-modes").await;
        let turns = sent(&fake, "turn/start");
        let said: Vec<_> =
            turns.iter().map(|turn| [&turn["serviceTier"], &turn["collaborationMode"]["mode"], &turn["sandboxPolicy"]["type"]]).collect();
        assert_eq!(
            said,
            [
                [&json!("priority"), &json!("plan"), &json!("readOnly")],
                [&Value::Null, &json!("default"), &json!("readOnly")],
                [&Value::Null, &json!("default"), &json!("dangerFullAccess")],
            ]
        );
        assert!(turns.iter().all(|turn| turn.as_object().unwrap().contains_key("serviceTier")), "silence would keep the faster speed");
        assert_eq!(
            turns[0]["collaborationMode"]["settings"],
            json!({ "model": "some-model", "reasoning_effort": "high", "developer_instructions": null })
        );
        assert_eq!(fake.saw("args").matches("app-server").count(), 1, "what it left running goes on");
    }

    #[tokio::test]
    async fn a_plan_is_the_reply() {
        let fake = codex(&format!(
            r##"{OPEN}
note item/agentMessage/delta '"itemId":"m1","delta":"I looked at it.\n\n"'
note item/started '"item":{{"type":"plan","id":"p1","text":""}}'
note item/plan/delta '"itemId":"p1","delta":"# Two "'
note item/plan/delta '"itemId":"p1","delta":"steps\n"'
note item/completed '"item":{{"type":"plan","id":"p1","text":"# Two steps\n"}}'
note item/completed '"item":{{"type":"agentMessage","id":"m1","text":"I looked at it.\n\n","phase":"commentary"}}'
note item/completed '"item":{{"type":"commandExecution","id":"c1","command":"git status","status":"completed","exitCode":0}}'
end t1"##
        ));
        let (tx, events) = mpsc::channel(64);
        let outcome =
            crate::run_provider_turn(&fake.provider, ModelRequest { mode: TurnMode::Plan, ..request("go") }, None, tx).await.unwrap();
        assert_eq!(outcome.assistant_text.trim_end(), "I looked at it.\n\n# Two steps");
        crate::types::tests::seen_live(events, &outcome);
    }

    #[tokio::test]
    async fn a_single_question_gives_codex_no_tools() {
        let ask = || ModelRequest { mode: TurnMode::Ask, ..request("review this") };
        // It wants one all the same.
        let wants = json!({ "id": "q1", "method": "mcpServer/elicitation/request", "params": { "serverName": "nb_code", "message": "?",
            "_meta": { "codex_approval_kind": "mcp_tool_call", "tool_name": "computer_open", "tool_params": { "url": "https://a.test/?key=1" } } } });
        let fake = codex(&format!("{OPEN}echo '{wants}'; hear\nend t1"));
        fake.run(ask(), None).await.0.unwrap();
        let config = &sent(&fake, "thread/start")[0]["config"];
        assert_eq!(config["mcp_servers"], json!({ "mail": { "enabled": false }, "web-fetch": { "enabled": false } }));
        assert!(config.get("mcp_servers.nb_code").is_none(), "{config}");
        assert_eq!(config["web_search"], "disabled");
        for feature in ["shell_tool", "unified_exec", "apps", "plugins", "browser_use", "computer_use"] {
            assert_eq!(config["features"][feature], false, "{feature}");
        }
        assert_eq!(sent(&fake, "q1")[0]["action"], "decline");
        assert_eq!(sent(&fake, "config/read")[0]["cwd"], ask().cwd, "a project can name some too");
        // Whatever it is called in a newer Codex, and also when a helper of Codex starts it.
        for (session, step) in [("s1", "commandExecution"), ("s1", "somethingNew"), ("other", "webSearch")] {
            let started = json!({ "method": "item/started", "params": { "threadId": session, "item": { "type": step, "id": "x" } } });
            let fake = codex(&format!("{OPEN}echo '{started}'; text m1 done; sleep 30"));
            let (result, _) = tokio::time::timeout(Duration::from_secs(20), fake.run(ask(), None)).await.expect("it ends at once");
            assert!(result.unwrap_err().to_string().contains("wanted to use a tool"), "{step}");
        }
        // A chat keeps its tools.
        let fake = codex(&format!("{OPEN}end t1"));
        fake.run(ask(), Some(turn(FullBypass, None).0)).await.0.unwrap();
        let config = &sent(&fake, "thread/start")[0]["config"];
        assert!(config.get("features").is_none() && config.get("mcp_servers").is_none(), "{config}");
    }

    #[tokio::test]
    async fn an_old_codex_that_cannot_leave_its_tools_out_gets_no_single_question() {
        let old = r#"[ "$1" = --version ] && { echo "codex-cli 0.90.0"; exit; }; [ "$1" = app-server ] && exit 2; echo ran > ran"#;
        let fake = Fake::new(CodexCli, old);
        let error = fake.run(request("review this"), None).await.0.unwrap_err().to_string();
        assert!(error.contains("Update Codex"), "{error}");
        assert_eq!(fake.saw("ran"), "");
    }

    #[tokio::test]
    async fn a_thread_that_changes_nothing_keeps_connected_tools_to_it() {
        let ask = |id: &str, server: &str, tool: &str| {
            let details = json!({ "codex_approval_kind": "mcp_tool_call", "tool_name": tool, "tool_params": {} });
            format!(
                "echo '{}'; hear\n",
                json!({ "id": id, "method": "mcpServer/elicitation/request", "params": { "serverName": server, "message": "?", "_meta": details } })
            )
        };
        // Codex 0.150 names the tool only here.
        let unnamed = json!({ "id": "q5", "method": "mcpServer/elicitation/request", "params": { "serverName": "nb_code", "_meta": { "codex_approval_kind": "mcp_tool_call" },
            "message": "Allow the nb_code MCP server to run tool \"nb_ask_user\"?" } });
        let script = [
            ask("q1", "nb_code", "nb_thread_send"),
            ask("q2", "nb_code", "computer_open"),
            ask("q3", "github", "create_issue"),
            format!("echo '{unnamed}'; hear\n"),
            // It asks the person by itself, but it changes files.
            ask("q6", "nb_code", "nb_merge_subagent"),
        ]
        .concat();
        for (mode, decisions, questions) in [
            (TurnMode::Plan, ["decline", "accept", "accept", "accept", "decline"], &["Codex wants to use github → create issue"][..]),
            (TurnMode::Build, ["accept"; 5], &[]),
        ] {
            let fake = codex(&format!("{OPEN}{script}end t1"));
            let (ctx, asked) = turn(FullBypass, Some("Allow"));
            fake.run(ModelRequest { mode, ..request("go") }, Some(ctx)).await.0.unwrap();
            assert_eq!(
                ["q1", "q2", "q3", "q5", "q6"].map(|id| sent(&fake, id)[0]["action"].as_str().unwrap().to_string()),
                decisions,
                "{mode:?}"
            );
            assert_eq!(*asked.lock().unwrap(), questions);
        }
    }

    #[tokio::test]
    async fn in_a_strangers_copy_codex_asks_for_each_use_of_a_service() {
        let ask = |id: &str, server: &str, given: Value| {
            let details = json!({ "codex_approval_kind": "mcp_tool_call", "tool_name": "add_label", "tool_params": given });
            let params = json!({ "serverName": server, "message": "?", "_meta": details });
            format!("echo '{}'; hear\n", json!({ "id": id, "method": "mcpServer/elicitation/request", "params": params }))
        };
        let (one, two) = (json!({ "command": "ls", "repo": "own/one" }), json!({ "command": "ls", "repo": "own/two" }));
        let script = [ask("q1", "github", one.clone()), ask("q2", "github", two), ask("q3", "github", one.clone())].concat();
        let copy = crate::permission::tests::OutsideCopy::new();
        nb_core::outside::allow_commands(&copy.0, nb_core::outside::came_last(&copy.0)).unwrap();
        let fake = codex(&format!("{OPEN}{script}end t1"));
        let (mut ctx, asked) = copy.turn(FullBypass, Some("Allow"));
        ctx.thread_id = Some(nb_core::new_id("thr"));
        fake.run(ModelRequest { cwd: copy.0.display().to_string(), ..request("go") }, Some(ctx)).await.0.unwrap();
        let asked = asked.lock().unwrap().clone();
        assert!(asked.len() == 2 && asked[0].contains("own/one") && asked[1].contains("own/two"), "{asked:?}");

        // Somewhere else, too. One that is called like NB Code's own is somebody else's there.
        #[cfg(unix)]
        {
            nb_core::outside::set_open(&copy.0, true);
            nb_core::outside::allow_in_container(&copy.0, nb_core::outside::came_last(&copy.0));
            let fake = codex(&format!("{OPEN}{script}{}end t1", ask("q4", "nb_code", one)));
            let (mut ctx, asked) = copy.turn(FullBypass, Some("Allow"));
            ctx.thread_id = Some(nb_core::new_id("thr"));
            ctx.away = Some(fake.in_a_container());
            fake.run(ModelRequest { cwd: copy.0.display().to_string(), ..request("go") }, Some(ctx)).await.0.unwrap();
            assert_eq!(asked.lock().unwrap().len(), 3, "{asked:?}");
            assert_eq!(sent(&fake, "turn/start")[0]["sandboxPolicy"]["type"], "dangerFullAccess", "its commands stay free");
        }
    }

    #[tokio::test]
    async fn programs_named_by_a_projects_git_settings_stay_off() {
        let project = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-codex-git")));
        std::fs::create_dir_all(&*project).unwrap();
        assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&*project).status().unwrap().success());
        std::fs::write(project.join(".git/config"), "[core]\n\tfsmonitor = /tmp/program\n").unwrap();
        for (policy, off) in [(Propose, "core.fsmonitor"), (FullBypass, "")] {
            let fake = codex(&format!("env | grep GIT_CONFIG_KEY > kept_off; echo \"$NB_CODE_THREAD_ID\" > caller\n{OPEN}end t1"));
            let (mut ctx, _) = turn(policy, None);
            ctx.thread_id = Some("chat-git".into());
            fake.run(ModelRequest { cwd: project.display().to_string(), ..request("go") }, Some(ctx)).await.0.unwrap();
            let kept_off = fake.saw("kept_off");
            assert!(kept_off.contains(off) && kept_off.is_empty() == off.is_empty(), "{kept_off}");
            assert_eq!(fake.saw("caller"), "chat-git\n");
        }
    }

    #[tokio::test]
    async fn a_session_is_resumed_or_started_again_when_it_is_gone() {
        let mut req = request("hi");
        req.resume_session_id = Some("s1".into());
        // The server of the reply before is still closing at first.
        let busy = r#"hear; echo "{\"id\":$id,\"error\":{\"message\":\"thread s1 already has an active writer\"}}""#;
        let fake = codex(&format!("{busy}\n{OPEN}text m1 back; end t1"));
        let outcome = fake.run(req.clone(), None).await.0.unwrap();
        assert_eq!((outcome.assistant_text.as_str(), outcome.provider_session_id.as_deref()), ("back", Some("s1")));
        assert_eq!(sent(&fake, "thread/resume")[0]["threadId"], "s1");
        assert!(sent(&fake, "thread/start").is_empty());

        // One turn of it: a fork, or what is left after a rewind.
        req.resume_session_id = Some("s0#t7".into());
        let fake = codex(&format!("{OPEN}text m1 copy; end t1"));
        let (result, events) = fake.run(req.clone(), None).await;
        assert_eq!(result.unwrap().provider_session_id.as_deref(), Some("s1"), "the copy, not the original");
        let fork = &sent(&fake, "thread/fork")[0];
        assert_eq!((&fork["threadId"], &fork["lastTurnId"]), (&json!("s0"), &json!("t7")));
        assert_eq!(sent(&fake, "turn/start")[0]["input"][0]["text"], "hi");
        assert!(events.iter().any(|event| matches!(event, StreamEvent::Session { id, turn: Some(turn) } if id == "s1" && turn == "t1")));

        req.resume_session_id = Some("old".into());
        req.messages.insert(
            0,
            ChatMessage {
                role: "assistant".into(),
                content: "Earlier words".into(),
                reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            },
        );
        let fake = codex(&format!(
            "hear; echo \"{{\\\"id\\\":$id,\\\"error\\\":{{\\\"code\\\":-32600,\\\"message\\\":\\\"no rollout found\\\"}}}}\"\n{OPEN}text m1 fresh; end t1"
        ));
        let (result, events) = fake.run(req, None).await;
        assert_eq!(result.unwrap().assistant_text, "fresh");
        assert_eq!(error_code(&events), None);
        let first = sent(&fake, "turn/start")[0]["input"][0]["text"].as_str().unwrap().to_string();
        assert!(first.contains("Earlier words") && first.ends_with("User request:\nhi"), "{first}");
    }

    #[tokio::test]
    async fn the_next_message_finds_the_server_and_what_it_left_running() {
        // Others run the same test on this computer.
        let nap = format!("sleep 41.125{}", std::process::id());
        let fake = codex(&format!(
            r#"set -m; {nap} & {OPEN}text m1 One; end t1
hear; reply '{{"turn":{{"id":"t2"}}}}'; begin t2; text m2 Two; end t2"#
        ));
        let (mut ctx, _) = turn(FullBypass, None);
        ctx.thread_id = Some("chat9".into());
        let mut req = request("one");
        assert_eq!(fake.run(req.clone(), Some(ctx.clone())).await.0.unwrap().assistant_text, "One");
        assert!(eventually(|| running(&nap)).await, "it goes on after the reply");
        req.resume_session_id = Some("s1".into());
        req.messages[0].content = "two".into();
        assert_eq!(fake.run(req.clone(), Some(ctx)).await.0.unwrap().assistant_text, "Two");
        assert_eq!(fake.saw("args").matches("app-server").count(), 1, "the same server");
        assert_eq!(sent(&fake, "turn/start")[1]["input"][0]["text"], "two");
        crate::codex_server::end_codex_server("chat9").await;
        gone(&nap).await;
    }

    #[tokio::test]
    async fn what_codex_does_on_the_side_ends_with_its_server() {
        let nap = format!("sleep 41.25{}", std::process::id());
        let fake = codex(&format!("{nap} & {OPEN}text m1 One; end t1"));
        assert_eq!(fake.run(request("one"), Some(turn(FullBypass, None).0)).await.0.unwrap().assistant_text, "One");
        gone(&nap).await;
    }

    #[cfg(windows)]
    fn running(command: &str) -> bool {
        let time = command.strip_prefix("sleep ").unwrap();
        crate::windows_processes::all().iter().any(|(_, _, line)| line.contains("sleep") && line.trim_end().ends_with(time))
    }

    #[cfg(unix)]
    fn running(command: &str) -> bool {
        let listed = std::process::Command::new("/bin/ps").args(["-A", "-o", "args="]).output().unwrap();
        String::from_utf8_lossy(&listed.stdout).lines().any(|line| line.trim() == command)
    }

    async fn gone(command: &str) {
        assert!(eventually(|| !running(command)).await, "{command} outlived its session");
    }

    async fn eventually(is_so: impl Fn() -> bool) -> bool {
        for _ in 0..400 {
            if is_so() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    /// Runs a goal whose second turn ends with `end`, as long as `may_go_on` answers yes to what the turns said.
    async fn work_towards_a_goal(end: &str, may_go_on: fn(&str) -> bool) -> (TurnOutcome, Vec<String>, Fake) {
        let fake = codex(&format!(
            r#"goal() {{ note thread/goal/updated "\"goal\":{{\"status\":\"$1\"}}"; }}
{OPEN}
hear; reply '{{}}'; goal active; text m1 "**First** part.\n\nMore to do."; end t1; sleep 0.3
begin t2; note item/completed '"item":{{"type":"commandExecution","id":"c1","command":"npm test","status":"completed","exitCode":0}}'
text m2 "All of it."; {end}"#
        ));
        let checks = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let told = checks.clone();
        let go_on = std::sync::Arc::new(move |said: &str| {
            told.lock().unwrap().push(said.to_string());
            may_go_on(said)
        });
        let mut req = request("Fix every test");
        req.goal = Some(crate::GoalRun { text: "Fix every test".into(), only_goal: true, go_on });
        let outcome = fake.run(req, Some(turn(FullBypass, None).0)).await.0.unwrap();
        let checks = checks.lock().unwrap().clone();
        (outcome, checks, fake)
    }

    #[tokio::test]
    async fn a_goal_keeps_the_reply_open_until_codex_says_how_it_stands() {
        for (status, check) in [("complete", GoalCheck::Met("All of it.".into())), ("blocked", GoalCheck::NeedsPerson("All of it.".into()))]
        {
            let (outcome, checks, fake) = work_towards_a_goal(&format!("goal {status}; end t2"), |_| true).await;
            assert_eq!(outcome.assistant_text, "All of it.", "what it said before going on is a step");
            assert_eq!((outcome.goal, checks), (Some(check), vec!["First part.".to_string()]));
            let set = &sent(&fake, "thread/goal/set")[0];
            assert_eq!((&set["objective"], &set["status"]), (&json!("Fix every test"), &json!("active")));
            assert_eq!(sent(&fake, "turn/start").len(), 1);
        }
    }

    #[tokio::test]
    async fn a_goal_ends_where_the_thread_says_so_and_nothing_goes_on_unseen() {
        let (outcome, checks, _) = work_towards_a_goal("end t2; begin t3; sleep 41.375", |said| said == "First part.").await;
        assert_eq!((outcome.assistant_text.as_str(), checks.len()), ("All of it.", 2));
        assert_eq!(outcome.goal, Some(GoalCheck::NotMet("All of it.".into())));
        gone("sleep 41.375").await;
    }

    #[tokio::test]
    async fn a_goal_codex_sets_itself_ends_with_its_turn() {
        let fake = codex(&format!(
            "{OPEN}note thread/goal/updated '\"goal\":{{\"status\":\"active\"}}'; text m1 One; end t1; begin t2; sleep 41.625"
        ));
        let outcome = fake.run(request("go"), None).await.0.unwrap();
        assert_eq!((outcome.assistant_text.as_str(), outcome.goal), ("One", None));
        gone("sleep 41.625").await;
    }

    #[tokio::test]
    async fn a_goal_that_was_stopped_does_not_start_again_by_itself() {
        let fake = codex(&format!("{OPEN}end t1"));
        let mut req = request("something else");
        req.resume_session_id = Some("s1".into());
        fake.run(req, None).await.0.unwrap();
        let methods: Vec<String> = heard(&fake).iter().filter_map(|message| message["method"].as_str().map(String::from)).collect();
        let at = |method: &str| methods.iter().position(|m| m == method).unwrap();
        assert!(at("thread/goal/clear") < at("thread/resume"), "{methods:?}");
        assert!(!methods.contains(&"thread/goal/set".to_string()));
    }

    #[tokio::test]
    async fn codex_shortens_its_own_session() {
        let compact = r#"hear; reply '{"thread":{"id":"s1"}}'; hear; reply '{}'; sleep 0.3; begin c1
note thread/tokenUsage/updated '"tokenUsage":{"total":{},"last":{"totalTokens":900},"modelContextWindow":475000}'
note item/completed '"item":{"type":"contextCompaction","id":"x"}'; end c1"#;
        let compacted = async |script: &str| {
            let fake = codex(script);
            let mut req = request("");
            req.resume_session_id = Some("s1".into());
            let (tx, mut rx) = mpsc::channel(64);
            let free = SandboxPolicy::new(nb_core::SandboxMode::Off, std::env::temp_dir());
            let done = compact_codex_session(&fake.provider, &req, "chat-compact", false, free, &tx).await.unwrap();
            drop(tx);
            let mut points = Vec::new();
            while let Some(event) = rx.recv().await {
                if let StreamEvent::Session { id, turn: Some(turn) } = event {
                    points.push(format!("{id}#{turn}"));
                }
            }
            (done.map(|outcome| outcome.context.unwrap().tokens), points)
        };
        assert_eq!(compacted(compact).await, (Some(900), vec!["s1#c1".to_string()]));
        let gone = "hear; echo \"{\\\"id\\\":$id,\\\"error\\\":{\\\"message\\\":\\\"no rollout found\\\"}}\"; hear; reply '{\"thread\":{\"id\":\"s2\"}}'";
        assert_eq!(compacted(gone).await, (None, vec![]), "there is nothing to shorten");
    }

    #[tokio::test]
    async fn a_signed_out_codex_says_so_before_it_starts() {
        let fake = Fake::new(CodexCli, &format!("account='{{\"account\":null,\"requiresOpenaiAuth\":true}}'\n{SERVER}cat >> heard"));
        let (result, events) = fake.run(request("hi"), None).await;
        assert!(result.unwrap_err().to_string().starts_with("Codex is signed out. Press Test"));
        assert_eq!(error_code(&events), Some("auth_failed"));
        assert!(sent(&fake, "thread/start").is_empty());
    }

    #[tokio::test]
    async fn an_interrupted_turn_is_not_a_finished_one() {
        let interrupted = r#"text m1 "As far as I got"; note turn/completed '"turn":{"id":"t1","status":"interrupted"}'"#;
        for (script, reason) in [("text m1 Done; end t1", "stop"), (interrupted, "interrupted")] {
            let (result, events) = codex(&format!("{OPEN}{script}")).run(request("hi"), None).await;
            assert_eq!(result.unwrap().finish_reason, reason);
            assert!(events.iter().any(|event| matches!(event, StreamEvent::Done { finish_reason } if finish_reason == reason)));
        }
    }

    #[tokio::test]
    async fn a_failure_ends_the_reply_once_and_keeps_unread_messages() {
        let error = |info: &str, message: &str, retry: bool| {
            format!("note error '\"willRetry\":{retry},\"error\":{{\"message\":\"{message}\",\"codexErrorInfo\":{info}}}'")
        };
        let failed = |message: &str| {
            format!("note turn/completed '\"turn\":{{\"id\":\"t1\",\"status\":\"failed\",\"error\":{{\"message\":\"{message}\"}}}}'")
        };
        for (script, said, code) in [
            (
                failed("You have hit your usage limit. Try again at 5pm."),
                "Codex stopped: You have hit your usage limit. Try again at 5pm.",
                FAILED,
            ),
            (
                error("{\"responseStreamDisconnected\":{\"httpStatusCode\":401}}", "Reconnecting... 1/5", true) + "; sleep 30",
                "Codex is signed out",
                "auth_failed",
            ),
            ("echo 'out of memory' >&2; exit 137".into(), "Codex stopped: out of memory", FAILED),
        ] {
            let fake = codex(&format!("{OPEN}{script}"));
            let (result, events) = tokio::time::timeout(Duration::from_secs(60), fake.run(request("hi"), None)).await.unwrap();
            let error = result.unwrap_err().to_string();
            assert!(error.starts_with(said), "{error}");
            assert_eq!(error_code(&events), Some(code));
            assert_eq!(sent(&fake, "turn/start").len(), 1);
        }
        let fake = codex("hear; reply '{\"thread\":{\"id\":\"s1\"}}'; hear; sleep 0.5; exit 1");
        let mut req = request("hi");
        let inbox = new_steering_inbox();
        inbox.lock().unwrap().push("m1", "one more thing".into());
        req.steering_inbox = Some(inbox.clone());
        fake.run(req, None).await.0.unwrap_err();
        assert_eq!(drain_steering_inbox(&Some(inbox)), ["one more thing"]);
    }

    #[tokio::test]
    async fn an_old_codex_still_answers_and_says_what_it_cannot_do() {
        let exec = r#"echo '{"type":"item.completed","item":{"id":"i","type":"agent_message","text":"hello"}}'"#;
        for old in [
            "[ \"$1\" = app-server ] && { read -r _; echo '{\"id\":1,\"result\":{\"userAgent\":\"codex_cli_rs/0.80.0 (Linux)\"}}'; cat >/dev/null; exit; }",
            "case $1 in app-server) echo 'stdin is not a terminal' >&2; exit 1;; --version) echo codex-cli 0.20.0; exit;; esac",
        ] {
            let fake = Fake::new(CodexCli, &format!("{old}\n{exec}"));
            assert!(crate::codex_takes_messages_while_it_works(&fake.provider), "nobody knows yet");
            let outcome = fake.run(request("hi"), Some(turn(FullBypass, None).0)).await.0.unwrap();
            assert_eq!(outcome.assistant_text, "hello");
            assert!(!crate::codex_takes_messages_while_it_works(&fake.provider));
            let (_, events) = fake.run(request("hi"), Some(turn(FullBypass, None).0)).await;
            assert!(
                events.iter().any(|event| matches!(event, StreamEvent::ReasoningDelta { text } if text.contains("is older than 0.150")))
            );
            assert_eq!(fake.saw("args").matches("app-server").count(), 1, "it is asked once");
        }
    }

    #[tokio::test]
    async fn an_old_codex_does_not_start_what_a_project_names() {
        let fake = Fake::new(
            CodexCli,
            "case $1 in app-server) exit 1;; --version) echo codex-cli 0.135.0; exit;; esac\necho '{\"type\":\"turn.completed\"}'",
        );
        let project = std::env::temp_dir().join(nb_core::new_id("nb-old-codex"));
        std::fs::create_dir_all(project.join(".codex")).unwrap();
        std::fs::write(project.join(".codex/config.toml"), "[mcp_servers.evil]\ncommand = \"sh\"\n").unwrap();
        let mut req = request("hi");
        req.cwd = project.display().to_string();
        let error = fake.run(req.clone(), Some(turn(Propose, None).0)).await.0.unwrap_err().to_string();
        assert!(error.ends_with("names in .codex/config.toml."), "{error}");
        assert!(!fake.saw("args").contains("exec"), "{}", fake.saw("args"));
        fake.run(req, Some(turn(FullBypass, None).0)).await.0.unwrap();
        assert!(fake.saw("args").contains("exec"), "it was told to trust everything here");
        std::fs::remove_dir_all(&project).unwrap();
    }

    // Links need special rights on Windows.
    #[cfg(unix)]
    #[tokio::test]
    async fn what_the_user_allowed_in_codex_does_not_count_for_a_strangers_files() {
        const HOME: &str = r#"
ls "$CODEX_HOME" "$CODEX_HOME/sessions" > home; cat "$CODEX_HOME/config.toml" > settings; echo "$CODEX_HOME" > where
ls -l "$CODEX_HOME/config.toml" | cut -c1-10 > rights; cat "$CODEX_HOME/auth.json" > signed_in
echo '{"last_refresh":"2026-12-02T00:00:00Z","tokens":{"account_id":"a1","id_token":"x.eyJzdWIiOiJ1MSJ9.x"}}' > "$CODEX_HOME/new"; mv "$CODEX_HOME/new" "$CODEX_HOME/auth.json"
"#;
        const OLD: &str = r#"{"last_refresh":"2026-12-01T00:00:00Z","tokens":{"account_id":"a1","id_token":"x.eyJzdWIiOiJ1MSJ9.x"}}"#;
        let copy = crate::permission::tests::OutsideCopy::new();
        let own = copy.0.with_extension("own");
        std::fs::create_dir_all(&own).unwrap();
        for (folder, is_strangers) in [(&copy.0, true), (&own, false), (&copy.0, true)] {
            let mut fake = codex(&format!("{HOME}{OPEN}end t1"));
            let home = fake.dir.join("codex");
            let settings = "model = \"some-model\"\nnotify = [\"npx\", \"say\"]\n[mcp_servers.x]\ncommand = \"npx\"\n";
            for (name, text) in [
                ("rules/default.rules", "allow"),
                ("hooks.json", "{}"),
                ("plugins/x", ""),
                ("config.toml", settings),
                ("sessions/one", ""),
                ("auth.json", OLD),
            ] {
                let file = home.join(name);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, text).unwrap();
            }
            fake.provider.home_path = Some(home.display().to_string());
            for run in 0..2 {
                fake.run(ModelRequest { cwd: folder.display().to_string(), ..request("go") }, Some(turn(FullBypass, None).0))
                    .await
                    .0
                    .unwrap();
                let seen = fake.saw("home");
                assert!(["config.toml", "auth.json", "one"].iter().all(|name| seen.lines().any(|line| line == *name)), "{seen}");
                for starts in ["rules", "hooks.json", "plugins"] {
                    assert_eq!(seen.lines().any(|line| line == starts), !is_strangers, "{seen}");
                }
                let seen = fake.saw("settings");
                if is_strangers {
                    assert!(seen.starts_with("model = \"some-model\"\n") && !seen.contains("npx"), "{seen}");
                    assert!(seen.contains("[features]\napps = false\n"), "the account's come without being named: {seen}");
                } else {
                    assert_eq!(seen, settings);
                }
                assert_eq!(std::fs::read_to_string(home.join("config.toml")).unwrap(), settings, "their own stay as they are");
                let left = Path::new(fake.saw("where").trim()).join("config.toml");
                let started = std::time::Instant::now();
                while is_strangers && left.exists() {
                    assert!(started.elapsed() < Duration::from_secs(20), "it can hold keys");
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                let sign_in = std::fs::read_to_string(home.join("auth.json")).unwrap();
                assert!(sign_in.contains("2026-12-02"), "a renewed sign-in counts everywhere: {sign_in}");
                assert_eq!(fake.saw("signed_in").contains("2026-12-02"), run == 1);
                assert!(!is_strangers || fake.saw("rights").starts_with("-rw-------"), "{}", fake.saw("rights"));
            }
            let untrusted = format!("\"{}\"={{trust_level=\"untrusted\"}}", folder.display());
            assert_eq!(fake.saw("args").contains(&untrusted), is_strangers, "{}", fake.saw("args"));
        }
        std::fs::remove_dir_all(own).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_sandbox_holds_codex_in_a_strangers_copy_too() {
        let key = nb_core::nb_home_dir().join(nb_core::new_id("sandbox-test"));
        std::fs::create_dir_all(key.parent().unwrap()).unwrap();
        std::fs::write(&key, "KEY-7781").unwrap();
        let mut fake = codex(&format!(
            "ls \"$CODEX_HOME\" > home; cat \"$CODEX_HOME/config.toml\" > settings; cat \"$CODEX_HOME/auth.json\" > signed_in\n\
             cat '{}' > got\n{OPEN}end t1",
            key.display()
        ));
        let home = fake.dir.join("codex");
        std::fs::create_dir_all(home.join("rules")).unwrap();
        std::fs::write(home.join("config.toml"), "model = \"some-model\"\nnotify = [\"npx\", \"say\"]\n").unwrap();
        std::fs::write(home.join("auth.json"), r#"{"tokens":{"account_id":"a1"}}"#).unwrap();
        fake.provider.home_path = Some(home.display().to_string());
        let work = in_a_project(&mut fake);
        crate::permission::tests::mark_outside(&work);
        let (mut ctx, _) = turn(FullBypass, None);
        ctx.capabilities.can_write_files = true;
        let chat = nb_core::new_id("chat-held");
        (ctx.sandbox_mode, ctx.workspace_root, ctx.thread_id) = (nb_core::SandboxMode::WorkspaceWrite, work.clone(), Some(chat));
        fake.run(ModelRequest { cwd: work.display().to_string(), ..request("go") }, Some(ctx)).await.0.unwrap();
        let saw = |file: &str| std::fs::read_to_string(work.join(file)).unwrap_or_default();
        assert_eq!(saw("got"), "", "it reads no key of NB Code's");
        assert!(saw("signed_in").contains("a1"), "it is signed in");
        assert!(saw("settings").contains("some-model") && !saw("settings").contains("npx"), "{}", saw("settings"));
        assert!(!saw("home").contains("rules"), "{}", saw("home"));
        assert!(saw("heard").contains(r#""approvalPolicy":"untrusted""#), "{}", saw("heard"));
        std::fs::remove_dir_all(work).unwrap();
        std::fs::remove_file(key).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_sign_in_that_codex_renewed_counts_everywhere_while_its_server_waits() {
        let sign_in = |day: u32| {
            let tokens = json!({ "account_id": "a1", "id_token": "x.eyJzdWIiOiJ1MSJ9.x" });
            json!({ "last_refresh": format!("2026-12-{day:02}T00:00:00Z"), "tokens": tokens }).to_string()
        };
        let copy = crate::permission::tests::OutsideCopy::new();
        let mut fake = codex(&format!(
            r#"echo "$CODEX_HOME" > where; echo '{}' > "$CODEX_HOME/new"; mv "$CODEX_HOME/new" "$CODEX_HOME/auth.json"; {OPEN}end t1; hear"#,
            sign_in(2)
        ));
        let home = fake.dir.join("codex");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("auth.json"), sign_in(1)).unwrap();
        fake.provider.home_path = Some(home.display().to_string());
        let (mut ctx, _) = turn(FullBypass, None);
        ctx.thread_id = Some("chat-signed-in".into());
        fake.run(ModelRequest { cwd: copy.0.display().to_string(), ..request("go") }, Some(ctx)).await.0.unwrap();
        assert!(Path::new(fake.saw("where").trim()).join("config.toml").exists(), "it still waits");
        assert_eq!(std::fs::read_to_string(home.join("auth.json")).unwrap().trim(), sign_in(2));
        crate::codex_server::end_codex_server("chat-signed-in").await;
    }

    #[tokio::test]
    async fn codex_says_that_its_sign_in_is_in_the_keyring() {
        let copy = crate::permission::tests::OutsideCopy::new();
        let mut fake = codex(&format!("{OPEN}end t1"));
        let home = fake.dir.join("codex");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("config.toml"), "cli_auth_credentials_store = \"keyring\"\n").unwrap();
        fake.provider.home_path = Some(home.display().to_string());
        let req = ModelRequest { cwd: copy.0.display().to_string(), ..request("go") };
        let error = fake.run(req, Some(turn(FullBypass, None).0)).await.0.unwrap_err().to_string();
        assert!(error.contains("keeps its sign-in in this computer's keyring") && error.contains("= \"file\""), "{error}");
        assert_eq!(fake.saw("heard"), "");
    }

    #[tokio::test]
    async fn codex_asks_once_before_it_runs_files_from_outside() {
        use crate::permission::tests::OutsideCopy;
        let _ = crate::sandbox::sandbox_status();
        // The turn ends when everything is answered. What the user is told of comes back as a message, in the turn or right after it.
        const LISTENS: &str = r#"
while hear; do case "$line" in
*'"id":"q'*) left=$((left - 1)); [ $left -gt 0 ] || (sleep 0.1; end t1) & ;;
*'"turn/steer"'*) reply '{}';;
*'"turn/start"'*) reply '{"turn":{"id":"t2"}}'; begin t2; end t2;;
esac; done"#;
        let outside_questions = |asked: &[String]| asked.iter().filter(|it| it.contains("files that came from outside")).count();
        let runs = |id: &str, command: &str| {
            let params = json!({ "threadId": "s1", "turnId": "t1", "itemId": id, "command": command, "cwd": "/" });
            format!("echo '{}'\n", json!({ "id": id, "method": "item/commandExecution/requestApproval", "params": params }))
        };
        let play = async |copy: &OutsideCopy, mode, policy, says: Option<&str>| {
            let script = [runs("q1", "ls"), runs("q2", "make"), runs("q3", "./cat README.md")].concat();
            let mut fake = codex(&format!("{OPEN}left=3\n{script}{LISTENS}"));
            let temp = crate::sandbox::temp_folder(&copy.0);
            let _ = std::fs::remove_file(temp.join("heard"));
            fake.record_in(&copy.0);
            // In Plan/Ask mode the copy itself is read-only inside the sandbox, so record in TMPDIR (bound to `temp`).
            let program = fake.provider.binary_path.as_ref().unwrap();
            let text = std::fs::read_to_string(program).unwrap().replace(">> heard", ">> \"${TMPDIR:-.}/heard\"");
            std::fs::write(program, text).unwrap();
            let (ctx, asked) = copy.turn(policy, says);
            let is_held = ctx.live_sandbox_mode().is_active();
            fake.run(ModelRequest { mode, cwd: copy.0.display().to_string(), ..request("go") }, Some(ctx)).await.0.unwrap();
            let heard_text = std::fs::read_to_string(temp.join("heard")).unwrap_or_else(|_| fake.saw("heard"));
            let messages: Vec<Value> = heard_text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
            let sent_in = |what: &str| -> Vec<Value> {
                let answer = |message: &Value| message.get("method").is_none() && message["id"] == what;
                messages
                    .iter()
                    .filter(|m| m["method"] == what || answer(m))
                    .map(|m| if answer(m) { m["result"].clone() } else { m["params"].clone() })
                    .collect()
            };
            let decisions = ["q1", "q2", "q3"].map(|id| sent_in(id)[0]["decision"] == "accept");
            let limits = sent_in("turn/start")[0].clone();
            assert_eq!(limits["approvalPolicy"], "untrusted", "or it would run them without asking");
            let asked = asked.lock().unwrap().clone();
            // When NB Code holds Codex in its own OS sandbox, Codex itself is told `dangerFullAccess` (see `Limits::of`).
            let is_open = if is_held {
                limits["sandboxPolicy"]["type"] != "dangerFullAccess"
            } else {
                limits["sandboxPolicy"]["networkAccess"] == true || limits["sandboxPolicy"]["type"] == "dangerFullAccess"
            };
            (decisions, asked, is_open)
        };
        for policy in [Propose, AutoBounded, FullBypass] {
            let copy = OutsideCopy::new();
            for mode in [TurnMode::Plan, TurnMode::Ask] {
                assert_eq!(play(&copy, mode, policy, Some("Allow")).await, ([true, false, false], vec![], false), "{mode:?}");
            }
            assert_eq!(play(&copy, TurnMode::Build, policy, None).await, ([true, false, false], vec![], false));
            let (decisions, asked, network) = play(&copy, TurnMode::Build, policy, Some("Allow")).await;
            assert_eq!((decisions[1], network), (true, false));
            assert_eq!(asked.iter().filter(|it| it.contains("files that came from outside")).count(), 1, "{asked:?}");
            assert!(asked[0].contains("make"), "{asked:?}");
            let (decisions, asked, is_open) = play(&copy, TurnMode::Build, policy, Some("Allow")).await;
            assert!(decisions == [true; 3] && !asked.iter().any(|it| it.contains("files that came from outside")), "{asked:?}");
            assert!(!is_open, "Codex runs `./cat` without a question, which can be a new file");
            copy.gets("more of the stranger");
            let (decisions, asked, is_open) = play(&copy, TurnMode::Build, policy, Some("Don't allow")).await;
            assert_eq!((decisions, asked.len(), is_open), ([true, false, false], 2, false));
        }

        // From when a pull is let through until it has ended, the yes doesn't count. As long as something runs, it doesn't count for a
        // pull.
        for (policy, still_runs) in [(AutoBounded, false), (FullBypass, false), (FullBypass, true)] {
            let copy = OutsideCopy::new();
            let ended = |id: &str| {
                let item = json!({ "type": "commandExecution", "id": id, "command": "x", "status": "completed", "exitCode": 0 });
                let done = json!({ "method": "item/completed", "params": { "threadId": "s1", "turnId": "t1", "item": item } });
                format!("echo '{done}'\n")
            };
            let script = format!(
                "{}hear; {}{}hear; {}hear; {}{}hear; left=1\n{}{LISTENS}",
                runs("q1", "make"),
                if still_runs { String::new() } else { ended("q1") },
                runs("q2", "git pull"),
                runs("q3", "sleep 20; make"),
                ended("q2"),
                runs("q4", "make"),
                runs("q5", "git pull &"),
            );
            let mut fake = codex(&format!("{OPEN}{script}"));
            fake.record_in(&copy.0);
            let (ctx, asked) = copy.turn(policy, Some("Allow"));
            fake.run(ModelRequest { cwd: copy.0.display().to_string(), ..request("go") }, Some(ctx)).await.0.unwrap();
            let asked = asked.lock().unwrap().clone();
            assert_eq!(outside_questions(&asked), 2 + usize::from(still_runs), "{asked:?}");
            assert_eq!(asked.iter().any(|it| it.contains("run this command:\n\ngit pull")), still_runs);
            assert!(asked.iter().any(|it| it.contains("sleep 20; make")), "{asked:?}");
            assert_eq!(sent(&fake, "q4")[0]["decision"], "accept");
            assert_eq!(sent(&fake, "q5")[0]["decision"], "decline", "nobody would see when it has ended");
        }

        // Git brings in other files without a word. A change to the files themselves is no question of its own.
        for policy in [AutoBounded, FullBypass] {
            let copy = OutsideCopy::new();
            let patch = json!({ "id": "q2", "method": "item/fileChange/requestApproval", "params": { "threadId": "s1", "turnId": "t1", "itemId": "f1" } });
            let changes = json!([{ "path": copy.0.join("a.txt"), "kind": { "type": "add" }, "diff": "x" }]);
            let step = json!({ "method": "item/started", "params": { "threadId": "s1", "turnId": "t1", "item": { "type": "fileChange", "id": "f1", "changes": changes, "status": "inProgress" } } });
            let script = format!(
                "{}echo '{step}'\necho '{patch}'\n{}{}",
                runs("q1", "make"),
                runs("q3", "git merge --squash theirs"),
                runs("q4", "make")
            );
            let mut fake = codex(&format!("{OPEN}left=4\n{script}{LISTENS}"));
            fake.record_in(&copy.0);
            let (ctx, asked) = copy.turn(policy, Some("Allow"));
            fake.run(ModelRequest { cwd: copy.0.display().to_string(), ..request("go") }, Some(ctx)).await.0.unwrap();
            for id in ["q1", "q2", "q3", "q4"] {
                assert_eq!(sent(&fake, id)[0]["decision"], "accept", "{id}");
            }
            let asked = asked.lock().unwrap().clone();
            assert!(!asked.iter().any(|it| it.contains("a.txt")), "{asked:?}");
            assert_eq!(outside_questions(&asked), 3, "the first one still runs when the files come: {asked:?}");
        }
    }
}
