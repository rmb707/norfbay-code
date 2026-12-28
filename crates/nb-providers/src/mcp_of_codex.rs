//! Which servers a Codex session gets from NB Code. Codex merges what a session says about a server with the person's own
//! settings, and refuses one that has both a program and an address. So one that runs once gets a name of its own for the
//! session, and the person's entry is off for as long.

use crate::codex_server::CodexServer;
use crate::mcp_of_claude::launch_of;
use crate::mcp_shared::Sharing;
use nb_core::access_key;
use serde_json::{Map, Value, json};

/// Tells the session where the servers are that run once. Without an answer from Codex it goes on with its own.
pub(crate) async fn hand_over(server: &mut CodexServer, folder: &str, sharing: &mut Sharing, config: &mut Value) {
    match server.call("config/read", json!({ "includeLayers": false, "cwd": folder })).await {
        Ok(own) => instead_of(&own["config"]["mcp_servers"], sharing, config),
        Err(error) => tracing::warn!("Codex starts its tool servers itself, as it didn't say which it has: {error:#}"),
    }
}

fn instead_of(own: &Value, sharing: &mut Sharing, config: &mut Value) {
    let mut shared = Vec::new();
    for (name, entry) in own.as_object().into_iter().flatten().filter(|(_, entry)| entry["enabled"] != false) {
        let new = format!("{name}_shared");
        // What Codex says about every server, also when nobody set it.
        let mut entry: Map<String, Value> =
            entry.as_object().into_iter().flatten().map(|(key, value)| (key.clone(), value.clone())).collect();
        entry.retain(|_, value| !value.is_null() && *value != json!([]) && *value != json!({}));
        let program: Map<String, Value> =
            ["command", "args", "env"].iter().filter_map(|key| Some((key.to_string(), entry.remove(*key)?))).collect();
        let has_more = ["cwd", "env_vars", "environment_id"].iter().any(|key| entry.get(*key).is_some_and(|value| value != "local"));
        let launch = launch_of(&program.into()).filter(|_| !has_more && own[&new].is_null());
        if let Some(url) = launch.and_then(|launch| sharing.offer(launch)) {
            entry.remove("environment_id");
            entry.insert("url".into(), json!(url));
            shared.push((name, new, entry));
        }
    }
    let ticket = sharing.ticket();
    for (name, new, mut entry) in shared {
        entry.insert("http_headers".into(), json!({ access_key::HEADER: ticket }));
        config[format!("mcp_servers.{name}.enabled")] = json!(false);
        config[format!("mcp_servers.{new}")] = entry.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_that_runs_once_gets_a_name_of_its_own_and_keeps_what_was_set() {
        let mut sharing = Sharing::for_test("thr_1");
        let own = json!({
            "paper": { "command": "paper", "args": ["mcp"], "enabled": true, "cwd": null, "env_vars": [], "environment_id": "local",
                       "disabled_tools": ["export"], "tools": { "get_jsx": { "approval_mode": "approve" } } },
            "repowise": { "command": "repowise", "args": ["mcp"], "cwd": "/elsewhere" },
            "node_repl": { "command": "node_repl", "args": [] },
            "off": { "command": "paper", "args": ["mcp"], "enabled": false },
            "web": { "url": "https://a.test" },
        });
        let mut config = json!({});
        instead_of(&own, &mut sharing, &mut config);
        let set = config.as_object().unwrap();
        assert_eq!(set.keys().collect::<Vec<_>>(), ["mcp_servers.paper.enabled", "mcp_servers.paper_shared"], "{config}");
        assert_eq!(set["mcp_servers.paper.enabled"], false);
        let shared = &set["mcp_servers.paper_shared"];
        assert!(shared["command"].is_null() && shared["environment_id"].is_null() && shared["enabled"] == true, "{shared}");
        assert_eq!((&shared["disabled_tools"], &shared["tools"]["get_jsx"]["approval_mode"]), (&json!(["export"]), &json!("approve")));
        assert_eq!(shared["http_headers"][access_key::HEADER], sharing.ticket());
        // A name that the person uses already is theirs.
        let mut config = json!({});
        instead_of(&json!({ "paper": own["paper"], "paper_shared": { "url": "https://b.test" } }), &mut sharing, &mut config);
        assert_eq!(config, json!({}));
    }
}
