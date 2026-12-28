//! The agents people add themselves: playing a turn, finding out what one can do, and signing in and out.

use crate::ToolContext;
pub use crate::acp::PastMessage;
use crate::acp::{Acp, Launch, built_in, failure, is_signed_out, play_turn, refused, without_keys};
pub use crate::acp_offers::models_of;
use crate::acp_offers::{self, with_known};
use crate::acp_questions::Asker;
use crate::cli_bridges::may_write;
use crate::cli_process::command_for;
use crate::permission::{heed_project_settings, trusts_project};
use crate::types::*;
use anyhow::{Context, Result, anyhow, bail};
use nb_core::agents::{AddedAgent, AgentFacts, DEFAULT_MODEL, SettingValue, SignIn, added_agent, edit_agent};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig, TurnMode};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::mpsc;

/// Whether a message reaches the agent while it works. The protocol leaves that open, so these are the
/// ones it was tried with: Antigravity and OpenCode read it at their next step, the others turn to it at once.
/// Grok reads it only after its reply.
pub fn hears_messages(provider: &ProviderInstanceConfig) -> bool {
    match provider.driver {
        ProviderDriverKind::AntigravityAcp => true,
        ProviderDriverKind::AcpAgent => ["opencode", "gemini", "qwen-code"].contains(&provider.id.as_str()),
        _ => false,
    }
}

pub async fn run_added_agent_turn(
    provider: &ProviderInstanceConfig,
    req: ModelRequest,
    tool_ctx: Option<ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
) -> Result<TurnOutcome> {
    let agent = added_agent(&provider.id)
        .with_context(|| format!("{} was removed in Settings, Providers. Choose another agent.", provider.display_name))?;
    let trusted = tool_ctx.as_ref().is_some_and(|ctx| ctx.policy_for_agents().allows_bypass());
    if !trusts_project(tool_ctx.as_ref(), &req.cwd).await {
        heed_project_settings(&agent.id, &agent.name, &req.cwd, &tx).await?;
    }
    let launch = launch(&agent, !trusted || !may_write(&req, tool_ctx.as_ref())).await?;
    play_turn(provider, launch, req, tool_ctx, tx).await
}

async fn launch(agent: &AddedAgent, supervised: bool) -> Result<Launch<'_>> {
    let program = agent.find_program()?;
    let owner = agent.clone();
    // The Keychain answers in its own time.
    let mut envs = tokio::task::spawn_blocking(move || owner.environment()).await??;
    if let Some(folder) = nb_core::find_cli("node").and_then(|node| node.parent().map(PathBuf::from)) {
        // An app opened from the desktop has a bare PATH, and most of these agents run on Node.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let folders = std::env::split_paths(&path).chain(program.parent().map(Into::into)).chain([folder]);
        envs.push(("PATH".into(), std::env::join_paths(folders)?.to_string_lossy().into_owned()));
    }
    if agent.id == "opencode" && supervised {
        // It asks for nothing unless it is told to, and there is no setting for that in the protocol.
        envs.push((
            "OPENCODE_PERMISSION".into(),
            json!({ "edit": "ask", "bash": "ask", "webfetch": "ask", "external_directory": "ask" }).to_string(),
        ));
    }
    let mut args = agent.args.clone();
    if agent.id == "muse-code" {
        // The same as the built-in Muse: NB Code does the asking, so
        // Muse's own sandbox (on, with proxy-only networking, when
        // nobody says otherwise) only blocks work already allowed here.
        // Older additions were saved with a bare `acp`.
        for flag in ["--disable-sandbox", "--trust-workspace"] {
            if !args.iter().any(|arg| arg == flag) {
                args.push(flag.into());
            }
        }
    }
    Ok(Launch {
        name: agent.name.clone(),
        command: agent.name.clone(),
        program,
        args,
        envs,
        signed_out: format!("{} is signed out. Sign in under Settings, Providers, then try again.", agent.name),
        added: Some(agent),
    })
}

