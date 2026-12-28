//! MCP tools about NB Code as a whole: what was used, whether everything works, and which keys do what.

use crate::nb_mcp::{api_json_ok, opt_str, percent_encode, req_str, resolve_project_id};
use anyhow::{Result, bail};
use nb_core::Capability;
use reqwest::Method;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "nb_usage",
            "description": "What agents used: replies, tokens in (with the part from the cache), tokens out, working time and price, in total and for the threads, projects, agents and models that used the most. `price_usd` is what the work costs at the makers' API prices; only `paid_usd` was really charged to a key, the rest ran on a subscription or this computer. `unpriced_tokens` have no known price and are missing in it. `subscriptions` has one row for every provider: a `plan` with the limits of each account, a prepaid `balance`, rented `hours`, or the `local` computers. Its `status` is `ok`, `stale` (old figures, see `observed_at` and `error`), `exhausted`, `signed_out`, `not_reported` or `error`. Also gives the user's spending limits.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "days": { "type": "integer", "description": "The last so many days, today included (default 7)" },
                    "project_id": { "type": "string", "description": "Only this project, by ID or name" },
                    "thread_id": { "type": "string", "description": "Only this thread and its subagents" },
                    "provider_id": { "type": "string", "description": "Only this agent, by an ID from nb_models_list" },
                    "model": { "type": "string", "description": "Only this model" }
                }
            }
        }),
        json!({
            "name": "nb_health",
            "description": "Whether NB Code and what it needs work: the app, saved chats, disk space, Git, each agent and its sign-in, the browser, Tailscale and updates. Problems come with what to do. Also the crashes and errors of NB Code itself that it recorded. Takes a few seconds, because every agent is asked.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "nb_shortcuts",
            "description": "NB Code's keyboard shortcuts. List every command with its keys, or change them when the user asks for it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "change", "reset", "reset_all"], "description": "reset gives one command its standard keys back" },
                    "id": { "type": "string", "description": "Command ID from the list, for change and reset" },
                    "keys": { "type": "string", "description": "For change, such as \"mod+shift+k\" or \"f6\". mod is ⌘ on a Mac and Ctrl elsewhere. Empty for no keys" },
                    "take": { "type": "boolean", "description": "Take the keys from the command that has them now (default false: you are told which one it is)" }
                },
                "required": ["action"]
            }
        }),
    ]
}

pub async fn execute(base_url: &str, name: &str, args: &Value) -> Option<Result<Value>> {
    Some(match name {
        "nb_usage" => usage(base_url, args).await,
        "nb_health" => Ok(json!(crate::health::doctor(base_url).await.0)),
        "nb_shortcuts" => shortcuts(base_url, args).await,
        _ => return None,
    })
}

/// Refuses what the person has turned off for a project. Otherwise the tool itself asks them, where they want to be asked.
pub async fn check_capability(base_url: &str, capability: Capability, project_id: &str) -> Result<()> {
    let path = format!("/api/projects/{}/capabilities", percent_encode(project_id));
    let allowed: BTreeMap<Capability, bool> = serde_json::from_value(api_json_ok(base_url, Method::GET, &path, None).await?)?;
    if allowed.get(&capability) == Some(&false) {
        bail!(capability.refusal());
    }
    Ok(())
}

async fn usage(base_url: &str, args: &Value) -> Result<Value> {
    let mut query = format!("days={}", args["days"].as_u64().unwrap_or(7));
    if args["project_id"].is_string() {
        query += &format!("&project_id={}", percent_encode(&resolve_project_id(base_url, args).await?));
    }
    for key in ["thread_id", "provider_id", "model"] {
        if let Some(value) = opt_str(args, key) {
            query += &format!("&{key}={}", percent_encode(&value));
        }
    }
    let path = format!("/api/usage?{query}");
    let (report, mut plans) =
        tokio::try_join!(api_json_ok(base_url, Method::GET, &path, None), api_json_ok(base_url, Method::GET, "/api/usage/plans", None),)?;
    unname(&mut plans["plans"]);
    let most = |key: &str| report[key].as_array().into_iter().flatten().take(10).cloned().collect::<Vec<_>>();
    Ok(json!({
        "from": report["from"], "to": report["to"], "total": report["total"],
        "threads": most("threads"), "projects": most("projects"), "agents": most("agents"), "models": most("models"),
        "subscriptions": plans["plans"], "subscriptions_error": plans["error"], "spending_limits": report["limits"], "charged_today_usd": report["spent_today_usd"],
    }))
}

