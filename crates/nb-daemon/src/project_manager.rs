//! Multi-Bot Project Fleet engine: unlimited named Project Bots per project (Project Manager,
//! Terry, Visual Director, QA Sentinel, Build Steward, Research Scout, or custom), running on any
//! NB Code provider/model with Terry-style self-awareness/memory/diary and Grok-Bot/Muse autonomous
//! scheduled check-ins — 100% native and independent inside NB Code.
use crate::access::ByAgent;
use crate::api::{MasterMessageReq, canonical_provider_id, fail, send_or_queue};
use crate::new_threads::{NewThread, Opener};
use crate::orchestrator::AppState;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::Utc;
use nb_core::manager::{ProjectBot, ProjectManager, normalize_bot_avatar, normalize_bot_role};
use nb_core::{Thread, ThreadKind, TurnMode, clip, load_user_settings};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/projects/{id}/manager", get(status_api).post(change_api))
}

fn bot_presets() -> Value {
    json!([
        {
            "id": "manager",
            "name": "Project Manager",
            "role": "manager",
            "avatar": "bot",
            "cadence_minutes": 60,
            "auto_adopt": true,
            "mandate": "Act as the project's Grok-Bot fleet orchestrator: inspect live threads & Vision & Tracker first, dispatch independent @review/@director checks on ready work, assign open tasks when slots are free, enforce Pinned Project Directions against drift, and escalate only real owner decisions."
        },
        {
            "id": "terry",
            "name": "Terry",
            "role": "terry",
            "avatar": "terry",
            "cadence_minutes": 60,
            "auto_adopt": false,
            "mandate": "Act like Terry (Batman Beyond autonomous operator) on whatever model is plugged in: verify every claim with real tools, watch cluster host health, disk headroom, build pipelines, and stalled lanes, ship bounded fixes cleanly, keep standing facts/diary current, and report failures bluntly with the exact recovery path."
        },
        {
            "id": "director",
            "name": "Visual Director",
            "role": "director",
            "avatar": "director",
            "cadence_minutes": 0,
            "auto_adopt": false,
            "mandate": "Guard visual craft, lighting, materials, layout, and pinned Design Directions. Inspect real before/after renders or screenshots and reject anything below the owner's reference bar."
        },
        {
            "id": "qa",
            "name": "QA Sentinel",
            "role": "qa",
            "avatar": "sentinel",
            "cadence_minutes": 180,
            "auto_adopt": false,
            "mandate": "Independently test finished work through the real user/player route plus a negative failure case, watch for regressions, and post verified pass/fail receipts on the swarm board."
        },
        {
            "id": "ops",
            "name": "Build & Release Steward",
            "role": "ops",
            "avatar": "ops",
            "cadence_minutes": 180,
            "auto_adopt": false,
            "mandate": "Keep builds green, clean stale worktrees/caches safely, verify integration branches before merge, and clear infra/disk/auth blockers before they stall workers."
        },
        {
            "id": "scout",
            "name": "Research Scout",
            "role": "scout",
            "avatar": "spark",
            "cadence_minutes": 0,
            "auto_adopt": false,
            "mandate": "Research architecture, references, primary docs, and codebase facts with cited paths/lines and save reusable findings on the swarm board so builders never re-search."
        }
    ])
}

/// Core Grok-Bot / Muse / Terry operating doctrine injected into every Project Bot regardless of
/// which model is plugged in (Neon, Helium, Opus, Astra, Grok, Terry/Gemma, or custom).
const GROK_BOT_CORE_DOCTRINE: &str = "\
Grok-Bot Operating Doctrine (applies to every plugged-in model):\n\
1. Ground truth first: inspect live state (`nb_thread_tree` with `scope: \"project\"`, `nb_swarm_read`, git/host checks) before acting. Never guess, fabricate status, or claim a failed command passed.\n\
2. Push momentum proactively: trigger independent `@review` / `@director` verification on work awaiting review (never self-certify), assign unblocked open tasks when slots are free, and clear or reroute infra blockers (disk, auth, locks, stale worktrees) immediately.\n\
3. Zero collision & zero noise: never interrupt a thread currently `working`, never duplicate work owned by a peer bot, steer drifting or stuck threads cleanly via `nb_thread_send`, and leave durable handoffs via `nb_swarm_note`.\n\
4. Pinned Owner Direction is law: the owner's pinned directions and original messages override agent assumptions. Catch drift early and cite the direction title when steering.\n\
5. Executive signal only: lead with the outcome plus verified proof (paths, commits, pass/fail counts). Escalate to the owner ONLY for real owner decisions (spending, publishing, credentials, or product direction).";

fn role_doctrine(role: &str) -> &'static str {
    match role {
        "terry" => {
            "Terry Playbook (Batman Beyond Operator): plug-and-play on any model. Treat every assertion as unverified until a tool confirms it; audit host health, disk headroom, failing checks, and stalled threads; ship clean, bounded fixes without over-scoping; keep standing facts accurate; report failures plainly with exact error + next recovery step."
        }
        "manager" => {
            "Fleet Orchestrator Playbook: own milestone progression from end to end. Balance worker capacity, sequence dependencies, adopt orphaned project threads, keep parallel lanes disjoint, and verify every milestone task passes independent review before signaling owner acceptance."
        }
        "director" => {
            "Visual & Design Authority Playbook: enforce pinned Design Directions and reference targets. Require real before/after screenshots or renders at desktop and compact sizes, reject generic or regressed visuals, and never approve from prose alone."
        }
        "qa" => {
            "QA Sentinel Playbook: verify finished work through the real user/player entry point plus at least one negative/failure case. Re-verify after fixes and record reproducible pass/fail evidence on the swarm board."
        }
        "ops" => {
            "Build & Release Playbook: protect green builds, prune stale caches/worktrees safely without touching active or dirty work, check disk headroom, and verify integration health before merges."
        }
        "scout" => {
            "Research Scout Playbook: gather primary-source evidence with exact file paths, line ranges, or dated references and publish compact takeaways to `nb_swarm_note` so builders execute directly."
        }
        "builder" => {
            "Autonomous Builder Playbook: implement assigned tasks cleanly end to end inside your worktree, run the project's real build/test checks plus a negative case, and leave clear verification evidence for independent review."
        }
        _ => {
            "Autonomous Specialist Playbook: execute your standing mandate end to end with tool-verified evidence, clean board handoffs, and zero overlap with peer bots."
        }
    }
}

