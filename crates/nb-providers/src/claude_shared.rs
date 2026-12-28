//! Which of NB Code's helpers work in one Claude Code with others, and the turn of one that does. See `claude_program`.
//!
//! Only helpers with the same account, project, model, rights and settings meet in a program. These keep one of their own: in a
//! sandbox or only looking at a sealed project, with files or requests from outside, on another computer, with pictures in the
//! task, in fast mode or with a chosen window, and where the project brings its own hooks or tool servers.

use crate::claude_kept::heed_ended;
use crate::claude_program::{HELPER, Helper, Order, Program, STARTER, STARTER_PROMPT, Told, locked};
use crate::cli_bridges::*;
use crate::cli_process::{CliProcess, guard};
use crate::mcp_shared::Sharing;
use crate::permission::shortened;
use crate::tools::only_sent;
use crate::types::*;
use crate::{agent_home, mcp_of_claude, own_tools};
use anyhow::{Context, Result};
use nb_core::prices::Tokens;
use nb_core::{ProviderDriverKind, ProviderInstanceConfig, TurnMode};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;
use tokio::process::Command;
use tokio::sync::mpsc;

const HELPER_PROMPT: &str = "You are a coding agent in NB Code. Your first message says who you are, what you may do and what your task \
is. Do all of it with your tools, look at the code before you change it, and check the result before you say that it works. Your last \
message is all that the one who asked gets to read: say there what you found or changed, how you checked it, and what is left.";
const AFTER_A_CRASH: &str = "The program you worked in ended unexpectedly, maybe in the middle of a step. Look at what is there, then go \
on with your task.";
/// How often one helper is brought back in a turn. One that ends its program each time would end it for the others too.
const BRINGS_BACK: usize = 2;

/// The name of a conversation in a shared program: that of the program's session and its own in there.
const MARK: &str = "shared:";

fn parts_of(session: &str) -> Option<(&str, &str)> {
    session.strip_prefix(MARK)?.split_once(':')
}

/// Whether this conversation can't be opened by a Claude Code of its own.
pub(crate) fn is_shared(session: &str) -> bool {
    session.starts_with(MARK)
}

/// Whether a helper of this account would work in a program that is there anyway, as far as that is known before it starts.
pub(crate) fn may_share(provider: &ProviderInstanceConfig, project: &nb_core::Project, thread: Option<&nb_core::Thread>) -> bool {
    cfg!(unix)
        && provider.driver == ProviderDriverKind::ClaudeCli
        && nb_core::load_user_settings().harness.share_programs
        && !project.effective_sandbox_mode(thread).is_active()
        && !crate::mcp_shared::is_strangers(Path::new(&project.workspace_root))
}

/// The helpers that one program can work for, as the limiter counts them. `None` for one that gets a program of its own.
pub(crate) async fn share_group(provider: &ProviderInstanceConfig, req: &ModelRequest, ctx: Option<&crate::ToolContext>) -> Option<String> {
    req.lane_id.as_ref()?;
    let place = Place::of(provider, req, ctx).await.ok()??;
    Some(format!("claude {}", place.setup))
}

/// The helpers at work in shared programs, by their lane.
static AT_WORK: LazyLock<Mutex<HashMap<String, (Program, Arc<Helper>)>>> = LazyLock::new(Mutex::default);

/// Gives a helper at work a message, which it reads between two steps. `false` when it can't hear one.
pub fn tell(lane: &str, message: &str) -> bool {
    let at_work = locked(&AT_WORK);
    let Some((program, helper)) = at_work.get(lane) else { return false };
    locked(&helper.inbox).push(message.into());
    program.order(Order::Look(helper.key.clone()))
}

/// Takes a helper out of its program when its turn ends, however that happens.
struct Stay(Program, Arc<Helper>);

impl Stay {
    fn begin(program: Program, helper: Arc<Helper>) -> Option<Self> {
        if !program.order(Order::Begin(helper.clone())) {
            return None;
        }
        locked(&AT_WORK).insert(helper.lane.clone(), (program.clone(), helper.clone()));
        Some(Self(program, helper))
    }

