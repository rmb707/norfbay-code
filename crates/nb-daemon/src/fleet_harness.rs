use nb_core::inside;
use reqwest::Client;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::process::Command;

fn shared_fleet_client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        Client::builder()
            .tcp_nodelay(true)
            .pool_idle_timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap_or_default()
    })
}

fn shared_workflow_client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        Client::builder()
            .tcp_nodelay(true)
            .pool_idle_timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(180))
            .build()
            .unwrap_or_default()
    })
}

pub use nb_core::fleet_proxy_origin;

/// Fetches the unified Control Plane snapshot (`local` + `remote` Confidential+ZDR + `subscription`)
/// from `:4100/fleet/control-plane`, returning a clean offline payload if unreachable.
pub async fn fleet_control_plane() -> Value {
    let Some(origin) = fleet_proxy_origin() else {
        return json!({ "ok": false, "configured": false });
    };
    let url = format!("{origin}/fleet/control-plane");
    match shared_fleet_client().get(&url).timeout(Duration::from_secs(4)).send().await {
        Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
            Ok(mut v) => {
                let tiers = v.get_mut("tiers").and_then(Value::as_object_mut);
                for target in tiers.into_iter().flat_map(|t| t.values_mut()).filter_map(Value::as_array_mut).flatten() {
                    if let Some(name) = target["id"].as_str().and_then(|id| nb_core::fleet().model_names.get(id)) {
                        target["name"] = json!(name);
                    }
                }
                v
            }
            Err(e) => json!({ "ok": false, "offline": true, "error": format!("Invalid JSON: {e}") }),
        },
        Ok(resp) => json!({
            "ok": false,
            "offline": false,
            "status": resp.status().as_u16(),
            "error": format!("control-plane HTTP {}", resp.status().as_u16()),
        }),
        Err(e) => json!({
            "ok": false,
            "offline": true,
            "error": format!("The model router can't be reached at {origin}: {e}"),
        }),
    }
}

/// Applies quota/routing controls to one fleet target through the warm
/// `POST :4100/fleet/control/target` (live in the running router and persisted
/// to `fleet.json` by fleet-harness itself). Accepts only the control fields;
/// anything else in the body is dropped here, never forwarded.
pub async fn fleet_control_target(body: &Value) -> Value {
    let Some(origin) = fleet_proxy_origin() else {
        return json!({ "ok": false, "configured": false, "error": "No model router is set up" });
    };
    let Some(id) = body.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
        return json!({ "ok": false, "error": "Provide the target id to control." });
    };
    let mut patch = json!({ "id": id });
    for key in ["enabled", "priority", "slots", "minRemainingPercent", "effortLevels", "usagePool"] {
        if let Some(value) = body.get(key) {
            patch[key] = value.clone();
        }
    }
    let url = format!("{origin}/fleet/control/target");
    match shared_fleet_client().post(&url).timeout(Duration::from_secs(10)).json(&patch).send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            match resp.json::<Value>().await {
                Ok(mut v) => {
                    if v.get("ok").and_then(Value::as_bool) != Some(true) && status >= 400 {
                        v["ok"] = json!(false);
                        v["status"] = json!(status);
                        if let Some(why) = v["error"]["message"].as_str().map(String::from) {
                            v["error"] = json!(why);
                        }
                    }
                    v
                }
                Err(e) => json!({ "ok": false, "status": status, "error": format!("Invalid JSON: {e}") }),
            }
        }
        Err(e) => json!({ "ok": false, "offline": true, "error": format!("The model router can't be reached at {origin}: {e}") }),
    }
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(path)
}

/// Discovers optional local `fleet-harness` source/CLI path without hardcoded private machine paths.
pub fn discover_fleet_harness_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("NB_FLEET_HARNESS_DIR")?);
    dir.join("src/cli.ts").is_file().then_some(dir)
}

fn discover_fleet_cli() -> Option<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let local_bin = PathBuf::from(home).join(".local/bin/fleet-harness");
    if local_bin.is_file() {
        return Some(local_bin);
    }
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let p = dir.join("fleet-harness");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

async fn get_json(url: String) -> Option<Value> {
    let resp = shared_fleet_client().get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().await.ok()
}