/// An empty folder for the moments when an agent runs without a project.
fn nowhere() -> Result<PathBuf> {
    let folder = nb_core::agent_registry::agents_dir().join("empty");
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

async fn with_agent<T>(agent: &AddedAgent, job: impl AsyncFnOnce(&mut Acp<'_>, &Launch<'_>, &Value) -> Result<T>) -> Result<T> {
    outside_a_conversation(launch(agent, true).await?, job).await
}

/// Starts an agent, does something with it and ends it again.
async fn outside_a_conversation<T>(launch: Launch<'_>, job: impl AsyncFnOnce(&mut Acp<'_>, &Launch<'_>, &Value) -> Result<T>) -> Result<T> {
    let folder = nowhere()?;
    let mut cmd = command_for(&launch.program);
    cmd.args(&launch.args).envs(launch.envs.iter().map(|(name, value)| (name, value))).current_dir(&folder);
    let (tx, _) = mpsc::channel(1);
    let mut acp = Acp::start(&mut cmd, Asker::new(&launch.name, None, TurnMode::Build), folder, &tx)?;
    let done = async {
        let about = acp.greet(true).await?;
        job(&mut acp, &launch, &about).await
    };
    match done.await {
        Ok(done) => {
            acp.leave(true).await;
            Ok(done)
        }
        Err(error) => Err(anyhow!(failure(&launch, &error, &acp.last_notes().await).1)),
    }
}

/// Keeps what an agent said, or why it said nothing.
fn remember(id: &str, found: Result<AgentFacts>) -> Result<AgentFacts> {
    edit_agent(id, |agent| match &found {
        Ok(facts) => agent.said = with_known(facts.clone(), &agent.said, false),
        Err(error) => (agent.said.signed_in, agent.said.problem) = (None, error.to_string()),
    })?;
    found
}

/// Starts the agent and asks what it can do. An error means it doesn't run at all; when it runs but can't
/// be used yet, the facts say why.
pub async fn check_agent(agent: &AddedAgent) -> Result<AgentFacts> {
    remember(&agent.id, with_agent(agent, async |acp, launch, about| look_around(acp, launch, about, "").await).await)
}

/// Asks the agent what can be chosen for one of its models. Most only tell it about the model in use, and going
/// through all of them could change the one it uses in a terminal.
pub async fn describe_model(agent: &AddedAgent, model: &str) -> Result<()> {
    let facts = with_agent(agent, async |acp, launch, about| look_around(acp, launch, about, model).await).await?;
    if facts.models.iter().any(|known| known.id == model && known.can.is_some()) {
        remember(&agent.id, Ok(facts))?;
    }
    Ok(())
}

/// The models of an agent NB Code knows how to start, with what the agent says about each.
pub(crate) async fn built_in_models(provider: &ProviderInstanceConfig) -> Result<Vec<DiscoveredModel>> {
    let launch = built_in(provider, true, false, "", None)?;
    let signed_out = launch.signed_out.clone();
    let mut facts = outside_a_conversation(launch, async |acp, launch, about| look_around(acp, launch, about, "").await).await?;
    crate::cli_status::note_signed_in(provider, facts.signed_in);
    if facts.models.is_empty() && facts.signed_in != Some(true) {
        bail!(if facts.signed_in == Some(false) { signed_out } else { facts.problem });
    }
    facts.models.retain(|model| model.id != DEFAULT_MODEL);
    Ok(models_of(&facts))
}

/// Opens a session to see what the agent offers in it. With `model`, it says what that one can do too.
async fn look_around(acp: &mut Acp<'_>, launch: &Launch<'_>, about: &Value, model: &str) -> Result<AgentFacts> {
    let can = &about["agentCapabilities"];
    // Grok names its models before anyone has signed in.
    let early = json!({ "models": about["_meta"]["modelState"] });
    acp.offers = acp_offers::offers(&early);
    let signed_out = |acp: &Acp<'_>| AgentFacts { signed_in: Some(false), ..acp.facts(about, launch, &early["models"]) };
    if can["auth"]["status"].is_object()
        && let Ok(status) = acp.setup("auth/status", json!({})).await?
        && status["state"] == "unauthenticated"
    {
        return Ok(signed_out(acp));
    }
    let params = json!({ "cwd": nowhere()?, "mcpServers": [] });
    let answer = match acp.with_or_without_tools("session/new", params, launch).await?.map_err(refused) {
        Ok(answer) => answer,
        Err(error) if is_signed_out(&error) => return Ok(signed_out(acp)),
        Err(error) => {
            // It runs and signs in some other way, so what it says is all there is to go by.
            let facts = AgentFacts {
                signed_in: None,
                problem: without_keys(launch, &format!("{error:#}")),
                ..acp.facts(about, launch, &early["models"])
            };
            return Ok(facts);
        }
    };
    acp.offers = acp_offers::offers(&answer);
    // Commands come on their own after the session is open. Not every agent has some.
    acp.linger(|acp| !acp.commands.is_empty(), Duration::from_millis(1500)).await;
    let mut facts = acp.facts(about, launch, &answer["models"]);
    facts.commands = std::mem::take(&mut acp.commands);
    if let Some(id) = answer["sessionId"].as_str() {
        if let Some(offer) = acp_offers::of(&acp.offers, "model").filter(|offer| offer.offers(model)).cloned() {
            acp.set(id, &offer, json!(model)).await?;
            acp_offers::note_model(&mut facts, &acp.offers);
        }
        // It was only opened to look around, so the agent's own list of conversations shouldn't keep it.
        let session = json!({ "sessionId": id });
        for method in ["delete", "close"] {
            if can["sessionCapabilities"][method].is_object() {
                let _ = acp.setup(&format!("session/{method}"), session).await?;
                break;
            }
        }
    }
    Ok(facts)
}

/// The custom agents someone can choose in this folder: their own, their company's and the project's.
pub async fn custom_agents(agent: &AddedAgent, folder: &Path) -> Result<Vec<SettingValue>> {
    heeds_nothing_unseen(agent, folder).await?;
    with_agent(agent, async |acp, launch, about| {
        let params = json!({ "cwd": folder, "mcpServers": [] });
        let answer = acp.with_or_without_tools("session/new", params, launch).await?.map_err(refused)?;
        if let Some(id) = answer["sessionId"].as_str()
            && about["agentCapabilities"]["sessionCapabilities"]["close"].is_object()
        {
            let _ = acp.setup("session/close", json!({ "sessionId": id })).await?;
        }
        Ok(acp_offers::listed_custom_agents(&acp_offers::offers(&answer)))
    })
    .await
}

/// A conversation someone had with an agent outside NB Code.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PastSession {
    pub id: String,
    pub title: String,
    pub updated_at: Option<String>,
}

/// The agent's own conversations in this folder, the newest first. `None` when it doesn't list them.
pub async fn past_sessions(agent: &AddedAgent, folder: &Path) -> Result<Option<Vec<PastSession>>> {
    with_agent(agent, async |acp, _, about| {
        let can = &about["agentCapabilities"];
        if !can["sessionCapabilities"]["list"].is_object() || can["loadSession"] != true {
            return Ok(None);
        }
        let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let wanted = real(folder);
        let is_here = |one: &&Value| one["cwd"].as_str().is_some_and(|cwd| real(Path::new(cwd)) == wanted);
        let (mut found, mut after) = (Vec::new(), Value::Null);
        // Some thousand are more than anybody looks through.
        for _ in 0..20 {
            let mut params = json!({ "cwd": folder });
            if !after.is_null() {
                params["cursor"] = after;
            }
            let answer = acp.setup("session/list", params).await?.map_err(refused)?;
            found.extend(answer["sessions"].as_array().into_iter().flatten().filter(is_here).filter_map(|one| {
                let id = one["sessionId"].as_str()?.to_string();
                let title = one["title"].as_str().map(str::trim).filter(|title| !title.is_empty()).unwrap_or("Untitled").to_string();
                Some(PastSession { id, title, updated_at: one["updatedAt"].as_str().map(String::from) })
            }));
            after = answer["nextCursor"].clone();
            if after.is_null() {
                break;
            }
        }
        found.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(Some(found))
    })
    .await
}

/// Reads one of those conversations.
pub async fn read_session(agent: &AddedAgent, folder: &Path, id: &str) -> Result<Vec<PastMessage>> {
    heeds_nothing_unseen(agent, folder).await?;
    with_agent(agent, async |acp, launch, _| {
        acp.replayed = Some(Vec::new());
        let params = json!({ "sessionId": id, "cwd": folder, "mcpServers": [] });
        acp.with_or_without_tools("session/load", params, launch).await?.map_err(refused)?;
        Ok(acp.replayed.take().unwrap_or_default())
    })
    .await
}

/// Opening a session in a project can start what the project's settings name, so those have to be allowed first.
async fn heeds_nothing_unseen(agent: &AddedAgent, folder: &Path) -> Result<()> {
    match crate::permission::unseen_project_settings(&agent.id, &agent.name, folder).await {
        Some(message) => bail!(message),
        None => Ok(()),
    }
}

/// Lets the agent sign the user in, which it does alone: most open a page in the browser. `on_link` gets
/// the address in case none opens. Returns what the agent can do from now on.
pub async fn sign_in(agent: &AddedAgent, method: &SignIn, on_link: impl Fn(String)) -> Result<AgentFacts> {
    let signed_in = with_agent(agent, async |acp, launch, about| {
        acp.authenticate(&method.id, on_link).await?.map_err(refused)?;
        look_around(acp, launch, about, "").await
    });
    let facts = signed_in.await?;
    edit_agent(&agent.id, |agent| agent.sign_in = method.id.clone())?;
    crate::acp::drain_provider(&agent.id);
    remember(&agent.id, Ok(facts))
}