    /// From now on it hears nothing more. Returns what it was told and has not read.
    fn leave(&self) -> Option<String> {
        let mut at_work = locked(&AT_WORK);
        if at_work.get(&self.1.lane).is_some_and(|(_, helper)| helper.key == self.1.key) {
            at_work.remove(&self.1.lane);
        }
        let left = std::mem::take(&mut *locked(&self.1.inbox));
        (!left.is_empty()).then(|| left.join("\n\n"))
    }
}

impl Drop for Stay {
    fn drop(&mut self) {
        self.leave();
        self.0.order(Order::Stop(self.1.key.clone()));
    }
}

/// A program that this helper can work in, and what it needs there.
struct Place {
    cmd: Command,
    setup: String,
    /// The servers that NB Code answers for, by name with their addresses.
    servers: Vec<(String, String)>,
    ticket: String,
    left_out: Vec<String>,
    limits_of: String,
    is_elsewhere: bool,
    has_copy: bool,
}

impl Place {
    /// `None` for a helper that needs a program of its own.
    async fn of(provider: &ProviderInstanceConfig, req: &ModelRequest, ctx: Option<&crate::ToolContext>) -> Result<Option<Self>> {
        match Sharing::of(ctx, &req.cwd, &provider.id, caller(ctx, req.mode)) {
            Some(sharing) => Box::pin(Self::with(sharing, provider, req, ctx)).await,
            None => Ok(None),
        }
    }

    async fn with(
        mut sharing: Sharing,
        provider: &ProviderInstanceConfig,
        req: &ModelRequest,
        ctx: Option<&crate::ToolContext>,
    ) -> Result<Option<Self>> {
        let (Some(ctx), Some(lane)) = (ctx, &req.lane_id) else { return Ok(None) };
        let is_usual = req.mode != TurnMode::Plan
            && req.goal.is_none()
            && req.context_window_override.is_none()
            && req.speed != "fast"
            && !req.effort.trim().eq_ignore_ascii_case("ultra")
            && req.resume_session_id.as_deref().is_none_or(is_shared)
            // Pictures don't go through the start of an agent.
            && claude_content("", last_user_message(req), only_sent(Some(ctx))).is_string();
        let is_wanted =
            cfg!(unix) && provider.driver == ProviderDriverKind::ClaudeCli && nb_core::load_user_settings().harness.share_programs;
        // Those get other walls around them, and a program has only one.
        let is_kept_apart = ctx.is_confined() || ctx.is_from_outside() || ctx.away.is_some() || asks_for_each_command(Some(ctx), &req.cwd);
        if !is_usual || !is_wanted || is_kept_apart {
            return Ok(None);
        }
        let Some(project) = ctx.store.get_project(&ctx.project_id)? else { return Ok(None) };
        let Some((mut servers, own)) = mcp_of_claude::for_helpers(&mut sharing, provider, &req.cwd, &project.workspace_root) else {
            return Ok(None);
        };
        servers.push((own_tools::NAME.into(), sharing.own_tools()));

        let program = crate::away::Away::program_of(None, provider)?;
        let ClaudeCommand { mut cmd, left_out, limits_of, effort, .. } =
            claude_command(provider, req, None, Some(ctx), &program, true).await?;
        let (folder, root) = (PathBuf::from(&req.cwd), PathBuf::from(&project.workspace_root));
        if left_out.is_empty() {
            let (folder, root) = (folder.clone(), root.clone());
            match tokio::task::spawn_blocking(move || same_settings(&folder, &root)).await? {
                Some(SameSettings::All) => {}
                Some(SameSettings::ButOnesOwn) => _ = cmd.args(["--setting-sources", "user,project"]),
                None => return Ok(None),
            }
        }
        guard(Some(ctx), &mut cmd, &req.cwd, provider).await?;
        cmd.current_dir(&root);

        let mut helper = json!({ "description": "Works on one task", "prompt": HELPER_PROMPT });
        if let Some(effort) = effort {
            helper["effort"] = json!(effort);
            cmd.args(["--effort", "low"]);
        }
        if !own.is_empty() {
            helper["mcpServers"] = own.into_iter().map(|(name, server)| Value::Object(Map::from_iter([(name, server)]))).collect();
        }
        let starter = json!({ "description": "Starts agents", "prompt": STARTER_PROMPT, "tools": ["Agent", "SendMessage"] });
        cmd.args(["--agents", &json!({ STARTER: starter, HELPER: helper }).to_string(), "--agent", STARTER]);
        let through_us: Map<String, Value> =
            servers.iter().map(|(name, _)| (name.clone(), json!({ "type": "sdk", "name": name }))).collect();
        cmd.args(["--mcp-config", &json!({ "mcpServers": through_us }).to_string()]);
        // Its own limit is 64, and helpers can have helpers.
        cmd.env("CLAUDE_CODE_MAX_CONCURRENT_SUBAGENTS", (4 * crate::claude_program::MOST).to_string());
        cmd.env("CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS", "0");
        cmd.env("CLAUDE_CODE_DISABLE_AGENT_PROGRESS_SUMMARIES", "1");
        let setup = format!("{} {} {} {servers:?} {}", project.id, fingerprint(&cmd), ctx.has_full_access(), ctx.sandbox_setup());

        let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.into());
        let copy = ctx.store.get_lane(lane)?.and_then(|lane| lane.worktree_path);
        Ok(Some(Self {
            is_elsewhere: real(&folder) != real(&root),
            has_copy: copy.is_some_and(|copy| real(Path::new(&copy)) == real(&folder)),
            ticket: sharing.ticket(),
            cmd,
            setup,
            servers,
            left_out,
            limits_of,
        }))
    }

    /// The program for it: the one with this `session`, or else one with room. `None` when others hold that session.
    async fn program(mut self, session: Option<&str>) -> Result<Option<Program>> {
        static PROGRAMS: LazyLock<tokio::sync::Mutex<Vec<Program>>> = LazyLock::new(Default::default);
        let mut programs = PROGRAMS.lock().await;
        programs.retain(Program::is_there);
        if let Some(session) = session {
            if let Some(there) = programs.iter().find(|program| program.session == session) {
                return Ok((there.setup == self.setup && there.is_open()).then(|| there.clone()));
            }
        } else if let Some(there) = programs.iter().find(|program| program.setup == self.setup && program.has_room()) {
            return Ok(Some(there.clone()));
        }
        let id = session.map_or_else(|| uuid::Uuid::new_v4().to_string(), String::from);
        self.cmd.args([if session.is_some() { "--resume" } else { "--session-id" }, &id]);
        let folder = nb_core::nb_home_dir().join("runtime");
        let names = folder.join(format!("claude-helpers-{id}.sh"));
        let written = std::fs::create_dir_all(&folder).and_then(|()| nb_core::files::write_private(&names, b""));
        written.context("could not write what tells helpers' commands apart")?;
        self.cmd.env("CLAUDE_ENV_FILE", &names);
        crate::claude_program::with_small_heap(&mut self.cmd);
        let cli = CliProcess::start(&mut self.cmd)?;
        cli.goes_second();
        let program = Program::run(cli, self.setup, id, self.servers, names);
        programs.push(program.clone());
        Ok(Some(program))
    }
}