fn live_thread_state(state: &AppState, thread: &Thread) -> (&'static str, String) {
    let lanes = state.store.lanes_of_thread(&thread.id).unwrap_or_default();
    let approvals = state.store.list_pending_approvals().unwrap_or_default();
    let waits = crate::leading::needs(state, thread, &approvals, &lanes);
    if let Some(need) = waits.first() {
        let label = if need.kind == "approval" { "approval" } else { "input" };
        return (label, clip(&need.summary, 140));
    }
    if let Some((status, detail)) = state.live_threads.read().expect("live_threads lock").get(&thread.id).cloned() {
        return match status.as_str() {
            "error" => ("error", clip(&detail, 140)),
            "input" => ("input", clip(&detail, 140)),
            "approval" => ("approval", clip(&detail, 140)),
            "working" => ("working", clip(&detail, 140)),
            _ => ("idle", clip(&detail, 140)),
        };
    }
    let at_work = state.is_busy(&thread.id) || lanes.iter().any(|l| matches!(l.status.as_str(), "running" | "queued"));
    if at_work { ("working", String::new()) } else { ("idle", String::new()) }
}

fn fleet_snapshot(state: &AppState, project_id: &str) -> Value {
    let bots = state.store.list_project_bots(project_id).unwrap_or_default();
    let primary = bots.first();
    let bot_by_thread: HashMap<&str, &ProjectBot> = bots.iter().map(|b| (b.thread_id.as_str(), b)).collect();

    let all = state.store.list_threads(project_id, false).unwrap_or_default();
    let mut managed = 0usize;
    let mut unled = 0usize;
    let mut working = 0usize;
    let mut needs_input = 0usize;
    let mut errored = 0usize;
    let mut rows = Vec::new();
    let mut per_bot_counts: HashMap<&str, (usize, usize, usize, usize)> = HashMap::new();

    for thread in &all {
        if thread.status == "archived" || bot_by_thread.contains_key(thread.id.as_str()) || state.store.quotes_strangers(&thread.id) {
            continue;
        }
        let owner_bot = thread.led_by.as_deref().and_then(|leader| bot_by_thread.get(leader).copied());
        let is_managed = owner_bot.is_some();
        let is_unled = thread.kind != ThreadKind::Master && thread.led_by.is_none();
        if is_managed {
            managed += 1;
        } else if is_unled {
            unled += 1;
        }
        let (status, detail) = live_thread_state(state, thread);
        if status == "working" {
            working += 1;
        } else if matches!(status, "input" | "approval") {
            needs_input += 1;
        } else if status == "error" {
            errored += 1;
        }
        if let Some(bot) = owner_bot {
            let entry = per_bot_counts.entry(bot.id.as_str()).or_default();
            entry.0 += 1;
            if status == "working" {
                entry.1 += 1;
            } else if matches!(status, "input" | "approval") {
                entry.2 += 1;
            } else if status == "error" {
                entry.3 += 1;
            }
        }
        rows.push(json!({
            "id": thread.id,
            "title": thread.title,
            "kind": thread.kind,
            "led_by": thread.led_by,
            "bot_id": owner_bot.map(|b| b.id.as_str()),
            "bot_name": owner_bot.map(|b| b.name.as_str()),
            "managed": is_managed,
            "unled": is_unled,
            "live_status": status,
            "live_detail": detail,
            "provider_id": thread.provider_id,
            "model": thread.model,
            "branch": thread.branch,
            "updated_at": thread.updated_at,
        }));
    }

    let mut active_bots = 0usize;
    let bot_snapshots: Vec<Value> = bots
        .iter()
        .map(|bot| {
            let thread =
                state.store.get_thread(&bot.thread_id).ok().flatten().filter(|t| t.project_id == project_id && t.status != "archived");
            let active = thread.is_some();
            if active && bot.enabled {
                active_bots += 1;
            }
            let (live_status, live_detail) = thread.as_ref().map(|t| live_thread_state(state, t)).unwrap_or(("idle", String::new()));
            let effective_mood = if !bot.enabled {
                "paused"
            } else if live_status == "working" {
                "working"
            } else if live_status == "error" {
                "alert"
            } else {
                bot.mood.as_str()
            };
            let (b_managed, b_working, b_input, b_err) = per_bot_counts.get(bot.id.as_str()).copied().unwrap_or_default();
            let facts: Vec<Value> = state
                .store
                .bot_facts(&bot.id)
                .unwrap_or_default()
                .into_iter()
                .map(|f| json!({ "key": f.key, "content": f.content, "updated_at": f.updated_at }))
                .collect();
            let diary: Vec<Value> = state
                .store
                .bot_diary(&bot.id, 4)
                .unwrap_or_default()
                .into_iter()
                .map(|d| json!({ "content": d.content, "mood": d.mood, "updated_at": d.updated_at }))
                .collect();
            json!({
                "id": bot.id,
                "project_id": bot.project_id,
                "thread_id": bot.thread_id,
                "name": bot.name,
                "role": bot.role,
                "avatar": bot.avatar,
                "mandate": bot.mandate,
                "provider_id": bot.provider_id,
                "model": bot.model,
                "effort": bot.effort,
                "cadence_minutes": bot.cadence_minutes,
                "auto_adopt": bot.auto_adopt,
                "enabled": bot.enabled,
                "mood": effective_mood,
                "last_checkin_at": bot.last_checkin_at,
                "created_at": bot.created_at,
                "updated_at": bot.updated_at,
                "thread_active": active,
                "live_status": live_status,
                "live_detail": live_detail,
                "managed_count": b_managed,
                "working_count": b_working,
                "needs_input_count": b_input,
                "errored_count": b_err,
                "facts": facts,
                "diary": diary,
            })
        })
        .collect();

    let primary_active = primary.is_some_and(|b| {
        state.store.get_thread(&b.thread_id).ok().flatten().is_some_and(|t| t.project_id == project_id && t.status != "archived")
    });
    let available_providers: Vec<Value> = state
        .providers
        .read()
        .expect("providers lock")
        .iter()
        .filter(|p| p.enabled)
        .map(|p| {
            let mut models = p.allowed_models.clone();
            if !p.default_model.is_empty() && !models.contains(&p.default_model) {
                models.insert(0, p.default_model.clone());
            }
            json!({
                "id": p.id,
                "display_name": p.display_name,
                "default_model": p.default_model,
                "models": models,
            })
        })
        .collect();
    json!({
        "manager": primary.map(ProjectManager::from),
        "thread_active": primary_active,
        "bots": bot_snapshots,
        "bot_count": bots.len(),
        "active_bot_count": active_bots,
        "presets": bot_presets(),
        "managed_count": managed,
        "unled_count": unled,
        "working_count": working,
        "needs_input_count": needs_input,
        "errored_count": errored,
        "total_threads": rows.len(),
        "threads": rows,
        "available_providers": available_providers,
    })
}

