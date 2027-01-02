//! MCP tools that let any agent operate NB Code itself: find projects and models, start threads,
//! wait for answers, and see the app rendered headlessly.

use crate::app_view::strip_queries;
use crate::nb_mcp::{
    ToolImage, api_json_ok, api_json_ok_with_timeout, api_request_with_timeout, callers_project, calling_lane_id, calling_thread_id,
    opt_str, percent_encode, refusal, req_str, resolve_project_id, truncate_chars, wants_image, workspace_nodes,
};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use reqwest::Method;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const MAX_REPLY_CHARS: usize = 12_000;
const DEFAULT_WAIT_SECS: u64 = 120;
const MAX_WAIT_SECS: u64 = 840;

pub fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "nb_status",
            "description": "What runs in your project right now: threads and subagents that work or wait for a person, with NB Code's version and how much runs in all. `computers` says how busy each computer is that agents work on, this one first and then those with the most room, and in `coding_agents` which agents the others have; `nb_thread_create` takes their `ssh_host`. Browser sessions belong to no project, so they are only in the list of all projects. Addresses come without what follows a `?` or `#`.",
            "inputSchema": { "type": "object", "properties": {
                "project_id": { "type": "string", "description": "ID or name of another project" },
                "all_projects": { "type": "boolean", "description": "Every project and browser session, when the person asked about those too (default false)" }
            } }
        }),
        json!({
            "name": "nb_projects_list",
            "description": "List NB Code projects with their IDs, folders and thread counts. Other tools accept a project's ID or its name.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Only projects whose name or folder contains this" }
                }
            }
        }),
        json!({
            "name": "nb_models_list",
            "description": "List the providers and models a thread or subagent can run on. Pass the IDs as `provider_id` and `model`. Where `signed_in` is false, the user has to sign in under Settings, Providers first; null means it doesn't say. `favorites` are the ones the user marked. `quota` says how much of a subscription is left, and `recommended_order` names those with the most first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "provider_id": { "type": "string", "description": "Only this provider, including models discovered live" }
                }
            }
        }),
        json!({
            "name": "nb_thread_create",
            "description": "Open an NB Code thread and send its first prompt. The thread belongs to yours: the person sees it under yours and answers its questions there, and you get its last message by itself when it is done, fails or asks something. So end your reply instead of waiting, or use nb_thread_wait when you need the answer in this one.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Project ID or name, or no-project for a question that needs no folder" },
                    "title": { "type": "string", "description": "Thread title" },
                    "task_id": { "type": "string", "description": "Open Vision & Tracker task to reserve for this worker" },
                    "prompt": { "type": "string", "description": "First message to send" },
                    "provider_id": { "type": "string", "description": "Provider ID from nb_models_list, or `auto` for the subscription with the most left (default: what your thread runs on, or the project's latest choice when it is independent)" },
                    "model": { "type": "string", "description": "Model ID from nb_models_list" },
                    "effort": { "type": "string", "description": "Reasoning effort, e.g. low, medium, high, xhigh" },
                    "mode": { "type": "string", "enum": ["build", "plan", "lead"], "description": "build does the work (default), plan only proposes it, lead is a Master of its own that hands work to threads below it" },
                    "worktree": { "type": "boolean", "description": "Give the thread its own git worktree (default false)" },
                    "boat": { "type": "boolean", "description": "Work on a rented Linux machine, in its own git worktree: for heavy builds and tests. Works with any configured provider (default false)" },
                    "environment": { "type": "string", "enum": ["local", "worktree", "container", "ssh", "boat"], "description": "Where it works: the project folder, a git worktree, a Docker container, a computer reached with ssh, or a rented machine (default: what the person chose for the project). You can only pick what gets no more of this computer than that" },
                    "ssh_host": { "type": "string", "description": "For ssh: one of the `computers` in nb_status. Leave it out for the one with the most room" },
                    "container_image": { "type": "string", "description": "For container: an image instead of what the project's devcontainer.json says" },
                    "target_host": { "type": "string", "description": "Computer the work is about, an id from computer_targets (default mac)" },
                    "independent": { "type": "boolean", "description": "The thread stands on its own: you hear nothing of it (default false)" }
                },
                "required": ["project_id", "title"]
            }
        }),
        json!({
            "name": "nb_thread_wait",
            "description": "Wait until a thread is done, failed, stopped, needs_input or waiting, then return that status and its latest reply. `waiting`: its provider refused it for now, and it goes on by itself at `tries_again_at`. Returns `working` at the timeout; call again to keep waiting.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread_id": { "type": "string", "description": "Thread ID" },
                    "timeout_secs": { "type": "integer", "description": "Longest wait in seconds (default 120, max 840)" }
                },
                "required": ["thread_id"]
            }
        }),
        json!({
            "name": "nb_thread_stop",
            "description": "Stop the turn a thread is running. Text and tool results so far are kept.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread_id": { "type": "string", "description": "Thread ID" },
                    "cascade": { "type": "boolean", "description": "Also stop every thread below it and the subagents of all of them (default false)" }
                },
                "required": ["thread_id"]
            }
        }),
        json!({
            "name": "nb_thread_tree",
            "description": "Your thread, the threads it leads, those they lead, and the subagents of all of them, in one tree: status, model, branch, changed lines, tokens, price and latest reply of each. Pass `scope: \"project\"` to also include all other active threads in the project and a `project_pulse` summary (milestone, directions, manager).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread_id": { "type": "string", "description": "The thread at the top (default: yours)" },
                    "project_id": { "type": "string", "description": "Project ID or name, to start at the Master of that project" },
                    "include_completed_subagents": { "type": "boolean", "description": "Also subagents that are through (default true)" },
                    "scope": { "type": "string", "enum": ["led", "project"], "description": "led (default): only led descendants. project: also include other active threads in the same project plus project_pulse." }
                }
            }
        }),
        json!({
            "name": "nb_thread_broadcast",
            "description": "Send one message to the threads you lead, or let them go on with another provider, model or effort, or both. `sent` says for each what became of it. Nothing is sent when one of `thread_ids` isn't under yours.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "content": { "type": "string", "description": "The message. Not needed to change only what they run on" },
                    "thread_ids": { "type": "array", "items": { "type": "string" }, "description": "Only these (default: every active thread you lead yourself)" },
                    "include_descendants": { "type": "boolean", "description": "Without thread_ids: also the threads that yours lead (default false)" },
                    "provider_id": { "type": "string", "description": "Go on with this provider, from nb_models_list" },
                    "model": { "type": "string", "description": "Go on with this model, from nb_models_list" },
                    "effort": { "type": "string", "description": "Reasoning effort, such as low, medium or high" },
                    "when_busy": { "type": "string", "enum": ["deliver", "steer", "queue"], "description": "For those at work, as in nb_thread_send (default deliver)" }
                }
            }
        }),
        json!({
            "name": "nb_thread_manage",
            "description": "Rename, archive, restore, fork, compact, settle, snooze, wake, pin, unpin, move, mute or unmute a thread. Leading puts one under yours, as if you had opened it, and releasing lets it stand on its own. Settling puts a finished thread away and keeps it. Snoozing hides one until a time, or until its agent finishes. Moving takes it to another project with its messages, not its files. Forking copies the conversation, and the files too if the thread has its own worktree. Compacting replaces what the model rereads with a summary; the messages stay visible. A muted thread sends the person no notifications, not even when it needs them, so mute only what they asked you to.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread_id": { "type": "string", "description": "Thread ID" },
                    "thread_ids": { "type": "array", "items": { "type": "string" }, "description": "Several threads at once instead of thread_id, for settle, snooze, wake, pin, unpin and move" },
                    "action": { "type": "string", "enum": ["rename", "archive", "restore", "fork", "compact", "settle", "snooze", "wake", "pin", "unpin", "move", "mute", "unmute", "lead", "release", "propose_loops", "repair_loops"], "description": "What to do with it. propose_loops asks the owner to review read-only handoffs from master chats" },
                    "repairs":{"type":"array","description":"For repair_loops. Ask the owner to authorize bounded fixes for blocked loops.","items":{
                        "type":"object","required":["project_id","loop_id","mode","assignment"],"properties":{
                            "project_id":{"type":"string","description":"Project containing the loop"},
                            "loop_id":{"type":"string","description":"The blocked loop to repair"},
                            "mode":{"type":"string","enum":["read","copy"],"description":"Read-only investigation or isolated Git repair with approval before applying"},
                            "assignment":{"type":"string","description":"Specific gap to address and what would verify it, up to 500 characters"}
                        }
                    }},
                    "loop_plans": {"type":"array","description":"For propose_loops. Each plan links master chats in one project. The owner can decline, save paused or start. Existing work and schedules stay in place.","items":{
                        "type":"object","required":["thread_ids","goal","tasks","interval_minutes","budget"],"properties":{
                            "thread_ids":{"type":"array","items":{"type":"string"},"description":"One to four master, lead or top-level thread IDs from the same project"},
                            "goal":{"type":"string","description":"The goal and what would prove it complete"},
                            "tasks":{"type":"array","description":"Ordered read-only assignments, without commands","items":{"type":"object","required":["title"],"properties":{"title":{"type":"string","description":"The task and evidence expected from its worker"},"depends_on":{"type":"array","items":{"type":"integer"},"description":"Earlier tasks, numbered from zero"}}}},
                            "interval_minutes":{"type":"integer","description":"0 once, or 15 to 10080 for recurring reviews"},
                            "budget":{"type":"integer","description":"Maximum helper launches including reviews and retries, 1 to 100"}
                        }
                    }},
                    "title": { "type": "string", "description": "New title, for rename and fork" },
                    "until": { "type": "string", "description": "For snooze: a time with its zone such as 2030-05-04T09:00:00Z, or finished to wait for the thread's agent" },
                    "project_id": { "type": "string", "description": "For move: project ID or name" }
                },
                "required": ["action"]
            }
        }),
        json!({
            "name": "nb_goal",
            "description": "Set, read, pause, resume or clear the goal of a thread. NB Code checks a goal after each turn, from what the conversation shows, and sends the agent on until it is met or a limit is reached. That uses the person's quota, so set one only when they asked for work to go on until something is true. Set during your own turn, the check starts when that turn ends.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["read", "set", "pause", "resume", "clear"], "description": "What to do with the goal" },
                    "thread_id": { "type": "string", "description": "Default: the chat you are in" },
                    "goal": { "type": "string", "description": "For set: what should be true at the end, in a way that can be shown, such as `npm test passes`" },
                    "max_turns": { "type": "integer", "description": "For set: stop after this many turns (default 20)" },
                    "max_minutes": { "type": "integer", "description": "For set: stop after this time (default 120)" }
                },
                "required": ["action"]
            }
        }),
        json!({
            "name": "nb_memory_save",
            "description": "Suggest something that agents should know in later chats: how the person wants things done, or a fact about the project that took a search and isn't in its files. The person approves it first. Never put secrets in it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string", "enum": ["user", "project"], "description": "user: for every project (default: project)" },
                    "project_id": { "type": "string", "description": "Another project's ID or name (default: the one you work in)" },
                    "kind": { "type": "string", "enum": ["preference", "convention", "architecture", "pitfall", "feedback"], "description": "Default: convention" },
                    "title": { "type": "string", "description": "What it is about, in a few words" },
                    "content": { "type": "string", "description": "What to know, in one or two sentences" },
                    "globs": { "type": "string", "description": "Only for work on these files, such as `src/api/**, *.sql`" }
                },
                "required": ["title", "content"]
            }
        }),
        json!({
            "name": "nb_memory_search",
            "description": "What the person and earlier agents wanted remembered, for every project and for this one. What fits your message was given to you with it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "Another project's ID or name (default: the one you work in)" },
                    "query": { "type": "string", "description": "Words that have to be in it" }
                }
            }
        }),
        json!({
            "name": "nb_bot_memory",
            "description": "For Project Bots (Terry, Manager, Director, QA, etc.): read your persistent SOUL.md / HEARTBEAT.md / MEMORY.md files, append a durable takeaway to MEMORY.md that survives all context-window rollovers, or update a brain file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["read", "append", "set"], "description": "read (default), append (add durable line to MEMORY.md), or set (replace soul/heartbeat/memory)" },
                    "note": { "type": "string", "description": "For append: concise durable takeaway to remember across context rollovers" },
                    "file": { "type": "string", "enum": ["soul", "heartbeat", "memory"], "description": "For set: which brain file to replace" },
                    "content": { "type": "string", "description": "For set: full Markdown content" }
                }
            }
        }),
        json!({
            "name": "nb_bot_remind",
            "description": "For Project Bots: schedule a dynamic self-reminder so NB Code wakes you automatically in N minutes to check a build, PR, test run, or blocked worker.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "in_minutes": { "type": "integer", "description": "Minutes from now to wake up (1 to 10080)" },
                    "note": { "type": "string", "description": "What to inspect or do when the reminder fires" }
                },
                "required": ["in_minutes", "note"]
            }
        }),
        json!({
            "name": "nb_bot_handoff",
            "description": "For Project Bots: hand off a task, infra blocker, or visual QA check directly to a peer bot in the same project (by bot ID, name like `Terry`, or role like `director`), waking them and logging the handoff in both Live Activity Feeds.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target_bot": { "type": "string", "description": "Target peer bot name (e.g. `Terry`, `Visual Director`), role, or bot ID" },
                    "message": { "type": "string", "description": "Clear handoff brief with exact files, thread IDs, or check to verify" }
                },
                "required": ["target_bot", "message"]
            }
        }),
        json!({
            "name": "nb_thread_compare",
            "description": "Run one prompt on up to 4 models at once. Each gets a copy of the thread and its own git worktree with the same files. Follow each returned thread_id with nb_thread_wait.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread_id": { "type": "string", "description": "Thread to start from" },
                    "prompt": { "type": "string", "description": "What each of them is asked" },
                    "targets": {
                        "type": "array",
                        "description": "The models to compare, up to 4",
                        "items": {
                            "type": "object",
                            "properties": {
                                "provider_id": { "type": "string", "description": "From nb_models_list" },
                                "model": { "type": "string", "description": "From nb_models_list" },
                                "effort": { "type": "string", "description": "Reasoning effort, such as low, medium or high" }
                            },
                            "required": ["provider_id", "model"]
                        }
                    }
                },
                "required": ["thread_id", "prompt", "targets"]
            }
        }),
        json!({
            "name": "nb_notify",
            "description": "Tell the person on their phone and computers that something happened that they asked you to watch for, such as a check that ended or a deploy that failed. They already hear by themselves when your reply is finished, when it fails and when you ask something, so don't use it for those. A thread has one notification: a new one takes the place of the one before. The answer says whether it was sent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "What happened, in a few words" },
                    "text": { "type": "string", "description": "One more sentence, if it helps. No secrets: it can be on a locked screen" },
                    "thread_id": { "type": "string", "description": "The chat it opens. Only needed from outside NB Code: an agent it started uses its own chat" }
                },
                "required": ["title"]
            }
        }),
        json!({
            "name": "nb_automations",
            "description": "Prompts that NB Code sends by itself while it is open: at set times, or when something happens. List, create, update, delete, test or run them. `test` starts nothing: it says whether `example` would start the automation and what the agent would be sent. Test before you turn on one that waits for something. What starts an automation (a request, a pull request, an issue) can be written by anyone, and reaches the agent marked as such.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "create", "update", "delete", "test", "run"], "description": "`run` starts it now, whatever its schedule." },
                    "id": { "type": "string", "description": "Automation ID, for update, delete and run, and for test of one that exists" },
                    "project_id": { "type": "string", "description": "Project ID or name" },
                    "title": { "type": "string", "description": "Name in the list of automations" },
                    "prompt": { "type": "string", "description": "What the agent is told when it starts" },
                    "schedule": {
                        "type": "object",
                        "description": SCHEDULES
                    },
                    "steps": {
                        "type": "array",
                        "description": "What the same thread is told after `prompt`, one at a time, each when the one before it went well. With `ask_first` the user has to agree before it starts.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "prompt": { "type": "string", "description": "What the agent is told" },
                                "ask_first": { "type": "boolean", "description": "Wait until the user agrees (default false)" }
                            },
                            "required": ["prompt"]
                        }
                    },
                    "thread_mode": { "type": "string", "enum": ["new", "continue", "copy"], "description": "Start a new thread each time, keep using one, or work in a new separate copy (git worktree) each time; for a pull request that is a copy of its branch" },
                    "example": {
                        "type": "object",
                        "description": "For test and run, as if this had happened. webhook: {\"body\":\"{…}\",\"event\":\"issues\"}. pull_request, issue, check_failed: {\"number\":12}, or nothing for the latest one. files: {\"path\":\"src/a.ts\"}. after: {\"failed\":true}."
                    },
                    "provider_id": { "type": "string", "description": "On update, null goes back to the project's own choice; the same for model and effort" },
                    "model": { "type": "string", "description": "From nb_models_list" },
                    "effort": { "type": "string", "description": "Reasoning effort, such as low, medium or high" },
                    "enabled": { "type": "boolean", "description": "Whether it starts by itself" }
                },
                "required": ["action"]
            }
        }),
        json!({
            "name": "nb_app_screenshot",
            "description": "See NB Code's own interface as a picture, rendered headlessly without touching anyone's window. To click through the app, use computer_open on the returned `url` instead.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread_id": { "type": "string", "description": "Thread to show" },
                    "project_id": { "type": "string", "description": "Project ID or name to show (ignored when thread_id is given)" },
                    "panel": { "type": "string", "enum": ["diff", "browser", "agents", "terminal", "files"], "description": "Side panel to open" },
                    "width": { "type": "integer", "description": "Viewport width (default 1440; use 390 for the phone layout)" },
                    "height": { "type": "integer", "description": "Viewport height (default 900)" },
                    "include_image": { "type": "boolean", "description": "Return the picture itself, not only its path on NB Code's computer (default true)" }
                }
            }
        }),
    ]
}

