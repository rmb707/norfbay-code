//! Which servers Claude Code gets from NB Code. It starts the person's own itself, by its own settings. One that NB Code hands
//! over under the same name takes the place of that, so the servers which run once keep their names, and all others are left alone.

use crate::mcp_shared::{Launch, Sharing, TICKET};
use crate::own_tools;
use nb_core::{ProviderInstanceConfig, access_key, expand_env};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// In milliseconds. At an address, Claude Code gives up on a tool after five minutes without a word about its progress, unless
/// told otherwise. This is what it waits for a tool of a program, more than a day. Whether a server hangs is seen here.
const LONGEST_CALL: u32 = 100_000_000;

fn read(file: &Path) -> Value {
    std::fs::read(file).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
}

fn names(servers: &Value) -> impl Iterator<Item = String> + '_ {
    servers.as_object().into_iter().flatten().map(|(name, _)| name.clone())
}

/// The file for `--mcp-config`. It names no chat: each shows the ticket from its own environment.
pub(crate) fn settings_file(sharing: &mut Sharing, provider: &ProviderInstanceConfig, folder: &str) -> Option<PathBuf> {
    let headers = json!({ access_key::HEADER: format!("${{{TICKET}}}") });
    let at = |url: String| json!({ "type": "http", "url": url, "headers": headers, "timeout": LONGEST_CALL });
    let mut servers = Map::from_iter([(own_tools::NAME.to_string(), at(sharing.own_tools()))]);
    servers.extend(offered(sharing, provider, folder)?.into_iter().map(|(name, url)| (name, at(url))));
    own_tools::keep_settings(&json!({ "mcpServers": servers }))
}

/// Where Claude Code keeps the person's servers, and the folder with its other settings.
fn homes(provider: &ProviderInstanceConfig) -> Option<(PathBuf, PathBuf)> {
    let own_home = provider.home_path.clone().map(PathBuf::from).or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from));
    let user = std::env::home_dir()?;
    Some((own_home.as_ref().unwrap_or(&user).join(".claude.json"), own_home.unwrap_or_else(|| user.join(".claude"))))
}

/// The person's servers that run once, by name, and where they are.
fn offered(sharing: &mut Sharing, provider: &ProviderInstanceConfig, folder: &str) -> Option<Vec<(String, String)>> {
    let (servers, home) = homes(provider)?;
    let policies = [
        home.join("settings.json"),
        "/Library/Application Support/ClaudeCode/managed-settings.json".into(),
        "/etc/claude-code/managed-settings.json".into(),
    ];
    // In a separate copy, Claude Code heeds what the person chose for the project itself.
    let folders = [Path::new(folder), Path::new(sharing.project())];
    let found = can_be_replaced(&read(&servers), &policies.map(|file| read(&file)), &folders);
    Some(found.into_iter().filter_map(|(name, launch)| Some((name, sharing.offer(launch)?))).collect())
}

/// The servers of helpers that share one Claude Code: those that run once, with their addresses, and those that each helper
/// has for itself, as Claude Code writes them down. `None` when a server belongs to the project: Claude Code asks about those by
/// folder.
pub(crate) fn for_helpers(
    sharing: &mut Sharing,
    provider: &ProviderInstanceConfig,
    folder: &str,
    root: &str,
) -> Option<(Vec<(String, String)>, Map<String, Value>)> {
    let (servers, home) = homes(provider)?;
    let settings = read(&servers);
    let has_own = |folder: &str| {
        let in_files = Path::new(folder).ancestors().any(|above| names(&read(&above.join(".mcp.json"))["mcpServers"]).next().is_some());
        in_files || names(&settings["projects"][folder]["mcpServers"]).next().is_some()
    };
    if has_own(folder) || has_own(root) {
        return None;
    }
    let once = offered(sharing, provider, folder)?;
    let off = switched_off(&settings, &around(&[Path::new(folder), Path::new(root)]));
    let mut own = settings["mcpServers"].as_object().cloned().unwrap_or_default();
    own.extend(of_plugins(&home));
    own.retain(|name, _| !off.contains(name) && !once.iter().any(|(shared, _)| shared == name));
    Some((once, own))
}