/// Live, server-grounded fleet snapshot + Terry-style identity/memory/diary injected on every turn
/// of any Project Bot so it never loses track of its role, peers, directions, or active threads.
pub fn pulse_brief(state: &AppState, project_id: &str, bot_thread_id: &str) -> String {
    let bots = state.store.list_project_bots(project_id).unwrap_or_default();
    let self_bot = bots.iter().find(|b| b.thread_id == bot_thread_id);
    let bot_by_thread: HashMap<&str, &ProjectBot> = bots.iter().map(|b| (b.thread_id.as_str(), b)).collect();
    let all = state.store.list_threads(project_id, false).unwrap_or_default();
    let mut entries: Vec<(u8, String, String)> = Vec::new();
    let (mut managed, mut unled, mut working, mut waiting, mut errored) = (0usize, 0usize, 0usize, 0usize, 0usize);

    for thread in all {
        if thread.status == "archived" || bot_by_thread.contains_key(thread.id.as_str()) || state.store.quotes_strangers(&thread.id) {
            continue;
        }
        let owner_bot = thread.led_by.as_deref().and_then(|leader| bot_by_thread.get(leader).copied());
        let is_mine = thread.led_by.as_deref() == Some(bot_thread_id);
        let is_unled = thread.kind != ThreadKind::Master && thread.led_by.is_none();
        if owner_bot.is_some() {
            managed += 1;
        } else if is_unled {
            unled += 1;
        }
        let (status, detail) = live_thread_state(state, &thread);
        let priority = match status {
            "input" | "approval" => {
                waiting += 1;
                0
            }
            "error" => {
                errored += 1;
                1
            }
            "working" => {
                working += 1;
                2
            }
            _ => 3,
        };
        let role_tag = if thread.kind == ThreadKind::Master {
            "master".to_string()
        } else if is_mine {
            "managed-by-you".to_string()
        } else if let Some(peer) = owner_bot {
            format!("managed-by:{}", peer.name)
        } else if thread.led_by.is_some() {
            "led-other".to_string()
        } else {
            "unmanaged".to_string()
        };
        let branch = thread.branch.as_deref().filter(|b| !b.is_empty()).map(|b| format!(" · {b}")).unwrap_or_default();
        let note = if detail.is_empty() { String::new() } else { format!(" — {detail}") };
        let line =
            format!("- [{}] {} · {} · {} · {}{}{}", thread.id, clip(&thread.title, 60), status, role_tag, thread.model, branch, note);
        entries.push((priority, thread.updated_at.to_rfc3339(), line));
    }

    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
    let total = entries.len();
    let shown: Vec<String> = entries.into_iter().take(20).map(|(_, _, line)| line).collect();
    let summary = format!(
        "Project threads: {total} total ({managed} managed, {unled} unmanaged, {working} working, {waiting} needs input, {errored} errored)."
    );

    let (bot_name, bot_role, bot_model, bot_mandate, cadence_label, facts_block, diary_block) = if let Some(bot) = self_bot {
        let cadence = if bot.cadence_minutes > 0 { format!("every {}m", bot.cadence_minutes) } else { "manual / event-driven".into() };
        let facts = state
            .store
            .bot_facts(&bot.id)
            .unwrap_or_default()
            .into_iter()
            .take(8)
            .map(|f| format!("- {}: {}", f.key, f.content))
            .collect::<Vec<_>>()
            .join("\n");
        let diary = state
            .store
            .bot_diary(&bot.id, 3)
            .unwrap_or_default()
            .into_iter()
            .map(|d| format!("- [{}] {}", d.mood, d.content))
            .collect::<Vec<_>>()
            .join("\n");
        let model_label = if bot.model.is_empty() { bot.provider_id.clone() } else { format!("{}/{}", bot.provider_id, bot.model) };
        (bot.name.clone(), bot.role.clone(), model_label, bot.mandate.clone(), cadence, facts, diary)
    } else {
        (
            "Project Manager".into(),
            "manager".into(),
            "configured model".into(),
            "Keep every thread aligned with Vision & Tracker and Current Project Direction.".into(),
            "manual / event-driven".into(),
            String::new(),
            String::new(),
        )
    };

    let peers: Vec<String> = bots
        .iter()
        .filter(|b| b.thread_id != bot_thread_id)
        .map(|b| format!("{} ({}, {}, {})", b.name, b.role, b.model, if b.enabled { "active" } else { "paused" }))
        .collect();

    let playbook = role_doctrine(&bot_role);
    let mut brief = format!(
        "\n\n## Project Manager Pulse\nYou are **{bot_name}** (role: `{bot_role}`, plugged-in brain: `{bot_model}`, cadence: {cadence_label}), an independent NB Code Project Bot.\n\
         - Standing mandate: {bot_mandate}\n\
         - {playbook}\n\
         {GROK_BOT_CORE_DOCTRINE}\n"
    );
    if !peers.is_empty() {
        brief.push_str(&format!("- Peer project bots: {}\n", peers.join("; ")));
    }
    if !facts_block.is_empty() {
        brief.push_str(&format!("Standing facts you remember:\n{facts_block}\n"));
    }
    if !diary_block.is_empty() {
        brief.push_str(&format!("Recent reflection diary:\n{diary_block}\n"));
    }
    brief.push_str(&format!("{summary}\n"));
    if shown.is_empty() {
        brief.push_str("- No other active threads in this project yet.\n");
    } else {
        brief.push_str(&shown.join("\n"));
        brief.push('\n');
    }
    brief
}

