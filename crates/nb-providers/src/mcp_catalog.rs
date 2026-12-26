//! Connectors and skill repositories to choose from, instead of typing in where they are.

use crate::mcp::McpConnectorCard;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogServer {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    /// "stdio" | "http"
    pub transport: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: Option<String>,
    /// As in `McpConnectorCard`.
    pub auth_standard: String,
    /// What the user has to give it before it starts.
    #[serde(default)]
    pub required_env_vars: Vec<String>,
    pub docs_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillRepo {
    pub name: String,
    /// On GitHub, as `owner/name`.
    pub repo: String,
    pub description: String,
}

#[derive(Debug, Deserialize)]
pub struct Catalog {
    pub servers: Vec<CatalogServer>,
    pub skills: Vec<SkillRepo>,
}

pub static CATALOG: LazyLock<Catalog> =
    LazyLock::new(|| serde_json::from_str(include_str!("mcp_catalog.json")).expect("a test reads this file too"));

pub fn find(id: &str) -> Option<&'static CatalogServer> {
    CATALOG.servers.iter().find(|server| server.id == id)
}

/// The listed server at this address.
pub fn at_address(url: &str) -> Option<&'static CatalogServer> {
    let same = |listed: &str| listed.trim_end_matches('/').eq_ignore_ascii_case(url.trim().trim_end_matches('/'));
    CATALOG.servers.iter().find(|server| server.url.as_deref().is_some_and(same))
}

impl CatalogServer {
    /// The user's connector for this service, also when it was set up in another way.
    pub fn installed<'a>(&self, connectors: &'a [McpConnectorCard]) -> Option<&'a McpConnectorCard> {
        connectors.iter().find(|card| card.id == self.id || card.url.as_deref().and_then(at_address).is_some_and(|it| it.id == self.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn problem(server: &CatalogServer) -> Option<&'static str> {
        let web = |url: &str| reqwest::Url::parse(url).is_ok_and(|url| url.scheme() == "https" && url.username().is_empty());
        let here = |url: &str| url.starts_with("http://127.0.0.1:");
        let slug = |id: &str| !id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        let variable = |name: &String| !name.is_empty() && name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
        // Or adding it would run whatever its maker, or whoever got into their account, put out last.
        let exact = |package: &str| {
            let version = package.rsplit_once('@').map_or("", |(_, version)| version);
            version.contains('.') && version.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        };
        let package = server.args.iter().find(|arg| !arg.starts_with('-'));
        let starts = match (server.transport.as_str(), &server.command, &server.url) {
            ("stdio", Some(command), None) => ["npx", "uvx"].contains(&command.as_str()) && server.auth_standard == "stdio_local",
            ("http", None, Some(url)) => {
                (web(url) || here(url)) && ["open_mcp", "oauth2_dcr", "api_key"].contains(&server.auth_standard.as_str())
            }
            _ => false,
        };
        match () {
            _ if !slug(&server.id) => Some("id"),
            _ if [&server.name, &server.description, &server.category].iter().any(|text| text.is_empty()) => Some("text"),
            _ if !web(&server.docs_url) => Some("docs"),
            _ if !starts => Some("transport"),
            _ if server.command.is_some() && !package.is_some_and(|package| exact(package)) => Some("version"),
            _ if !server.required_env_vars.iter().all(variable) => Some("variables"),
            _ => None,
        }
    }

    #[test]
    fn everything_listed_can_be_set_up() {
        let mut ids = HashSet::new();
        for server in &CATALOG.servers {
            assert_eq!(problem(server), None, "{}", server.id);
            assert!(ids.insert(&server.id), "{} is listed twice", server.id);
        }
        for id in ["github", "linear", "postgres", "sentry", "playwright", "cloudflare", "figma", "context7", "stripe", "fetch"] {
            assert!(find(id).is_some(), "{id}");
        }
        for skill in &CATALOG.skills {
            assert_eq!(skill.repo.split('/').filter(|part| !part.is_empty()).count(), 2, "{}", skill.repo);
        }
    }

    #[test]
    fn a_wrong_entry_is_noticed() {
        let wrong = |change: fn(&mut CatalogServer)| {
            let mut server = find("linear").unwrap().clone();
            change(&mut server);
            problem(&server)
        };
        assert_eq!(wrong(|server| server.url = Some("http://example.com/mcp".into())), Some("transport"));
        assert_eq!(wrong(|server| server.url = Some("https://user:key@example.com/mcp".into())), Some("transport"));
        assert_eq!(wrong(|server| server.command = Some("npx".into())), Some("transport"));
        assert_eq!(wrong(|server| server.required_env_vars = vec!["my key".into()]), Some("variables"));
        for package in ["@playwright/mcp", "@playwright/mcp@latest", "@playwright/mcp@^0.0.88", "@playwright/mcp@0", "@playwright/mcp@1."] {
            let mut server = find("playwright").unwrap().clone();
            server.args = vec!["-y".into(), package.into()];
            assert_eq!(problem(&server), Some("version"), "{package}");
        }
        assert!(serde_json::from_str::<CatalogServer>(r#"{ "id": "x", "token": "secret" }"#).is_err());
    }

    #[test]
    fn an_address_is_known_with_and_without_a_slash() {
        assert_eq!(at_address("https://mcp.linear.app/mcp/").unwrap().id, "linear");
        assert!(at_address("https://mcp.linear.app.example.com/mcp").is_none());
    }
}