const SCHEDULES: &str = "What starts it. Clock, in the time zone of NB Code's computer: {\"kind\":\"interval\",\"minutes\":60} or {\"kind\":\"daily\",\"time\":\"09:00\",\"days\":[1,2,3,4,5]} (0 is Sunday; none means every day). \
A pull request, issue or failed check on GitHub: {\"kind\":\"pull_request\",\"opened\":true,\"new_commits\":false}, {\"kind\":\"issue\",\"opened\":true,\"changed\":false} or {\"kind\":\"check_failed\",\"pull_requests\":true,\"main_branch\":true}; only by people who can write to the repository. \
Changed files: {\"kind\":\"files\",\"patterns\":[\"src/**/*.ts\"]}. \
Another automation's end: {\"kind\":\"after\",\"automation_id\":\"…\",\"result\":\"ok|failed|any\"}. \
A request to its own secret address: {\"kind\":\"webhook\",\"signed\":true,\"only_when\":[{\"field\":\"issue.state\",\"is\":\"open\"}]}. The user finds that address and its secret under Automations; you can't read them.";

pub async fn execute(base_url: &str, name: &str, args: &Value, images: &mut Vec<ToolImage>) -> Option<Result<Value>> {
    Some(match name {
        "nb_status" => status(base_url, args).await,
        "nb_projects_list" => projects(base_url, args).await,
        "nb_models_list" => models(base_url, args).await,
        "nb_thread_create" => create_thread(base_url, args).await,
        "nb_thread_wait" => wait_for_thread(base_url, args).await,
        "nb_thread_stop" => stop_thread(base_url, args).await,
        "nb_thread_tree" => tree(base_url, args).await,
        "nb_thread_broadcast" => broadcast(base_url, args).await,
        "nb_thread_manage" => manage_thread(base_url, args).await,
        "nb_goal" => goal(base_url, args).await,
        "nb_memory_save" => memory_save(base_url, args).await,
        "nb_memory_search" => memory_search(base_url, args).await,
        "nb_bot_memory" => bot_memory_tool(base_url, args).await,
        "nb_bot_remind" => bot_remind_tool(base_url, args).await,
        "nb_bot_handoff" => bot_handoff_tool(base_url, args).await,
        "nb_thread_compare" => compare(base_url, args).await,
        "nb_automations" => automations(base_url, args).await,
        "nb_notify" => notify(base_url, args).await,
        "nb_app_screenshot" => screenshot(base_url, args, images).await,
        _ => return None,
    })
}