/// Records a Terry-style post-turn reflection mood and diary entry whenever a Project Bot finishes a turn.
pub fn record_turn_reflection(state: &AppState, thread_id: &str, failed_reason: Option<&str>) {
    let Ok(Some(bot)) = state.store.project_bot_by_thread(thread_id) else {
        return;
    };
    let (mood, note) = match failed_reason {
        Some(err) => ("alert", format!("Hit an issue: {}", clip(err, 220))),
        None => ("satisfied", "Completed check-in and updated project state.".to_string()),
    };
    let _ = state.store.record_bot_reflection(&bot.id, mood, &note, false);
    state.board_changed(&bot.project_id);
}

/// Background autonomous heartbeat scheduler (Grok Bot / Muse / Terry cadence loop).
/// Wakes enabled bots whose `cadence_minutes` has elapsed — skipping paused, busy, or disabled-provider bots.
pub fn spawn_bot_scheduler(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        interval.tick().await;
        loop {
            interval.tick().await;
            let Ok(due) = state.store.due_scheduled_bots(Utc::now()) else {
                continue;
            };
            for bot in due {
                if !bot.enabled || state.is_busy(&bot.thread_id) {
                    continue;
                }
                let Ok(Some(_project)) = state.store.get_project(&bot.project_id) else {
                    continue;
                };
                let thread_ok = state
                    .store
                    .get_thread(&bot.thread_id)
                    .ok()
                    .flatten()
                    .is_some_and(|t| t.project_id == bot.project_id && t.status != "archived");
                if !thread_ok {
                    continue;
                }
                let provider_ok = state.find_provider(&bot.provider_id).is_some_and(|p| p.enabled);
                if !provider_ok {
                    continue;
                }
                // Stamp last_checkin_at BEFORE spawning so a slow/failing run never double-fires on the next tick.
                let _ = state.store.record_bot_reflection(
                    &bot.id,
                    "working",
                    &format!("Scheduled {}m autonomous check-in started.", bot.cadence_minutes),
                    true,
                );
                if bot.auto_adopt {
                    let _ = adopt_and_quiet(&state, &bot.project_id, &bot.thread_id);
                }
                let prompt = format!(
                    "Scheduled autonomous Grok-Bot check-in for **{}** (role: `{}`).\n\n\
                     Follow your Grok-Bot Operating Doctrine: (1) inspect live state via `nb_thread_tree` (`scope: \"project\"`) and `nb_swarm_read`, \
                     (2) push momentum on Vision & Tracker (trigger independent review on ready work, unblock/steer stalled or drifting threads, clear infra issues), \
                     (3) never interrupt active workers or duplicate peer bots, and (4) leave an executive outcome-first status pulse.",
                    bot.name, bot.role
                );
                let req = MasterMessageReq {
                    content: prompt,
                    provider_id: Some(bot.provider_id.clone()),
                    model: Some(bot.model.clone()),
                    effort: Some(bot.effort.clone()),
                    max_output_tokens: None,
                    never_stop: false,
                    by_agent: false,
                };
                if let Err(err) = send_or_queue(&state, &bot.thread_id, req).await {
                    let _ = state.store.record_bot_reflection(
                        &bot.id,
                        "alert",
                        &format!("Scheduled check-in failed to start: {}", clip(&format!("{err:?}"), 180)),
                        false,
                    );
                }
                state.board_changed(&bot.project_id);
            }
        }
    });
}