enum SameSettings {
    All,
    /// All but those that git leaves out, which only the project's own folder has.
    ButOnesOwn,
}

/// Whether Claude Code finds the same notes and settings in `folder` as in `root`, where the program runs. `None` when not, or
/// when they start something, which could need to know the folder.
fn same_settings(folder: &Path, root: &Path) -> Option<SameSettings> {
    const OWN: [&str; 2] = ["CLAUDE.local.md", ".claude/settings.local.json"];
    let (here, there) = (settings_in(folder)?, settings_in(root)?);
    if here == there {
        return Some(SameSettings::All);
    }
    let without_own = there.into_iter().filter(|(name, _)| !OWN.contains(&name.as_str())).collect();
    (here == without_own).then_some(SameSettings::ButOnesOwn)
}

fn settings_in(folder: &Path) -> Option<HashMap<String, [u8; 32]>> {
    const MOST_FILES: usize = 2000;
    let mut found = HashMap::new();
    let mut open: Vec<PathBuf> = ["CLAUDE.md", "CLAUDE.local.md", "AGENTS.md", ".claude"].map(|name| folder.join(name)).into();
    while let Some(path) = open.pop() {
        let Ok(about) = std::fs::metadata(&path) else { continue };
        let name = path.strip_prefix(folder).ok()?.to_string_lossy().into_owned();
        if about.is_dir() {
            // Claude Code keeps copies of the project in there.
            if name != ".claude/worktrees" {
                open.extend(std::fs::read_dir(&path).ok()?.flatten().map(|entry| entry.path()));
            }
            continue;
        }
        let content = std::fs::read(&path).ok()?;
        let is_settings = [".claude/settings.json", ".claude/settings.local.json"].contains(&name.as_str());
        if is_settings && serde_json::from_slice::<Value>(&content).is_ok_and(|it| it["hooks"].as_object().is_some_and(|it| !it.is_empty()))
        {
            return None;
        }
        found.insert(name, Sha256::digest(&content).into());
        if found.len() > MOST_FILES {
            return None;
        }
    }
    Some(found)
}

