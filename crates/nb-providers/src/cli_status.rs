//! Asks an installed agent CLI which models it offers, and whether a provider would answer now.

use crate::cli_bridges::{has_own_server, own_server, set_account};
use crate::cli_process::{CliProcess, ProcessTree, command_for, explain_failure};
use crate::cursor_models;
use crate::makers::{self, Refusal, glm_plan_host, glm_quota_url};
use crate::openai_compat::list_models;
use crate::types::{DiscoveredModel, Speed};
use anyhow::{Context, Result, anyhow, bail};
use nb_core::makers::{Service, service_at};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig, sanitize_model_id};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::time::timeout;

/// How long a CLI gets to answer. Some check the account over the network first.
const PATIENCE: Duration = Duration::from_secs(20);

/// How long a model list is good for. Makers add models every few weeks, not every few minutes.
const FRESH: Duration = Duration::from_secs(30 * 60);

static LISTED: LazyLock<Mutex<HashMap<String, (Instant, Vec<DiscoveredModel>)>>> = LazyLock::new(Mutex::default);

/// Whether the agents that say so when they start are signed in.
static SAID_SIGNED_IN: LazyLock<Mutex<HashMap<String, Option<bool>>>> = LazyLock::new(Mutex::default);

/// What a check of a provider found.
#[derive(Debug, PartialEq)]
pub struct Checked {
    state: String,
    note: String,
}

impl Checked {
    fn new(state: impl Into<String>) -> Self {
        Self { state: state.into(), note: String::new() }
    }

    /// What to show for a provider with this many models.
    pub fn with_models(&self, models: usize) -> String {
        let count = match models {
            0 => String::new(),
            1 => " · 1 model".into(),
            _ => format!(" · {models} models"),
        };
        format!("{}{count}{}", self.state, self.note)
    }
}

pub(crate) fn note_signed_in(provider: &ProviderInstanceConfig, said: Option<bool>) {
    SAID_SIGNED_IN.lock().unwrap_or_else(|e| e.into_inner()).insert(source(provider), said);
}

fn said_signed_in(provider: &ProviderInstanceConfig) -> Option<bool> {
    SAID_SIGNED_IN.lock().unwrap_or_else(|e| e.into_inner()).get(&source(provider)).copied().flatten()
}

/// Another server, program or account offers other models.
fn source(provider: &ProviderInstanceConfig) -> String {
    // Without a path of its own, a provider runs what is installed, and that can change too.
    let program = provider.binary_path.is_none().then(|| provider.find_program().ok());
    format!("{} {:?} {:?} {:?} {program:?}", provider.id, provider.base_url, provider.binary_path, provider.home_path)
}

fn remembered(provider: &ProviderInstanceConfig, at_most: Duration) -> Option<Vec<DiscoveredModel>> {
    let known = LISTED.lock().unwrap_or_else(|e| e.into_inner());
    known.get(&source(provider)).filter(|(when, _)| when.elapsed() < at_most).map(|(_, models)| models.clone())
}

/// The models a CLI offers, for a message that is about to run. An old list will do, because asking again takes
/// seconds and the model picker does it anyway.
pub(crate) async fn models_to_run(provider: &ProviderInstanceConfig) -> Vec<DiscoveredModel> {
    if let Some(models) = remembered(provider, Duration::MAX) {
        return models;
    }
    let listed = timeout(Duration::from_secs(8), list_cli_models(provider)).await;
    listed.ok().and_then(Result::ok).unwrap_or_default()
}