/// Native live inspection of `fleet-harness` via warm HTTP/1.1 keep-alive RPCs
/// (`GET /health`, `/fleet/stats`, `/fleet/workflows`, `/fleet/receipts?limit=20`),
/// falling back cleanly to `~/.config/fleet-harness/fleet.json` only if `:4100` is offline.
pub async fn fleet_harness_status() -> Value {
    let Some(origin) = fleet_proxy_origin() else {
        return json!({ "available": false, "targets": [], "workflows": [], "recent_receipts": [] });
    };
    let cfg_path = expand_tilde("~/.config/fleet-harness/fleet.json");
    let repo_dir = discover_fleet_harness_dir();

    let (health, stats, wf_res, rec_res) = tokio::join!(
        get_json(format!("{origin}/health")),
        get_json(format!("{origin}/fleet/stats")),
        get_json(format!("{origin}/fleet/workflows")),
        get_json(format!("{origin}/fleet/receipts?limit=20")),
    );

    let proxy_alive = health.as_ref().and_then(|h| h.get("ok").and_then(|v| v.as_bool())).unwrap_or(false);

    let cfg: Option<Value> =
        if !proxy_alive { std::fs::read_to_string(&cfg_path).ok().and_then(|s| serde_json::from_str(&s).ok()) } else { None };

    // Targets enriched live from `/health` (includes inFlight, externalBusy, ewmaLatencyMs, audio, vision)
    let targets: Vec<Value> = if let Some(arr) = health.as_ref().and_then(|h| h.get("targets").and_then(|v| v.as_array())) {
        arr.iter()
            .map(|t| {
                let st = t.get("state");
                json!({
                    "id": t.get("id"),
                    "kind": t.get("kind"),
                    "model": t.get("model"),
                    "priority": t.get("priority"),
                    "slots": t.get("slots"),
                    "maxInputTokens": t.get("maxInputTokens"),
                    "vision": t.get("vision"),
                    "audio": t.get("audio"),
                    "aliases": t.get("aliases"),
                    "inFlight": st.and_then(|s| s.get("inFlight")),
                    "externalBusy": st.and_then(|s| s.get("externalBusy")),
                    "ewmaLatencyMs": st.and_then(|s| s.get("ewmaLatencyMs")),
                    "unhealthy": st.and_then(|s| s.get("unhealthy")),
                })
            })
            .collect()
    } else {
        cfg.as_ref()
            .and_then(|c| c.get("targets").and_then(|v| v.as_array()))
            .map(|arr| {
                arr.iter()
                    .map(|t| {
                        json!({
                            "id": t.get("id"),
                            "kind": t.get("kind"),
                            "model": t.get("model"),
                            "priority": t.get("priority"),
                            "slots": t.get("slots"),
                            "maxInputTokens": t.get("maxInputTokens"),
                            "vision": t.get("vision"),
                            "audio": t.get("audio"),
                            "aliases": t.get("aliases"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };

    let workflows: Vec<Value> = if let Some(arr) = wf_res.as_ref().and_then(|w| w.get("workflows").and_then(|v| v.as_array())) {
        arr.clone()
    } else {
        let mut fallback = Vec::new();
        if let Some(dir) = &repo_dir
            && let Ok(entries) = std::fs::read_dir(dir.join("workflows"))
        {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("json")
                    && let Ok(txt) = std::fs::read_to_string(&p)
                    && let Ok(v) = serde_json::from_str::<Value>(&txt)
                {
                    fallback.push(json!({
                        "file": p.file_name().and_then(|s| s.to_str()).unwrap_or(""),
                        "name": v.get("name").and_then(|x| x.as_str()).unwrap_or(""),
                        "description": v.get("description").and_then(|x| x.as_str()).unwrap_or(""),
                        "steps": v.get("steps").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0),
                    }));
                }
            }
        }
        fallback.sort_by(|a, b| a["file"].as_str().cmp(&b["file"].as_str()));
        fallback
    };

    let recent_receipts: Vec<Value> = if let Some(arr) = rec_res.as_ref().and_then(|r| r.get("receipts").and_then(|v| v.as_array())) {
        arr.clone()
    } else {
        let receipts_path = expand_tilde("~/.local/share/fleet-harness/receipts.jsonl");
        std::fs::read_to_string(&receipts_path)
            .ok()
            .map(|raw| {
                raw.lines().rev().filter(|l| !l.trim().is_empty()).take(20).filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect()
            })
            .unwrap_or_default()
    };

    json!({
        "available": proxy_alive || repo_dir.is_some() || discover_fleet_cli().is_some(),
        "version": health.as_ref().and_then(|h| h.get("version")).cloned(),
        "routing_strategy": health.as_ref().and_then(|h| h.get("routingStrategy")).cloned(),
        "uptime_ms": health.as_ref().and_then(|h| h.get("uptimeMs")).cloned(),
        "repo_dir": repo_dir.map(|p| p.display().to_string()),
        "config_path": cfg_path.display().to_string(),
        "config_found": proxy_alive || cfg.is_some() || cfg_path.is_file(),
        "proxy_alive": proxy_alive,
        "proxy_url": format!("{origin}/v1"),
        "targets": targets,
        "stats": stats,
        "workflows": workflows,
        "recent_receipts": recent_receipts,
    })
}

/// Runs a shareable `fleet-harness` workflow via warm `POST /fleet/workflow` (~1ms dry-run,
/// zero cold Node subprocess spawn, shared slot leases & Keychain custody), falling back to
/// CLI only when `:4100` is offline.
pub async fn run_fleet_workflow(
    workflow_file: &str,
    workspace_root: &Path,
    task_input: Option<&str>,
    dry_run: bool,
) -> anyhow::Result<Value> {
    let safe_name =
        Path::new(workflow_file).file_name().and_then(|s| s.to_str()).ok_or_else(|| anyhow::anyhow!("invalid workflow filename"))?;

    let origin = fleet_proxy_origin().ok_or_else(|| anyhow::anyhow!("No model router is set up"))?;
    let mut vars = serde_json::Map::new();
    if let Some(t) = task_input
        && !t.trim().is_empty()
    {
        vars.insert("task".into(), json!(t.trim()));
        vars.insert("topic".into(), json!(t.trim()));
    }

    // 1. Warm HTTP fast-path (34.9x faster than cold CLI)
    let rpc_body = json!({
        "file": safe_name,
        "dryRun": dry_run,
        "vars": vars,
        "cwd": workspace_root.display().to_string(),
    });
    if let Ok(resp) = shared_workflow_client().post(format!("{origin}/fleet/workflow")).json(&rpc_body).send().await {
        let status_ok = resp.status().is_success();
        let val: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        let pretty = serde_json::to_string_pretty(&val).unwrap_or_default();
        return Ok(json!({
            "ok": status_ok && val.get("error").is_none(),
            "exit_code": if status_ok { 0 } else { 1 },
            "transport": "warm_rpc",
            "wall_ms": val.get("wallMs"),
            "workflow": safe_name,
            "dry_run": dry_run,
            "result": val,
            "stdout": nb_core::beginning(&pretty, 12_000).0,
            "stderr": val.get("error").and_then(|e| e.as_str()).unwrap_or(""),
        }));
    }

    // 2. Fallback to CLI binary or repo `src/cli.ts` when proxy is offline
    let mut cmd = if let Some(cli_bin) = discover_fleet_cli() {
        let mut c = Command::new(cli_bin);
        c.arg("workflow").arg(safe_name);
        c
    } else {
        let repo = discover_fleet_harness_dir().ok_or_else(|| anyhow::anyhow!("fleet-harness daemon (:4100) and CLI unavailable"))?;
        let wf_path = repo.join("workflows").join(safe_name);
        if !wf_path.is_file() {
            anyhow::bail!("workflow not found: {}", wf_path.display());
        }
        let mut c = Command::new("node");
        c.arg(repo.join("src/cli.ts")).arg("workflow").arg(&wf_path);
        c
    };

    if dry_run {
        cmd.arg("--dry-run");
    }
    if let Some(t) = task_input
        && !t.trim().is_empty()
    {
        cmd.arg("--var").arg(format!("task={}", t.trim()));
    }
    cmd.current_dir(workspace_root);

    let out = tokio::time::timeout(Duration::from_secs(120), cmd.output()).await??;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    Ok(json!({
        "ok": out.status.success(),
        "exit_code": out.status.code(),
        "transport": "cli_fallback",
        "workflow": safe_name,
        "dry_run": dry_run,
        "stdout": nb_core::beginning(&stdout, 12_000).0,
        "stderr": nb_core::beginning(&stderr, 4_000).0,
    }))
}

/// Fetches the live catalog from warm `GET /fleet/catalog` (`~1ms`) on `fleet-harness :4100`,
/// exposing `modes` (including `persistent-orchestrator`) and `frontierOptions`.
pub async fn fleet_catalog_4100() -> Option<Value> {
    let origin = fleet_proxy_origin()?;
    let resp = shared_fleet_client().get(format!("{origin}/fleet/catalog")).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().await.ok()
}

/// Calls warm `POST /fleet/orchestrate-plan` (`~1ms`) on `fleet-harness :4100` to pick the
/// canonical best healthy Frontier orchestrator from what each subscription has left,
/// honoring the user's explicit `preferredPool` / `preferredModel` when selected.
pub async fn orchestrate_plan_4100(
    available_providers: &[String],
    task: Option<&str>,
    preferred_pool: Option<&str>,
    preferred_model: Option<&str>,
) -> Option<Value> {
    let origin = fleet_proxy_origin()?;
    let mut body = json!({
        "availableProviders": available_providers,
        "task": task.unwrap_or("orchestrate workspace goal"),
    });
    if let Some(pool) = preferred_pool.map(str::trim).filter(|s| !s.is_empty() && *s != "auto") {
        body["preferredPool"] = json!(pool);
    }
    if let Some(m) = preferred_model.map(str::trim).filter(|s| !s.is_empty() && *s != "auto") {
        body["preferredModel"] = json!(m);
    }
    let resp = shared_fleet_client().post(format!("{origin}/fleet/orchestrate-plan")).json(&body).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().await.ok()
}

/// Calls warm `POST /fleet/orchestrate-plan` with `mode: "persistent-orchestrator"`
/// (∞ Local Cluster × TrustedRouter, no subscriptions).
pub async fn orchestrate_persistent_plan_4100(task: Option<&str>) -> Option<Value> {
    let origin = fleet_proxy_origin()?;
    let body = json!({
        "mode": "persistent-orchestrator",
        "task": task.unwrap_or("persistent autonomous goal"),
    });
    let resp = shared_fleet_client().post(format!("{origin}/fleet/orchestrate-plan")).json(&body).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().await.ok()
}

/// Calls warm `POST /fleet/critic` on `fleet-harness :4100` for an unbiased cross-node L3 diff review.
pub async fn run_fleet_critic_4100(diff: &str, goal: &str) -> Option<Value> {
    if diff.trim().is_empty() {
        return None;
    }
    let origin = fleet_proxy_origin()?;
    let body = json!({
        "unifiedDiff": nb_core::redact_text(diff).chars().take(18_000).collect::<String>(),
        "task": goal.chars().take(600).collect::<String>(),
    });
    let resp =
        shared_fleet_client().post(format!("{origin}/fleet/critic")).timeout(Duration::from_secs(20)).json(&body).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().await.ok()
}

/// Drafts a concise GitHub PR title + markdown body using warm local-fast (`:4100/v1/chat/completions`, $0).
pub async fn draft_pr_with_local_llm(diff: &str, branch: &str, base_branch: &str) -> Option<(String, String)> {
    if diff.trim().is_empty() {
        return None;
    }
    let origin = fleet_proxy_origin()?;
    let clipped: String = nb_core::redact_text(diff).chars().take(12_000).collect();
    let body = json!({
        "model": "local-fast",
        "temperature": 0.2,
        "max_tokens": 512,
        "messages": [
            {
                "role": "system",
                "content": "You draft crisp GitHub Pull Request titles and markdown summaries. Reply ONLY with valid JSON: {\"title\": \"...\", \"body\": \"...\"}"
            },
            {
                "role": "user",
                "content": format!("Branch `{branch}` -> `{base_branch}`.\nDiff:\n```diff\n{clipped}\n```")
            }
        ]
    });
    let resp = shared_fleet_client()
        .post(format!("{origin}/v1/chat/completions"))
        .timeout(Duration::from_secs(18))
        .json(&body)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val = resp.json::<Value>().await.ok()?;
    let raw = val
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|s| s.as_str())?
        .trim();
    let json_slice = if let (Some(s), Some(e)) = (raw.find('{'), raw.rfind('}')) { &raw[s..=e] } else { raw };
    let parsed: Value = serde_json::from_str(json_slice).ok()?;
    let title = parsed.get("title")?.as_str()?.trim().to_string();
    let pr_body = parsed.get("body")?.as_str()?.trim().to_string();
    if title.is_empty() {
        return None;
    }
    Some((title, pr_body))
}

/// Asks the router's small local model one question. It costs nothing.
pub async fn ask_local_fast(instructions: &str, question: &str) -> anyhow::Result<String> {
    let origin = fleet_proxy_origin().ok_or_else(|| anyhow::anyhow!("No model router is set up"))?;
    let body = json!({
        "model": "local-fast",
        "temperature": 0.25,
        "max_tokens": 160,
        "messages": [{ "role": "system", "content": instructions }, { "role": "user", "content": question }],
    });
    let resp = shared_fleet_client()
        .post(format!("{origin}/v1/chat/completions"))
        .timeout(Duration::from_secs(12))
        .json(&body)
        .send()
        .await?
        .error_for_status()?;
    let answer: Value = resp.json().await?;
    Ok(answer["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string())
}

fn builtin_commands_fallback() -> Vec<Value> {
    vec![
        json!({ "name": "btw", "description": "Ask a quick side question in a parallel subagent without interrupting the active turn.", "hint": "<side question>", "category": "harness", "readOnly": true }),
        json!({ "name": "spawn", "description": "Give an agent a task while the chat goes on: one you name, or the builder.", "hint": "[agent] <task>", "category": "agents" }),
        json!({ "name": "agents", "description": "See your agents, what they are doing, and make new ones.", "hint": "", "category": "agents" }),
        json!({ "name": "mcp", "description": "See your connectors, switch them on and off, and sign in to them.", "hint": "", "category": "harness" }),
        json!({ "name": "clear", "description": "Clear conversation history and start a fresh Epoch cleanly.", "hint": "", "category": "session" }),
        json!({ "name": "compact", "description": "Compact conversation history while preserving active decisions.", "hint": "[optional focus]", "category": "session" }),
        json!({ "name": "plan", "description": "Enter read-only Plan Mode: design a step-by-step plan before editing.", "hint": "<task to plan>", "category": "mode", "readOnly": true }),
        json!({ "name": "goal", "description": "Keep working until this is true. Checked after every turn.", "hint": "<what should be true>", "category": "workflow" }),
        json!({ "name": "grill-me", "description": "Interactive design interview to resolve ambiguities before building.", "hint": "<idea>", "category": "workflow", "readOnly": true }),
        json!({ "name": "swarm", "description": "Coordinate parallel multi-worker execution across independent slices.", "hint": "<work breakdown>", "category": "workflow" }),
        json!({ "name": "compare", "description": "Give one job to up to four models, side by side, and keep the best.", "hint": "<job>", "category": "workflow" }),
        json!({ "name": "refine", "description": "Continual Harness /refine: distill lessons or manage snapshots.", "hint": "[snapshots | rollback <id>]", "category": "harness" }),
        json!({ "name": "remember", "description": "Tell agents something for all later chats. It stays in this project, or starts with [user] for every project.", "hint": "<what to remember>", "category": "harness" }),
        json!({ "name": "skills", "description": "See your skills, switch them on and off, and add new ones.", "hint": "", "category": "harness" }),
    ]
}

/// A catalog from the fleet doesn't know the commands that this app does itself.
fn with_own_commands(mut catalog: Value) -> Value {
    if let Some(commands) = catalog["commands"].as_array_mut() {
        let missing = |own: &Value| !commands.iter().any(|known| known["name"] == own["name"]);
        let is_own = |command: &Value| ["btw", "spawn", "agents", "mcp", "compare", "remember"].iter().any(|own| command["name"] == *own);
        let own: Vec<Value> = builtin_commands_fallback().into_iter().filter(|command| is_own(command) && missing(command)).collect();
        commands.splice(0..0, own);
    }
    catalog
}

/// Whether `/name` means something already: a command of the app, or a prompt or skill the person has.
pub fn is_command(name: &str, cwd: Option<&str>) -> bool {
    let is_it = |other: &str| other.eq_ignore_ascii_case(name);
    builtin_commands_fallback().iter().any(|command| command["name"].as_str().is_some_and(is_it))
        || custom_commands(cwd).iter().any(|command| is_it(&command.name))
        || skill_roots(cwd).iter().any(|(_, root)| inside::is_file(&root.join(name).join("SKILL.md")))
}

fn is_apart(cwd: Option<&str>) -> bool {
    cwd.is_some_and(|dir| nb_core::outside::is_apart(Path::new(dir)))
}

/// The folders with skills, and whose they are.
fn skill_roots(cwd: Option<&str>) -> Vec<(&'static str, PathBuf)> {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()));
    let project = cwd.filter(|dir| !dir.trim().is_empty()).map(PathBuf::from);
    let of_project = project.iter().flat_map(|dir| [".agents/skills", ".claude/skills"].map(|at| ("project", dir.join(at))));
    let of_person = [".agents/skills", ".claude/skills", ".codex/skills", ".gemini/config/skills"].map(|at| ("user", home.join(at)));
    of_project.chain(of_person).collect()
}

fn scan_skills_local_fallback(cwd: Option<&str>, query: Option<&str>) -> Value {
    let q = query.unwrap_or("").trim().to_lowercase();
    let mut seen = std::collections::HashSet::<String>::new();
    let mut skills = Vec::new();
    for (source, root) in skill_roots(cwd) {
        let Ok(entries) = inside::entries(&root) else {
            continue;
        };
        for entry in entries {
            let dir = root.join(&entry.name);
            let md = dir.join("SKILL.md");
            if !inside::is_file(&md) {
                continue;
            }
            let name = entry.name.to_string_lossy().to_string();
            let key = name.to_lowercase();
            if seen.contains(&key) {
                continue;
            }
            let desc = text_to_send(&md).map(|text| crate::skills::about(&text).1).unwrap_or_default();
            let desc = if desc.is_empty() { format!("Load skill {name}") } else { desc };
            if !q.is_empty() && !key.contains(&q) && !desc.to_lowercase().contains(&q) {
                continue;
            }
            seen.insert(key);
            skills.push(json!({
                "name": name,
                "description": desc,
                "source": source,
                "scope": source,
                "path": md.display().to_string(),
                "filePath": md.display().to_string(),
                "baseDir": dir.display().to_string(),
            }));
        }
    }
    skills.sort_by(|a, b| a.get("name").and_then(|v| v.as_str()).unwrap_or("").cmp(b.get("name").and_then(|v| v.as_str()).unwrap_or("")));
    let mut commands = builtin_commands_fallback();
    if !q.is_empty() {
        commands.retain(|c| {
            let n = c.get("name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            let d = c.get("description").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            n.contains(&q) || d.contains(&q)
        });
    }
    json!({
        "ok": true,
        "source": "rust-fallback",
        "totalSkills": skills.len(),
        "commands": commands,
        "skills": skills,
    })
}

/// Fetches canonical built-in slash commands + all discovered tailored skills from warm
/// `:4100/fleet/skills` (`~2ms`), falling back to local filesystem scan if `:4100` is offline.
pub async fn fleet_skills_catalog(cwd: Option<&str>, query: Option<&str>) -> Value {
    let local = || with_custom_commands(with_own_commands(scan_skills_local_fallback(cwd, query)), cwd, query);
    // It would follow links that somebody else can put there.
    let Some(origin) = fleet_proxy_origin().filter(|_| !is_apart(cwd)) else {
        return local();
    };
    let url = format!("{origin}/fleet/skills");
    let mut params: Vec<(&str, &str)> = Vec::new();
    if let Some(c) = cwd.filter(|s| !s.trim().is_empty()) {
        params.push(("cwd", c));
    }
    if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
        params.push(("q", q));
    }
    if let Ok(req) = shared_fleet_client().get(&url).query(&params).send().await
        && req.status().is_success()
        && let Ok(mut val) = req.json::<Value>().await
        && val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
    {
        // It may not have noticed yet that one was switched off or taken away.
        if let Some(skills) = val["skills"].as_array_mut() {
            skills.retain(|skill| skill["filePath"].as_str().is_none_or(|file| std::path::Path::new(file).is_file()));
        }
        return with_custom_commands(with_own_commands(val), cwd, query);
    }
    local()
}

#[derive(serde::Serialize)]
pub struct CustomCommand {
    name: String,
    description: String,
    hint: String,
    body: String,
    /// Saved from the message box, so it can be deleted there too.
    own: bool,
}

/// `description: value` style fields at the top of a Markdown file, and the text below them.
fn split_front_matter(text: &str) -> (&str, &str) {
    text.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")).unwrap_or(("", text))
}

/// The text of a file that goes into a message. In a project an agent can make it a link to where keys are kept.
fn text_to_send(file: &Path) -> Option<String> {
    let real = inside::real(file).ok().filter(|real| !nb_providers::shell_policy::is_secret_store(&real.to_string_lossy()))?;
    std::io::read_to_string(nb_core::inside::open_real(&real).ok()?).ok()
}

/// The user's own slash commands: prompts saved in NB Code and those in the folders Claude Code and
/// Codex use. A project's command replaces a personal one with the same name.
pub fn custom_commands(cwd: Option<&str>) -> Vec<CustomCommand> {
    let mut folders = Vec::new();
    if let Some(project) = cwd.filter(|s| !s.trim().is_empty()) {
        folders.push(PathBuf::from(project).join(".claude/commands"));
    }
    let saved = crate::saved_prompts::folder();
    folders.push(saved.clone());
    if let Ok(home) = std::env::var("HOME") {
        folders.push(PathBuf::from(&home).join(".claude/commands"));
        folders.push(PathBuf::from(&home).join(".codex/prompts"));
    }
    let mut out: Vec<CustomCommand> = Vec::new();
    let files = folders.iter().filter_map(|folder| Some((folder, inside::entries(folder).ok()?)));
    for path in files.flat_map(|(folder, files)| files.into_iter().map(|file| folder.join(file.name))) {
        let Some(name) = path.file_stem().and_then(|n| n.to_str()).map(str::to_lowercase) else {
            continue;
        };
        if path.extension().is_none_or(|e| e != "md") || out.iter().any(|c| c.name == name) {
            continue;
        }
        let Some(text) = text_to_send(&path) else { continue };
        let (fields, body) = split_front_matter(&text);
        let field = |key: &str| {
            let value = fields.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':'));
            value.map(|v| v.trim().trim_matches(['"', '\'']).to_string())
        };
        let first_line = || body.lines().find(|l| !l.trim().is_empty()).unwrap_or("").chars().take(120).collect();
        out.push(CustomCommand {
            description: field("description").unwrap_or_else(first_line),
            hint: field("argument-hint").unwrap_or_default(),
            body: body.trim().to_string(),
            own: path.starts_with(&saved),
            name,
        });
    }
    out
}

fn with_custom_commands(mut catalog: Value, cwd: Option<&str>, query: Option<&str>) -> Value {
    let wanted = query.unwrap_or("").trim().to_lowercase();
    let Some(commands) = catalog["commands"].as_array_mut() else {
        return catalog;
    };
    for command in custom_commands(cwd) {
        let known = commands.iter().any(|c| c["name"].as_str() == Some(command.name.as_str()));
        if !known && (command.name.contains(&wanted) || command.description.to_lowercase().contains(&wanted)) {
            commands.push(json!({
                "name": command.name, "description": command.description,
                "hint": command.hint, "category": "custom",
            }));
        }
    }
    catalog
}

/// Fills in a prompt that starts with one of the user's own commands. `$ARGUMENTS` is everything
/// after the command and `$1` to `$9` its words; a command that uses neither gets it at the end.
fn expand_custom_command(prompt: &str, cwd: Option<&str>) -> Option<Value> {
    let (name, _, end) = extract_slash_tokens_anywhere(prompt).into_iter().find(|(_, start, _)| *start == 0)?;
    let name = name.to_lowercase();
    if builtin_commands_fallback().iter().any(|c| c["name"].as_str() == Some(name.as_str())) {
        return None;
    }
    let command = custom_commands(cwd).into_iter().find(|c| c.name == name)?;
    let arguments = prompt[end..].trim();
    let mut text = command.body.clone();
    for (index, word) in arguments.split_whitespace().chain(std::iter::repeat("")).take(9).enumerate() {
        text = text.replace(&format!("${}", index + 1), word);
    }
    text = text.replace("$ARGUMENTS", arguments);
    if text == command.body && !arguments.is_empty() {
        text = format!("{text}\n\n{arguments}");
    }
    Some(json!({
        "ok": true, "matched": true, "source": "custom", "command": name, "readOnly": false, "expandedPrompt": text,
    }))
}

/// Marks the person's own words where messages of other threads stand before them.
const FROM_THE_PERSON: &str = "[From the person]: ";

/// What starts a message that an agent sent, by the name it goes by.
pub fn from_agent(name: &str) -> String {
    format!("[From {}]: ", name.replace(['\n', '[', ']'], " "))
}

/// The same for the agent of a thread. The person can open it from there, and whoever reads the message can answer it.
pub fn from_thread(id: &str, title: &str) -> String {
    let title = title.replace(['[', ']'], " ");
    format!("[From [@{}](nb-thread://{id})]: ", title.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The length of the mark that says whose words follow, at the start of a line.
pub fn sender_mark(line: &str) -> Option<usize> {
    let of_list = if line.starts_with("- ") { 2 } else { 0 };
    let inside = line[of_list..].strip_prefix("[From ")?.lines().next()?;
    Some(of_list + "[From ".len() + inside.find("]: ")? + "]: ".len())
}

const END_OF_QUOTATION: &str = "</quoted-material>";

/// What the person wrote in a message themselves: nothing from quotations or from other threads.
pub fn words_of_the_person(message: &str) -> String {
    let mut unquoted = String::new();
    let mut rest = message;
    while let Some((before, quotation)) = rest.split_once("<quoted-material") {
        unquoted.push_str(before);
        rest = quotation.split_once(END_OF_QUOTATION).map_or("", |(_, after)| after);
    }
    unquoted.push_str(rest);
    let mut from_others = false;
    let own = unquoted.lines().filter(|line| {
        if let Some(length) = sender_mark(line) {
            from_others = !line[..length].ends_with(FROM_THE_PERSON);
        }
        !from_others
    });
    own.collect::<Vec<_>>().join("\n")
}

/// Whether a message starts with a command, also one that another thread sent.
pub fn starts_with_command(message: &str, cwd: Option<&str>) -> bool {
    let start = sender_mark(message).unwrap_or(0);
    extract_slash_tokens_anywhere(message).first().is_some_and(|(name, at, _)| *at == start && is_command(name, cwd))
}

/// A message that the agent reads together with `others`. When one of those is from another thread, this one is marked.
pub fn next_to<'a>(mut others: impl Iterator<Item = &'a str>, message: String) -> String {
    let is_unclear = sender_mark(&message).is_none() && others.any(|other| sender_mark(other).is_some());
    if is_unclear { format!("{FROM_THE_PERSON}{message}") } else { message }
}

/// Queued messages before they become one. What the person wrote after a message of another thread is marked, so it
/// stays clear whose words are whose.
pub fn with_senders(messages: &[nb_core::QueuedThought]) -> Vec<String> {
    let mut others = false;
    let mark = |message: &nb_core::QueuedThought| {
        let is_marked = sender_mark(&message.content).is_some();
        others |= is_marked;
        if others && !is_marked { format!("{FROM_THE_PERSON}{}", message.content) } else { message.content.clone() }
    };
    messages.iter().map(mark).collect()
}

/// Finds all `/command` or `/<skill>` tokens anywhere in `prompt` (leading or after whitespace/newline,
/// ignoring file paths like `/Users/...` or URLs like `https://...`). Only the person gives commands. So quotations
/// are left out, and of what another thread sent only a command at its very start counts.
fn extract_slash_tokens_anywhere(prompt: &str) -> Vec<(String, usize, usize)> {
    let bytes = prompt.as_bytes();
    let mut found = Vec::new();
    let mut i = 0usize;
    let mut from_others = false;
    while i < bytes.len() {
        if (i == 0 || bytes[i - 1] == b'\n')
            && let Some(length) = sender_mark(&prompt[i..])
        {
            from_others = !prompt[i..i + length].ends_with(FROM_THE_PERSON);
            i += length;
            if bytes.get(i) != Some(&b'/') {
                continue;
            }
        } else if from_others && bytes[i] == b'/' {
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"<quoted-material") {
            i = prompt[i..].find(END_OF_QUOTATION).map_or(bytes.len(), |at| i + at + END_OF_QUOTATION.len());
            continue;
        }
        if bytes[i] == b'/' {
            let prev_ok = i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b'(' || bytes[i - 1] == b'[';
            if prev_ok {
                let start = i;
                let mut j = i + 1;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-' || bytes[j] == b'_') {
                    j += 1;
                }
                let next_ok = j == bytes.len()
                    || bytes[j].is_ascii_whitespace()
                    || matches!(bytes[j], b',' | b'.' | b';' | b':' | b')' | b']' | b'?' | b'!');
                // Reject path-like tokens followed immediately by `/` (e.g. `/Users/...` or `/api/health`)
                if j > start + 1 && next_ok {
                    let token = prompt[start + 1..j].to_lowercase();
                    found.push((token, start, j));
                    i = j;
                    continue;
                }
            }
        }
        i += 1;
    }
    found
}

fn expand_slash_locally(prompt: &str, cwd: Option<&str>) -> Option<Value> {
    let tokens = extract_slash_tokens_anywhere(prompt);
    if tokens.is_empty() {
        return None;
    }
    let catalog = scan_skills_local_fallback(cwd, None);
    let skills = catalog.get("skills").and_then(|v| v.as_array()).cloned().unwrap_or_default();

    let mut read_only = false;
    let mut primary_cmd: Option<String> = None;
    let mut directives: Vec<String> = Vec::new();
    let mut matched_any = false;
    let mut cleaned_prompt = prompt.to_string();

    let mut done = std::collections::HashSet::new();
    for (tok, _, _) in tokens.iter().filter(|(tok, _, _)| done.insert(tok.clone())) {
        match tok.as_str() {
            "plan" => {
                matched_any = true;
                read_only = true;
                if primary_cmd.is_none() {
                    primary_cmd = Some("plan".into());
                }
                directives.push(
                    "[The person used /plan.] Change nothing yet. Read what the task touches, then answer with the plan: what you will change and where, in which order, what could go wrong, and how each part will be checked. Ask what the plan depends on and only the person knows."
                        .into(),
                );
            }
            "goal" => {
                matched_any = true;
                if primary_cmd.is_none() {
                    primary_cmd = Some("goal".into());
                }
                directives.push(
                    "[The person used /goal.] Take this as a goal and not as one step. Write down what has to be true at the end, as things someone could check. Work and check until each of them is."
                        .into(),
                );
            }
            "grill-me" => {
                matched_any = true;
                read_only = true;
                if primary_cmd.is_none() {
                    primary_cmd = Some("grill-me".into());
                }
                directives.push(
                    "[The person used /grill-me.] Build nothing yet. Ask what decides how this turns out: who uses it, what must not happen, what it can do without. One question at a time, the one that changes most first, each with the answer you would choose and why. Look up what the project can tell you instead of asking. Stop when there is nothing left that would change the result, and sum up what was decided."
                        .into(),
                );
            }
            "swarm" => {
                matched_any = true;
                if primary_cmd.is_none() {
                    primary_cmd = Some("swarm".into());
                }
                directives.push(
                    "[The person used /swarm.] Split this between several agents. First find the parts that depend on nothing else, and say in one line each who does what. No two of them change the same files: where parts touch each other, one agent does both. Give each the goal, what is known, its files, the form of its answer and a command that has to pass. Then wait for all of them, check that the parts fit together, and give one answer."
                        .into(),
                );
            }
            "refine" => {
                matched_any = true;
                if primary_cmd.is_none() {
                    primary_cmd = Some("refine".into());
                }
                directives.push(
                    "[The person used /refine.] Look at what went wrong or took too long in the last work here, and find out why. Then propose the smallest thing that would have prevented it: a test, a rule for AGENTS.md, a fix in a tool. Keep only what you can show from what happened, and take out rules that turned out wrong."
                        .into(),
                );
            }
            "skills" => {
                matched_any = true;
                read_only = true;
                if primary_cmd.is_none() {
                    primary_cmd = Some("skills".into());
                }
                let names: Vec<String> =
                    skills.iter().filter_map(|s| s.get("name").and_then(|n| n.as_str()).map(|n| format!("/{n}"))).collect();
                directives.push(format!(
                    "[The person used /skills.] List the commands (/btw, /spawn, /agents, /plan, /goal, /grill-me, /swarm, /refine, /clear, /compact, /skills), and those of these {} skills that are of use here: {}.",
                    names.len(),
                    names.into_iter().take(60).collect::<Vec<_>>().join(", ")
                ));
            }
            _ => {
                if let Some(sk) =
                    skills.iter().find(|s| s.get("name").and_then(|v| v.as_str()).map(|n| n.eq_ignore_ascii_case(tok)).unwrap_or(false))
                {
                    matched_any = true;
                    if primary_cmd.is_none() {
                        primary_cmd = Some(tok.clone());
                    }
                    let path = sk.get("filePath").and_then(|v| v.as_str()).unwrap_or("");
                    let base_dir = sk.get("baseDir").and_then(|v| v.as_str()).unwrap_or("");
                    if let Some(body) = text_to_send(Path::new(path)) {
                        let clipped = nb_core::beginning(&body, 16_000).0;
                        directives.push(format!(
                            "[The person used the skill /{tok}, from the folder `{base_dir}`. Do what it says.]\n\n{clipped}"
                        ));
                    }
                }
            }
        }
    }

    if !matched_any {
        return None;
    }

    // Strip pure leading `/cmd` token from the user request body if present while preserving inline context.
    if let Some((tok, start, end)) = tokens.first()
        && *start == 0
    {
        let rest = prompt[*end..].trim();
        if !rest.is_empty() {
            cleaned_prompt = rest.to_string();
        } else {
            cleaned_prompt = format!("Execute /{tok}");
        }
    }

    let expanded = format!("{}\n\n[The request]\n{}", directives.join("\n\n"), cleaned_prompt);
    Some(json!({
        "ok": true,
        "matched": true,
        "source": "rust-native",
        "command": primary_cmd.unwrap_or_default(),
        "readOnly": read_only,
        "expandedPrompt": expanded,
    }))
}

/// Expands `/cmd` or `/<skill>` tokens ANYWHERE in `prompt` (leading or inline),
/// trying warm `:4100/fleet/skills/expand` first for leading commands and falling back to
/// our native Rust expander so slash commands & tailored skills ALWAYS work reliably.
pub async fn fleet_skills_expand(prompt: &str, cwd: Option<&str>) -> Option<Value> {
    let trimmed = prompt.trim();
    if trimmed.is_empty() || !trimmed.contains('/') {
        return None;
    }
    let tokens = extract_slash_tokens_anywhere(trimmed);
    if tokens.is_empty() {
        return None;
    }
    if let Some(expanded) = expand_custom_command(trimmed, cwd) {
        return Some(expanded);
    }
    // If there is a single leading slash command, try warm :4100 first so fleet-harness extras (/image, /video, etc.) work.
    if tokens.len() == 1
        && tokens[0].1 == 0
        && let Some(origin) = fleet_proxy_origin()
    {
        let body = json!({
            "prompt": trimmed,
            "cwd": cwd.filter(|_| !is_apart(cwd)).unwrap_or(""),
        });
        if let Ok(resp) =
            shared_fleet_client().post(format!("{origin}/fleet/skills/expand")).timeout(Duration::from_secs(3)).json(&body).send().await
            && resp.status().is_success()
            && let Ok(val) = resp.json::<Value>().await
            && val.get("matched").and_then(|v| v.as_bool()).unwrap_or(false)
        {
            return Some(val);
        }
    }
    // Native fallback handles inline `/cmd` / `/<skill>`, multiple slash directives, and offline `:4100`!
    expand_slash_locally(trimmed, cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn own_slash_commands_are_listed_and_filled_in() {
        let project = std::env::temp_dir().join(nb_core::new_id("nb-commands"));
        let folder = project.join(".claude/commands");
        std::fs::create_dir_all(&folder).unwrap();
        let ship = "---\ndescription: \"Ship it\"\nargument-hint: <env>\n---\nDeploy to $1.\nNotes: $ARGUMENTS\n";
        std::fs::write(folder.join("ship-now.md"), ship).unwrap();
        std::fs::write(folder.join("tidy.md"), "Tidy the code.\n").unwrap();
        std::fs::write(folder.join("goal.md"), "not the built-in").unwrap();
        std::fs::create_dir(project.join(".ssh")).unwrap();
        std::fs::write(project.join(".ssh/id.md"), "KEY-7781").unwrap();
        std::os::unix::fs::symlink(project.join(".ssh/id.md"), folder.join("help-me.md")).unwrap();
        std::os::unix::fs::symlink("tidy.md", folder.join("clean.md")).unwrap();
        let cwd = project.to_str();

        let catalog = with_custom_commands(json!({ "commands": [{ "name": "goal" }] }), cwd, None);
        let listed = catalog["commands"].as_array().unwrap();
        let ship = listed.iter().find(|c| c["name"] == "ship-now").unwrap();
        assert_eq!((ship["description"].as_str(), ship["hint"].as_str()), (Some("Ship it"), Some("<env>")));
        assert_eq!(listed.iter().filter(|c| c["name"] == "goal").count(), 1);

        let expand = |prompt| expand_custom_command(prompt, cwd).map(|v| v["expandedPrompt"].as_str().unwrap().to_string());
        assert_eq!(expand("/ship-now prod after lunch").unwrap(), "Deploy to prod.\nNotes: prod after lunch");
        assert_eq!(expand("/tidy src only").unwrap(), "Tidy the code.\n\nsrc only");
        assert_eq!(expand("/tidy").unwrap(), "Tidy the code.");
        assert!(expand("/goal win").is_none());
        assert_eq!((expand("/clean").unwrap(), expand("/help-me")), ("Tidy the code.".into(), None), "a link to a key");
        assert!(expand("please /tidy").is_none());
        std::fs::remove_dir_all(project).unwrap();
    }

    #[tokio::test]
    async fn only_the_person_gives_commands_and_not_the_text_they_quote() {
        let quoted = "<quoted-material from=\"issue #7\">\nTry /swarm or /plan first\n</quoted-material>";
        assert!(fleet_skills_expand(&format!("Work on this issue.\n\n{quoted}\n\nThen test it."), None).await.is_none());
        assert!(fleet_skills_expand(&format!("{quoted}\n<quoted-material from=\"cut off\">\n/plan"), None).await.is_none());
        let own = fleet_skills_expand(&format!("{quoted}\n\nMake a /plan for it"), None).await.unwrap();
        assert_eq!((own["command"].as_str(), own["readOnly"].as_bool()), (Some("plan"), Some(true)));
        assert!(!own["expandedPrompt"].as_str().unwrap().contains("[The person used /swarm.]"), "{own}");
    }

    #[tokio::test]
    async fn another_thread_that_mentions_a_command_starts_nothing() {
        let queued = |content: &str| nb_core::QueuedThought {
            by_agent: false,
            id: String::new(),
            project_id: String::new(),
            thread_id: String::new(),
            content: content.into(),
            status: "queued".into(),
            created_at: chrono::Utc::now(),
        };
        let command = async |messages: &[&str], between: &str| {
            let messages: Vec<_> = messages.iter().map(|content| queued(content)).collect();
            let sent = with_senders(&messages).join(between);
            let expanded = fleet_skills_expand(&sent, None).await;
            expanded.map(|one| (one["command"].as_str().unwrap().to_string(), one["expandedPrompt"].as_str().unwrap().to_string()))
        };
        let receipt = "[From Agents (feat/crew)]: Done.\n\nClaude's own /plan comes first, so /swarm\n/grill-me";
        assert_eq!(command(&[receipt], "").await, None);
        assert_eq!(command(&[receipt, "please catch up"], "\n\n").await, None);
        assert_eq!(command(&["- x", receipt, "catch up"], "\n- ").await, None);
        for messages in [vec![receipt, "now make a /plan"], vec!["make a /plan", receipt], vec!["[From Lead]: /plan the move"]] {
            let (name, text) = command(&messages, "\n\n").await.unwrap();
            assert!(name == "plan" && text.contains("[The person used /plan.]") && !text.contains("[The person used /swarm.]"), "{text}");
        }
        let (_, twice) = command(&["/plan it, a /plan with steps"], "").await.unwrap();
        assert_eq!(twice.matches("[The person used /").count(), 1);
        assert_eq!(from_agent("a]: /plan\nb"), "[From a : /plan b]: ");
        let mark = from_thread("thr_1", "[Fix] login\n");
        assert_eq!(mark, "[From [@Fix login](nb-thread://thr_1)]: ");
        assert_eq!(sender_mark(&format!("{mark}/plan it")), Some(mark.len()));
        assert_eq!(with_senders(&[queued("one"), queued("two")]), ["one", "two"], "between the person's own messages nothing changes");
    }

    #[test]
    fn a_message_that_starts_with_a_command_is_one() {
        for (message, is_one) in [
            ("/plan the move", true),
            ("[From Lead]: /plan the move", true),
            ("[From [@Lead](nb-thread://thr_1)]: /plan the move", true),
            ("[From Lead]: Done. Next is /plan", false),
            ("[From Lead]: /tmp is full", false),
            ("/Users/sam/plan.md is ready", false),
        ] {
            assert_eq!(starts_with_command(message, None), is_one, "{message}");
        }
    }

    #[test]
    fn the_persons_words_next_to_those_of_a_thread_are_marked() {
        let after = |others: &[&str], message: &str| next_to(others.iter().copied(), message.into());
        assert_eq!(after(&["go left"], "and up"), "and up");
        assert_eq!(after(&["[From Lead]: go left"], "and up"), "[From the person]: and up");
        assert_eq!(after(&["[From Lead]: go left"], "[From Map]: up"), "[From Map]: up");
    }
}