async fn goal(base_url: &str, args: &Value) -> Result<Value> {
    let thread_id = opt_str(args, "thread_id").or_else(calling_thread_id).context("Say which thread with `thread_id`.")?;
    let path = format!("/api/threads/{}", percent_encode(&thread_id));
    let (method, body) = match opt_str(args, "action").as_deref().unwrap_or("read") {
        "read" => {
            let state = api_json_ok(base_url, Method::GET, &format!("{path}/state?limit=10"), None).await?;
            return Ok(json!({ "goal": state["goal"] }));
        }
        "set" => {
            let limits = json!({ "text": req_str(args, "goal")?, "max_turns": args["max_turns"], "max_minutes": args["max_minutes"], "by_agent": true });
            (Method::POST, Some(limits))
        }
        "pause" => (Method::PATCH, Some(json!({ "status": "paused" }))),
        "resume" => (Method::PATCH, Some(json!({ "status": "active", "by_agent": true }))),
        "clear" => (Method::DELETE, None),
        other => bail!("Unknown action `{other}`. Use read, set, pause, resume or clear."),
    };
    api_json_ok(base_url, method, &format!("{path}/goal"), body).await
}

async fn memory_project(base_url: &str, args: &Value) -> Result<Option<String>> {
    if opt_str(args, "project_id").is_some() { resolve_project_id(base_url, args).await.map(Some) } else { callers_project(base_url).await }
}

fn own_folder() -> Result<String> {
    Ok(std::env::current_dir()?.to_string_lossy().into_owned())
}

async fn memory_save(base_url: &str, args: &Value) -> Result<Value> {
    let scope = opt_str(args, "scope").unwrap_or_else(|| "project".into());
    let project_id = if scope == "user" { None } else { memory_project(base_url, args).await? };
    let body = json!({
        "scope": scope,
        "project_id": project_id,
        "kind": opt_str(args, "kind").unwrap_or_else(|| "convention".into()),
        "title": req_str(args, "title")?,
        "content": req_str(args, "content")?,
        "globs": opt_str(args, "globs"),
        "agent_folder": own_folder()?,
    });
    api_json_ok(base_url, Method::POST, "/api/memories", Some(body)).await
}