/// Where Claude Code writes down what one agent in a session says.
fn transcript(home: &Path, session: &str, agent: &str) -> Option<PathBuf> {
    let projects = std::fs::read_dir(home.join("projects")).ok()?;
    let file = format!("{session}/subagents/agent-{agent}.jsonl");
    projects.flatten().map(|project| project.path().join(&file)).find(|file| file.is_file())
}

/// The last steps of a helper. Claude Code writes down a conversation a little later, so the end of it is lost in a crash, and a
/// model that doesn't know what it did does it again.
#[derive(Default)]
struct LastSteps(VecDeque<LastStep>);

struct LastStep {
    id: String,
    what: String,
    result: Option<String>,
}

impl LastSteps {
    const KEPT: usize = 20;

    fn note(&mut self, event: &Value) {
        if !event["parent_tool_use_id"].is_null() {
            return;
        }
        for block in event["message"]["content"].as_array().into_iter().flatten() {
            match text_of(block, "type") {
                "tool_use" => {
                    let what = format!("{} {}", text_of(block, "name"), shortened(&block["input"].to_string()));
                    self.0.push_back(LastStep { id: text_of(block, "id").into(), what, result: None });
                    if self.0.len() > Self::KEPT {
                        self.0.pop_front();
                    }
                }
                "tool_result" => {
                    if let Some(step) = self.0.iter_mut().find(|step| step.id == text_of(block, "tool_use_id")) {
                        let parts = block["content"].as_array().into_iter().flatten().map(|part| text_of(part, "text"));
                        let said = block["content"].as_str().map_or_else(|| parts.collect::<Vec<_>>().join("\n"), String::from);
                        step.result = Some(shortened(&said));
                    }
                }
                _ => {}
            }
        }
    }

    /// What to tell the model about those whose results aren't in the conversation.
    fn missing_in(&mut self, conversation: &str) -> String {
        let has_result = |step: &LastStep| conversation.contains(&format!("\"tool_use_id\":\"{}\"", step.id));
        let missing = std::mem::take(&mut self.0).into_iter().filter(|step| !has_result(step));
        let lines = missing.map(|step| match step.result {
            Some(result) => format!("- {}\n  It was done, and returned: {result}", step.what),
            None => format!("- {}\n  It had begun.", step.what),
        });
        let lines = lines.collect::<Vec<_>>().join("\n");
        if lines.is_empty() { lines } else { format!("\n\nYour last steps, which your conversation may not show:\n{lines}") }
    }
}

/// What each call of the model used. While a helper works, Claude Code only says what a call read.
#[derive(Default)]
struct Used {
    calls: HashMap<String, Tokens>,
    starting: Tokens,
}

impl Used {
    fn note(&mut self, message: &Value) {
        let call =
            self.calls.entry(text_of(message, "id").into()).or_insert_with(|| Tokens { written: 0, ..tokens_of_claude(&message["usage"]) });
        call.written += message["content"].to_string().len() as i64 / 4;
    }

    /// Takes the exact numbers from what was written down, for the calls of this turn.
    fn settle(&mut self, file: &Path) {
        let Ok(text) = std::fs::read_to_string(file) else { return };
        for line in text.lines().filter(|line| line.contains("\"usage\"")) {
            let Ok(entry) = serde_json::from_str::<Value>(line) else { continue };
            if let Some(call) = self.calls.get_mut(text_of(&entry["message"], "id")) {
                *call = tokens_of_claude(&entry["message"]["usage"]);
            }
        }
    }

    fn all(&self) -> Tokens {
        self.calls.values().fold(self.starting, |all, call| all + *call)
    }
}

/// How a stay in a program ended.
enum End {
    Done,
    Failed(String),
    NotTaken(String),
    Gone(String),
}