async fn status_api(State(state): State<Arc<AppState>>, Path(project_id): Path<String>, by: ByAgent, headers: HeaderMap) -> Response {
    if by.0 {
        let Ok(Some(chat)) = crate::memory_api::chat_of_agent(&state, &headers, None) else {
            return fail(StatusCode::FORBIDDEN, "Project bot status requires a project chat.");
        };
        if chat.project_id != project_id || state.store.quotes_strangers(&chat.id) {
            return fail(StatusCode::FORBIDDEN, "This chat cannot read another project's bots.");
        }
    }
    if state.store.get_project(&project_id).ok().flatten().is_none() {
        return fail(StatusCode::NOT_FOUND, "Project not found.");
    }
    Json(fleet_snapshot(&state, &project_id)).into_response()
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum ManagerAction {
    Configure {
        bot_id: Option<String>,
        name: Option<String>,
        role: Option<String>,
        avatar: Option<String>,
        mandate: Option<String>,
        provider_id: String,
        model: String,
        effort: Option<String>,
        cadence_minutes: Option<i64>,
        auto_adopt: Option<bool>,
        enabled: Option<bool>,
    },
    CreateBot {
        name: String,
        role: Option<String>,
        avatar: Option<String>,
        mandate: Option<String>,
        provider_id: String,
        model: String,
        effort: Option<String>,
        cadence_minutes: Option<i64>,
        auto_adopt: Option<bool>,
        enabled: Option<bool>,
    },
    UpdateBot {
        bot_id: String,
        name: Option<String>,
        role: Option<String>,
        avatar: Option<String>,
        mandate: Option<String>,
        provider_id: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        cadence_minutes: Option<i64>,
        auto_adopt: Option<bool>,
        enabled: Option<bool>,
    },
    DeleteBot {
        bot_id: String,
    },
    AdoptAll {
        bot_id: Option<String>,
    },
    AssignThread {
        bot_id: String,
        thread_id: String,
    },
    CheckIn {
        bot_id: Option<String>,
        note: Option<String>,
    },
    Pause {
        bot_id: Option<String>,
    },
    Resume {
        bot_id: Option<String>,
    },
    Remember {
        bot_id: String,
        key: String,
        value: String,
    },
}

fn resolve_route(
    state: &AppState,
    project: &nb_core::Project,
    provider_id: &str,
    model: &str,
    effort: Option<&str>,
) -> Result<(String, String, String), Response> {
    let provider_id = canonical_provider_id(state, provider_id.trim());
    let Some(provider) = state.find_provider(&provider_id) else {
        return Err(fail(StatusCode::BAD_REQUEST, format!("Unknown provider `{provider_id}`.")));
    };
    if !provider.enabled {
        return Err(fail(StatusCode::BAD_REQUEST, format!("Provider `{}` is disabled in Settings.", provider.display_name)));
    }
    let model = if model.trim().is_empty() { provider.default_model.clone() } else { model.trim().to_string() };
    let gov = load_user_settings().model_governance;
    let picks_itself = matches!(provider_id.as_str(), "persistent-orchestrator" | "frontier-orchestrator");
    if !picks_itself && !gov.is_model_enabled(&provider_id, &model) {
        return Err(fail(StatusCode::BAD_REQUEST, format!("Model `{model}` is disabled in Settings.")));
    }
    let effort = gov.resolve_effort(effort.unwrap_or(&project.default_effort));
    Ok((provider_id, model, effort))
}

fn find_target_bot(state: &AppState, project_id: &str, bot_id: Option<&str>) -> Result<ProjectBot, Response> {
    let bots = state.store.list_project_bots(project_id).unwrap_or_default();
    let found = match bot_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => bots.into_iter().find(|b| b.id == id),
        None => bots.into_iter().next(),
    };
    found.ok_or_else(|| fail(StatusCode::CONFLICT, "Configure a Project Bot first."))
}