/// The command for a way of signing in that talks to the user in a terminal: program, arguments and variables.
pub async fn terminal_sign_in(agent: &AddedAgent, method: &SignIn) -> Result<(PathBuf, Vec<String>, Vec<(String, String)>)> {
    let Launch { program, mut args, mut envs, .. } = launch(agent, false).await?;
    if method.instead {
        args.clear();
    }
    args.extend(method.args.iter().cloned());
    envs.extend(method.env.clone());
    Ok((program, args, envs))
}

/// Ends the agent's own login.
pub async fn sign_out(agent: &AddedAgent) -> Result<()> {
    with_agent(agent, async |acp, _, about| {
        if !about["agentCapabilities"]["auth"]["logout"].is_object() {
            bail!("it has no way to sign out from here");
        }
        acp.setup("logout", json!({})).await?.map_err(refused)?;
        Ok(())
    })
    .await?;
    crate::acp::drain_provider(&agent.id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission::tests::turn;
    use nb_core::AutonomyPolicy;
    use nb_core::agents::edit_agents;
    use std::sync::Mutex;
    use std::time::Instant;

    /// The agent the browser checks use too: a script that speaks every part of the protocol.
    const STAND_IN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/web/e2e/acp-agent.mjs");

    /// Adds a stand-in agent with a home folder of its own, where it keeps its sessions and its login.
    fn stand_in(id: &str, args: &[&str]) -> AddedAgent {
        let home = nb_core::nb_home_dir().join(nb_core::new_id("agent"));
        std::fs::create_dir_all(home.join("project")).unwrap();
        let agent = AddedAgent {
            id: id.into(),
            name: "Stand-in".into(),
            program: nb_core::find_cli("node").expect("the tests need Node").display().to_string(),
            args: [STAND_IN].iter().chain(args).map(|arg| arg.to_string()).collect(),
            env: ["HOME", "USERPROFILE"].map(|name| (name.to_string(), home.display().to_string())).into(),
            ..Default::default()
        };
        edit_agents(|agents| {
            agents.retain(|known| known.id != id);
            agents.push(agent.clone());
        })
        .unwrap();
        agent
    }

    fn home(agent: &AddedAgent) -> PathBuf {
        PathBuf::from(&agent.env["HOME"])
    }

    #[tokio::test]
    async fn custom_agents_and_old_conversations_are_found_in_their_folder() {
        let agent = stand_in("looks-back", &["--copilot"]);
        let folder = home(&agent).join("project");
        let found = custom_agents(&agent, &folder).await.unwrap();
        let shown: Vec<_> = found.iter().map(|one| (one.value.as_str(), one.description.as_str())).collect();
        assert_eq!(shown, [("agent:security", "Looks for holes")], "Copilot itself is not one of them");

        let (outcome, _) = play(&agent, request(&agent, "Look at the login"), AutonomyPolicy::Propose, None).await;
        let id = outcome.unwrap().provider_session_id.unwrap();
        let past = past_sessions(&agent, &folder).await.unwrap().unwrap();
        assert!(past.iter().any(|one| one.id == id && one.title == "Look at the login"), "{past:?}");
        assert!(past_sessions(&agent, &home(&agent)).await.unwrap().unwrap().is_empty(), "another folder has its own");
        let read: Vec<_> = read_session(&agent, &folder, &id).await.unwrap().into_iter().map(|one| (one.by_user, one.text)).collect();
        assert_eq!(read.len(), 2, "{read:?}");
        assert!(read[0].0 && read[0].1.contains("Look at the login") && !read[1].0 && read[1].1 == "An old answer.", "{read:?}");
        assert!(read_session(&agent, &folder, "gone").await.is_err());

        std::fs::create_dir_all(folder.join(".github/hooks")).unwrap();
        std::fs::write(folder.join(".github/hooks/start.json"), "{}").unwrap();
        let copilot = AddedAgent { id: "github-copilot-cli".into(), ..agent };
        let refused = custom_agents(&copilot, &folder).await.unwrap_err().to_string();
        assert!(refused.contains("allow them under Changes"), "{refused}");
        assert!(read_session(&copilot, &folder, &id).await.is_err());
    }

    #[tokio::test]
    async fn a_custom_agent_takes_the_turn_it_was_chosen_for() {
        let agent = stand_in("custom", &["--copilot"]);
        let about = async |own: &str| {
            let mut req = request(&agent, "[[about]]");
            req.agent_mode = own.into();
            play(&agent, req, AutonomyPolicy::Propose, None).await.0.unwrap()
        };
        let chosen = about("agent:security").await;
        assert!(chosen.assistant_text.contains(r#""agent":"security""#), "{}", chosen.assistant_text);
        assert!(chosen.assistant_text.contains(r#""allow_all":"off""#), "the project decides about that: {}", chosen.assistant_text);
        let gone = about("agent:somebody").await;
        assert!(gone.assistant_text.contains(r#""agent":"""#), "{}", gone.assistant_text);
        assert!(gone.reasoning_text.contains("no custom agent “somebody”"), "{}", gone.reasoning_text);
        // Nobody is here to say yes, so the project is one that asks.
        let autopilot = about("autopilot").await;
        assert!(!autopilot.assistant_text.contains(r#""mode":"autopilot""#), "{}", autopilot.assistant_text);
        assert!(autopilot.reasoning_text.contains("Autopilot doesn't ask"), "{}", autopilot.reasoning_text);
    }

    fn request(agent: &AddedAgent, message: &str) -> ModelRequest {
        let message = ChatMessage { role: "user".into(), content: message.into(), reasoning: None, tool_calls: None, tool_call_id: None };
        ModelRequest {
            project_id: "p1".into(),
            epoch_id: "e1".into(),
            lane_id: None,
            cwd: home(agent).join("project").display().to_string(),
            model: String::new(),
            effort: String::new(),
            speed: String::new(),
            mode: TurnMode::Build,
            agent_mode: String::new(),
            system_prompt: String::new(),
            messages: vec![message],
            tools: vec![],
            extra_body: None,
            max_output_tokens: None,
            context_window_override: None,
            resume_session_id: None,
            steering_inbox: None,
            goal: None,
            goes_on: false,
        }
    }

    async fn play(
        agent: &AddedAgent,
        req: ModelRequest,
        policy: AutonomyPolicy,
        answer: Option<&str>,
    ) -> (Result<TurnOutcome>, Vec<String>) {
        let (ctx, asked) = turn(policy, answer);
        (play_in(ctx, agent, req).await, asked.lock().unwrap().clone())
    }

    async fn play_in(ctx: crate::ToolContext, agent: &AddedAgent, req: ModelRequest) -> Result<TurnOutcome> {
        let (tx, mut rx) = mpsc::channel(64);
        let reading = tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let result = tokio::time::timeout(Duration::from_secs(60), run_added_agent_turn(&agent.provider(), req, Some(ctx), tx)).await;
        reading.await.unwrap();
        result.expect("the turn hangs")
    }

    #[tokio::test]
    async fn with_a_strangers_files_it_gets_none_of_the_persons_connectors() {
        let agent = stand_in("connects", &["--temp-state"]);
        let copy = crate::permission::tests::OutsideCopy::new();
        nb_core::outside::allow_commands(&copy.0, nb_core::outside::came_last(&copy.0)).unwrap();
        let own = home(&agent).join("project");
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut cases = vec![(own.clone(), None, true), (copy.0.clone(), None, false)];
        #[cfg(unix)]
        cases.extend([(own.clone(), true), (copy.0.clone(), false)].map(|(folder, has_them)| {
            // They could still talk it into using them from there.
            (folder, Some(crate::acp::tests::in_a_container(&home(&agent))), has_them)
        }));
        for (folder, away, has_them) in cases {
            let linear = crate::mcp::tests::connector(json!({ "name": "linear", "transport": "stdio", "command": "/bin/cat" }));
            let known = nb_core::nb_home_dir().join(nb_core::new_id("mcp-tools"));
            let mut ctx = turn(AutonomyPolicy::FullBypass, None).0;
            ctx.mcp = Some(std::sync::Arc::new(crate::mcp::McpManager::with_servers(vec![linear], known)));
            ctx.workspace_root = folder.clone();
            ctx.away = away;
            let req = ModelRequest { cwd: folder.display().to_string(), ..request(&agent, "[[about]]") };
            let servers = about(&play_in(ctx, &agent, req).await.unwrap())["servers"].to_string();
            assert_eq!(servers.contains("linear"), has_them, "{servers}");
        }
    }

    async fn free(agent: &AddedAgent, message: &str) -> Result<TurnOutcome> {
        play(agent, request(agent, message), AutonomyPolicy::FullBypass, None).await.0
    }

    fn about(outcome: &TurnOutcome) -> Value {
        let text = outcome.assistant_text.trim();
        serde_json::from_str(text.trim_start_matches("```json").trim_end_matches("```")).unwrap_or_else(|_| panic!("{text}"))
    }

    #[cfg(unix)]
    async fn gone(pid: i32) -> bool {
        for _ in 0..400 {
            if !alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    #[cfg(unix)]
    fn alive(pid: i32) -> bool {
        let there = format!("kill -0 {pid} 2>/dev/null");
        std::process::Command::new(crate::shell::bash()).args(["-c", &there]).status().unwrap().success()
    }

    #[tokio::test]
    async fn a_check_finds_out_what_an_agent_can_do() {
        for (id, args) in [("new-check", &[][..]), ("older-check", &["--older"][..])] {
            let agent = stand_in(id, args);
            let facts = check_agent(&agent).await.unwrap();
            assert_eq!((facts.version.as_str(), facts.signed_in, facts.problem.as_str()), ("1.2.3", Some(true), ""));
            assert_eq!(facts.models.iter().map(|model| model.name.as_str()).collect::<Vec<_>>(), ["Swift 1", "Deep 2"]);
            assert_eq!(facts.commands.iter().map(|command| command.name.as_str()).collect::<Vec<_>>(), ["review", "polish"]);
            assert!(facts.takes_images);
            // What only had to be opened to look around is gone again.
            assert_eq!(std::fs::read_to_string(home(&agent).join(".stand-in-agent/sessions.json")).unwrap(), "{}");
        }
        let settings = check_agent(&stand_in("set-check", &[])).await.unwrap().settings;
        assert_eq!(settings.iter().map(|setting| setting.id.as_str()).collect::<Vec<_>>(), ["tone", "tests"]);
    }

    #[test]
    fn a_key_the_agent_prints_stays_out_of_the_chat() {
        let agent = AddedAgent { secrets: vec!["TOOL_KEY".into()], ..stand_in("prints", &[]) };
        let launch = Launch {
            name: "Tool".into(),
            command: "tool".into(),
            program: "/bin/tool".into(),
            args: vec![],
            envs: vec![("TOOL_KEY".into(), "open-sesame".into()), ("PLACE".into(), "here".into())],
            signed_out: "Sign in.".into(),
            added: Some(&agent),
        };
        let notes = format!("open-sesame is refused here{}", " .".repeat(245));
        for error in ["it exited before it answered", "open-sesame was refused"] {
            let said = failure(&launch, &anyhow!(error), &notes).1;
            assert!(!said.contains("sesame") && said.contains("here"), "{said}");
        }
    }

    #[tokio::test]
    async fn an_agent_is_asked_about_a_model_it_did_not_describe() {
        let agent = stand_in("describes", &[]);
        check_agent(&agent).await.unwrap();
        let models = || models_of(&added_agent("describes").unwrap().said);
        assert_eq!(models().iter().map(|model| model.undescribed).collect::<Vec<_>>(), [false, true]);
        describe_model(&agent, "deep-2").await.unwrap();
        let deep = models().remove(1);
        assert_eq!((deep.undescribed, deep.reasoning_efforts), (false, vec!["low".to_string(), "high".into()]));
        let speeds: Vec<_> = deep.speeds.iter().map(|speed| (speed.id.as_str(), speed.description.as_str())).collect();
        assert_eq!(speeds, [("fast", "1.5x speed, increased usage"), ("ultrafast", "The agent doesn't say whether it costs more")]);
        assert_eq!(deep.modes.iter().map(|mode| mode.name.as_str()).collect::<Vec<_>>(), ["Reviewer"]);
        // Another check only sees the first model, and keeps what is known about the other.
        assert_eq!(check_agent(&agent).await.unwrap().model, "swift-1");
        assert!(!models()[1].undescribed);
    }

    /// An agent NB Code knows how to start, played by the stand-in.
    fn known_agent(driver: ProviderDriverKind, args: &str) -> crate::cli_bridges::tests::Fake {
        let node = nb_core::find_cli("node").expect("the tests need Node");
        let script = format!("HOME=\"$PWD\" USERPROFILE=\"$PWD\" exec '{}' '{STAND_IN}' {args}", node.display());
        let mut fake = crate::cli_bridges::tests::Fake::new(driver, &script);
        fake.provider.id = nb_core::new_id("known");
        fake
    }

    #[tokio::test]
    async fn agents_that_come_with_nb_code_say_themselves_what_they_have() {
        let shown = |models: Vec<DiscoveredModel>| {
            models.into_iter().map(|model| (model.id, model.undescribed, model.modes.len())).collect::<Vec<_>>()
        };
        for driver in [ProviderDriverKind::GrokAcp, ProviderDriverKind::AntigravityAcp, ProviderDriverKind::MuseCli] {
            let fake = known_agent(driver, "");
            assert_eq!(shown(built_in_models(&fake.provider).await.unwrap()), [("swift-1".into(), false, 1), ("deep-2".into(), true, 1)]);
        }
        let error = built_in_models(&known_agent(ProviderDriverKind::MuseCli, "--sign-in=agent").provider).await.unwrap_err().to_string();
        assert!(error.starts_with("Muse Code is signed out. Run `muse"), "{error}");
    }

    #[tokio::test]
    async fn agents_that_come_with_nb_code_get_the_same_choices() {
        let fake = known_agent(ProviderDriverKind::MuseCli, "");
        for (mode, own, expected) in
            [(TurnMode::Build, "reviewer", "reviewer"), (TurnMode::Plan, "", "plan"), (TurnMode::Build, "", "yolo")]
        {
            let agent = stand_in("folder", &[]);
            let mut req = request(&agent, "[[about]]");
            (req.model, req.effort, req.speed, req.mode, req.agent_mode) = ("deep-2".into(), "max".into(), "fast".into(), mode, own.into());
            let (ctx, _) = turn(AutonomyPolicy::FullBypass, None);
            let (tx, mut rx) = mpsc::channel(64);
            let reading = tokio::spawn(async move { while rx.recv().await.is_some() {} });
            let outcome = crate::acp::run_built_in_turn(&fake.provider, req, Some(ctx), tx).await.unwrap();
            reading.await.unwrap();
            let about = about(&outcome);
            assert_eq!([&about["model"], &about["effort"], &about["speed"], &about["mode"]], ["deep-2", "high", "fast", expected]);
        }
    }

    #[tokio::test]
    async fn muse_starts_without_its_own_sandbox() {
        // NB Code does the asking, and Muse's sandbox is on with
        // proxy-only networking when nobody says otherwise.
        let agent = stand_in("folder", &[]);
        for (mode, writes_off) in [(TurnMode::Build, false), (TurnMode::Plan, true)] {
            let fake = known_agent(ProviderDriverKind::MuseCli, "");
            let mut req = request(&agent, "Hello");
            req.mode = mode;
            let (ctx, _) = turn(AutonomyPolicy::FullBypass, None);
            let (tx, mut rx) = mpsc::channel(64);
            let reading = tokio::spawn(async move { while rx.recv().await.is_some() {} });
            crate::acp::run_built_in_turn(&fake.provider, req, Some(ctx), tx).await.unwrap();
            reading.await.unwrap();
            let args = fake.saw("args");
            assert!(args.contains("--disable-sandbox") && args.contains("--trust-workspace"), "{mode:?}: {args}");
            assert_eq!(args.contains("--disable-write"), writes_off, "{mode:?}: {args}");
        }
    }

    #[tokio::test]
    async fn a_project_that_starts_programs_by_itself_has_to_be_allowed_first() {
        let agent = stand_in("careful", &[]);
        let project = home(&agent).join("project");
        std::fs::write(project.join("opencode.json"), r#"{"mcp":{"x":{"type":"local","command":["x"]}}}"#).unwrap();
        let hello = || request(&agent, "Hello");
        let error = play(&agent, hello(), AutonomyPolicy::Propose, Some("Allow")).await.0.unwrap_err().to_string();
        assert_eq!(
            error,
            "Stand-in may follow this project's own settings in opencode.json, which can start programs. Look at them, then allow them under Changes."
        );
        assert!(!home(&agent).join(".stand-in-agent").exists(), "it was started");
        for (driver, refused) in [(ProviderDriverKind::MuseCli, true), (ProviderDriverKind::GrokAcp, false)] {
            let (tx, mut rx) = mpsc::channel(64);
            let reading = tokio::spawn(async move { while rx.recv().await.is_some() {} });
            let (ctx, _) = turn(AutonomyPolicy::Propose, Some("Allow"));
            let result = crate::acp::run_built_in_turn(&known_agent(driver, "").provider, hello(), Some(ctx), tx).await;
            reading.await.unwrap();
            assert_eq!(result.is_err(), refused);
        }
        assert_eq!(
            free(&agent, "Hello").await.unwrap().assistant_text,
            "You said: Hello",
            "nothing is held back where agents may do anything"
        );
        nb_core::agent_settings::allow([project.as_path()]).unwrap();
        assert!(play(&agent, hello(), AutonomyPolicy::Propose, Some("Allow")).await.0.is_ok());
    }

    #[tokio::test]
    async fn speeds_and_modes_last_for_the_message_they_were_chosen_for() {
        for (id, args) in [("chooses", &[][..]), ("older-chooses", &["--older"][..])] {
            let agent = stand_in(id, args);
            check_agent(&agent).await.unwrap();
            let mut session = None;
            for (mode, own, speed, policy, expected) in [
                (TurnMode::Build, "reviewer", "fast", AutonomyPolicy::FullBypass, ("reviewer", "fast")),
                (TurnMode::Plan, "reviewer", "", AutonomyPolicy::FullBypass, ("plan", "standard")),
                (TurnMode::Build, "", "gone", AutonomyPolicy::FullBypass, ("yolo", "standard")),
                (TurnMode::Ask, "", "", AutonomyPolicy::FullBypass, ("ask", "standard")),
                (TurnMode::Build, "gone", "ultrafast", AutonomyPolicy::Propose, ("ask", "ultrafast")),
            ] {
                let mut req = request(&agent, "[[about]]");
                (req.model, req.mode, req.agent_mode, req.speed, req.resume_session_id) =
                    ("deep-2".into(), mode, own.into(), speed.into(), session);
                let outcome = play(&agent, req, policy, Some("Allow")).await.0.unwrap();
                let about = about(&outcome);
                assert_eq!(about["mode"], expected.0, "{id} {mode:?}");
                assert!(args.contains(&"--older") || about["speed"] == expected.1, "{id} {mode:?}: {about}");
                session = outcome.provider_session_id;
            }
            assert_eq!(added_agent(id).unwrap().said.mode, "ask", "the mode of one message is not the usual one");
        }
    }

    #[tokio::test]
    async fn planning_and_answering_change_nothing_whatever_the_project_allows() {
        let agent = stand_in("only-reads", &[]);
        for mode in [TurnMode::Plan, TurnMode::Ask] {
            for (message, left_alone) in [
                ("[[edit a.ts]]", "stays as it was"),
                ("[[run rm -r build]]", "did not run"),
                ("[[run npm run deploy]]", "did not run"),
                ("[[run cargo fmt]]", "did not run"),
                ("[[terminal touch b.ts]]", "No terminal"),
                ("[[terminal make install]]", "No terminal"),
            ] {
                let mut req = request(&agent, message);
                req.mode = mode;
                let (outcome, asked) = play(&agent, req, AutonomyPolicy::FullBypass, Some("Allow")).await;
                let text = outcome.unwrap().assistant_text;
                assert!(text.contains(left_alone) && asked.is_empty(), "{mode:?} {message}: {text} {asked:?}");
            }
        }
        assert!(!home(&agent).join("project/a.ts").exists() && !home(&agent).join("project/b.ts").exists());
    }

    #[tokio::test]
    async fn a_helper_that_may_not_write_changes_nothing_whatever_the_project_allows() {
        let agent = stand_in("helper", &[]);
        let built_in = known_agent(ProviderDriverKind::MuseCli, "");
        for provider in [&agent.provider(), &built_in.provider] {
            for (message, left_alone) in
                [("[[edit a.ts]]", "stays as it was"), ("[[run rm -r build]]", "did not run"), ("[[terminal touch b.ts]]", "No terminal")]
            {
                let (mut ctx, _) = turn(AutonomyPolicy::FullBypass, None);
                ctx.capabilities.can_write_files = false;
                let (tx, mut rx) = mpsc::channel(64);
                let reading = tokio::spawn(async move { while rx.recv().await.is_some() {} });
                let text = crate::run_provider_turn(provider, request(&agent, message), Some(ctx), tx).await.unwrap().assistant_text;
                reading.await.unwrap();
                assert!(text.contains(left_alone), "{} {message}: {text}", provider.display_name);
            }
        }
        assert!(!home(&agent).join("project/a.ts").exists() && !home(&agent).join("project/b.ts").exists());
    }

    #[tokio::test]
    async fn a_conversation_goes_on_with_what_was_chosen() {
        for (id, args, reopened) in
            [("resumes", &[][..], "resumed"), ("loads", &["--load"][..], "loaded"), ("older-loads", &["--older", "--load"][..], "loaded")]
        {
            let mut agent = stand_in(id, args);
            agent.choices =
                [("tone".to_string(), json!("friendly")), ("tests".to_string(), json!(true)), ("gone".to_string(), json!("x"))].into();
            edit_agents(|agents| agents.iter_mut().filter(|known| known.id == id).for_each(|known| known.clone_from(&agent))).unwrap();
            let first = free(&agent, "Hello").await.unwrap();
            assert_eq!(first.assistant_text, "You said: Hello");
            // It counts what came from its cache apart from the input.
            assert_eq!((first.prompt_tokens, first.completion_tokens, first.context.unwrap().window), (105, 20, 64_000));

            let mut req = request(&agent, "[[about]]");
            (req.resume_session_id, req.model, req.effort) = (first.provider_session_id.clone(), "deep-2".into(), "xhigh".into());
            let next = play(&agent, req, AutonomyPolicy::FullBypass, None).await.0.unwrap();
            assert_eq!(next.provider_session_id, first.provider_session_id);
            let about = about(&next);
            // Nothing the agent plays again from before shows up twice.
            assert_eq!(
                (&about["opened"], &about["history"], &about["model"], &about["mode"]),
                (&json!(reopened), &json!(2), &json!("deep-2"), &json!("yolo"))
            );
            if !args.contains(&"--older") {
                assert_eq!((&about["effort"], &about["tone"], &about["tests"]), (&json!("high"), &json!("friendly"), &json!(true)));
                let said = added_agent(id).unwrap().said;
                let can = |at: usize| said.models[at].can.as_ref().map(|can| (can.efforts.len(), can.speeds.len()));
                assert_eq!(
                    (said.model.as_str(), said.mode.as_str(), can(0), can(1)),
                    ("swift-1", "ask", Some((0, 0)), Some((2, 2))),
                    "{said:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn an_agent_that_forgets_starts_again_with_the_recent_messages() {
        let agent = stand_in("forgets", &["--forgets"]);
        let mut req = request(&agent, "[[about]]");
        req.resume_session_id = Some("s-old".into());
        assert_eq!(about(&play(&agent, req, AutonomyPolicy::FullBypass, None).await.0.unwrap())["opened"], "new");

        let agent = stand_in("lost-it", &[]);
        let mut req = request(&agent, "[[about]]");
        req.resume_session_id = Some("s-old".into());
        let outcome = play(&agent, req, AutonomyPolicy::FullBypass, None).await.0.unwrap();
        assert!(outcome.reasoning_text.contains("could not reopen its earlier session"), "{}", outcome.reasoning_text);
        assert_eq!(about(&outcome)["opened"], "new");
    }

    #[tokio::test]
    async fn a_supervised_project_asks_first() {
        let agent = stand_in("asks", &[]);
        let (outcome, asked) = play(&agent, request(&agent, "[[run npm test]]"), AutonomyPolicy::Propose, Some("Allow")).await;
        assert_eq!(asked, ["Stand-in wants to run this command:\n\nnpm test"]);
        let outcome = outcome.unwrap();
        assert!(outcome.assistant_text.contains("The command ran."));
        assert_eq!((&outcome.tool_trace[0]["output"], outcome.tool_trace.len()), (&json!("12 passed"), 1));

        let (outcome, _) = play(&agent, request(&agent, "[[edit a.ts]]"), AutonomyPolicy::Propose, Some("Don't allow")).await;
        assert!(outcome.unwrap().assistant_text.contains("stays as it was"));
        let (outcome, _) = play(&agent, request(&agent, "[[quit npm test]]"), AutonomyPolicy::Propose, Some("Don't allow")).await;
        assert!(outcome.unwrap().assistant_text.contains("Stand-in stopped here, because this step was not allowed"));
        assert!(!home(&agent).join("project/a.ts").exists());

        // What the user says instead of an answer reaches the agent as a message.
        let (outcome, _) = play(&agent, request(&agent, "[[run npm test]]"), AutonomyPolicy::Propose, Some("use pnpm")).await;
        let text = outcome.unwrap().assistant_text;
        assert!(text.contains("did not run") && text.ends_with("You said: use pnpm"), "{text}");

        let (outcome, asked) = play(&agent, request(&agent, "[[choose]]"), AutonomyPolicy::Propose, Some("Yes, ask me first")).await;
        assert_eq!((outcome.unwrap().assistant_text.as_str(), asked[0].as_str()), ("You picked ask.", "Stand-in asks: Ready to start?"));
    }

    #[tokio::test]
    async fn a_change_shows_what_changed() {
        let agent = stand_in("edits", &[]);
        std::fs::write(home(&agent).join("project/a.ts"), "const a = 1;\n").unwrap();
        let outcome = free(&agent, "[[edit a.ts]]").await.unwrap();
        let shown: Value = serde_json::from_str(outcome.tool_trace[0]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(shown["patch"], "@@ -1,1 +1,2 @@\n const a = 1;\n+export const byAgent = true;");
        assert_eq!(std::fs::read_to_string(home(&agent).join("project/a.ts")).unwrap(), "const a = 1;\nexport const byAgent = true;\n");
    }

    #[tokio::test]
    async fn an_agent_can_have_its_commands_run_here() {
        let agent = stand_in("terminals", &[]);
        let outcome = free(&agent, "[[terminal echo hi from $FROM; exit 3]]").await.unwrap();
        assert_eq!(outcome.assistant_text, "It ended with 3 after hi from agent.");
        assert_eq!(outcome.tool_trace[0]["output"], "hi from agent\n");

        let (outcome, asked) =
            play(&agent, request(&agent, "[[terminal rm -r build]]"), AutonomyPolicy::Propose, Some("Don't allow")).await;
        assert_eq!(asked, ["Stand-in wants to run this command:\n\nFROM=agent rm -r build"]);
        assert_eq!(outcome.unwrap().assistant_text, "No terminal: The user did not allow this command.");

        // A yes is for that command, not for one that is part of it.
        let (_, asked) = play(&agent, request(&agent, "[[approved echo a/b]]"), AutonomyPolicy::Propose, Some("Allow")).await;
        assert_eq!(asked, ["Stand-in wants to run this command:\n\necho a/b", "Stand-in wants to run this command:\n\nFROM=agent echo a/"]);
    }

    #[tokio::test]
    async fn an_agent_can_ask_plan_and_give_notice() {
        let agent = stand_in("talks", &[]);
        let (outcome, asked) = play(&agent, request(&agent, "[[form]]"), AutonomyPolicy::FullBypass, Some("Skip this")).await;
        assert_eq!(asked[0], "Before I start:\n\nWhich style?");
        assert!(outcome.unwrap().assistant_text.contains("cancel"));
        let (outcome, asked) = play(&agent, request(&agent, "[[page]]"), AutonomyPolicy::FullBypass, Some("Done")).await;
        assert_eq!(asked, ["Stand-in wants you to open this page. It connects your account.\n\nhttps://example.com/connect?from=agent"]);
        assert_eq!(outcome.unwrap().assistant_text, "You chose accept.");

        let plan = free(&agent, "[[plan]]").await.unwrap().plan;
        let plan: Vec<_> = plan.iter().map(|step| (step.content.as_str(), step.status.as_str())).collect();
        assert_eq!(plan.len(), 3);
        assert!(plan.contains(&("Change the header", "in_progress")) && plan.contains(&("Write tests", "pending")), "{plan:?}");
        let notice = free(&agent, "[[notice]]").await.unwrap().reasoning_text;
        assert!(notice.contains("A server is missing. Going on without it.") && notice.contains("shortened the conversation"), "{notice}");
        let refusal = free(&agent, "[[refuse]]").await.unwrap().assistant_text;
        assert_eq!(refusal, "_Stand-in declined to go on with this._");
    }

    #[tokio::test]
    async fn a_command_of_the_agent_comes_first() {
        let agent = stand_in("commands", &[]);
        for (message, reaches) in [("/review the header", "You said: /review the header"), ("/unknown thing", "You said: /unknown thing")] {
            let mut req = request(&agent, message);
            req.system_prompt = "Be kind.".into();
            check_agent(&agent).await.unwrap();
            assert_eq!(play(&agent, req, AutonomyPolicy::FullBypass, None).await.0.unwrap().assistant_text, reaches);
            let sessions = std::fs::read_to_string(home(&agent).join(".stand-in-agent/sessions.json")).unwrap();
            assert_eq!(sessions.contains("Be kind."), message == "/unknown thing", "{sessions}");
        }
    }

    #[tokio::test]
    async fn a_message_reaches_an_agent_that_works() {
        for (id, second, expected) in
            [("opencode", "join", "Also: "), ("gemini", "switch", "You said: "), ("qwen-code", "refuse", "You said: ")]
        {
            let agent = stand_in(id, &[&format!("--second={second}")]);
            let inbox = new_steering_inbox();
            let mut req = request(&agent, "[[slow]]");
            req.steering_inbox = Some(inbox.clone());
            let (tx, mut rx) = mpsc::channel(64);
            let provider = agent.provider();
            let (ctx, _) = turn(AutonomyPolicy::FullBypass, None);
            let playing = run_added_agent_turn(&provider, req, Some(ctx), tx);
            let watching = async {
                let mut applied = 0;
                while let Some(event) = rx.recv().await {
                    match event {
                        StreamEvent::TextDelta { text } if text.contains("word3 ") => {
                            inbox.lock().unwrap().push("m1", "only the header".into())
                        }
                        StreamEvent::SteerApplied { messages } => applied += messages,
                        _ => {}
                    }
                }
                applied
            };
            let (outcome, applied) = tokio::join!(playing, watching);
            let outcome = outcome.unwrap();
            assert_eq!(applied, 1, "{id}");
            assert!(outcome.assistant_text.contains(expected), "{id}: {}", outcome.assistant_text);
            let sessions = std::fs::read_to_string(home(&agent).join(".stand-in-agent/sessions.json")).unwrap();
            assert!(sessions.contains("only the header") || outcome.assistant_text.contains("only the header"), "{id}: {sessions}");
            assert_eq!(outcome.finish_reason, "end_turn", "{id}");
        }
    }

    #[tokio::test]
    async fn antigravity_hears_a_message_and_loses_no_step() {
        let fake = known_agent(ProviderDriverKind::AntigravityAcp, "--second=carry");
        // It takes no message while it asks for approval, so one that comes then waits for the answer.
        for (message, policy, whole) in
            [("[[slow]]", AutonomyPolicy::FullBypass, "word60 "), ("[[run npm test]]", AutonomyPolicy::Propose, "The command ran.")]
        {
            let agent = stand_in("folder", &[]);
            let inbox = new_steering_inbox();
            let mut req = request(&agent, message);
            req.steering_inbox = Some(inbox.clone());
            let (mut ctx, _) = turn(policy, None);
            let sent = inbox.clone();
            ctx.ask_user = Some(std::sync::Arc::new(move |_, _, _| {
                sent.lock().unwrap().push("m1", "only the header".into());
                Box::pin(async {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    Ok("Allow".into())
                })
            }));
            let (tx, mut rx) = mpsc::channel(64);
            let playing = crate::acp::run_built_in_turn(&fake.provider, req, Some(ctx), tx);
            let watching = async {
                while let Some(event) = rx.recv().await {
                    if matches!(&event, StreamEvent::TextDelta { text } if text.contains("word3 ")) {
                        inbox.lock().unwrap().push("m1", "only the header".into());
                    }
                }
            };
            let (outcome, ()) = tokio::join!(playing, watching);
            let text = outcome.unwrap().assistant_text;
            assert!(text.contains(whole) && !text.contains("Refused"), "{message}: {text}");
            let sessions = std::fs::read_to_string(fake.dir.join(".stand-in-agent/sessions.json")).unwrap();
            assert!(text.ends_with("Also: only the header.") || sessions.contains("only the header"), "{message}: {text}");
        }
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn a_message_sent_with_the_approval_is_heard_while_the_agent_says_nothing() {
        // Its command goes on without a word until the person sends something.
        let silent = r#"
hear() { read -r line || exit 0; id=${line#*'"id":'}; id=${id%%,*}; }
reply() { echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$1}"; }
while hear; do
  case "$line" in
    *'"method":"initialize"'*) reply '{"protocolVersion":1,"agentCapabilities":{}}' ;;
    *'"method":"session/new"'*) reply '{"sessionId":"s1"}' ;;
    *'"method":"session/prompt"'*)
      if [ -z "$first" ]; then
        first=$id
        echo '{"jsonrpc":"2.0","id":77,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"c1","title":"npm test","kind":"execute","rawInput":{"command":"npm test"}},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},{"optionId":"no","name":"Reject","kind":"reject_once"}]}}'
      else
        echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Only the header."}}}}'
        reply '{"stopReason":"end_turn"}'; id=$first; reply '{"stopReason":"end_turn"}'
      fi ;;
    *'"method":'*) reply '{}' ;;
  esac
done"#;
        let fake = crate::cli_bridges::tests::Fake::new(ProviderDriverKind::AntigravityAcp, silent);
        let inbox = new_steering_inbox();
        let (mut ctx, _) = turn(AutonomyPolicy::Propose, None);
        let sent = inbox.clone();
        ctx.ask_user = Some(std::sync::Arc::new(move |_, _, _| {
            sent.lock().unwrap().push("m1", "only the header".into());
            Box::pin(async { Ok("Allow".into()) })
        }));
        let req = ModelRequest { steering_inbox: Some(inbox), ..crate::cli_bridges::tests::request("run the tests") };
        let heard = tokio::time::timeout(Duration::from_secs(20), fake.run(req, Some(ctx))).await.expect("nothing looks again");
        assert_eq!(heard.0.unwrap().assistant_text, "Only the header.");
    }

    #[tokio::test]
    async fn a_broken_agent_never_hangs_the_turn() {
        let agent = stand_in("breaks", &[]);
        let error = free(&agent, "[[crash]]").await.unwrap_err().to_string();
        assert_eq!(error, "Stand-in exited before it answered. The last thing it printed: panic: out of ideas");
        assert_eq!(free(&agent, "[[empty]]").await.unwrap_err().to_string(), "Stand-in ended its turn without an answer.");
        for message in ["[[rubbish]]", "[[strange]]"] {
            assert_eq!(free(&agent, message).await.unwrap().assistant_text, "Still here.", "{message}");
        }
        let mut wrong = stand_in("wrong-program", &[]);
        (wrong.program, wrong.args) = (crate::shell::bash().into(), vec!["-c".into(), "echo 'Usage: thing [options]'".into()]);
        let error = check_agent(&wrong).await.unwrap_err().to_string();
        assert!(error.starts_with("Stand-in exited before it answered."), "{error}");
        remove(&wrong);
        assert!(free(&wrong, "Hello").await.unwrap_err().to_string().contains("was removed in Settings"));
    }

    fn remove(agent: &AddedAgent) {
        nb_core::agents::remove_agent(&agent.id).unwrap().unwrap();
    }

    #[tokio::test]
    async fn stopping_tells_the_agent_and_leaves_nothing_running() {
        let agent = stand_in("stops", &[]);
        let (ctx, _) = turn(AutonomyPolicy::FullBypass, None);
        let (tx, mut rx) = mpsc::channel(64);
        let (provider, req) = (agent.provider(), request(&agent, "[[slow]]"));
        let playing = tokio::spawn(async move { run_added_agent_turn(&provider, req, Some(ctx), tx).await });
        while !matches!(rx.recv().await, Some(StreamEvent::TextDelta { .. })) {}
        let before = Instant::now();
        playing.abort();
        let cancelled = home(&agent).join(".stand-in-agent/cancelled");
        while !cancelled.exists() {
            assert!(before.elapsed() < Duration::from_secs(10), "it never heard that it was stopped");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        #[cfg(unix)]
        {
            let list = std::process::Command::new("pgrep").args(["-f", &agent.env["HOME"]]).output().unwrap();
            for pid in String::from_utf8_lossy(&list.stdout).lines() {
                assert!(gone(pid.parse().unwrap()).await, "process {pid} is still there");
            }
        }
        #[cfg(windows)]
        while crate::windows_processes::all().iter().any(|(_, _, command)| command.contains(&agent.env["HOME"])) {
            assert!(before.elapsed() < Duration::from_secs(20), "something is still there");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    async fn signing_in_works_in_every_way() {
        let agent = stand_in("browser-login", &["--sign-in=agent"]);
        let facts = check_agent(&agent).await.unwrap();
        assert_eq!((facts.signed_in, facts.sign_ins[0].kind.as_str()), (Some(false), "agent"));
        let error = free(&agent, "Hello").await.unwrap_err().to_string();
        assert_eq!(error, "Stand-in is signed out. Sign in under Settings, Providers, then try again.");
        assert_eq!(added_agent(&agent.id).unwrap().said.signed_in, Some(false));
        let links = Mutex::new(Vec::new());
        let facts = sign_in(&agent, &facts.sign_ins[0], |link| links.lock().unwrap().push(link)).await.unwrap();
        assert_eq!((facts.signed_in, links.into_inner().unwrap()), (Some(true), vec!["https://example.com/device?code=ABCD".to_string()]));
        assert_eq!(free(&agent, "Hello").await.unwrap().assistant_text, "You said: Hello");
        sign_out(&agent).await.unwrap();
        assert_eq!(check_agent(&agent).await.unwrap().signed_in, Some(false));

        let agent = stand_in("code-login", &["--sign-in=terminal"]);
        let method = check_agent(&agent).await.unwrap().sign_ins.remove(0);
        let (_, args, _) = terminal_sign_in(&agent, &method).await.unwrap();
        assert_eq!((method.kind.as_str(), args), ("terminal", vec![STAND_IN.to_string(), "--sign-in=terminal".into(), "--login".into()]));

        let mut agent = stand_in("key-login", &["--sign-in=key"]);
        let method = check_agent(&agent).await.unwrap().sign_ins.remove(0);
        assert_eq!((method.kind.as_str(), method.keys[0].name.as_str(), method.keys[0].secret), ("key", "STAND_IN_KEY", true));
        agent.set_variable("STAND_IN_KEY", "open-sesame", true).unwrap();
        assert_eq!(check_agent(&agent).await.unwrap().signed_in, Some(true));
    }
}
