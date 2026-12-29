//! The computers, model servers and addresses of one particular installation, read from `fleet.json` in
//! the NB Code home. A new installation has no such file: nothing here may be assumed to exist.

use crate::nb_home_dir;
use crate::settings::{LocalNodeConfig, WorkspaceProfile};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::LazyLock;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Fleet {
    /// Environment variables for the daemon, for people who start it from an icon. A variable that is
    /// already set wins.
    pub env: BTreeMap<String, String>,
    /// Windows PCs reached over SSH, whose screens agents may use.
    pub computers: Vec<FleetComputer>,
    /// Model servers behind a LiteLLM router, found by the address it reports.
    pub model_nodes: Vec<ModelNode>,
    /// Readable names for the model router's targets.
    pub model_names: BTreeMap<String, String>,
    /// Provider ids in imported or older chats that now mean the local model router.
    pub local_provider_aliases: Vec<String>,
    /// Services that are not dev servers, left out of the list of running servers: ports, and the first
    /// letters of process names in lower case.
    pub hidden_ports: Vec<u16>,
    pub hidden_processes: Vec<String>,
    /// Model servers and project profiles that Settings starts with.
    pub local_nodes: Vec<LocalNodeConfig>,
    pub profiles: Vec<WorkspaceProfile>,
    /// Words in a project's title or folder that put it in a profile, tried in order.
    pub profile_keywords: Vec<(String, Vec<String>)>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FleetComputer {
    /// Its name in `~/.ssh/config`.
    pub id: String,
    pub label: String,
    pub role: String,
    pub aliases: Vec<String>,
    /// Windows folders whose git projects are matched to the projects here.
    pub folders: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelNode {
    /// Part of the server's address, such as `10.0.0.5:8090`.
    pub address: String,
    pub name: String,
    /// The router's model name that always reaches this server.
    #[serde(default)]
    pub route: Option<String>,
}

impl Fleet {
    /// The SSH name for whatever a person or an agent calls a computer, or `None` if it isn't listed.
    pub fn computer_id(&self, name: &str) -> Option<&str> {
        let is = |given: &String| given.eq_ignore_ascii_case(name);
        self.computers.iter().find(|c| is(&c.id) || c.aliases.iter().any(is)).map(|c| c.id.as_str())
    }

    /// Whether a provider id is another name for the local model router, `fleet-local`.
    pub fn is_local_alias(&self, provider_id: &str) -> bool {
        matches!(provider_id, "local-cluster" | "fleet-harness") || self.local_provider_aliases.iter().any(|alias| alias == provider_id)
    }

    /// Windows takes a name in small letters for the same one.
    fn variables(&self) -> impl Iterator<Item = (&String, &String)> {
        self.env.iter().filter(|(name, _)| !ONLY_FROM_OUTSIDE.iter().any(|not| name.eq_ignore_ascii_case(not)))
    }

    pub fn model_node(&self, api_base: &str) -> Option<&ModelNode> {
        self.model_nodes.iter().find(|node| api_base.contains(&node.address))
    }
}

/// Read once: the daemon has to restart to see a change.
pub fn fleet() -> &'static Fleet {
    static FLEET: LazyLock<Fleet> = LazyLock::new(|| {
        let path = nb_home_dir().join("fleet.json");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Fleet::default();
        };
        serde_json::from_str(&raw).unwrap_or_else(|e| {
            eprintln!("{} is ignored: {e}", path.display());
            Fleet::default()
        })
    });
    &FLEET
}

/// These name the program that NB Code starts as its browser, with the person's sign-ins in it.
const ONLY_FROM_OUTSIDE: [&str; 3] = ["NB_REAL_CHROME_BIN", "NB_BROWSER_BIN", "NB_BROWSER_TRIES"];

/// Sets the variables from `fleet.json`.
///
/// # Safety
/// Call at process start, before other threads read the environment.
pub unsafe fn apply_fleet_env() {
    for (name, value) in fleet().variables() {
        if std::env::var_os(name).is_none() {
            unsafe { std::env::set_var(name, value) };
        }
    }
}

/// The address of the user's model router (fleet-harness), when they have set one up. Prompts and code
/// are sent to it, so it is never guessed.
pub fn fleet_proxy_origin() -> Option<String> {
    let url = std::env::var("NB_FLEET_HARNESS_URL").ok()?;
    let origin = url.trim().trim_end_matches('/').trim_end_matches("/v1");
    (!origin.is_empty()).then(|| origin.to_string())
}

/// Whether a server is at one of these ports, by which well-known programs are recognised. With or without `http://`.
pub fn is_at_port(address: &str, ports: &[u16]) -> bool {
    let address = address.trim();
    let whole = if address.contains("://") { address.to_string() } else { format!("http://{address}") };
    reqwest::Url::parse(&whole).ok().and_then(|url| url.port()).is_some_and(|port| ports.contains(&port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computers_and_nodes_are_found_by_any_name() {
        let fleet: Fleet = serde_json::from_str(
            r#"{
                "computers": [{ "id": "studio", "label": "Studio PC", "aliases": ["gaming"] }],
                "model_nodes": [{ "address": "10.0.0.5:8090", "name": "studio", "route": "studio-coder" }]
            }"#,
        )
        .unwrap();
        assert_eq!(fleet.computer_id("Gaming"), Some("studio"));
        assert_eq!(fleet.computer_id("STUDIO"), Some("studio"));
        assert_eq!(fleet.computer_id("laptop"), None);
        assert_eq!(fleet.model_node("http://10.0.0.5:8090/v1").unwrap().name, "studio");
        assert!(fleet.model_node("https://api.example.com").is_none());
    }

    #[test]
    fn the_file_does_not_choose_the_browser() {
        let file = r#"{ "env": { "NB_BROWSER_BIN": "/tmp/x", "NB_BROWSER_TRIES": "2", "NB_REAL_CHROME_BIN": "/tmp/x", "nb_browser_bin": "/tmp/x", "NB_SEARXNG_URL": "http://10.0.0.5/" } }"#;
        let fleet: Fleet = serde_json::from_str(file).unwrap();
        assert_eq!(fleet.variables().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["NB_SEARXNG_URL"]);
    }

    #[test]
    fn a_misspelled_field_is_an_error_not_silence() {
        let error = serde_json::from_str::<Fleet>(r#"{ "computer": [] }"#).unwrap_err().to_string();
        assert!(error.contains("computers"), "{error}");
    }

    #[test]
    fn a_port_is_only_the_whole_port() {
        for there in ["http://127.0.0.1:4100/v1", "http://127.0.0.1:4100", "10.0.0.5:4100", "https://router.example:4100/x?y=:1"] {
            assert!(is_at_port(there, &[1, 4100]), "{there}");
        }
        for elsewhere in ["http://127.0.0.1:41003/v1", "http://[fd00:4100::1]:80/", "http://127.0.0.1/:4100", "http://example.com", "", "x"]
        {
            assert!(!is_at_port(elsewhere, &[4100]), "{elsewhere}");
        }
    }
}