async fn change_api(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<String>,
    by: ByAgent,
    Json(action): Json<ManagerAction>,
) -> Response {
    if let Err(no) = crate::memory_api::only_the_person(by) {
        return no;
    }
    let Some(project) = state.store.get_project(&project_id).ok().flatten() else {
        return fail(StatusCode::NOT_FOUND, "Project not found.");
    };

    match action {
        ManagerAction::Configure {
            bot_id,
            name,
            role,
            avatar,
            mandate,
            provider_id,
            model,
            effort,
            cadence_minutes,
            auto_adopt,
            enabled,
        } => {
            let (provider_id, model, effort) = match resolve_route(&state, &project, &provider_id, &model, effort.as_deref()) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let existing = match bot_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(id) => state.store.list_project_bots(&project_id).unwrap_or_default().into_iter().find(|b| b.id == id),
                None => state.store.list_project_bots(&project_id).unwrap_or_default().into_iter().next(),
            };
            let bot_name = name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .or_else(|| existing.as_ref().map(|b| b.name.clone()))
                .unwrap_or_else(|| "Project Manager".into());
            let bot_role = normalize_bot_role(role.as_deref().or_else(|| existing.as_ref().map(|b| b.role.as_str())).unwrap_or("manager"));
            let bot_avatar =
                normalize_bot_avatar(avatar.as_deref().or_else(|| existing.as_ref().map(|b| b.avatar.as_str())).unwrap_or(""), &bot_role);
            let bot_mandate = mandate
                .as_deref()
                .map(str::trim)
                .map(String::from)
                .or_else(|| existing.as_ref().map(|b| b.mandate.clone()))
                .unwrap_or_else(|| {
                    "Coordinate project threads against Vision & Tracker and Current Project Direction without losing track of the project."
                        .into()
                });
            let cadence_minutes = cadence_minutes.unwrap_or_else(|| existing.as_ref().map_or(0, |b| b.cadence_minutes));
            let auto_adopt = auto_adopt.unwrap_or_else(|| existing.as_ref().is_none_or(|b| b.auto_adopt));
            let enabled = enabled.unwrap_or(true);

            let thread_id = match existing
                .as_ref()
                .and_then(|b| state.store.get_thread(&b.thread_id).ok().flatten())
                .filter(|t| t.project_id == project_id && t.status != "archived")
            {
                Some(thread) => {
                    if let Err(e) =
                        state.store.update_thread(&thread.id, Some(&bot_name), None, Some(&provider_id), Some(&model), Some(&effort), None)
                    {
                        return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
                    }
                    let _ = state.store.set_thread_mode(&thread.id, Some(TurnMode::Lead), None, None);
                    let _ = state.store.set_leader(&thread.id, None);
                    thread.id
                }
                None => {
                    let new = NewThread {
                        kind: ThreadKind::Task,
                        title: bot_name.clone(),
                        provider_id: Some(provider_id.clone()),
                        model: Some(model.clone()),
                        effort: Some(effort.clone()),
                        place: Some(crate::environments::Environment::Local),
                        ..Default::default()
                    };
                    match crate::new_threads::open(&state, &project, &Opener::PERSON, new).await {
                        Ok(thread) => {
                            let _ = state.store.set_thread_mode(&thread.id, Some(TurnMode::Lead), None, None);
                            thread.id
                        }
                        Err(e) => return fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
                    }
                }
            };

            let now = Utc::now().to_rfc3339();
            let bot = ProjectBot {
                id: existing.as_ref().map(|b| b.id.clone()).unwrap_or_default(),
                project_id: project_id.clone(),
                thread_id: thread_id.clone(),
                name: bot_name,
                role: bot_role,
                avatar: bot_avatar,
                mandate: bot_mandate,
                provider_id,
                model,
                effort,
                cadence_minutes,
                auto_adopt,
                enabled,
                mood: if enabled { "focused".into() } else { "paused".into() },
                last_checkin_at: existing.as_ref().and_then(|b| b.last_checkin_at.clone()),
                created_at: existing.as_ref().map(|b| b.created_at.clone()).unwrap_or_else(|| now.clone()),
                updated_at: now,
            };
            let saved = match state.store.save_project_bot(&bot) {
                Ok(b) => b,
                Err(e) => return fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
            };
            let adopted = if enabled && auto_adopt { adopt_and_quiet(&state, &project_id, &thread_id) } else { Vec::new() };
            state.emit_ws_event(&thread_id, &project_id, json!({ "type": "thread_updated" }));
            state.board_changed(&project_id);
            let mut body = fleet_snapshot(&state, &project_id);
            body["adopted"] = json!(adopted);
            body["bot_id"] = json!(saved.id);
            Json(body).into_response()
        }

        ManagerAction::CreateBot { name, role, avatar, mandate, provider_id, model, effort, cadence_minutes, auto_adopt, enabled } => {
            let (provider_id, model, effort) = match resolve_route(&state, &project, &provider_id, &model, effort.as_deref()) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let bot_name = name.trim().to_string();
            if bot_name.is_empty() || bot_name.chars().count() > 60 {
                return fail(StatusCode::BAD_REQUEST, "Give this bot a name (1–60 characters).");
            }
            let bot_role = normalize_bot_role(role.as_deref().unwrap_or("custom"));
            let bot_avatar = normalize_bot_avatar(avatar.as_deref().unwrap_or(""), &bot_role);
            let bot_mandate = mandate.as_deref().map(str::trim).unwrap_or("").to_string();
            let cadence_minutes = cadence_minutes.unwrap_or(0);
            let auto_adopt = auto_adopt.unwrap_or(false);
            let enabled = enabled.unwrap_or(true);
            let existing_count = state.store.list_project_bots(&project_id).map(|v| v.len()).unwrap_or(0);
            if existing_count >= nb_core::manager::MAX_BOTS_PER_PROJECT {
                return fail(StatusCode::CONFLICT, format!("This project already has {} bots.", nb_core::manager::MAX_BOTS_PER_PROJECT));
            }

            let new = NewThread {
                kind: ThreadKind::Task,
                title: bot_name.clone(),
                provider_id: Some(provider_id.clone()),
                model: Some(model.clone()),
                effort: Some(effort.clone()),
                place: Some(crate::environments::Environment::Local),
                ..Default::default()
            };
            let thread = match crate::new_threads::open(&state, &project, &Opener::PERSON, new).await {
                Ok(thread) => {
                    let _ = state.store.set_thread_mode(&thread.id, Some(TurnMode::Lead), None, None);
                    thread
                }
                Err(e) => return fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
            };
            let now = Utc::now().to_rfc3339();
            let bot = ProjectBot {
                id: String::new(),
                project_id: project_id.clone(),
                thread_id: thread.id.clone(),
                name: bot_name,
                role: bot_role,
                avatar: bot_avatar,
                mandate: bot_mandate,
                provider_id,
                model,
                effort,
                cadence_minutes,
                auto_adopt,
                enabled,
                mood: if enabled { "focused".into() } else { "paused".into() },
                last_checkin_at: None,
                created_at: now.clone(),
                updated_at: now,
            };
            let saved = match state.store.save_project_bot(&bot) {
                Ok(b) => b,
                Err(e) => {
                    let _ = state.store.delete_thread(&thread.id);
                    return fail(StatusCode::BAD_REQUEST, format!("{e:#}"));
                }
            };
            let _ = state.store.record_bot_reflection(&saved.id, "focused", "Bot initialized and attached to project fleet.", false);
            let adopted = if enabled && auto_adopt { adopt_and_quiet(&state, &project_id, &thread.id) } else { Vec::new() };
            state.emit_ws_event(&thread.id, &project_id, json!({ "type": "thread_updated" }));
            state.board_changed(&project_id);
            let mut body = fleet_snapshot(&state, &project_id);
            body["adopted"] = json!(adopted);
            body["bot_id"] = json!(saved.id);
            Json(body).into_response()
        }

        ManagerAction::UpdateBot {
            bot_id,
            name,
            role,
            avatar,
            mandate,
            provider_id,
            model,
            effort,
            cadence_minutes,
            auto_adopt,
            enabled,
        } => {
            let mut bot = match find_target_bot(&state, &project_id, Some(&bot_id)) {
                Ok(b) => b,
                Err(resp) => return resp,
            };
            let next_provider = provider_id.as_deref().unwrap_or(&bot.provider_id);
            let next_model = model.as_deref().unwrap_or(&bot.model);
            let (resolved_provider, resolved_model, resolved_effort) =
                match resolve_route(&state, &project, next_provider, next_model, effort.as_deref().or(Some(&bot.effort))) {
                    Ok(v) => v,
                    Err(resp) => return resp,
                };
            if let Some(n) = name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                bot.name = n.to_string();
            }
            if let Some(r) = role.as_deref() {
                bot.role = normalize_bot_role(r);
            }
            if let Some(a) = avatar.as_deref() {
                bot.avatar = normalize_bot_avatar(a, &bot.role);
            }
            if let Some(m) = mandate {
                bot.mandate = m.trim().to_string();
            }
            if let Some(c) = cadence_minutes {
                bot.cadence_minutes = c;
            }
            if let Some(a) = auto_adopt {
                bot.auto_adopt = a;
            }
            if let Some(e) = enabled {
                bot.enabled = e;
                bot.mood = if e { "focused".into() } else { "paused".into() };
            }
            bot.provider_id = resolved_provider;
            bot.model = resolved_model;
            bot.effort = resolved_effort;

            if let Ok(Some(t)) = state.store.get_thread(&bot.thread_id)
                && t.project_id == project_id
                && t.status != "archived"
            {
                let _ = state.store.update_thread(
                    &t.id,
                    Some(&bot.name),
                    None,
                    Some(&bot.provider_id),
                    Some(&bot.model),
                    Some(&bot.effort),
                    None,
                );
                state.emit_ws_event(&t.id, &project_id, json!({ "type": "thread_updated" }));
            }
            let saved = match state.store.save_project_bot(&bot) {
                Ok(b) => b,
                Err(e) => return fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
            };
            let adopted =
                if saved.enabled && saved.auto_adopt { adopt_and_quiet(&state, &project_id, &saved.thread_id) } else { Vec::new() };
            state.board_changed(&project_id);
            let mut body = fleet_snapshot(&state, &project_id);
            body["adopted"] = json!(adopted);
            body["bot_id"] = json!(saved.id);
            Json(body).into_response()
        }

        ManagerAction::DeleteBot { bot_id } => {
            if let Ok(Some(bot)) = state.store.project_bot(&bot_id)
                && bot.project_id == project_id
                && state.is_busy(&bot.thread_id)
            {
                return fail(StatusCode::CONFLICT, format!("Stop {} before removing it.", bot.name));
            }
            match state.store.delete_project_bot(&project_id, &bot_id) {
                Ok(Some(removed)) => {
                    state.emit_ws_event(&removed.thread_id, &project_id, json!({ "type": "thread_updated" }));
                    state.board_changed(&project_id);
                    Json(fleet_snapshot(&state, &project_id)).into_response()
                }
                Ok(None) => fail(StatusCode::NOT_FOUND, "That project bot was not found."),
                Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
            }
        }

        ManagerAction::AdoptAll { bot_id } => {
            let bot = match find_target_bot(&state, &project_id, bot_id.as_deref()) {
                Ok(b) => b,
                Err(resp) => return resp,
            };
            let adopted = adopt_and_quiet(&state, &project_id, &bot.thread_id);
            state.board_changed(&project_id);
            let mut body = fleet_snapshot(&state, &project_id);
            body["adopted"] = json!(adopted);
            body["bot_id"] = json!(bot.id);
            Json(body).into_response()
        }

        ManagerAction::AssignThread { bot_id, thread_id } => match state.store.assign_thread_to_bot(&project_id, &thread_id, &bot_id) {
            Ok(bot) => {
                if let Ok(Some(t)) = state.store.get_thread(&thread_id) {
                    crate::leading::nothing_new(&state, &t);
                    state.emit_ws_event(&t.id, &t.project_id, json!({ "type": "thread_updated" }));
                }
                state.board_changed(&project_id);
                let mut body = fleet_snapshot(&state, &project_id);
                body["bot_id"] = json!(bot.id);
                Json(body).into_response()
            }
            Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
        },

        ManagerAction::Pause { bot_id } => {
            let mut bot = match find_target_bot(&state, &project_id, bot_id.as_deref()) {
                Ok(b) => b,
                Err(resp) => return resp,
            };
            bot.enabled = false;
            bot.mood = "paused".into();
            if let Err(e) = state.store.save_project_bot(&bot) {
                return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
            }
            state.board_changed(&project_id);
            Json(fleet_snapshot(&state, &project_id)).into_response()
        }

        ManagerAction::Resume { bot_id } => {
            let mut bot = match find_target_bot(&state, &project_id, bot_id.as_deref()) {
                Ok(b) => b,
                Err(resp) => return resp,
            };
            bot.enabled = true;
            bot.mood = "focused".into();
            if let Err(e) = state.store.save_project_bot(&bot) {
                return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
            }
            if bot.auto_adopt {
                let _ = adopt_and_quiet(&state, &project_id, &bot.thread_id);
            }
            state.board_changed(&project_id);
            Json(fleet_snapshot(&state, &project_id)).into_response()
        }

        ManagerAction::CheckIn { bot_id, note } => {
            let bot = match find_target_bot(&state, &project_id, bot_id.as_deref()) {
                Ok(b) => b,
                Err(resp) => return resp,
            };
            if !bot.enabled {
                return fail(StatusCode::CONFLICT, format!("Resume {} before checking in.", bot.name));
            }
            if state.store.get_thread(&bot.thread_id).ok().flatten().is_none_or(|t| t.project_id != project_id || t.status == "archived") {
                return fail(
                    StatusCode::CONFLICT,
                    format!("The {} thread is no longer active in this project. Reconfigure or recreate the bot.", bot.name),
                );
            }
            let adopted = if bot.auto_adopt { adopt_and_quiet(&state, &project_id, &bot.thread_id) } else { Vec::new() };
            let extra = note.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let prompt = match extra {
                Some(n) => format!(
                    "Grok-Bot check-in for **{}** ({}): {n}\n\nFollow your Grok-Bot Operating Doctrine: inspect live project state (`nb_thread_tree` with `scope: \"project\"`, `nb_swarm_read`), enforce Current Project Direction and Vision & Tracker, unblock/steer or trigger independent review within your mandate without interrupting active workers, and report an executive outcome-first pulse.",
                    bot.name, bot.role
                ),
                None => format!(
                    "Grok-Bot check-in for **{}** ({}): inspect live project state (`nb_thread_tree` with `scope: \"project\"`, `nb_swarm_read`), enforce Current Project Direction and Vision & Tracker, unblock/steer or trigger independent review within your mandate without interrupting active workers, and report an executive outcome-first pulse.",
                    bot.name, bot.role
                ),
            };
            let _ = state.store.record_bot_reflection(&bot.id, "working", "Manual check-in dispatched.", true);
            let req = MasterMessageReq {
                content: prompt,
                provider_id: Some(bot.provider_id.clone()),
                model: Some(bot.model.clone()),
                effort: Some(bot.effort.clone()),
                max_output_tokens: None,
                never_stop: false,
                by_agent: false,
            };
            match send_or_queue(&state, &bot.thread_id, req).await {
                Ok(started) => {
                    state.board_changed(&project_id);
                    let mut body = fleet_snapshot(&state, &project_id);
                    body["adopted"] = json!(adopted);
                    body["started"] = json!(started.is_some());
                    body["bot_id"] = json!(bot.id);
                    Json(body).into_response()
                }
                Err(err) => {
                    let _ = state.store.record_bot_reflection(
                        &bot.id,
                        "alert",
                        &format!("Check-in failed to start: {}", clip(&format!("{err:?}"), 180)),
                        false,
                    );
                    state.board_changed(&project_id);
                    err.into_response()
                }
            }
        }

        ManagerAction::Remember { bot_id, key, value } => {
            let bot = match find_target_bot(&state, &project_id, Some(&bot_id)) {
                Ok(b) => b,
                Err(resp) => return resp,
            };
            if let Err(e) = state.store.remember_bot_fact(&bot.id, &key, &value) {
                return fail(StatusCode::BAD_REQUEST, format!("{e:#}"));
            }
            state.board_changed(&project_id);
            Json(fleet_snapshot(&state, &project_id)).into_response()
        }
    }
}

