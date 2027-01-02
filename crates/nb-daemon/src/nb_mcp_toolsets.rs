//! Which of NB Code's MCP tools an agent is told about. All of them take a good part of an agent's context, so a
//! client can ask for some: `NB_MCP_TOOLSETS=computer,pr` for `nbd mcp-stdio`, `?toolsets=computer,pr` for `/api/mcp`.
//!
//! This is about length and not about rights: a tool that isn't listed still answers when it is called by name.

use anyhow::{Result, bail};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

/// The setting for agents on this computer. NB Code passes its own on to the agents it starts.
pub const VARIABLE: &str = "NB_MCP_TOOLSETS";
const ALL: &str = "all";
const CORE: &str = "core";
const FILES: &str = "files";

/// Whether this tool is there to lead other agents: threads, helpers, their board, and what each provider has left. Those
/// are in `core`, so no choice takes them from an agent, and nobody has to allow them in a thread that leads or is led.
pub fn is_orchestration_tool(name: &str) -> bool {
    nb_providers::cli_bridges::is_orchestration_tool(name)
}

/// Each tool is in one set, by its name or by how its name begins, which then ends in `_`. `core` comes with every choice,
/// and has the tools of `is_orchestration_tool` as well.
const TOOLSETS: &[(&str, &[&str])] = &[
    (
        CORE,
        &[
            "nb_ask_user",
            "nb_post_media",
            "nb_changes",
            "nb_actions",
            "nb_action_run",
            "nb_stop_command",
            "nb_bot_memory",
            "nb_bot_remind",
            "nb_bot_handoff",
        ],
    ),
    (
        "app",
        &[
            "nb_checkpoint_create",
            "nb_goal",
            "nb_memory_save",
            "nb_memory_search",
            "nb_crew_save",
            "nb_automations",
            "nb_notify",
            "nb_app_screenshot",
            "nb_health",
            "nb_shortcuts",
        ],
    ),
    ("computer", &["computer_"]),
    // All in `core` by now. The name stays for the settings that have it.
    ("swarm", &[]),
    ("pr", &["nb_pull_requests", "nb_pull_request_", "nb_jira_", "nb_linear_", "nb_slack_"]),
    ("secrets", &["nb_request_secret", "nb_list_secrets", "nb_verify_secret", "nb_secret_run"]),
    ("code", &["nb_code", "nb_problems"]),
    (FILES, &["nb_files", "nb_file_write"]),
    ("connectors", &["nb_mcp_"]),
];

/// What a client gets to see.
#[derive(Clone, Default)]
pub struct Choice {
    /// Names of sets, separated by commas. Nothing means all of them.
    pub toolsets: Option<String>,
    /// The agent works on this computer and has tools of its own for files.
    pub has_own_files: bool,
}

impl Choice {
    /// For an agent that NB Code starts here. Each of those reads and writes files itself.
    pub fn of_started_agent() -> Self {
        Self { toolsets: std::env::var(VARIABLE).ok(), has_own_files: true }
    }

    /// The same for one in the sandbox, whose ticket says it.
    pub fn in_sandbox(held: &HashMap<String, String>) -> Self {
        Self { toolsets: held.get(VARIABLE).cloned(), has_own_files: true }
    }

    /// Leaves in `tools` what was chosen.
    pub fn keep(&self, tools: &mut Vec<Value>) -> Result<()> {
        let mut chosen: BTreeSet<&str> =
            self.toolsets.iter().flat_map(|names| names.split(',')).map(str::trim).filter(|name| !name.is_empty()).collect();
        if let Some(unknown) = chosen.iter().find(|name| **name != ALL && !TOOLSETS.iter().any(|(set, _)| set == *name)) {
            let known: Vec<&str> = TOOLSETS.iter().map(|(set, _)| *set).collect();
            bail!("There is no toolset `{unknown}`. Use all, or some of: {}.", known.join(", "));
        }
        let everything = chosen.is_empty() || chosen.contains(ALL);
        let files = chosen.contains(ALL) || chosen.contains(FILES) || (everything && !self.has_own_files);
        chosen.insert(CORE);
        tools.retain(|tool| {
            let name = tool["name"].as_str().unwrap_or_default();
            if everything { files || !is_in(FILES, name) } else { chosen.iter().any(|set| is_in(set, name)) }
        });
        Ok(())
    }
}