/// The turn of one helper in a shared program. `None` when it needs one of its own.
pub(crate) async fn run(
    provider: &ProviderInstanceConfig,
    req: &ModelRequest,
    ctx: Option<&crate::ToolContext>,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<Option<TurnOutcome>> {
    let started = Instant::now();
    let Some(mut place) = Place::of(provider, req, ctx).await? else { return Ok(None) };
    let (Some(ctx), Some(lane)) = (ctx, req.lane_id.clone()) else { return Ok(None) };
    let home = agent_home::in_use(provider, Some(ctx)).unwrap_or_default();
    let mut before = req.resume_session_id.as_deref().and_then(parts_of).map(|(session, agent)| (session.to_string(), agent.to_string()));
    let mut prompt = combined_prompt(req, before.is_some());
    let _ = tx
        .send(StreamEvent::Meta {
            provider_id: provider.id.clone(),
            model: req.model.clone(),
            node: Some("claude-code".into()),
            endpoint: (!has_own_server(provider)).then(|| "api.anthropic.com".into()),
        })
        .await;
    let mut outcome =
        TurnOutcome { node: Some("claude-code".into()), provider_session_id: req.resume_session_id.clone(), ..Default::default() };
    let mut claude = ClaudeStream::default();
    claude.limits = known_limits(&place.limits_of);
    if !place.left_out.is_empty() {
        outcome.think(&without_settings(&place.left_out), tx).await;
    }
    let (mut used, mut crashes, mut moves) = (Used::default(), 0, 0);
    let mut last_steps = LastSteps::default();
    loop {
        let (ticket, is_elsewhere, has_copy) = (place.ticket.clone(), place.is_elsewhere, place.has_copy);
        let session = before.as_ref().map(|(session, _)| session.as_str());
        let program = place.program(session).await?;
        let (told, mut hears) = mpsc::unbounded_channel();
        let helper = Arc::new(Helper {
            key: format!("h{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            lane: lane.clone(),
            prompt: prompt.clone(),
            folder: req.cwd.clone().into(),
            is_elsewhere,
            has_copy,
            ctx: ctx.clone(),
            mode: req.mode,
            ticket,
            goes_on_as: before.as_ref().map(|(_, agent)| agent.clone()),
            told,
            inbox: Mutex::default(),
            asks: Default::default(),
        });
        let end = match program.and_then(|program| Stay::begin(program, helper.clone())) {
            None if before.is_some() => End::NotTaken("its program has other settings now".into()),
            None => End::Gone(String::new()),
            Some(stay) => {
                let end = loop {
                    match hears.recv().await {
                        None => break End::Gone(String::new()),
                        Some(Told::Gone(notes)) => break End::Gone(notes),
                        Some(Told::NotTaken(why)) => break End::NotTaken(why),
                        Some(Told::Began(agent)) => {
                            outcome.in_session(&format!("{MARK}{}:{agent}", stay.0.session), tx).await;
                            before = Some((stay.0.session.clone(), agent));
                        }
                        Some(Told::Starting(tokens)) => used.starting = used.starting + tokens,
                        Some(Told::Window(window)) => claude.limits.window = window,
                        Some(Told::Ended { completed: true, .. }) => break End::Done,
                        Some(Told::Ended { said, .. }) => break End::Failed(said),
                        Some(Told::Event(event)) => {
                            heed_ended(&event, &mut helper.asks.lock().await.1);
                            if event["type"] == "assistant"
                                && event["parent_tool_use_id"].is_null()
                                && event["message"]["usage"].is_object()
                            {
                                used.note(&event["message"]);
                                outcome.set_tokens(used.all());
                                outcome.tell_usage(tx).await;
                            }
                            last_steps.note(&event);
                            claude.read(&event, &mut outcome, tx).await;
                        }
                    }
                };
                match (end, stay.leave()) {
                    // It was told something in its last moment.
                    (End::Done, Some(added)) => {
                        outcome.keep_reply();
                        prompt = added;
                        place = Place::of(provider, req, Some(ctx)).await?.context("its settings changed while it worked")?;
                        continue;
                    }
                    (end, _) => end,
                }
            }
        };
        if let Some((session, agent)) = before.clone().filter(|_| !matches!(end, End::NotTaken(_))) {
            let home = home.clone();
            used = tokio::task::spawn_blocking(move || {
                transcript(&home, &session, &agent).iter().for_each(|file| used.settle(file));
                used
            })
            .await?;
            outcome.set_tokens(used.all());
        }
        let failed = match end {
            End::Done => {
                if claude.failure.is_none() {
                    outcome.done("stop", started, tx).await;
                    return Ok(Some(outcome));
                }
                claude.failure.take().unwrap_or_default()
            }
            End::Failed(said) => claude.failure.take().unwrap_or(said),
            End::NotTaken(why) => {
                tracing::warn!("a shared Claude Code did not take {lane}: {why}");
                let Some((session, agent)) = before.take() else {
                    if outcome.has_output() {
                        Err(anyhow::anyhow!("it could not be started again: {why}"))?
                    }
                    return Ok(None);
                };
                say_session_gone("Claude Code", tx).await;
                prompt = combined_prompt(req, false);
                if let Some(file) = transcript(&home, &session, &agent) {
                    prompt.push_str(&format!("\n\nWhat you did and said before is in {}. Read the end of it first.", file.display()));
                }
                String::new()
            }
            End::Gone(notes) if before.is_some() && crashes < BRINGS_BACK => {
                tracing::warn!("a shared Claude Code ended under {lane}: {notes}");
                crashes += 1;
                outcome
                    .think("\n\nClaude Code ended unexpectedly. NB Code started it again, and this agent goes on where it was.\n\n", tx)
                    .await;
                let file = before.as_ref().and_then(|(session, agent)| transcript(&home, session, agent));
                let conversation = tokio::task::spawn_blocking(move || file.and_then(|file| std::fs::read(file).ok())).await?;
                prompt = format!("{AFTER_A_CRASH}{}", last_steps.missing_in(&String::from_utf8_lossy(&conversation.unwrap_or_default())));
                String::new()
            }
            // It never began, so nothing is lost. The program may have been ending just then, or it is too old for this.
            End::Gone(_) if before.is_none() && moves == 0 => String::new(),
            End::Gone(notes) if before.is_none() && !outcome.has_output() => {
                tracing::warn!("a shared Claude Code did not start for {lane}: {notes}");
                return Ok(None);
            }
            End::Gone(notes) if notes.is_empty() => "it ended before its answer was done".into(),
            End::Gone(notes) => notes,
        };
        moves += 1;
        if !failed.is_empty() || moves > 5 {
            let cli = provider.driver.cli().context("Claude Code has a command")?;
            let why = if failed.is_empty() { "it could not be started".into() } else { of_its_server(provider, failed) };
            return Err(failure(&cli, "claude_cli_failed", &why, false, true, tx).await);
        }
        place = Place::of(provider, req, Some(ctx)).await?.context("its settings changed while it worked")?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli_bridges::tests::{Fake, request};
    use nb_core::AutonomyPolicy;
    #[cfg(unix)]
    use nb_core::SandboxMode;

    struct Home {
        fake: Fake,
        folder: nb_core::files::Temporary,
        ctx: crate::ToolContext,
    }

    impl Home {
        fn new() -> Self {
            let folder = nb_core::files::Temporary::at(std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb-shared")));
            let mut fake = Fake::new(ProviderDriverKind::ClaudeCli, "");
            for name in ["root", "copy", "account"] {
                std::fs::create_dir_all(folder.join(name)).unwrap();
            }
            fake.provider.home_path = Some(folder.join("account").display().to_string());
            let mut ctx = crate::tools::tests::make_ctx(nb_core::AgentRole::Builder, folder.join("root"));
            let project = ctx.store.upsert_project(&crate::permission::tests::project_at(&folder.join("root"))).unwrap();
            ctx.project_id = project.id;
            ctx.autonomy_policy = AutonomyPolicy::FullBypass;
            Self { fake, folder, ctx }
        }

        fn req(&self, lane: &str, folder: &str) -> ModelRequest {
            let cwd = self.folder.join(folder).display().to_string();
            ModelRequest {
                lane_id: Some(lane.into()),
                mode: TurnMode::Build,
                cwd,
                model: "claude-opus-5-6".into(),
                effort: "high".into(),
                ..request("look")
            }
        }

        #[cfg(unix)]
        fn project(&self, change: impl FnOnce(&mut nb_core::Project)) {
            let mut project = self.ctx.store.get_project(&self.ctx.project_id).unwrap().unwrap();
            change(&mut project);
            self.ctx.store.upsert_project(&project).unwrap();
        }

        async fn place(&self, lane: &str, change: impl FnOnce(&mut ModelRequest, &mut crate::ToolContext)) -> Option<Place> {
            let (mut req, mut ctx) = (self.req(lane, "root"), self.ctx.clone());
            (ctx.lane_id, ctx.thread_id) = (Some(lane.into()), Some(format!("thr_of_{lane}")));
            change(&mut req, &mut ctx);
            let sharing = Sharing::for_test(lane);
            Place::with(sharing, &self.fake.provider, &req, Some(&ctx)).await.unwrap()
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn each_has_a_program_of_its_own_on_windows() {
        assert!(Home::new().place("lane", |_, _| ()).await.is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_helpers_with_the_same_rights_meet_in_a_program_and_it_names_none_of_them() {
        let home = Home::new();
        let [a, b] = [home.place("lane_a", |_, _| ()).await.unwrap(), home.place("lane_b", |_, _| ()).await.unwrap()];
        assert_eq!(a.setup, b.setup);
        assert_ne!(a.ticket, b.ticket);
        let cmd = a.cmd.as_std();
        let said = format!("{:?} {:?}", cmd.get_args().collect::<Vec<_>>(), cmd.get_envs().collect::<Vec<_>>());
        for secret in ["lane_a", "thr_of_lane_a", a.ticket.as_str()] {
            assert!(!said.contains(secret), "everyone in the program would see {secret}: {said}");
        }

        let mut others = vec![
            home.place("lane_c", |req, _| req.model = "claude-sonnet-5-6".into()).await,
            home.place("lane_c", |req, _| req.effort = "low".into()).await,
            home.place("lane_c", |req, _| req.mode = TurnMode::Ask).await,
        ];
        home.project(|project| project.autonomy_policy = AutonomyPolicy::Propose);
        others.push(home.place("lane_c", |_, _| ()).await);
        for other in others.into_iter().map(Option::unwrap) {
            assert_ne!(a.setup, other.setup);
        }
        let mut other_account = Home { fake: Fake::new(ProviderDriverKind::ClaudeCli, ""), ..Home::new() };
        other_account.fake.provider.home_path = Some(home.folder.join("copy").display().to_string());
        assert_ne!(a.setup, other_account.place("lane_a", |_, _| ()).await.unwrap().setup);
    }

    /// Starts one helper, which the plan refuses.
    #[cfg(unix)]
    const REFUSED: &str = r#"while read -r line; do case "$line" in *'"content":"start '*)
        key=${line##*start }; key=${key%%[!0-9a-z]*}
        echo '{"type":"control_request","request_id":"q1","request":{"subtype":"hook_callback","input":{"hook_event_name":"PreToolUse","tool_use_id":"c1","tool_name":"Agent","tool_input":{"prompt":"'$key'"}}}}'
        read -r _
        echo '{"type":"system","subtype":"task_started","task_type":"local_agent","task_id":"a1","tool_use_id":"c1"}'
        echo '{"type":"system","subtype":"task_notification","task_id":"a1","status":"failed","summary":"API Error: Request rejected (429) [1308][Usage limit reached for 5 hour. Your limit will reset at 2026-12-29 10:00:00]"}'
    esac; done"#;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_helper_in_a_shared_program_hears_which_limit_of_its_server_is_used_up() {
        // They only share where NB Code's own program is, which other tests don't expect. So this one runs by itself.
        if std::env::var_os("NB_TEST_ALONE").is_none() {
            let mut alone = std::process::Command::new(std::env::current_exe().unwrap());
            let name = "claude_shared::tests::a_helper_in_a_shared_program_hears_which_limit_of_its_server_is_used_up";
            let done = alone.args(["--exact", name, "--nocapture"]).env("NB_TEST_ALONE", "1").output().unwrap();
            let said = String::from_utf8_lossy(&done.stdout);
            assert!(done.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&done.stderr));
            return;
        }
        let installed = nb_core::nb_home_dir().join("releases/current");
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(installed.join("nbd"), "").unwrap();
        let mut home = Home { fake: Fake::new(ProviderDriverKind::ClaudeCli, REFUSED), ..Home::new() };
        home.fake.provider.home_path = Some(home.folder.join("account").display().to_string());
        home.fake.provider.base_url = Some("https://api.z.ai/api/anthropic".into());
        home.ctx.lane_id = Some("lane".into());
        let (tx, _rx) = mpsc::channel(99);
        let error = match run(&home.fake.provider, &home.req("lane", "root"), Some(&home.ctx), &tx).await {
            Err(error) => error.to_string(),
            Ok(outcome) => panic!("it was not refused, and shared: {}", outcome.is_some()),
        };
        assert!(error.contains("Fake stopped here: the 5-hour limit is used up"), "{error}");
    }

    #[test]
    fn after_a_crash_a_helper_hears_of_the_steps_that_its_conversation_lacks() {
        let mut steps = LastSteps::default();
        let mut step = |id: &str, result: Option<Value>, parent: Value| {
            let block = json!({ "type": "tool_use", "id": id, "name": "Bash", "input": { "command": format!("run {id}") } });
            steps.note(&json!({ "type": "assistant", "message": { "content": [block] }, "parent_tool_use_id": parent }));
            let Some(result) = result else { return };
            let block = json!({ "type": "tool_result", "tool_use_id": id, "content": result });
            steps.note(&json!({ "type": "user", "message": { "content": [block] }, "parent_tool_use_id": parent }));
        };
        step("known", Some("ok".into()), Value::Null);
        step("lost", Some(json!([{ "type": "text", "text": "pushed" }])), Value::Null);
        step("others", Some("ok".into()), "its own helper".into());
        step("begun", None, Value::Null);
        let told = steps.missing_in(r#"{"type":"tool_result","tool_use_id":"known","content":"ok"} {"type":"tool_use","id":"begun"}"#);
        assert!(told.contains("run lost\"}\n  It was done, and returned: pushed"), "{told}");
        assert!(told.contains("run begun\"}\n  It had begun."), "{told}");
        assert!(!told.contains("run known") && !told.contains("run others"), "{told}");
        assert_eq!(steps.missing_in(""), "", "it hears of them once");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn some_keep_a_program_of_their_own() {
        let home = Home::new();
        home.project(|project| project.sandbox_mode = SandboxMode::WorkspaceWrite);
        assert!(home.place("lane", |_, _| ()).await.is_none(), "in a sandbox");
        home.project(|project| project.sandbox_mode = SandboxMode::Off);
        #[cfg(unix)]
        {
            let away = home.fake.in_a_container();
            assert!(home.place("lane", |_, ctx| ctx.away = Some(away)).await.is_none(), "on another computer");
        }
        assert!(home.place("lane", |req, _| req.mode = TurnMode::Plan).await.is_none());
        assert!(home.place("lane", |req, _| req.speed = "fast".into()).await.is_none());
        assert!(home.place("lane", |req, _| req.resume_session_id = Some("its own".into())).await.is_none());
        assert!(home.place("lane", |req, _| req.lane_id = None).await.is_none(), "a chat");
        let picture = home.folder.join("shot.png");
        std::fs::write(&picture, [b"\x89PNG\r\n\x1a\n".as_slice(), &[0; 50]].concat()).unwrap();
        let shows = |req: &mut ModelRequest, _: &mut crate::ToolContext| {
            req.messages[0].content = format!("Look: ![shot.png]({})", picture.display())
        };
        assert!(home.place("lane", shows).await.is_none(), "with a picture");
        // The project's hooks and notes are read where the program runs, so a copy with others needs its own.
        let copy = home.folder.join("copy").display().to_string();
        assert!(home.place("lane", |req, _| req.cwd = copy.clone()).await.is_some());
        std::fs::write(home.folder.join("copy/CLAUDE.md"), "Other notes").unwrap();
        assert!(home.place("lane", |req, _| req.cwd = copy).await.is_none());
        let root = home.folder.join("root");
        std::fs::create_dir_all(root.join(".claude")).unwrap();
        std::fs::write(root.join(".claude/settings.json"), r#"{"hooks":{"Stop":[{}]}}"#).unwrap();
        assert!(same_settings(&root, &root).is_none(), "its hooks may need to know the folder");
        let place = home.place("lane", |_, _| ()).await.unwrap();
        assert!(!place.left_out.is_empty(), "nobody allowed them here, so they don't run");
    }
}