/// The servers that the person's plugins bring, under the names by which Claude Code calls their tools.
fn of_plugins(home: &Path) -> Map<String, Value> {
    let enabled = read(&home.join("settings.json"))["enabledPlugins"].take();
    let installed = read(&home.join("plugins/installed_plugins.json"));
    let mut found = Map::new();
    for (plugin, _) in enabled.as_object().into_iter().flatten().filter(|(_, on)| **on == true) {
        let Some(folder) = installed["plugins"][plugin][0]["installPath"].as_str() else { continue };
        let of_plugin = |file: &str| read(&Path::new(folder).join(file));
        let (file, manifest) = (of_plugin(".mcp.json"), of_plugin(".claude-plugin/plugin.json"));
        // The file can also hold the servers without a name around them.
        let in_file = if file["mcpServers"].is_object() { &file["mcpServers"] } else { &file };
        for (name, server) in [in_file, &manifest["mcpServers"]].into_iter().filter_map(Value::as_object).flatten() {
            let short = plugin.split('@').next().unwrap_or_default();
            let text = server.to_string().replace("${CLAUDE_PLUGIN_ROOT}", &folder.replace('\\', "/"));
            found.insert(format!("plugin_{short}_{name}"), serde_json::from_str(&text).unwrap_or_default());
        }
    }
    found
}

/// These folders and all above them.
fn around(folders: &[&Path]) -> BTreeSet<PathBuf> {
    let real = folders.iter().filter_map(|folder| folder.canonicalize().ok());
    let all = folders.iter().map(|folder| folder.to_path_buf()).chain(real);
    all.flat_map(|folder| folder.ancestors().map(PathBuf::from).collect::<Vec<_>>()).collect()
}

/// The servers that the person switched off in one of these folders. One of a plugin gets the name that its tools have.
fn switched_off(settings: &Value, folders: &BTreeSet<PathBuf>) -> BTreeSet<String> {
    let projects = settings["projects"].as_object().into_iter().flatten().filter(|(project, _)| folders.contains(Path::new(project)));
    let off = projects.flat_map(|(_, entry)| entry["disabledMcpServers"].as_array().into_iter().flatten().filter_map(Value::as_str));
    off.map(|name| if name.starts_with("plugin:") { name.replace(':', "_") } else { name.into() }).collect()
}

/// The person's servers that start as a program and that nothing else has a say in.
fn can_be_replaced(settings: &Value, policies: &[Value], folders: &[&Path]) -> Vec<(String, Launch)> {
    let above = around(folders);
    let of_projects =
        above.iter().flat_map(|above| ["settings.json", "settings.local.json"].map(|name| read(&above.join(".claude").join(name))));
    // A rule about a command wouldn't find it any more in an address.
    let has_rules = |policy: &Value| !policy["allowedMcpServers"].is_null() || !policy["deniedMcpServers"].is_null();
    if policies.iter().any(has_rules) || of_projects.into_iter().any(|policy| has_rules(&policy)) {
        return Vec::new();
    }
    // A project can have a server of its own under the same name, in a file or in the person's settings.
    let mut taken: BTreeSet<String> =
        above.iter().flat_map(|above| names(&read(&above.join(".mcp.json"))["mcpServers"]).collect::<Vec<_>>()).collect();
    for (_, entry) in settings["projects"].as_object().into_iter().flatten() {
        taken.extend(names(&entry["mcpServers"]));
    }
    taken.extend(switched_off(settings, &above));
    let own = settings["mcpServers"].as_object().into_iter().flatten().filter(|(name, _)| !taken.contains(*name));
    own.filter_map(|(name, entry)| Some((name.clone(), launch_of(entry)?))).collect()
}