fn is_in(set: &str, tool: &str) -> bool {
    let named = TOOLSETS.iter().find(|(name, _)| *name == set).map_or(&[][..], |(_, named)| *named);
    (set == CORE && is_orchestration_tool(tool))
        || named.iter().any(|name| tool == *name || (name.ends_with('_') && tool.starts_with(name)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nb_mcp::{every_tool, listed_tools};

    fn names(toolsets: Option<&str>, has_own_files: bool) -> BTreeSet<String> {
        let choice = Choice { toolsets: toolsets.map(String::from), has_own_files };
        listed_tools(false, &choice).unwrap().iter().map(|tool| tool["name"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn every_tool_is_in_exactly_one_set() {
        let tools = every_tool();
        let tools: Vec<&str> = tools.iter().filter_map(|tool| tool["name"].as_str()).collect();
        for tool in &tools {
            let sets: Vec<&str> = TOOLSETS.iter().map(|(set, _)| *set).filter(|set| is_in(set, tool)).collect();
            assert_eq!(sets.len(), 1, "{tool} is in {sets:?}");
        }
        for name in TOOLSETS.iter().flat_map(|(_, named)| *named).filter(|name| !name.ends_with('_')) {
            assert!(tools.contains(name), "{name} does not exist");
        }
    }

    #[test]
    fn a_choice_brings_the_core_and_what_was_named() {
        let core = names(Some("core"), true);
        assert!(core.iter().all(|tool| is_in(CORE, tool)) && core.contains("nb_status"));
        assert_eq!(names(Some(""), false), names(None, false), "an empty setting is none");
        let more = names(Some("computer, pr"), true);
        assert!(core.is_subset(&more) && more.contains("nb_pull_request_act") && more.contains("computer_act"));
        assert!(!more.contains("nb_mcp_list"));
        assert_eq!(names(Some("core,swarm"), true), core, "a setting from before still works");
        let wrong = listed_tools(false, &Choice { toolsets: Some("core,computr".into()), has_own_files: false }).unwrap_err().to_string();
        assert!(wrong.contains("`computr`") && wrong.contains("computer"), "{wrong}");
    }

    #[test]
    fn no_choice_takes_away_what_leads_other_agents() {
        let every = every_tool();
        let exists = |tool: &str| every.iter().any(|known| known["name"] == tool);
        for tool in nb_providers::cli_bridges::ORCHESTRATION_TOOLS {
            assert!(exists(tool), "{tool} does not exist");
        }
        for choice in [Some("core"), Some("all"), Some("pr"), None] {
            let listed = names(choice, true);
            for tool in nb_providers::cli_bridges::ORCHESTRATION_TOOLS {
                assert!(is_orchestration_tool(tool) && is_in(CORE, tool), "{tool}");
                assert!(listed.contains(tool), "{tool} with {choice:?}");
            }
        }
        for tool in ["computer_act", "nb_secret_run", "nb_file_write", "nb_action_run", "nb_mcp_save", "nb_swarm", "nb_thread_", ""] {
            assert!(!is_orchestration_tool(tool), "{tool}");
        }
    }

    #[test]
    fn an_agent_with_its_own_file_tools_gets_no_second_ones() {
        let local = names(None, true);
        assert_eq!(names(None, false).difference(&local).map(String::as_str).collect::<Vec<_>>(), ["nb_file_write", "nb_files"]);
        for asked in ["all", "files"] {
            assert!(names(Some(asked), true).contains("nb_file_write"), "{asked}");
        }
    }
}