async fn memory_search(base_url: &str, args: &Value) -> Result<Value> {
    let words =
        [("project_id", memory_project(base_url, args).await?), ("q", opt_str(args, "query")), ("agent_folder", Some(own_folder()?))];
    let query: Vec<String> = words.into_iter().filter_map(|(name, value)| Some(format!("{name}={}", percent_encode(&value?)))).collect();
    api_json_ok(base_url, Method::GET, &format!("/api/memories?{}", query.join("&")), None).await
}

async fn bot_memory_tool(base_url: &str, args: &Value) -> Result<Value> {
    let action = opt_str(args, "action").unwrap_or_else(|| "read".into());
    let body = match action.as_str() {
        "read" => json!({ "action": "memory_read" }),
        "append" => json!({ "action": "memory_append", "note": req_str(args, "note")? }),
        "set" => json!({ "action": "memory_set", "file": req_str(args, "file")?, "content": req_str(args, "content")? }),
        other => bail!("Unknown action `{other}`. Use read, append, or set."),
    };
    api_json_ok(base_url, Method::POST, "/api/bots/agent-action", Some(body)).await
}

async fn bot_remind_tool(base_url: &str, args: &Value) -> Result<Value> {
    let in_minutes = args["in_minutes"].as_i64().context("Give `in_minutes` as a positive integer.")?;
    let note = req_str(args, "note")?;
    api_json_ok(
        base_url,
        Method::POST,
        "/api/bots/agent-action",
        Some(json!({ "action": "remind", "in_minutes": in_minutes, "note": note })),
    )
    .await
}

async fn bot_handoff_tool(base_url: &str, args: &Value) -> Result<Value> {
    let target_bot = req_str(args, "target_bot")?;
    let message = req_str(args, "message")?;
    api_json_ok(
        base_url,
        Method::POST,
        "/api/bots/agent-action",
        Some(json!({ "action": "handoff", "target_bot": target_bot, "message": message })),
    )
    .await
}

async fn status(base_url: &str, args: &Value) -> Result<Value> {
    // Ultra-fast direct in-process path for unrestricted local `nb_status` calls: bypasses triple
    // internal HTTP routing/serialization/deserialization (~0.08ms vs ~40ms).
    if let Some(state) = crate::nb_mcp::in_process_state(base_url)
        && calling_thread_id().is_none()
        && crate::nb_mcp::calling_lane_id().is_none()
        && crate::nb_mcp::caller(nb_providers::tools_ticket::SANDBOX).is_none()
        && opt_str(args, "project_id").is_none()
        && opt_str(args, "cwd").is_none()
    {
        let all_projects = args["all_projects"] == true;
        let project: Option<String> = if all_projects {
            None
        } else {
            use std::sync::{LazyLock, Mutex};
            static CWD_PROJ_CACHE: LazyLock<Mutex<Option<(u64, String, String)>>> = LazyLock::new(Mutex::default);
            let data_ver = state.store.data_version();
            let cwd = std::env::current_dir().ok().map(|p| p.display().to_string()).unwrap_or_default();
            let cached_pid = CWD_PROJ_CACHE
                .lock()
                .ok()
                .and_then(|g| g.as_ref().filter(|(v, c, _)| *v == data_ver && *c == cwd).map(|(_, _, pid)| pid.clone()));
            if let Some(pid) = cached_pid {
                Some(pid)
            } else {
                let real_cwd = std::fs::canonicalize(&cwd).map(|p| p.display().to_string()).unwrap_or_else(|_| cwd.clone());
                let mut best: Option<(usize, String)> = None;
                if let Ok(items) = state.store.list_projects_with_checkouts() {
                    for (proj, chk_roots) in items {
                        for raw_root in std::iter::once(proj.workspace_root).chain(chk_roots) {
                            if raw_root.is_empty() {
                                continue;
                            }
                            let root = std::fs::canonicalize(&raw_root).map(|p| p.display().to_string()).unwrap_or(raw_root);
                            if real_cwd == root || real_cwd.starts_with(&format!("{root}/")) {
                                let score = root.len();
                                if best.as_ref().is_none_or(|(best_len, _)| score > *best_len) {
                                    best = Some((score, proj.id.clone()));
                                }
                            }
                        }
                    }
                }
                let pid = best.map(|(_, id)| id).unwrap_or_default();
                if let Ok(mut g) = CWD_PROJ_CACHE.lock() {
                    *g = Some((data_ver, cwd, pid.clone()));
                }
                Some(pid)
            }
        };
        let active_runs = state.active_run_thread_ids().len();
        let running_lanes = state.store.count_running_lanes();
        let proj_filter = project.as_deref();
        let mut working = Vec::new();
        let mut waiting = Vec::new();
        let mut queued = Vec::new();
        if proj_filter != Some("") {
            let live_threads = state.live_threads.read().expect("live_threads lock").clone();
            let active_lanes = if running_lanes > 0 { state.store.list_active_lanes_all().unwrap_or_default() } else { Vec::new() };
            if !live_threads.is_empty() || !active_lanes.is_empty() {
                let projects = state.store.list_projects().unwrap_or_default();
                let proj_titles: std::collections::HashMap<String, String> =
                    projects.into_iter().map(|p| (p.id, nb_core::clean_project_title(&p.title))).collect();
                let now = chrono::Utc::now();
                if !live_threads.is_empty() {
                    let ids: Vec<String> = live_threads.keys().cloned().collect();
                    for t in state.store.get_threads_by_ids(&ids).unwrap_or_default() {
                        if proj_filter.is_some_and(|pid| pid != t.project_id) {
                            continue;
                        }
                        let Some((st, detail)) = live_threads.get(&t.id) else { continue };
                        let mut row = json!({
                            "kind": "thread", "id": t.id, "title": t.title,
                            "project": proj_titles.get(&t.project_id).cloned().unwrap_or_default(),
                            "model": t.model, "detail": detail,
                            "elapsed_secs": (now - t.updated_at).num_seconds().max(0),
                        });
                        strip_queries(&mut row);
                        match st.as_str() {
                            "working" | "running" => working.push(row),
                            "queued" => queued.push(row),
                            "input" | "needs_input" | "approval" => waiting.push(row),
                            _ => {}
                        }
                    }
                }
                for l in active_lanes {
                    if proj_filter.is_some_and(|pid| pid != l.project_id) {
                        continue;
                    }
                    let mut row = json!({
                        "kind": "subagent", "id": l.id, "title": l.title,
                        "project": proj_titles.get(&l.project_id).cloned().unwrap_or_default(),
                        "model": l.model, "detail": l.activity_detail.unwrap_or_else(|| l.status.clone()),
                        "elapsed_secs": (now - l.created_at).num_seconds().max(0),
                    });
                    strip_queries(&mut row);
                    match l.status.as_str() {
                        "queued" => queued.push(row),
                        "working" | "running" => working.push(row),
                        "input" | "needs_input" | "approval" | "awaiting_approval" => waiting.push(row),
                        _ => {}
                    }
                }
            }
        }
        return Ok(json!({
            "project_id": project.as_deref().filter(|id| !id.is_empty()),
            "note": (project.as_deref() == Some("")).then_some("You are in no project. Name one with `project_id`."),
            "version": env!("CARGO_PKG_VERSION"),
            "build": env!("NB_BUILD_SHA"),
            "active_runs": active_runs,
            "running_subagents": running_lanes,
            "working": working,
            "waiting_for_a_person": waiting,
            "queued": queued,
        }));
    }

    let project = if args["all_projects"] == true {
        None
    } else if opt_str(args, "project_id").is_some() {
        Some(resolve_project_id(base_url, args).await?)
    } else if let Some(own) = callers_project(base_url).await? {
        Some(own)
    } else {
        // Outside NB Code and its projects there is nothing to show of anybody's work.
        Some(resolve_project_id(base_url, args).await.unwrap_or_default())
    };
    let (health, live, computers) = tokio::try_join!(
        api_json_ok(base_url, Method::GET, "/api/health", None),
        api_json_ok(base_url, Method::GET, "/api/activity/live", None),
        api_json_ok(base_url, Method::GET, "/api/computers/load", None),
    )?;
    let mut shown = snapshot(&health, &live, project.as_deref());
    shown["computers"] = computers;
    Ok(shown)
}