/// `None` for one that isn't a program, or that says more about how it starts than is known here.
pub(crate) fn launch_of(entry: &Value) -> Option<Launch> {
    let text = |value: &Value| value.as_str().map(expand_env);
    let known = ["type", "command", "args", "env", "description"];
    let is_program = entry["type"].is_null() || entry["type"] == "stdio";
    if !is_program || !entry.as_object()?.keys().all(|key| known.contains(&key.as_str())) {
        return None;
    }
    let args = entry["args"].as_array().into_iter().flatten().map(text).collect::<Option<_>>()?;
    let env =
        entry["env"].as_object().into_iter().flatten().map(|(name, value)| Some((name.clone(), text(value)?))).collect::<Option<_>>()?;
    Some(Launch { command: text(&entry["command"])?, args, env })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_get_no_server_that_the_person_switched_off_for_the_project() {
        let home = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-claude-off")));
        let plugin = home.join("plugin");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::create_dir_all(home.join("plugins")).unwrap();
        let write = |file: PathBuf, content: Value| std::fs::write(file, content.to_string()).unwrap();
        write(plugin.join(".mcp.json"), json!({ "one": { "type": "http", "url": "https://c.test" } }));
        write(home.join("settings.json"), json!({ "enabledPlugins": { "docs@shop": true } }));
        write(home.join("plugins/installed_plugins.json"), json!({ "plugins": { "docs@shop": [{ "installPath": plugin }] } }));
        let mut fake = crate::cli_bridges::tests::Fake::new(nb_core::ProviderDriverKind::ClaudeCli, "");
        fake.provider.home_path = Some(home.display().to_string());
        let remote = json!({ "type": "http", "url": "https://a.test" });
        let own = |off: &[&str]| {
            let projects = json!({ "/work/root": { "disabledMcpServers": off } });
            write(home.join(".claude.json"), json!({ "mcpServers": { "notes": remote, "mail": remote }, "projects": projects }));
            // The helper works in a copy somewhere else.
            let found = for_helpers(&mut Sharing::for_test("thr_1"), &fake.provider, "/copies/lane_1", "/work/root");
            found.unwrap().1.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
        };
        assert_eq!(own(&[]), ["mail", "notes", "plugin_docs_one"]);
        assert_eq!(own(&["mail", "plugin:docs:one"]), ["notes"]);
    }

    #[test]
    fn only_servers_that_nothing_else_has_a_say_in_are_replaced() {
        let folder = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-claude-servers")));
        let project = folder.join("project/deep");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(folder.join("project/.mcp.json"), r#"{"mcpServers":{"in-file":{"command":"x"}}}"#).unwrap();
        let settings = json!({
            "mcpServers": {
                "repowise": { "command": "repowise", "args": ["mcp"], "env": { "KEY": "a" }, "description": "d" },
                "in-file": { "command": "x" }, "in-project": { "command": "x" },
                "remote": { "type": "http", "url": "https://a.test" },
                "unknown": { "command": "x", "cwd": "/elsewhere" },
            },
            "projects": { "/p": { "mcpServers": { "in-project": { "command": "y" } } } },
        });
        let shared = |settings: &Value, policy: Value, folders: &[&Path]| {
            let found = can_be_replaced(settings, &[policy], folders);
            found.into_iter().map(|(name, launch)| format!("{name} {} {}", launch.command, launch.env["KEY"])).collect::<Vec<_>>()
        };
        let folders = [project.as_path()];
        assert_eq!(shared(&settings, Value::Null, &folders), ["repowise repowise a"]);
        for rule in ["allowedMcpServers", "deniedMcpServers"] {
            assert!(shared(&settings, json!({ rule: [] }), &folders).is_empty(), "{rule}");
        }
        // Switched off for the project, or one above it, by the name that Claude Code has for it.
        let (top, elsewhere) = (folder.join("project").canonicalize().unwrap(), folder.join("elsewhere"));
        for (place, stays) in [(&top, false), (&project, false), (&elsewhere, true)] {
            let mut settings = settings.clone();
            settings["projects"][place.to_str().unwrap()] = json!({ "disabledMcpServers": ["repowise"] });
            assert_eq!(!shared(&settings, Value::Null, &folders).is_empty(), stays, "{place:?}");
            let copy = [elsewhere.as_path(), &project];
            assert!(shared(&settings, Value::Null, &copy).is_empty(), "nor in a separate copy of it, {place:?}");
        }
        // A rule about a command in the project's own settings.
        for name in ["settings.json", "settings.local.json"] {
            let file = folder.join("project/.claude").join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, r#"{"deniedMcpServers":[{"serverCommand":["repowise","mcp"]}]}"#).unwrap();
            assert!(shared(&settings, Value::Null, &folders).is_empty(), "{name}");
            std::fs::remove_file(file).unwrap();
        }
        assert!(!shared(&settings, Value::Null, &folders).is_empty());
    }
}