/// An agent sees how much each account of a hub has left, not whose it is. The numbers follow the names, so an
/// account keeps its own while the order changes with what is left.
fn unname(plans: &mut Value) {
    for plan in plans.as_array_mut().into_iter().flatten() {
        let accounts = plan["subscriptions"].as_array().into_iter().flatten();
        let mut names: Vec<String> = accounts.filter_map(|account| account["name"].as_str().map(String::from)).collect();
        names.sort();
        let number = |name: &str| format!("Subscription {}", names.iter().position(|other| other == name).map_or(0, |at| at + 1));
        // What went wrong may quote the address of an account. The longest first, so that none is left in part.
        let mut addresses: Vec<&String> = names.iter().filter(|name| name.contains('@')).collect();
        addresses.sort_by_key(|address| std::cmp::Reverse(address.len()));
        let scrub = |text: Option<&mut Value>| {
            let Some(text) = text else { return };
            let Some(mut said) = text.as_str().map(String::from) else { return };
            for address in &addresses {
                said = said.replace(address.as_str(), &number(address));
            }
            *text = json!(said);
        };
        scrub(plan.get_mut("error"));
        for account in plan.get_mut("subscriptions").and_then(Value::as_array_mut).into_iter().flatten() {
            scrub(account.get_mut("error"));
            scrub(account.get_mut("disabled_reason"));
            if let Some(name) = account["name"].as_str() {
                account["name"] = json!(number(name));
            }
        }
    }
}

async fn shortcuts(base_url: &str, args: &Value) -> Result<Value> {
    let action = opt_str(args, "action").unwrap_or_else(|| "list".into());
    let answer = match action.as_str() {
        "list" => api_json_ok(base_url, Method::GET, "/api/shortcuts", None).await?,
        "reset_all" => api_json_ok(base_url, Method::DELETE, "/api/shortcuts", None).await?,
        "change" | "reset" => {
            let path = format!("/api/shortcuts/{}", percent_encode(&req_str(args, "id")?));
            let keys = match (action.as_str(), args["keys"].as_str()) {
                ("reset", _) => Value::Null,
                (_, Some(keys)) => json!(keys),
                _ => bail!("`keys` is missing. Pass an empty text for no keys, or use the action reset"),
            };
            api_json_ok(base_url, Method::PUT, &path, Some(json!({ "keys": keys, "take": args["take"] == true }))).await?
        }
        other => bail!("There is no action `{other}`. Use list, change, reset or reset_all"),
    };
    Ok(json!({ "commands": answer["commands"], "problems": answer["problems"] }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_keep_their_numbers_and_lose_their_names() {
        let account = |name: &str| json!({ "name": name, "error": format!("{name} is signed out") });
        let shown = |names: [&str; 2]| {
            let mut plans = json!([{ "id": "hub", "subscriptions": names.map(account) }, { "id": "compute-hours", "subscriptions": [] }]);
            unname(&mut plans);
            plans
        };
        let plans = shown(["zoe@example.com", "amy@example.com"]);
        assert!(!plans.to_string().contains("example.com"), "{plans}");
        assert_eq!(plans[0]["subscriptions"][0], json!({ "name": "Subscription 2", "error": "Subscription 2 is signed out" }));
        // The other one has the most left now.
        assert_eq!(shown(["amy@example.com", "zoe@example.com"])[0]["subscriptions"][0]["name"], "Subscription 1");
    }

    #[tokio::test]
    async fn what_is_off_for_a_project_is_refused() {
        use axum::{Json, Router, extract::Path, routing::get};
        let answer = async |Path(id): Path<String>| Json(json!({ "computer": id != "careful", "sign_in": true }));
        let app = Router::new().route("/api/projects/{id}/capabilities", get(answer));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        assert!(check_capability(&base, Capability::Computer, "other").await.is_ok());
        assert!(check_capability(&base, Capability::SignIn, "careful").await.is_ok());
        let refused = check_capability(&base, Capability::Computer, "careful").await.unwrap_err().to_string();
        assert!(refused.contains("mouse and keyboard") && refused.contains("Go on without it"), "{refused}");
        server.abort();
    }
}