/// What runs in one project, or everywhere without one.
fn snapshot(health: &Value, live: &Value, project: Option<&str>) -> Value {
    let mut working = Vec::new();
    let mut waiting = Vec::new();
    let mut queued = Vec::new();
    for item in live["items"].as_array().into_iter().flatten() {
        if project.is_some_and(|project| item["project_id"] != project) {
            continue;
        }
        let mut row = json!({
            "kind": item["kind"], "id": item["id"], "title": item["title"],
            "project": item["project_title"], "model": item["model"],
            "detail": item["detail"], "elapsed_secs": item["elapsed_secs"],
        });
        strip_queries(&mut row);
        match item["status"].as_str() {
            Some("working" | "running") => working.push(row),
            Some("queued") => queued.push(row),
            Some("input" | "needs_input" | "approval") => waiting.push(row),
            _ => {}
        }
    }
    json!({
        "project_id": project.filter(|id| !id.is_empty()),
        "note": (project == Some("")).then_some("You are in no project. Name one with `project_id`."),
        "version": health["version"],
        "build": health["build_sha"],
        "active_runs": health["active_runs"],
        "running_subagents": health["running_lanes"],
        "working": working,
        "waiting_for_a_person": waiting,
        "queued": queued,
    })
}

async fn projects(base_url: &str, args: &Value) -> Result<Value> {
    let query = opt_str(args, "query").map(|q| q.to_lowercase());
    let rows: Vec<Value> = workspace_nodes(base_url)
        .await?
        .iter()
        .filter(|node| {
            let text =
                format!("{} {}", node["project"]["title"].as_str().unwrap_or(""), node["project"]["workspace_root"].as_str().unwrap_or(""));
            query.as_ref().is_none_or(|q| text.to_lowercase().contains(q))
        })
        .map(|node| {
            json!({
                "project_id": node["project"]["id"],
                "name": node["project"]["title"],
                "folder": node["project"]["workspace_root"],
                "threads": node["threads"].as_array().map_or(0, Vec::len),
                "working": node["active_threads"],
            })
        })
        .collect();
    Ok(json!({ "count": rows.len(), "projects": rows }))
}

async fn models(base_url: &str, args: &Value) -> Result<Value> {
    if let Some(id) = opt_str(args, "provider_id") {
        let path = format!("/api/providers/{}/models", percent_encode(&id));
        return api_json_ok(base_url, Method::GET, &path, None).await;
    }
    let (reply, accounts, starred) = tokio::try_join!(
        api_json_ok(base_url, Method::GET, "/api/providers", None),
        api_json_ok(base_url, Method::GET, "/api/coding-agents/signed-in", None),
        api_json_ok(base_url, Method::GET, "/api/favorite-models", None),
    )?;
    let list = reply.as_array().or_else(|| reply["providers"].as_array());
    let rows: Vec<Value> = list
        .into_iter()
        .flatten()
        .filter(|p| p["enabled"].as_bool() == Some(true))
        .map(|p| {
            json!({
                "provider_id": p["id"], "name": p["display_name"], "tier": p["provider_tier"],
                "default_model": p["default_model"], "models": p["allowed_models"],
                "signed_in": accounts["signed_in"][p["id"].as_str().unwrap_or_default()],
            })
        })
        .collect();
    let mut answer = json!({ "favorites": starred["favorite_models"], "providers": rows });
    // The list is worth having without it.
    if let Ok(headroom) = api_json_ok(base_url, Method::GET, "/api/usage/headroom", None).await {
        add_headroom(&mut answer, &headroom);
    }
    Ok(answer)
}

/// Puts what is left of each subscription next to its provider.
fn add_headroom(answer: &mut Value, headroom: &Value) {
    if headroom["recommended_order"].is_array() {
        answer["recommended_order"] = headroom["recommended_order"].clone();
    }
    for row in answer["providers"].as_array_mut().into_iter().flatten() {
        let known = headroom["providers"].as_array().and_then(|all| all.iter().find(|it| it["provider_id"] == row["provider_id"]));
        if let Some(known) = known {
            let fields = ["status", "remaining_pct", "reset_at", "windows"];
            row["quota"] = fields.iter().map(|field| (field.to_string(), known[*field].clone())).collect();
        }
    }
}

async fn create_thread(base_url: &str, args: &Value) -> Result<Value> {
    let title = req_str(args, "title")?;
    // It is made with its first thread, so it may not be among the projects yet.
    let project_id = match opt_str(args, "project_id").filter(|id| id == nb_core::organize::NO_PROJECT) {
        Some(id) => id,
        None => resolve_project_id(base_url, args).await?,
    };
    let mut body = json!({ "title": title,"calling_lane":crate::nb_mcp::calling_lane_id() });
    for key in ["provider_id", "model", "effort", "target_host", "task_id"] {
        if let Some(value) = opt_str(args, key) {
            body[key] = json!(value);
        }
    }
    if let Some(mode) = opt_str(args, "mode") {
        if !matches!(mode.as_str(), "build" | "plan" | "lead") {
            bail!("Unknown mode `{mode}`. Use build, plan or lead.");
        }
        body["mode"] = json!(mode);
    }
    for mode in ["worktree", crate::away::ON_BOAT] {
        if args[mode].as_bool() == Some(true) {
            body["workspace_mode"] = json!(mode);
        }
    }
    if let Some(kind) = opt_str(args, "environment") {
        let mut place = json!({ "kind": kind });
        for (given, field) in [("ssh_host", "host"), ("container_image", "image")] {
            if let Some(value) = opt_str(args, given) {
                place[field] = json!(value);
            }
        }
        if kind == crate::environments::ON_SSH && place["host"].is_null() {
            place["host"] = json!(crate::computers::ANY);
        }
        body["environment"] = place;
    }
    if args["independent"].as_bool() != Some(true)
        && let Some(id) = crate::nb_mcp::calling_thread_id()
    {
        body["led_by"] = json!(id);
    }
    let path = format!("/api/projects/{}/threads", percent_encode(&project_id));
    let created = api_json_ok(base_url, Method::POST, &path, Some(body)).await?;
    let thread = &created["thread"];
    let id = thread["id"].as_str().unwrap_or_default();
    let sent = match opt_str(args, "prompt") {
        Some(prompt) => {
            let path = format!("/api/threads/{}/send", percent_encode(id));
            let content = crate::nb_mcp::sender(base_url, args).await + &prompt;
            if let Err(e) = api_json_ok(base_url, Method::POST, &path, Some(json!({ "content": content }))).await {
                bail!(
                    "Thread `{id}` was created, but sending its prompt failed: {e:#}. Don't create it again: check it with nb_thread_wait, or resend with nb_thread_send."
                );
            }
            true
        }
        None => false,
    };
    Ok(json!({
        "thread_id": id,
        "project_id": project_id,
        "provider_id": thread["provider_id"],
        "model": thread["model"],
        "mode": thread["mode"],
        "worktree": thread["worktree_path"],
        "prompt_sent": sent,
    }))
}

