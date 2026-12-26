//! Coding agents people add themselves: how to start each one, and what it said about itself last.
//!
//! They have a file of their own, so an older NB Code that doesn't know them still reads the settings.

use crate::cli::runnable;
use crate::{ProviderDriverKind, ProviderInstanceConfig, find_cli};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AddedAgent {
    /// Also the id of its provider. An agent from the registry keeps the id it has there.
    pub id: String,
    pub name: String,
    /// A path, or a command to look for.
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Variables whose values are saved as secrets.
    pub secrets: Vec<String>,
    /// Whether it is in the registry, which then has its logo and its updates.
    pub listed: bool,
    /// The version NB Code installed. Empty for one that was already on the computer.
    pub installed: String,
    /// The way of signing in that worked last. Some agents want to hear it again at every start.
    pub sign_in: String,
    /// What the user chose where the agent offers a choice of its own.
    pub choices: BTreeMap<String, Value>,
    pub default_model: String,
    pub said: AgentFacts,
}

/// What an agent said about itself when it last started. It answers slowly, and not at all without a
/// connection, so its models and commands are shown from here.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentFacts {
    pub version: String,
    /// `None` until it was asked.
    pub signed_in: Option<bool>,
    /// Why it can't be used right now, in words for the user.
    pub problem: String,
    pub sign_ins: Vec<SignIn>,
    pub can_sign_out: bool,
    pub models: Vec<AgentModel>,
    /// The model it uses when nobody chose one.
    pub model: String,
    /// Its own ways of working, such as a reviewer. Planning, answering and what it may do alone are NB Code's.
    pub modes: Vec<SettingValue>,
    /// The mode it works in when nobody chose one.
    pub mode: String,
    pub takes_images: bool,
    pub commands: Vec<AgentCommand>,
    pub settings: Vec<AgentSetting>,
    /// It has custom agents to choose from. Which ones depends on the project.
    pub custom_agents: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SignIn {
    pub id: String,
    pub name: String,
    pub description: String,
    /// `agent` does it alone, `terminal` talks to the user in a terminal, `key` wants values for `keys`.
    pub kind: String,
    pub args: Vec<String>,
    /// The arguments take the place of the usual ones instead of following them.
    pub instead: bool,
    pub env: BTreeMap<String, String>,
    pub keys: Vec<SignInKey>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SignInKey {
    pub name: String,
    pub label: String,
    pub secret: bool,
    pub optional: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentModel {
    pub id: String,
    pub name: String,
    pub context_window: Option<u64>,
    /// `None` until the agent said it. Many only tell about the model that is in use.
    pub can: Option<ModelChoices>,
}

/// What can be chosen for one model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelChoices {
    /// How hard it thinks, from the least to the most.
    pub efforts: Vec<SettingValue>,
    /// Besides the usual one.
    pub speeds: Vec<SettingValue>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentCommand {
    pub name: String,
    pub description: String,
    pub hint: String,
}

/// A choice the agent offers that has no place of its own in the app.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentSetting {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    /// What the agent uses when the user chose nothing.
    pub current: Value,
    /// Empty for one that is on or off.
    pub values: Vec<SettingValue>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingValue {
    pub value: String,
    pub name: String,
    pub description: String,
}

impl AgentModel {
    /// Stands in for the models of an agent that doesn't name them.
    pub fn unnamed() -> Self {
        Self { id: DEFAULT_MODEL.into(), name: "Default model".into(), ..Default::default() }
    }
}

impl SettingValue {
    /// Its name, or the agent's own word for it made readable when that is all there is.
    pub fn label(&self) -> String {
        if self.name != self.value {
            return self.name.clone();
        }
        let plain = self.value.replace(['_', '-'], " ");
        let mut letters = plain.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    agents: Vec<AddedAgent>,
}

fn file() -> PathBuf {
    crate::nb_home_dir().join("agents.json")
}

pub fn added_agents() -> Vec<AddedAgent> {
    crate::files::read::<Saved>(&file()).agents
}

pub fn added_agent(id: &str) -> Option<AddedAgent> {
    added_agents().into_iter().find(|agent| agent.id == id)
}

/// Changes the saved agents. Whoever wants to change them next waits, so no change is lost.
pub fn edit_agents<T>(change: impl FnOnce(&mut Vec<AddedAgent>) -> T) -> Result<T> {
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let before = added_agents();
    let mut agents = before.clone();
    let result = change(&mut agents);
    if agents != before {
        crate::files::write(&file(), &Saved { agents })?;
    }
    Ok(result)
}

/// Changes one agent, if it is still there.
pub fn edit_agent(id: &str, change: impl FnOnce(&mut AddedAgent)) -> Result<()> {
    edit_agents(|agents| agents.iter_mut().find(|agent| agent.id == id).map(change)).map(|_| ())
}

/// Forgets an agent and its secrets. Returns what it was.
pub fn remove_agent(id: &str) -> Result<Option<AddedAgent>> {
    // Secrets first: when one can't be deleted, the agent stays on the list and can be removed again.
    for name in added_agent(id).iter().flat_map(|agent| &agent.secrets) {
        crate::keychain::delete(&secret_service(id, name), Some(id))?;
    }
    edit_agents(|agents| agents.iter().position(|agent| agent.id == id).map(|at| agents.remove(at)))
}

fn secret_service(id: &str, name: &str) -> String {
    format!("dev.nbcode.agent.{id}.{name}")
}

pub fn check_variable(name: &str) -> Result<()> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if name.is_empty() || !name.chars().all(plain) || name.starts_with(|c: char| c.is_ascii_digit()) {
        bail!("“{name}” is not a name for a variable. Use letters, digits and _, for example API_KEY.");
    }
    Ok(())
}

/// Settings that decide which code runs or where a connection really goes. An agent may not ask for them.
pub fn is_risky_variable(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let risky = [
        "PATH",
        "NODE_OPTIONS",
        "PYTHONPATH",
        "PYTHONSTARTUP",
        "PERL5LIB",
        "RUBYOPT",
        "BASH_ENV",
        "ENV",
        "SHELL",
        "IFS",
        "HOME",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "NODE_EXTRA_CA_CERTS",
        "NODE_TLS_REJECT_UNAUTHORIZED",
    ];
    risky.contains(&name.as_str()) || name.starts_with("LD_") || name.starts_with("DYLD_") || name.ends_with("_PROXY")
}

/// Stands for "whatever the agent uses", for agents that don't say which models they have.
pub const DEFAULT_MODEL: &str = "default";

impl AddedAgent {
    pub fn provider(&self) -> ProviderInstanceConfig {
        ProviderInstanceConfig {
            id: self.id.clone(),
            display_name: self.name.clone(),
            driver: ProviderDriverKind::AcpAgent,
            enabled: true,
            is_open_weight: false,
            provider_tier: "frontier".into(),
            base_url: None,
            binary_path: Some(self.program.clone()),
            home_path: None,
            default_model: self.model().into(),
            allowed_models: vec![],
            extra_body: None,
            api_key_ref: None,
        }
    }

    /// The model a new conversation starts with.
    fn model(&self) -> &str {
        let offered = |id: &str| self.said.models.iter().any(|model| model.id == id);
        [&self.default_model, &self.said.model].into_iter().find(|id| offered(id)).map_or(DEFAULT_MODEL, String::as_str)
    }

    pub fn find_program(&self) -> Result<PathBuf> {
        let program = self.program.trim();
        let found = if program.contains(std::path::is_separator) { runnable(Path::new(program)) } else { find_cli(program) };
        found.with_context(|| {
            let again = if self.installed.is_empty() { "Install it again" } else { "Update it" };
            format!("{} is not on this computer any more. {again}, or remove it in Settings, Providers.", self.name)
        })
    }

    /// Its variables, with the secret ones filled in.
    pub fn environment(&self) -> Result<Vec<(String, String)>> {
        let mut env: Vec<_> = self.env.clone().into_iter().collect();
        for name in &self.secrets {
            if let Some(value) = crate::keychain::read(&secret_service(&self.id, name), Some(&self.id))? {
                env.push((name.clone(), value));
            }
        }
        Ok(env)
    }

    /// Sets a variable, or removes it when the value is empty. Secret ones go where secrets are kept.
    pub fn set_variable(&mut self, name: &str, value: &str, secret: bool) -> Result<()> {
        check_variable(name)?;
        self.env.remove(name);
        let secret = secret || crate::is_secret_env_name(name);
        let was_secret = self.secrets.iter().any(|known| known == name);
        self.secrets.retain(|known| known != name);
        if value.is_empty() || !secret {
            if was_secret {
                crate::keychain::delete(&secret_service(&self.id, name), Some(&self.id))?;
            }
            if !value.is_empty() {
                self.env.insert(name.into(), value.into());
            }
        } else {
            crate::keychain::write(&secret_service(&self.id, name), &self.id, value)?;
            self.secrets.push(name.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str) -> AddedAgent {
        let program = if cfg!(windows) { r"C:\Windows\System32\cmd.exe" } else { "/bin/sh" };
        AddedAgent { id: id.into(), name: "Tool".into(), program: program.into(), ..Default::default() }
    }

    #[test]
    fn a_secret_variable_never_reaches_the_file() {
        let mut tool = agent("secret-tool");
        tool.set_variable("REGION", "eu", false).unwrap();
        tool.set_variable("TOOL_API_KEY", "hush-hush", false).unwrap();
        tool.set_variable("PIN", "4711", true).unwrap();
        edit_agents(|agents| agents.push(tool)).unwrap();
        let saved = std::fs::read_to_string(file()).unwrap();
        assert!(saved.contains("eu") && !saved.contains("hush-hush") && !saved.contains("4711"), "{saved}");

        let tool = added_agent("secret-tool").unwrap();
        let env = tool.environment().unwrap();
        assert!(env.contains(&("TOOL_API_KEY".into(), "hush-hush".into())) && env.contains(&("REGION".into(), "eu".into())));

        remove_agent("secret-tool").unwrap().unwrap();
        assert_eq!(added_agent("secret-tool"), None);
        assert_eq!(crate::keychain::read(&secret_service("secret-tool", "PIN"), None).unwrap(), None);
    }

    #[test]
    fn a_variable_can_change_its_mind() {
        let mut tool = agent("changing-tool");
        assert!(tool.set_variable("NOT A NAME", "x", false).unwrap_err().to_string().contains("API_KEY"));
        tool.set_variable("PLACE", "one", true).unwrap();
        tool.set_variable("PLACE", "two", false).unwrap();
        assert_eq!((tool.secrets.len(), tool.environment().unwrap()), (0, vec![("PLACE".into(), "two".into())]));
        tool.set_variable("PLACE", "", false).unwrap();
        assert!(tool.environment().unwrap().is_empty());
        assert!(is_risky_variable("path") && is_risky_variable("DYLD_INSERT_LIBRARIES") && is_risky_variable("https_proxy"));
        assert!(!is_risky_variable("OPENAI_API_KEY"));
    }

    #[test]
    fn a_model_that_is_no_longer_offered_is_not_the_default() {
        let mut tool = agent("model-tool");
        assert_eq!(tool.provider().default_model, DEFAULT_MODEL);
        tool.said.models = ["old", "new"].map(|id| AgentModel { id: id.into(), name: id.into(), ..Default::default() }).into();
        (tool.said.model, tool.default_model) = ("new".into(), "old".into());
        assert_eq!(tool.provider().default_model, "old");
        tool.default_model = "gone".into();
        assert_eq!(tool.provider().default_model, "new");
    }

    #[test]
    fn a_program_that_went_away_says_what_to_do() {
        let mut tool = agent("gone-tool");
        let expected = if cfg!(windows) { Path::new(r"C:\Windows\System32\cmd.exe") } else { Path::new("/bin/sh") };
        assert_eq!(tool.find_program().unwrap(), expected);
        tool.program = "/nowhere/tool".into();
        assert!(tool.find_program().unwrap_err().to_string().starts_with("Tool is not on this computer any more."));
    }
}