/// The models a CLI offers, in its own order. Empty for a CLI that can't list them.
pub async fn list_cli_models(provider: &ProviderInstanceConfig) -> Result<Vec<DiscoveredModel>> {
    if let Some(models) = remembered(provider, FRESH) {
        return Ok(models);
    }
    let models = match provider.driver {
        // Claude Code only names Claude's models, which this plan doesn't have.
        ProviderDriverKind::ClaudeCli if glm_plan_host(provider).is_some() => Vec::new(),
        ProviderDriverKind::ClaudeCli if has_own_server(provider) => {
            let (listed, known) = tokio::join!(own_server_models(provider), claude_models(provider));
            described_by(listed?, &known.unwrap_or_default())
        }
        ProviderDriverKind::ClaudeCli => claude_models(provider).await?,
        ProviderDriverKind::CodexCli => {
            let printed = ask(provider, &["debug", "models"]).await?.success()?;
            codex_models(&serde_json::from_str(&printed).context("Codex printed something that isn't a model list")?)
        }
        ProviderDriverKind::CursorCli => cursor_models::read_list(&ask(provider, &["models"]).await?.success()?),
        ProviderDriverKind::AntigravityAcp | ProviderDriverKind::GrokAcp | ProviderDriverKind::MuseCli => {
            let name = &provider.display_name;
            timeout(PATIENCE, crate::acp_agents::built_in_models(provider))
                .await
                .with_context(|| format!("{name} didn't list its models in time"))??
        }
        _ => Vec::new(),
    };
    if !models.is_empty() {
        LISTED.lock().unwrap_or_else(|e| e.into_inner()).insert(source(provider), (Instant::now(), models.clone()));
    }
    Ok(models)
}

