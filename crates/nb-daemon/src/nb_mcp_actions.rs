//! MCP tools for a project's own commands: its web server, its tests, whatever `nb.json` names.

use crate::nb_mcp::{
    api_json_ok, api_json_ok_with_timeout, calling_lane_id, calling_thread_id, is_in_sandbox, opt_str, percent_encode, req_str,
    resolve_project_id,
};
use anyhow::{Context, Result, bail};
use reqwest::Method;
use serde_json::{Value, json};
use std::time::Duration;

const PROJECT: &str = "Id or name. Default: the project of the current folder.";

pub fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "nb_actions",
            "description": "The commands this project names for itself, such as its web server (`run`), its tests and its build, with how each went last and where a running web server answers. Look here before you work out how to start or test a project. `output` returns the end of what the one with that `id` printed.",
            "inputSchema": { "type": "object", "properties": {
                "action": { "type": "string", "enum": ["list", "output"], "description": "List the commands, or read what one printed." },
                "id": { "type": "string", "description": "For output: which command, from the list." },
                "project_id": { "type": "string", "description": PROJECT }
            }, "required": ["action"] }
        }),
        json!({
            "name": "nb_action_run",
            "description": "Start or stop one of the commands from nb_actions, in the folder this chat works in. It runs in a terminal tab the person sees, and goes on after your reply: use it for web servers instead of starting them in the background yourself. Starting one that runs already returns that run: stop it first to start it anew. The person is asked first about a command they haven't agreed to. Returns how it ended with its output, or the address of the web server once it answers. To add or change commands, edit nb.json in the project: { \"actions\": { \"run\": \"npm run dev\" } }.",
            "inputSchema": { "type": "object", "properties": {
                "action": { "type": "string", "description": "Its id from nb_actions, such as run or test." },
                "do": { "type": "string", "enum": ["start", "stop", "open_window", "close_window"], "description": "Default: start. On Linux, open_window runs an already approved action in this thread's isolated, read-only desktop without network access. Use computer_observe with host thread-desktop. For close_window give the returned session id as action." },
                "wait_secs": { "type": "integer", "description": "How long to wait for it to end or to answer, up to 600. It goes on afterwards. Default: 60." },
                "project_id": { "type": "string", "description": PROJECT }
            }, "required": ["action"] }
        }),
        json!({
            "name": "nb_stop_command",
            "description": "For an agent in the sandbox, where `kill` only reaches what the same command started: ends something that an earlier command of this chat left running, such as a web server. Without `pid` it lists what runs.",
            "inputSchema": { "type": "object", "properties": { "pid": { "type": "integer", "description": "Its number from the list. What it started ends with it." } } }
        }),
    ]
}

pub async fn execute(base_url: &str, name: &str, args: &Value) -> Option<Result<Value>> {
    Some(match name {
        "nb_actions" => list(base_url, args).await,
        "nb_action_run" => run(base_url, args).await,
        "nb_stop_command" => stop_command(args).await,
        _ => return None,
    })
}

async fn stop_command(args: &Value) -> Result<Value> {
    if !is_in_sandbox() {
        bail!("This chat isn't in the sandbox. Use `kill`.");
    }
    let chat = calling_lane_id().or_else(calling_thread_id).context("This isn't called from a chat.")?;
    Ok(json!(nb_providers::still_running::stop(&chat, args["pid"].as_i64().map(|pid| pid as i32)).await?))
}

async fn list(base_url: &str, args: &Value) -> Result<Value> {
    let read = match opt_str(args, "action").as_deref() {
        None | Some("list") => None,
        Some("output") => Some(req_str(args, "id")?),
        // `action` used to name the command.
        Some(id) => Some(id.into()),
    };
    let project = resolve_project_id(base_url, args).await?;
    let asks = [("thread_id", calling_thread_id()), ("lane_id", calling_lane_id()), ("action", read)];
    let asks: Vec<String> = asks.into_iter().filter_map(|(key, value)| Some(format!("{key}={}", percent_encode(&value?)))).collect();
    let path = format!("/api/projects/{}/actions/for-agent?{}", percent_encode(&project), asks.join("&"));
    api_json_ok(base_url, Method::GET, &path, None).await
}

async fn run(base_url: &str, args: &Value) -> Result<Value> {
    let project = resolve_project_id(base_url, args).await?;
    let stop = match opt_str(args, "do").as_deref() {
        Some(how @ ("open_window" | "close_window")) => {
            let (current, path) = crate::nb_mcp_computer::desktop_path(base_url).await?;
            if current != project {
                bail!("A background window belongs to this thread's project.");
            }
            let action = req_str(args, "action")?;
            if how == "close_window" {
                return api_json_ok(base_url, Method::DELETE, &format!("{path}?session={}", percent_encode(&action)), None).await;
            }
            return api_json_ok(base_url, Method::POST, &path, Some(json!({ "action": action }))).await;
        }
        None | Some("start") => false,
        Some("stop") => true,
        Some(other) => bail!("Unknown action request: {other}"),
    };
    let wait = args["wait_secs"].as_u64().unwrap_or(60).min(600);
    let body = json!({
        "thread_id": calling_thread_id(), "lane_id": calling_lane_id(), "action": req_str(args, "action")?, "stop": stop, "wait_secs": wait,
    });
    // The person may be asked first, and a server gets some time to end.
    let limit = Duration::from_secs(wait + 640);
    api_json_ok_with_timeout(
        base_url,
        Method::POST,
        &format!("/api/projects/{}/actions/for-agent", percent_encode(&project)),
        Some(body),
        Some(limit),
    )
    .await
}