fn adopt_and_quiet(state: &AppState, project_id: &str, bot_thread_id: &str) -> Vec<String> {
    let adopted = state.store.adopt_unled_project_threads(project_id, bot_thread_id).unwrap_or_default();
    for tid in &adopted {
        if let Ok(Some(t)) = state.store.get_thread(tid) {
            crate::leading::nothing_new(state, &t);
            state.emit_ws_event(&t.id, &t.project_id, json!({ "type": "thread_updated" }));
        }
    }
    adopted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grok_bot_doctrine_and_role_playbooks_cover_terry_and_fleet_roles() {
        assert!(GROK_BOT_CORE_DOCTRINE.contains("Ground truth first"));
        assert!(GROK_BOT_CORE_DOCTRINE.contains("Push momentum proactively"));
        assert!(GROK_BOT_CORE_DOCTRINE.contains("Pinned Owner Direction is law"));
        assert!(GROK_BOT_CORE_DOCTRINE.contains("Executive signal only"));

        let terry = role_doctrine("terry");
        assert!(terry.contains("Terry Playbook"));
        assert!(terry.contains("plug-and-play on any model"));

        let manager = role_doctrine("manager");
        assert!(manager.contains("Fleet Orchestrator Playbook"));
        assert_ne!(terry, manager);

        let director = role_doctrine("director");
        assert!(director.contains("Visual & Design Authority Playbook"));
        assert_ne!(director, terry);
    }

    #[test]
    fn presets_give_terry_plug_and_play_grok_bot_mandate() {
        let presets = bot_presets();
        let arr = presets.as_array().expect("presets array");
        let terry = arr.iter().find(|p| p["id"] == "terry").expect("terry preset");
        assert_eq!(terry["avatar"], "terry");
        assert!(terry["mandate"].as_str().unwrap_or("").contains("whatever model is plugged in"));
        let manager = arr.iter().find(|p| p["id"] == "manager").expect("manager preset");
        assert!(manager["mandate"].as_str().unwrap_or("").contains("Grok-Bot"));
    }
}