/// For after an update, which often brings new models, and when someone may have signed in or out.
pub fn forget_cli_models() {
    LISTED.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Checks that a provider is set up. The error says what to do.
pub async fn check_provider(provider: &ProviderInstanceConfig) -> Result<Checked> {
    if provider.driver == ProviderDriverKind::AcpAgent {
        let agent = nb_core::agents::added_agent(&provider.id).context("This agent was removed.")?;
        let facts = crate::acp_agents::check_agent(&agent).await?;
        if facts.signed_in == Some(false) {
            bail!("{} is signed out. Open it to sign in.", agent.name);
        }
        if !facts.problem.is_empty() {
            bail!(facts.problem);
        }
        return Ok(Checked::new("Ready"));
    }
    let Some(cli) = provider.driver.cli() else {
        let ids: Vec<String> = match provider.driver {
            ProviderDriverKind::AnthropicApi => {
                let models = crate::discover_anthropic_models(provider).await?;
                models.iter().filter_map(|model| model["id"].as_str().map(String::from)).collect()
            }
            _ => crate::discover_openai_models(provider).await?.into_iter().map(|model| model.id).collect(),
        };
        let mut found = Checked::new("Connected");
        if !ids.is_empty() && !ids.contains(&provider.default_model) {
            found.note = format!(
                ". Its default model, “{}”, is not on the list. If messages fail, choose another one with Edit",
                provider.default_model
            );
        }
        return Ok(found);
    };
    provider.find_program().map_err(anyhow::Error::msg)?;
    if has_own_server(provider) {
        let (address, key) = own_server(provider)?;
        if let Some((Service::GlmPlan, host)) = service_at(&address) {
            return check_glm_plan(provider, &glm_quota_url(host), key).await;
        }
        own_server_models(provider).await?;
        return Ok(Checked::new("Connected to your server"));
    }
    match provider.driver {
        ProviderDriverKind::ClaudeCli => {
            let answer = ask(provider, &["auth", "status"]).await?;
            match serde_json::from_str::<Value>(&answer.printed).ok().and_then(|status| status["loggedIn"].as_bool()) {
                Some(true) => {}
                Some(false) => bail!(cli.signed_out()),
                None => bail!(answer.explained()),
            }
        }
        ProviderDriverKind::CodexCli => {
            ask(provider, &["login", "status"]).await?.success()?;
        }
        ProviderDriverKind::CursorCli => {
            // Says so on a normal exit.
            let answer = ask(provider, &["status"]).await?;
            if answer.printed.contains("Not logged in") {
                bail!(cli.signed_out());
            }
            answer.success()?;
        }
        // These say whether they are signed in when they start, which listing their models does.
        _ => {
            let listed = list_cli_models(provider).await;
            match said_signed_in(provider) {
                Some(true) => {}
                Some(false) => bail!(cli.signed_out()),
                None if provider.driver == ProviderDriverKind::AntigravityAcp => {
                    listed?;
                    return Ok(Checked::new("Ready"));
                }
                None => {
                    let version = ask(provider, &["--version"]).await?.success()?;
                    let version = version.lines().next().unwrap_or_default().trim();
                    let note = format!(". Send a message to check that {} is signed in.", cli.name);
                    return Ok(Checked { state: format!("Installed ({version})"), note });
                }
            }
        }
    }
    Ok(Checked::new("Signed in"))
}

/// Whether there is an account to use, as far as a provider says so without being used.
pub async fn signed_in(provider: &ProviderInstanceConfig) -> Option<bool> {
    let found = check_provider(provider).await;
    let signed_out = |error: &anyhow::Error| {
        let why = format!("{error:#}");
        let of_cli = provider.driver.cli().is_some_and(|cli| why.contains(&cli.signed_out()));
        of_cli || why.contains("refused the API key") || why.contains("needs an API key") || why.contains("did not accept the key")
    };
    match (found, &provider.driver) {
        (Err(error), _) => signed_out(&error).then_some(false),
        // A server can list its models for anyone.
        (Ok(_), ProviderDriverKind::OpenAiCompat | ProviderDriverKind::AcpAgent) => None,
        (Ok(_), ProviderDriverKind::AntigravityAcp | ProviderDriverKind::GrokAcp | ProviderDriverKind::MuseCli) => said_signed_in(provider),
        (Ok(_), _) => Some(true),
    }
}

pub(crate) struct Answer {
    cli: nb_core::AgentCli,
    ok: bool,
    pub(crate) printed: String,
    pub(crate) notes: String,
}

impl Answer {
    fn explained(&self) -> String {
        let said = if self.notes.trim().is_empty() { &self.printed } else { &self.notes };
        explain_failure(&self.cli, said).1
    }

    pub(crate) fn success(self) -> Result<String> {
        if self.ok { Ok(self.printed) } else { Err(anyhow!(self.explained())) }
    }
}

pub(crate) fn command(provider: &ProviderInstanceConfig) -> Result<Command> {
    let mut cmd = command_for(&provider.find_program().map_err(anyhow::Error::msg)?);
    set_account(provider, &mut cmd)?;
    // A project's own settings have no say in this.
    cmd.current_dir(std::env::temp_dir());
    Ok(cmd)
}

pub(crate) async fn ask(provider: &ProviderInstanceConfig, args: &[&str]) -> Result<Answer> {
    let cli = provider.driver.cli().context("only agent CLIs can be asked")?;
    let mut cmd = command(provider)?;
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let (child, tree) = ProcessTree::spawn(&mut cmd).with_context(|| format!("{} could not be started", cli.name))?;
    let Ok(output) = timeout(PATIENCE, child.wait_with_output()).await else {
        bail!("{} didn't answer within {} seconds. Try again.", cli.name, PATIENCE.as_secs());
    };
    tree.release();
    let output = output?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    Ok(Answer { cli, ok: output.status.success(), printed: text(&output.stdout), notes: text(&output.stderr) })
}

/// Claude Code tells a host program about its models before the first message.
async fn claude_models(provider: &ProviderInstanceConfig) -> Result<Vec<DiscoveredModel>> {
    let mut cmd = command(provider)?;
    cmd.args(["--print", "--verbose", "--input-format", "stream-json", "--output-format", "stream-json"]);
    // Nobody is starting a session, so nothing of the user's should run.
    cmd.args(["--strict-mcp-config", "--no-session-persistence", "--settings", r#"{"disableAllHooks":true}"#]);
    let mut cli = CliProcess::start(&mut cmd)?;
    let hello = json!({ "type": "control_request", "request_id": "models", "request": { "subtype": "initialize" } });
    cli.send(format!("{hello}\n"));
    let listed = timeout(PATIENCE, async {
        while let Some(event) = cli.next().await? {
            if event["type"] == "control_response" {
                return Ok(event["response"]["response"]["models"].clone());
            }
        }
        bail!("Claude Code didn't list its models: {}", cli.last_notes().await)
    });
    let listed = listed.await.context("Claude Code didn't list its models in time")??;
    cli.stop().await;

    let mut models: Vec<DiscoveredModel> = Vec::new();
    for item in listed.as_array().into_iter().flatten() {
        // Several names stand for the same model, such as "default" and "opus".
        let id = item["resolvedModel"].as_str().map(sanitize_model_id).unwrap_or_default();
        let id = id.trim_end_matches("[1m]");
        if !id.is_empty() && !models.iter().any(|model| model.id == id) {
            let mut found = model(id, id, None, texts(&item["supportedEffortLevels"]), true);
            add_ultra(&mut found.reasoning_efforts);
            if item["supportsFastMode"] == true {
                found.speeds.push(Speed::claude_fast(true));
            }
            models.push(found);
        }
    }
    Ok(models)
}

/// `ultracode`, which `run_claude_cli_turn` turns on for this level, comes with every model that has `xhigh`.
fn add_ultra(efforts: &mut Vec<String>) {
    if efforts.iter().any(|level| level == "xhigh") {
        efforts.push("ultra".into());
    }
}

/// Prefer the wire IDs in the service catalog. Older catalogs list only
/// speed names. An explicit empty service list means the plan offers none.
fn codex_speeds(item: &Value) -> Vec<Speed> {
    let tiers = item["service_tiers"].as_array().or_else(|| item["additional_speed_tiers"].as_array());
    let mut speeds: Vec<Speed> = Vec::new();
    for tier in tiers.into_iter().flatten() {
        let Some(raw) = tier["id"].as_str().or_else(|| tier.as_str()) else { continue };
        let id = match raw.trim() {
            "" | "auto" | "usual" | "default" | "standard" => continue,
            "fast" if tier.is_string() => "priority",
            id => id,
        };
        if speeds.iter().any(|s| s.id == id) {
            continue;
        }
        let label = match id {
            "priority" | "fast" => "Fast",
            "ultrafast" => "Ultrafast",
            _ => id,
        };
        let name = tier["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).unwrap_or(label);
        let description = tier["description"].as_str().unwrap_or_default().trim_end_matches('.');
        let mut speed = Speed::new(id, name, description);
        speed.costs_extra = tier["costs_extra"].as_bool().unwrap_or(false);
        speeds.push(speed);
    }
    speeds
}

fn codex_models(catalog: &Value) -> Vec<DiscoveredModel> {
    let offered = catalog["models"].as_array().into_iter().flatten().filter(|item| item["visibility"] != "hide");
    offered
        .filter_map(|item| {
            let id = item["slug"].as_str()?;
            let levels = item["supported_reasoning_levels"].as_array().into_iter().flatten();
            let efforts = levels.filter_map(|level| level["effort"].as_str().map(String::from)).collect();
            let sees = item["input_modalities"].as_array().is_none_or(|kinds| kinds.iter().any(|kind| kind == "image"));
            let (usual, most) = (item["context_window"].as_u64(), item["max_context_window"].as_u64());
            let mut found = model(id, item["display_name"].as_str().unwrap_or(id), usual, efforts, sees);
            if usual < most {
                found.context_window_options = usual.into_iter().chain(most).collect();
            }
            found.speeds = codex_speeds(item);
            Some(found)
        })
        .collect()
}

/// Asks how much of the plan is left, which costs nothing and only works with its key.
async fn check_glm_plan(provider: &ProviderInstanceConfig, url: &str, key: Option<String>) -> Result<Checked> {
    let key = key.with_context(|| format!("{} needs the key of your plan. Add it with Edit.", provider.display_name))?;
    match makers::ask(url, &key).await {
        Ok(_) => Ok(Checked::new("Connected")),
        Err(Refusal::Key) => bail!(
            "{} did not accept the key. Enter it again with Edit, and check that the address is the one the key is for.",
            provider.display_name
        ),
        Err(Refusal::Other(why)) => Ok(Checked {
            state: "Claude Code is ready".into(),
            note: format!(". The key was not checked: {why}. Send a message to try it"),
        }),
    }
}

/// What the user's own server offers to an official CLI.
async fn own_server_models(provider: &ProviderInstanceConfig) -> Result<Vec<DiscoveredModel>> {
    let claude = provider.driver == ProviderDriverKind::ClaudeCli;
    let (url, token) = own_server(provider)?;
    let mut models = list_models(provider, &format!("{url}/v1"), token).await?;
    for model in &mut models {
        model.id = sanitize_model_id(&model.id);
    }
    // One server can stand in front of several makers.
    models.retain(|model| !claude || model.id.starts_with("claude-"));
    Ok(models)
}

fn model(id: &str, name: &str, context_window: Option<u64>, efforts: Vec<String>, sees: bool) -> DiscoveredModel {
    DiscoveredModel { name: name.into(), context_window, reasoning_efforts: efforts, supports_vision: sees, ..DiscoveredModel::named(id) }
}

/// A server often only knows the names. The CLI knows what its maker's current models can do, and NB Code
/// what the older ones can.
fn described_by(listed: Vec<DiscoveredModel>, known: &[DiscoveredModel]) -> Vec<DiscoveredModel> {
    let described = |model: DiscoveredModel| {
        if let Some(entry) = known.iter().find(|entry| entry.id == model.id) {
            return DiscoveredModel { context_window: model.context_window, ..entry.clone() };
        }
        let Some(spec) = nb_core::model_spec(&model.id).filter(|_| model.reasoning_efforts.is_empty()) else { return model };
        let mut reasoning_efforts = spec.reasoning_efforts.iter().map(|level| level.to_string()).collect();
        add_ultra(&mut reasoning_efforts);
        DiscoveredModel { name: spec.name.into(), reasoning_efforts, supports_vision: spec.vision, ..model }
    };
    listed.into_iter().map(described).collect()
}

pub(crate) fn texts(list: &Value) -> Vec<String> {
    list.as_array().into_iter().flatten().filter_map(|item| item.as_str().map(String::from)).collect()
}

#[cfg(test)]
// Most of these run a shell script in place of the real tool.
#[cfg_attr(not(unix), allow(unused_imports, dead_code))]
mod tests {
    use super::*;
    use crate::cli_bridges::tests::Fake;
    use crate::http::fake::{answer, server};
    use ProviderDriverKind::{ClaudeCli, CodexCli, CursorCli, GrokAcp};

    /// Model lists are remembered by id, so each provider gets its own.
    fn fake(driver: ProviderDriverKind, script: &str) -> Fake {
        let mut fake = Fake::new(driver, script);
        fake.provider.id = nb_core::new_id("fake");
        fake
    }

    fn seen(models: &[DiscoveredModel]) -> Vec<(&str, Vec<&str>)> {
        models.iter().map(|m| (m.id.as_str(), m.reasoning_efforts.iter().map(String::as_str).collect())).collect()
    }

    #[cfg(unix)]
    #[test]
    fn another_program_is_asked_for_its_own_models() {
        use std::os::unix::fs::PermissionsExt;
        let mut antigravity = fake(ProviderDriverKind::AntigravityAcp, "").provider.clone();
        antigravity.binary_path = None;
        let home = nb_core::AntigravityCopy::home();
        let program = home.join("bin/antigravity");
        assert_ne!(antigravity.find_program().ok(), Some(program.clone()));
        LISTED.lock().unwrap().insert(source(&antigravity), (Instant::now(), vec![]));
        assert!(remembered(&antigravity, FRESH).is_some());

        for folder in ["bin", "1/antigravity-acp"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        std::fs::write(&program, "").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(antigravity.find_program(), Ok(program));
        let old = remembered(&antigravity, FRESH);
        std::fs::remove_dir_all(&home).unwrap();
        assert!(old.is_none(), "these are the models of the program from before");
    }

    #[tokio::test]
    async fn claude_lists_its_models_without_running_anything_of_the_users() {
        let script = r#"
case "$*" in *--strict-mcp-config*disableAllHooks*) ;; *) exit 9;; esac
read -r line
echo '{"type":"system","subtype":"notice"}'
echo '{"type":"control_response","response":{"subtype":"success","request_id":"models","response":{"models":[
 {"value":"default","resolvedModel":"claude-opus-9","supportedEffortLevels":["low","xhigh","max"],"supportsFastMode":true},
 {"value":"opus","resolvedModel":"claude-opus-9","supportedEffortLevels":["low","max"]},
 {"value":"sonnet[1m]","resolvedModel":"claude-sonnet-9[1m]","supportedEffortLevels":[]},{"value":"odd"}]}}}' | tr -d '\n'; echo
cat >/dev/null"#;
        let models = list_cli_models(&fake(ClaudeCli, script).provider).await.unwrap();
        assert_eq!(seen(&models), [("claude-opus-9", vec!["low", "xhigh", "max", "ultra"]), ("claude-sonnet-9", vec![])]);
        assert_eq!((models[0].speeds[0].id.as_str(), models[0].speeds[0].costs_extra), ("fast", true));
        assert!(models[1].speeds.is_empty());
    }

    #[test]
    fn codex_speeds_stay_with_their_model_and_prefer_service_ids() {
        let speeds = codex_speeds(&json!({
            "service_tiers":[{"id":"priority","name":"Fast","description":"Increased usage.","costs_extra":true}, "priority", "", "default"],
            "additional_speed_tiers":["fast","ultrafast"]
        }));
        assert_eq!(speeds.len(), 1);
        assert_eq!(speeds[0].id, "priority");
        assert_eq!(speeds[0].description, "Increased usage");
        assert!(speeds[0].costs_extra);
        let older = codex_speeds(&json!({"additional_speed_tiers":["fast","ultrafast"]}));
        assert_eq!(older.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["priority", "ultrafast"]);
        assert!(codex_speeds(&json!({"service_tiers":[],"additional_speed_tiers":["fast"]})).is_empty());
    }

    #[test]
    fn codex_models_come_with_their_own_limits_and_without_hidden_ones() {
        let catalog = json!({ "models": [
            { "slug": "gpt-9", "display_name": "GPT-9", "context_window": 500_000, "max_context_window": 872_000, "visibility": "list",
              "supported_reasoning_levels": [{ "effort": "low" }, { "effort": "ultra" }], "input_modalities": ["text"],
              "service_tiers": [{ "id": "priority", "name": "Fast", "description": "1.5x speed" }, { "id": "ultrafast", "name": "Ultrafast" }] },
            { "slug": "codex-auto-review", "visibility": "hide" },
        ] });
        let models = codex_models(&catalog);
        assert_eq!(seen(&models), [("gpt-9", vec!["low", "ultra"])]);
        assert_eq!((models[0].context_window, models[0].supports_vision), (Some(500_000), false));
        assert_eq!(models[0].context_window_options, [500_000, 872_000]);
        let speeds: Vec<_> = models[0].speeds.iter().map(|speed| (speed.id.as_str(), speed.name.as_str())).collect();
        assert_eq!(speeds, [("priority", "Fast"), ("ultrafast", "Ultrafast")]);
    }

    #[tokio::test]
    async fn a_signed_out_cli_is_never_reported_as_ready() {
        for (driver, script) in [
            (ClaudeCli, r#"echo '{"loggedIn": false, "apiProvider": "firstParty"}'"#),
            (CodexCli, "echo 'Not logged in' >&2; exit 1"),
            (CursorCli, "echo 'Not logged in'"),
        ] {
            let agent = fake(driver, script);
            let error = check_provider(&agent.provider).await.unwrap_err().to_string();
            assert!(error.contains("is signed out. "), "{error}");
            assert_eq!(signed_in(&agent.provider).await, Some(false));
        }
    }

    #[tokio::test]
    async fn a_signed_in_cli_reports_only_what_it_said() {
        let script = r#"[ "$1" = login ] && { echo 'Logged in using ChatGPT' >&2; exit; }; echo '{"models":[{"slug":"gpt-9"}]}'"#;
        let codex = fake(CodexCli, script);
        assert_eq!(check_provider(&codex.provider).await.unwrap().with_models(1), "Signed in · 1 model");
        assert_eq!(signed_in(&codex.provider).await, Some(true));
        let grok = fake(GrokAcp, "echo grok 1.2");
        let found = check_provider(&grok.provider).await.unwrap();
        assert!(found.with_models(0).starts_with("Installed (grok 1.2). Send a message"), "{found:?}");
        assert_eq!(signed_in(&grok.provider).await, None);
    }

    #[tokio::test]
    async fn a_default_model_that_is_gone_is_mentioned() {
        let mut api = fake(ProviderDriverKind::OpenAiCompat, "");
        let list = r#"{"data":[{"id":"new-1"}]}"#;
        let answers = [(200, list), (404, ""), (200, list), (404, "")].map(|(status, body)| answer(status, "", body));
        let (url, _asked) = server(answers.into()).await;
        api.provider.base_url = Some(url);
        api.provider.default_model = "new-1".into();
        assert_eq!(check_provider(&api.provider).await.unwrap().with_models(1), "Connected · 1 model");
        api.provider.default_model = "old-1".into();
        let message = check_provider(&api.provider).await.unwrap().with_models(1);
        assert!(message.contains("“old-1”, is not on the list"), "{message}");
    }

    #[test]
    fn a_plan_is_where_claude_code_is_sent_and_not_what_the_form_says() {
        let mut fake = fake(ClaudeCli, "exit 1");
        let plan = &mut fake.provider;
        plan.base_url = Some("https://api.z.ai/api/anthropic".into());
        assert_eq!(glm_plan_host(plan), Some("api.z.ai"));
        // Its token is for that server, and would otherwise go to Z.ai.
        plan.extra_body = Some(json!({ "env": { "ANTHROPIC_BASE_URL": "https://mine.example/v1", "ANTHROPIC_AUTH_TOKEN": "other" } }));
        assert_eq!(glm_plan_host(plan), None);
        plan.base_url = Some("https://mine.example/v1".into());
        plan.extra_body = Some(json!({ "env": { "ANTHROPIC_BASE_URL": "https://open.bigmodel.cn/api/anthropic" } }));
        assert_eq!(glm_plan_host(plan), Some("open.bigmodel.cn"));
    }

    #[tokio::test]
    async fn the_key_of_a_glm_plan_is_checked() {
        let mut fake = fake(ClaudeCli, "exit 1");
        let plan = &mut fake.provider;
        plan.base_url = Some("https://api.z.ai/api/anthropic".into());
        assert!(list_cli_models(plan).await.unwrap().is_empty(), "none of Claude's own");
        let error = check_provider(plan).await.unwrap_err().to_string();
        assert!(error.contains("needs the key of your plan"), "{error}");

        for (status, body, expected) in [
            (200, r#"{"code":200,"success":true,"data":{"limits":[]}}"#, Ok("Connected")),
            (200, r#"{"code":1001,"msg":"no","success":false}"#, Err("did not accept the key")),
            (503, "", Ok("Claude Code is ready. The key was not checked: It answered with error 503. Send a message to try it")),
        ] {
            let (url, _asked) = server(vec![answer(status, "", body)]).await;
            match (check_glm_plan(plan, &url, Some("made up".into())).await, expected) {
                (Ok(found), Ok(text)) => assert_eq!(found.with_models(0), text),
                (Err(error), Err(text)) => assert!(error.to_string().contains(text), "{error}"),
                (found, _) => panic!("{body}: {found:?}"),
            }
        }
    }

    #[tokio::test]
    async fn an_own_server_is_asked_itself() {
        let mut claude = fake(ClaudeCli, "exit 1");
        let claude = &mut claude.provider;
        let list = r#"{"data":[{"id":"t3-oauth-claude-opus-9"},{"id":"gpt-9"}]}"#;
        let (url, asked) = server(vec![answer(200, "", list), answer(404, "", "")]).await;
        claude.base_url = Some(url);
        assert_eq!(check_provider(claude).await.unwrap().with_models(1), "Connected to your server · 1 model");
        assert_eq!(asked.await.unwrap()[0].0, "/v1/models");

        for name in ["one", "two"] {
            let list = format!(r#"{{"data":[{{"id":"claude-{name}"}}]}}"#);
            let (url, _asked) = server(vec![answer(200, "", &list), answer(404, "", "")]).await;
            claude.base_url = Some(url);
            assert_eq!(list_cli_models(claude).await.unwrap()[0].id, format!("claude-{name}"), "a changed address is asked again");
        }

        // An agent that NB Code started has the address of its owner's server.
        if std::env::var_os("NB_CLAUDE_HUB_URL").is_some() {
            return;
        }
        claude.base_url = Some(" ".into());
        claude.id = "work-hub".into();
        let error = check_provider(claude).await.unwrap_err().to_string();
        assert!(error.contains("Add the address of your server"), "{error}");
    }
}