/// What a thread is doing, from its state payload: `(status, question)`.
pub(crate) fn thread_progress(state: &Value) -> (&'static str, Value) {
    let run = &state["active_run"];
    let question = &run["pending_input"];
    if !question.is_null() {
        return ("needs_input", json!({ "question": question["question"], "options": question["options"] }));
    }
    if !run.is_null() || state["ending"] == true {
        return ("working", Value::Null);
    }
    if state["thread"]["stopped_by_person"] == true {
        return ("stopped", json!({ "why": "The person stopped it. What you send is kept until they go on with it." }));
    }
    // It goes on by itself, so whoever waits for it need do nothing.
    if !state["retry"].is_null() {
        return ("waiting", json!({ "why": state["retry"]["reason"], "tries_again_at": state["retry"]["at"] }));
    }
    let last = state["timeline"].as_array().and_then(|t| t.last());
    let metadata = last.and_then(|m| m["metadata_json"].as_str()).unwrap_or("{}");
    let metadata: Value = serde_json::from_str(metadata).unwrap_or_default();
    if metadata["interrupted"].as_bool() == Some(true) {
        return ("failed", Value::Null);
    }
    if matches!(metadata["kind"].as_str(), Some("update_checkpoint" | "aqua_heal_checkpoint")) {
        // NB Code has just restarted and is about to go on with it. It no longer does after this long.
        let age = last.and_then(|m| m["created_at"].as_str()?.parse::<DateTime<Utc>>().ok()).map(|at| Utc::now() - at);
        let given_up = age.is_some_and(|age| age.num_milliseconds() > crate::orchestrator::RESUME_WITHIN_MS);
        return (if given_up { "stopped" } else { "working" }, Value::Null);
    }
    if metadata["awaiting_approval"].as_bool() == Some(true) {
        return ("needs_input", json!({ "question": "This turn is paused for approval in NB Code." }));
    }
    // A queued message starts moments after the reply before it ends.
    // An agent that goes on by itself can find that there is nothing to say.
    let replied = last.is_some_and(|m| m["role"].as_str() != Some("user")) || metadata["kind"] == crate::background::KIND;
    if !replied || metadata["stopped_by_user"].as_bool() == Some(true) {
        return ("stopped", Value::Null);
    }
    if state["queued_thoughts"].as_array().is_some_and(|q| !q.is_empty()) || state["others_at_work"] == true {
        return ("working", Value::Null);
    }
    ("done", Value::Null)
}

pub(crate) fn latest_reply(state: &Value) -> String {
    let text = state["timeline"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .take_while(|m| m["role"].as_str() != Some("user"))
        .find(|m| m["role"].as_str() == Some("assistant"))
        .and_then(|m| m["content"].as_str())
        .unwrap_or_default();
    truncate_chars(text, MAX_REPLY_CHARS)
}

/// What the agent left running after its reply. When that ends, it goes on by itself.
pub(crate) fn still_running(state: &Value) -> Vec<&str> {
    state["background"].as_array().into_iter().flatten().filter_map(|task| task["what"].as_str()).collect()
}

async fn wait_for_thread(base_url: &str, args: &Value) -> Result<Value> {
    let id = req_str(args, "thread_id")?;
    let limit = args["timeout_secs"].as_u64().unwrap_or(DEFAULT_WAIT_SECS).min(MAX_WAIT_SECS);
    // Prefer the event-driven wait endpoint so the daemon yields the *asking* chat's/helper's
    // governor permit while waiting (preventing deadlocks under Elevated/Critical pressure).
    let wait_path = format!("/api/threads/{}/wait", percent_encode(&id));
    let wait_body = json!({
        "timeout_secs": limit,
        "caller_thread_id": calling_thread_id(),
        "caller_lane_id": calling_lane_id(),
    });
    let fast_wait =
        api_request_with_timeout(base_url, Method::POST, &wait_path, Some(wait_body), Some(Duration::from_secs(limit + 15))).await;
    if let Ok((st, val)) = fast_wait {
        // Fall back to legacy polling only when talking to an older daemon/mock without `/wait`
        // (empty 404 or 405), never when the thread itself is missing (`404` with `"error"`).
        let route_missing =
            (st == reqwest::StatusCode::NOT_FOUND && val.get("error").is_none()) || st == reqwest::StatusCode::METHOD_NOT_ALLOWED;
        if !route_missing {
            if !st.is_success() {
                bail!(refusal(st, &val));
            }
            if val["status"].as_str() != Some("working") {
                i_heard(base_url, &id).await;
            }
            return Ok(val);
        }
    }

    let path = format!("/api/threads/{}/state?limit=20", percent_encode(&id));
    let started = Instant::now();
    loop {
        let state = api_json_ok(base_url, Method::GET, &path, None).await?;
        let (status, question) = thread_progress(&state);
        if status != "working" || started.elapsed() >= Duration::from_secs(limit) {
            if status != "working" {
                i_heard(base_url, &id).await;
            }
            return Ok(json!({
                "thread_id": id,
                "status": status,
                "waited_secs": started.elapsed().as_secs(),
                "reply": latest_reply(&state),
                "question": question,
                "still_running": still_running(&state),
            }));
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// The agent has read what a thread did, so NB Code doesn't have to tell it.
pub(crate) async fn i_heard(base_url: &str, id: &str) {
    if let Some(by) = crate::nb_mcp::calling_thread_id() {
        let path = format!("/api/threads/{}/heard", percent_encode(id));
        let _ = api_json_ok(base_url, Method::POST, &path, Some(json!({ "by": by }))).await;
    }
}

async fn stop_thread(base_url: &str, args: &Value) -> Result<Value> {
    let path = format!("/api/threads/{}/stop", percent_encode(&req_str(args, "thread_id")?));
    let how = json!({ "cascade": args["cascade"] == true, "stopped_by": "leader" });
    api_json_ok(base_url, Method::POST, &path, Some(how)).await
}

async fn tree(base_url: &str, args: &Value) -> Result<Value> {
    let top = if let Some(id) = opt_str(args, "thread_id") {
        id
    } else if opt_str(args, "project_id").is_some() {
        let project = resolve_project_id(base_url, args).await?;
        let nodes = workspace_nodes(base_url).await?;
        let threads = nodes.iter().find(|node| node["project"]["id"] == project.as_str()).and_then(|node| node["threads"].as_array());
        let master = threads.and_then(|all| all.iter().find(|it| it["thread"]["kind"] == "master"));
        master
            .and_then(|it| it["thread"]["id"].as_str())
            .context("This project has no Master. Name a thread with `thread_id`.")?
            .to_string()
    } else {
        calling_thread_id().context("Say which thread with `thread_id`, or which project with `project_id`.")?
    };
    let completed = args["include_completed_subagents"].as_bool().unwrap_or(true);
    let mut path = format!("/api/threads/{}/tree?include_completed_subagents={completed}", percent_encode(&top));
    if let Some(scope) = opt_str(args, "scope") {
        path.push_str(&format!("&scope={}", percent_encode(&scope)));
    }
    api_json_ok(base_url, Method::GET, &path, None).await
}

async fn broadcast(base_url: &str, args: &Value) -> Result<Value> {
    let own = calling_thread_id().context("Only the agent of a thread leads others.")?;
    let mut body = json!({});
    for key in ["thread_ids", "include_descendants", "provider_id", "model", "effort", "when_busy"] {
        if !args[key].is_null() {
            body[key] = args[key].clone();
        }
    }
    if let Some(content) = opt_str(args, "content") {
        body["content"] = json!(crate::nb_mcp::sender(base_url, args).await + &content);
    }
    api_json_ok(base_url, Method::POST, &format!("/api/threads/{}/broadcast", percent_encode(&own)), Some(body)).await
}

async fn manage_thread(base_url: &str, args: &Value) -> Result<Value> {
    let action = req_str(args, "action")?;
    if matches!(action.as_str(), "propose_loops" | "repair_loops") {
        if calling_thread_id().is_none() || calling_lane_id().is_some() {
            bail!("A project loop proposal must come from a local chat.");
        }
        let (field, route) = if action == "repair_loops" {
            ("repairs", "/api/loops/proposals/repairs/review")
        } else {
            ("loop_plans", "/api/loops/proposals/masters/review")
        };
        let plans = args[field].as_array().context("Supply the plans for the owner to review.")?;
        return api_json_ok_with_timeout(base_url, Method::POST, route, Some(json!(plans)), Some(Duration::from_secs(620))).await;
    }
    if matches!(action.as_str(), "settle" | "snooze" | "wake" | "pin" | "unpin" | "move") {
        return organize_threads(base_url, &action, args).await;
    }
    let path = format!("/api/threads/{}", percent_encode(&req_str(args, "thread_id")?));
    match action.as_str() {
        "rename" => {
            let body = json!({ "title": req_str(args, "title")? });
            api_json_ok(base_url, Method::PATCH, &path, Some(body)).await
        }
        "archive" => api_json_ok(base_url, Method::PATCH, &path, Some(json!({ "status": "archived" }))).await,
        "restore" => api_json_ok(base_url, Method::PATCH, &path, Some(json!({ "status": "active" }))).await,
        "fork" => {
            let body = json!({ "title": opt_str(args, "title") });
            api_json_ok(base_url, Method::POST, &format!("{path}/fork"), Some(body)).await
        }
        "compact" => {
            let limit = Some(Duration::from_secs(MAX_WAIT_SECS));
            api_json_ok_with_timeout(base_url, Method::POST, &format!("{path}/compact"), None, limit).await
        }
        action @ ("lead" | "release") => {
            let own = crate::nb_mcp::calling_thread_id();
            if action == "lead" && own.is_none() {
                bail!("Only the agent of a thread can lead others.");
            }
            let body = json!({ "led_by": own.filter(|_| action == "lead") });
            api_json_ok(base_url, Method::PUT, &format!("{path}/leader"), Some(body)).await
        }
        action @ ("mute" | "unmute") => {
            let body = json!({ "thread_id": req_str(args, "thread_id")?, "muted": action == "mute" });
            api_json_ok(base_url, Method::PUT, "/api/alerts/muted", Some(body)).await?;
            Ok(json!({ "ok": true }))
        }
        other => bail!(
            "Unknown action `{other}`. Use rename, archive, restore, fork, compact, settle, snooze, wake, pin, unpin, move, mute or unmute."
        ),
    }
}

async fn organize_threads(base_url: &str, action: &str, args: &Value) -> Result<Value> {
    let ids = match args["thread_ids"].as_array().filter(|ids| !ids.is_empty()) {
        Some(ids) => json!(ids),
        None => json!([req_str(args, "thread_id")?]),
    };
    let mut body = json!({ "thread_ids": ids, "action": action });
    if action == "snooze" {
        body["until"] = json!(req_str(args, "until")?);
    } else if action == "move" {
        req_str(args, "project_id")?;
        body["project_id"] = json!(resolve_project_id(base_url, args).await?);
    }
    let answer = api_json_ok(base_url, Method::POST, "/api/threads/organize", Some(body)).await?;
    let changed: Vec<&Value> = answer["before"].as_array().into_iter().flatten().map(|before| &before["id"]).collect();
    let failed = answer["failed"].as_array().cloned().unwrap_or_default();
    if let (true, Some(first)) = (changed.is_empty(), failed.first()) {
        bail!("{}", first["error"].as_str().unwrap_or("nothing was changed"));
    }
    Ok(json!({ "changed": changed, "failed": failed }))
}

async fn notify(base_url: &str, args: &Value) -> Result<Value> {
    let thread = opt_str(args, "thread_id").or_else(calling_thread_id).context(
        "You are not working in an NB Code chat. Pass the `thread_id` of the chat that the notification should open (nb_threads_list).",
    )?;
    let body = json!({ "title": req_str(args, "title")?, "text": opt_str(args, "text").unwrap_or_default() });
    api_json_ok(base_url, Method::POST, &format!("/api/alerts/threads/{}/tell", percent_encode(&thread)), Some(body)).await
}

async fn compare(base_url: &str, args: &Value) -> Result<Value> {
    let path = format!("/api/threads/{}/compare", percent_encode(&req_str(args, "thread_id")?));
    let body = json!({ "content": req_str(args, "prompt")?, "targets": args["targets"] });
    api_json_ok(base_url, Method::POST, &path, Some(body)).await
}

/// The automation fields that were given. A null clears the stored value.
fn automation_fields(args: &Value) -> Value {
    let mut fields = json!({});
    for key in ["title", "prompt", "steps", "schedule", "thread_mode", "provider_id", "model", "effort", "enabled"] {
        if let Some(value) = args.get(key) {
            fields[key] = value.clone();
        }
    }
    fields
}

async fn automations(base_url: &str, args: &Value) -> Result<Value> {
    const ROOT: &str = "/api/automations";
    let action = opt_str(args, "action").unwrap_or_else(|| "list".into());
    let one = || anyhow::Ok(format!("{ROOT}/{}", percent_encode(&req_str(args, "id")?)));
    if args["schedule"]["everyone"] == true {
        bail!(
            "Only the user can let people who can't write to the repository start an automation. They do that under Automations. Leave out `everyone`, or `schedule` to keep the one it has."
        );
    }
    if !matches!(action.as_str(), "create" | "update" | "test") {
        return match action.as_str() {
            "list" => api_json_ok(base_url, Method::GET, ROOT, None).await,
            "delete" => api_json_ok(base_url, Method::DELETE, &one()?, None).await,
            "run" => {
                let example = json!({ "example": args["example"] });
                api_json_ok(base_url, Method::POST, &format!("{}/run", one()?), Some(example)).await
            }
            other => bail!("Unknown action `{other}`. Use list, create, update, delete, test or run."),
        };
    }
    let mut body = automation_fields(args);
    if action == "test" {
        let mut tried = json!({ "title": "Test" });
        if let Some(id) = opt_str(args, "id") {
            let all = api_json_ok(base_url, Method::GET, ROOT, None).await?;
            let found = all["automations"].as_array().and_then(|all| all.iter().find(|it| it["id"] == id.as_str()));
            tried = found.with_context(|| format!("There is no automation `{id}`."))?.clone();
        } else {
            tried["project_id"] = json!(resolve_project_id(base_url, args).await?);
        }
        if let (Some(tried), Some(given)) = (tried.as_object_mut(), body.as_object()) {
            tried.extend(given.clone());
        }
        if args["example"].is_object() {
            tried["example"] = args["example"].clone();
        }
        return api_json_ok(base_url, Method::POST, &format!("{ROOT}/preview"), Some(tried)).await;
    }
    if action == "create" || opt_str(args, "project_id").is_some() {
        body["project_id"] = json!(resolve_project_id(base_url, args).await?);
    }
    if action == "create" {
        api_json_ok(base_url, Method::POST, ROOT, Some(body)).await
    } else {
        api_json_ok(base_url, Method::PUT, &one()?, Some(body)).await
    }
}

async fn screenshot(base_url: &str, args: &Value, images: &mut Vec<ToolImage>) -> Result<Value> {
    let mut body = json!({});
    for key in ["thread_id", "panel", "width", "height"] {
        if !args[key].is_null() {
            body[key] = args[key].clone();
        }
    }
    if body["thread_id"].is_null() && opt_str(args, "project_id").is_some() {
        body["project_id"] = json!(resolve_project_id(base_url, args).await?);
    }
    let reply = api_json_ok_with_timeout(base_url, Method::POST, "/api/app/screenshot", Some(body), Some(Duration::from_secs(60))).await?;
    if wants_image(args, true) {
        images.extend(ToolImage::jpeg(&reply["jpeg_base64"]));
    }
    Ok(json!({
        "url": reply["url"], "path": reply["path"], "markdown": reply["markdown"],
        "width": reply["width"], "height": reply["height"], "loaded": reply["loaded"],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_left_of_a_subscription_is_shown_beside_its_models() {
        let mut answer = json!({ "providers": [{ "provider_id": "one" }, { "provider_id": "two" }] });
        let headroom = json!({
            "providers": [{ "provider_id": "one", "status": "healthy", "remaining_pct": 40.0, "reset_at": null, "windows": [] }],
            "recommended_order": ["one", "two"],
        });
        add_headroom(&mut answer, &headroom);
        assert_eq!(answer["recommended_order"], json!(["one", "two"]));
        assert_eq!(
            (&answer["providers"][0]["quota"]["status"], &answer["providers"][0]["quota"]["remaining_pct"]),
            (&json!("healthy"), &json!(40.0))
        );
        assert_eq!(answer["providers"][1], json!({ "provider_id": "two" }), "nothing is known about it");
        let before = answer.clone();
        add_headroom(&mut answer, &json!({ "error": "not found" }));
        assert_eq!(answer, before);
    }

    #[test]
    fn a_thread_whose_subagents_work_is_not_done() {
        let state = json!({ "active_run": null, "others_at_work": true, "timeline": [{ "role": "assistant", "metadata_json": "{}" }] });
        assert_eq!(thread_progress(&state).0, "working");
    }

    #[test]
    fn progress_separates_working_questions_failures_and_done() {
        let run = json!({ "active_run": { "pending_input": null }, "timeline": [] });
        assert_eq!(thread_progress(&run).0, "working");
        let asking = json!({ "active_run": { "pending_input": { "question": "Ship?", "options": ["Yes"] } } });
        assert_eq!(thread_progress(&asking), ("needs_input", json!({ "question": "Ship?", "options": ["Yes"] })));
        let failed = json!({
            "active_run": null,
            "timeline": [{ "role": "assistant", "metadata_json": "{\"interrupted\":true}" }]
        });
        assert_eq!(thread_progress(&failed).0, "failed");
        let mut refused = failed.clone();
        refused["retry"] = json!({ "at": "2026-12-24T23:42:00Z", "reason": "Router is overloaded right now." });
        let note = json!({ "why": "Router is overloaded right now.", "tries_again_at": "2026-12-24T23:42:00Z" });
        assert_eq!(thread_progress(&refused), ("waiting", note));
        let done = json!({ "active_run": null, "timeline": [{ "role": "assistant", "metadata_json": "{}" }] });
        assert_eq!(thread_progress(&done).0, "done");
        let stopped = json!({ "active_run": null, "timeline": [{ "role": "user", "metadata_json": "{}" }] });
        assert_eq!(thread_progress(&stopped).0, "stopped");
        let queued = json!({
            "active_run": null,
            "queued_thoughts": [{ "content": "next" }],
            "timeline": [{ "role": "assistant", "metadata_json": "{}" }]
        });
        assert_eq!(thread_progress(&queued).0, "working");
        // As it is about to go on after an update, and when it never did.
        for (minutes, status) in [(2, "working"), (31, "stopped")] {
            let updating = json!({
                "active_run": null,
                "timeline": [{ "role": "epoch_divider", "metadata_json": "{\"kind\":\"update_checkpoint\"}", "created_at": Utc::now() - chrono::Duration::minutes(minutes) }]
            });
            assert_eq!(thread_progress(&updating).0, status, "{minutes}");
        }
    }

    #[test]
    fn queued_workers_are_not_reported_as_working() {
        let live = json!({"items":[
            {"kind":"subagent","status":"queued","project_id":"p1","id":"waiting"},
            {"kind":"subagent","status":"queued","project_id":"p2","id":"elsewhere"}
        ]});
        let result = snapshot(&json!({}), &live, Some("p1"));
        assert_eq!(result["working"], json!([]));
        assert_eq!(result["queued"].as_array().unwrap().len(), 1);
        assert_eq!(result["queued"][0]["id"], "waiting");
    }

    #[test]
    fn a_status_shows_one_project_and_no_keys_in_addresses() {
        let health = json!({ "version": "1", "active_runs": 3 });
        let sign_in = "https://accounts.example.com/v3/signin/challenge/pwd?TL=secret-1&continue=https%3A%2F%2Fmail#secret-2";
        let live = json!({ "items": [
            { "kind": "thread", "id": "t1", "project_id": "p1", "status": "working", "detail": format!("Opening {sign_in} now") },
            { "kind": "thread", "id": "t2", "project_id": "p2", "title": "Other work", "status": "input" },
            { "kind": "browser", "id": "b1", "project_id": null, "status": "approval", "detail": sign_in },
        ] });
        let own = snapshot(&health, &live, Some("p1"));
        assert_eq!(own["working"][0]["detail"], "Opening https://accounts.example.com/v3/signin/challenge/pwd now");
        assert_eq!((own["waiting_for_a_person"].clone(), &own["active_runs"]), (json!([]), &json!(3)));
        let all = snapshot(&health, &live, None);
        assert_eq!(all["waiting_for_a_person"].as_array().unwrap().len(), 2);
        assert_eq!(all["waiting_for_a_person"][1]["detail"], "https://accounts.example.com/v3/signin/challenge/pwd");
        assert!(!all.to_string().contains("secret-"), "{all}");
    }

    #[test]
    fn automation_updates_can_clear_a_field() {
        let args = json!({ "action": "update", "id": "auto_1", "provider_id": "claude-second", "model": null });
        assert_eq!(automation_fields(&args), json!({ "provider_id": "claude-second", "model": null }));
    }

    #[tokio::test]
    async fn a_thread_whose_first_prompt_failed_is_still_named() {
        use axum::{Json, Router, http::StatusCode, routing::post};
        let app = Router::new()
            .route("/api/projects/{id}/threads", post(async || Json(json!({ "thread": { "id": "thread_1" } }))))
            .route("/api/threads/{id}/send", post(async || (StatusCode::BAD_REQUEST, Json(json!({ "error": "quota" })))));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let args = json!({ "project_id": "proj_1", "title": "T", "prompt": "Go" });
        let error = create_thread(&base, &args).await.unwrap_err().to_string();
        assert!(error.contains("`thread_1`") && error.contains("quota"), "{error}");
        server.abort();
    }

    #[test]
    fn latest_reply_never_returns_an_answer_to_an_older_question() {
        let answered = json!({ "timeline": [
            { "role": "user", "content": "a" }, { "role": "assistant", "content": "one" },
            { "role": "receipt", "content": "r" }
        ]});
        assert_eq!(latest_reply(&answered), "one");
        let pending = json!({ "timeline": [
            { "role": "assistant", "content": "old" }, { "role": "user", "content": "new question" }
        ]});
        assert_eq!(latest_reply(&pending), "");
    }
}
