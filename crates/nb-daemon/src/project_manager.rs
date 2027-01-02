//! Multi-Bot Project Fleet engine: unlimited named Project Bots per project (Project Manager,
//! Terry, Visual Director, QA Sentinel, Build Steward, Research Scout, or custom), running on any
//! NB Code provider/model with Terry-style self-awareness/memory/diary and Grok-Bot/Muse autonomous
//! scheduled check-ins — 100% native and independent inside NB Code.
use crate::access::ByAgent;
use crate::api::{MasterMessageReq, canonical_provider_id, fail, send_or_queue};
use crate::bot_brain;
use crate::new_threads::{NewThread, Opener};
use crate::orchestrator::AppState;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use nb_core::manager::{BotSettings, ProjectBot, ProjectManager, normalize_bot_avatar, normalize_bot_role};
use nb_core::{Thread, ThreadKind, TurnMode, clip, load_user_settings};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

static LAST_FAILOVER: OnceLock<Mutex<HashMap<String, DateTime<Utc>>>> = OnceLock::new();

fn claim_failover_slot(bot_id: &str, now: DateTime<Utc>) -> bool {
    let map = LAST_FAILOVER.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().expect("failover lock");
    if let Some(prev) = guard.get(bot_id)
        && now.signed_duration_since(*prev) < chrono::Duration::minutes(10)
    {
        return false;
    }
    guard.insert(bot_id.to_string(), now);
    true
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/projects/{id}/manager", get(status_api).post(change_api))
        .route("/api/bots", get(all_bots_api))
        .route("/api/bots/{bot_id}/brain", get(bot_brain_api).post(bot_brain_change_api))
        .route("/api/bots/agent-action", post(bot_agent_action_api))
}

fn default_window_for_model(model: &str) -> i64 {
    let lower = model.to_ascii_lowercase();
    if lower.contains("gemini") || lower.contains("grok-4.6") || lower.contains("grok-4.7") {
        1_000_000
    } else if lower.contains("gemma") || lower.contains("terry") {
        32_000
    } else {
        200_000
    }
}

fn bot_context_health(state: &AppState, bot: &ProjectBot, thread: Option<&Thread>, settings: &BotSettings) -> Value {
    let window = thread
        .and_then(|t| t.context_window_override)
        .filter(|w| *w > 0)
        .map(|w| w as i64)
        .unwrap_or_else(|| default_window_for_model(&bot.model));
    let items = state.store.list_thread_timeline(&bot.thread_id, 60).unwrap_or_default();
    let mut turns_since_summary = 0usize;
    let mut char_sum = 0usize;
    let mut last_tokens = 0i64;
    for item in items.iter().rev() {
        if item.role == "summary" {
            break;
        }
        if item.role == "assistant" {
            turns_since_summary += 1;
        }
        char_sum += item.content.len();
        if last_tokens == 0 && item.tokens_in > 0 {
            last_tokens = item.tokens_in + item.tokens_out;
        }
    }
    let estimated_tokens = last_tokens.max((char_sum / 4) as i64);
    let percent = if window > 0 { ((estimated_tokens * 100) / window).clamp(0, 100) } else { 0 };
    json!({
        "used_tokens": estimated_tokens,
        "window_tokens": window,
        "percent": percent,
        "turns_since_rollover": turns_since_summary,
        "auto_rollover_percent": settings.auto_rollover_percent,
        "shield_enabled": settings.auto_rollover_percent > 0,
    })
}

fn providers_json(state: &AppState) -> Vec<Value> {
    state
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
        .collect()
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
            let settings = state.store.bot_settings(&bot.id).unwrap_or_else(|_| BotSettings::default_for(&bot.id));
            let context_health = bot_context_health(state, bot, thread.as_ref(), &settings);
            let routines_count = state.store.list_bot_routines(&bot.id).map(|v| v.len()).unwrap_or(0);
            let pending_reminders_count = state.store.list_bot_reminders(&bot.id).map(|v| v.len()).unwrap_or(0);
            let latest_activity = bot_brain::read_activity(&bot.id, 1).into_iter().next();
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
                "settings": settings,
                "context_health": context_health,
                "routines_count": routines_count,
                "pending_reminders_count": pending_reminders_count,
                "latest_activity": latest_activity,
            })
        })
        .collect();

    let primary_active = primary.is_some_and(|b| {
        state.store.get_thread(&b.thread_id).ok().flatten().is_some_and(|t| t.project_id == project_id && t.status != "archived")
    });
    let available_providers = providers_json(state);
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
    let brain_files = self_bot.map(bot_brain::ensure_brain);
    let reminders_block = self_bot
        .map(|bot| {
            state
                .store
                .list_bot_reminders(&bot.id)
                .unwrap_or_default()
                .into_iter()
                .take(5)
                .map(|r| format!("- [due {}] {}", r.due_at, r.note))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();

    let mut brief = format!(
        "\n\n## Project Manager Pulse\nYou are **{bot_name}** (role: `{bot_role}`, plugged-in brain: `{bot_model}`, cadence: {cadence_label}), an independent NB Code Project Bot.\n\
         - Standing mandate: {bot_mandate}\n\
         - {playbook}\n\
         {GROK_BOT_CORE_DOCTRINE}\n\
         - Native bot tools: use `nb_bot_memory` to persist durable takeaways to your `MEMORY.md` / `HEARTBEAT.md`, `nb_bot_remind` to schedule a self-reminder when waiting on a build or PR, and `nb_bot_handoff` to hand off work cleanly to a peer bot in this project.\n"
    );
    if let Some(files) = &brain_files {
        brief.push_str(&format!("\n### Your SOUL.md\n{}\n", bot_brain::prompt_excerpt(&files.soul, 900)));
        brief.push_str(&format!("\n### Your HEARTBEAT.md\n{}\n", bot_brain::prompt_excerpt(&files.heartbeat, 900)));
        brief.push_str(&format!(
            "\n### Your MEMORY.md (survives all context rollovers)\n{}\n",
            bot_brain::prompt_excerpt(&files.memory, 1400)
        ));
    }
    if !peers.is_empty() {
        brief.push_str(&format!("- Peer project bots: {}\n", peers.join("; ")));
    }
    if !facts_block.is_empty() {
        brief.push_str(&format!("Standing facts you remember:\n{facts_block}\n"));
    }
    if !reminders_block.is_empty() {
        brief.push_str(&format!("Pending self-reminders:\n{reminders_block}\n"));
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

fn distill_outcome_line(said: &str) -> Option<String> {
    let first = said.lines().map(str::trim).find(|line| line.len() >= 18 && !line.starts_with("```") && !line.starts_with("---"))?;
    let cleaned = first.trim_start_matches(['#', '*', '-', ' ', '>']).trim();
    if cleaned.len() < 16 { None } else { Some(clip(cleaned, 240)) }
}

fn rollover_bot_context(state: &Arc<AppState>, bot: &ProjectBot, thread: &Thread, reason: &str) -> Result<(), String> {
    if thread.status == "archived" {
        return Err("Bot thread is archived.".into());
    }
    if nb_providers::has_acp_background_work(&thread.id) || crate::going_on::what(state, &thread.id).is_some() {
        return Err("Wait for this bot's background work to finish before refreshing context.".into());
    }
    let Some(_hold) = crate::orchestrator::ThreadHold::take(state, &thread.id) else {
        return Err("Wait for this bot's current turn to finish before refreshing context.".into());
    };
    let files = bot_brain::ensure_brain(bot);
    let summary = format!(
        "Context Window Shield rollover ({reason}) for **{}** (`{}`).\n\
         Your durable brain files (`SOUL.md`, `HEARTBEAT.md`, `MEMORY.md`) and standing facts remain intact and are injected fresh on your next turn.\n\n\
         Latest MEMORY.md snapshot:\n{}",
        bot.name,
        bot.role,
        bot_brain::prompt_excerpt(&files.memory, 1200)
    );
    crate::compaction::record_summary(state, thread, &summary, json!({ "kind": "bot_context_shield", "bot_id": bot.id, "reason": reason }))
        .map_err(|e| format!("{e:#}"))?;
    nb_providers::release_idle_chat(&thread.id);
    bot_brain::log_activity(
        &bot.id,
        "context_shield",
        "Context Shield refreshed window",
        &format!("Rolled context cleanly ({reason}). SOUL.md, HEARTBEAT.md & MEMORY.md preserved."),
        "satisfied",
        Some(&thread.id),
        None,
    );
    Ok(())
}

/// Post-turn hook called for every thread turn:
/// 1. For Project Bots: records reflection + Live Activity Feed, auto-distills outcomes into `MEMORY.md`,
///    runs Context Window Shield rollover when usage crosses threshold, and triggers Active Focus Failover
///    onto a fallback model if a turn hit a transient error.
/// 2. For non-bot worker threads: fires reactive `on_thread_error` wakeup to the project's active bot
///    (owning bot -> Terry -> Manager) with a 5-minute anti-spam cooldown.
pub fn after_thread_turn(
    state: &Arc<AppState>,
    thread: &Thread,
    said: &str,
    succeeded: bool,
    attention_kind: &str,
    attention_detail: &str,
) {
    if let Ok(Some(bot)) = state.store.project_bot_by_thread(&thread.id) {
        let settings = state.store.bot_settings(&bot.id).unwrap_or_else(|_| BotSettings::default_for(&bot.id));
        if succeeded {
            let summary = distill_outcome_line(said).unwrap_or_else(|| "Completed check-in and updated project state.".into());
            let _ = state.store.record_bot_reflection(&bot.id, "satisfied", &summary, false);
            bot_brain::log_activity(&bot.id, "turn_done", "Check-in completed", &summary, "satisfied", Some(&thread.id), None);
            if said.trim().len() >= 48 {
                let _ = bot_brain::append_memory_note(&bot, &summary);
            }
            // Context Window Shield: automatically roll fresh context before a bot ever hits a wall.
            if settings.auto_rollover_percent > 0
                && !matches!(attention_kind, "approval" | "input" | "working")
                && !crate::api::is_stopped(state, &thread.id)
            {
                let health = bot_context_health(state, &bot, Some(thread), &settings);
                let pct = health["percent"].as_i64().unwrap_or(0);
                let turns = health["turns_since_rollover"].as_u64().unwrap_or(0);
                if pct >= settings.auto_rollover_percent || turns >= 20 {
                    let _ = rollover_bot_context(state, &bot, thread, &format!("auto at {pct}% / {turns} turns"));
                }
            }
        } else {
            let err_summary = clip(attention_detail, 240);
            let _ = state.store.record_bot_reflection(&bot.id, "alert", &format!("Hit an issue: {err_summary}"), false);
            bot_brain::log_activity(&bot.id, "turn_error", "Turn encountered an error", &err_summary, "alert", Some(&thread.id), None);
            // Active Focus Failover: only on genuine terminal error (not built-in retries/stopped), at most once per 10 min.
            if attention_kind == "error"
                && !crate::api::is_stopped(state, &bot.thread_id)
                && !settings.fallback_provider_id.is_empty()
                && !settings.fallback_model.is_empty()
                && (settings.fallback_provider_id != bot.provider_id || settings.fallback_model != bot.model)
                && state.find_provider(&settings.fallback_provider_id).is_some_and(|p| p.enabled)
                && !state.is_busy(&bot.thread_id)
                && claim_failover_slot(&bot.id, Utc::now())
            {
                let state_clone = state.clone();
                let bot_clone = bot.clone();
                let fb_provider = settings.fallback_provider_id.clone();
                let fb_model = settings.fallback_model.clone();
                let err_copy = err_summary.clone();
                tokio::spawn(async move {
                    bot_brain::log_activity(
                        &bot_clone.id,
                        "failover",
                        "Active Focus failover engaged",
                        &format!("Primary brain hit an error ({err_copy}); retrying on {fb_provider}/{fb_model}."),
                        "working",
                        Some(&bot_clone.thread_id),
                        None,
                    );
                    let req = MasterMessageReq {
                        content: format!(
                            "[Active Focus Failover] Your primary model encountered an error ({err_copy}). \
                             Continue seamlessly on fallback brain `{fb_provider}/{fb_model}`: inspect live project state (`nb_thread_tree` with `scope: \"project\"`), complete the pending check-in cleanly, and report outcome."
                        ),
                        provider_id: Some(fb_provider),
                        model: Some(fb_model),
                        effort: Some(bot_clone.effort.clone()),
                        max_output_tokens: None,
                        never_stop: false,
                        by_agent: true,
                    };
                    let _ = send_or_queue(&state_clone, &bot_clone.thread_id, req).await;
                    state_clone.board_changed(&bot_clone.project_id);
                });
            }
        }
        state.board_changed(&bot.project_id);
        return;
    }

    // Reactive Event Engine: if a non-bot project worker hits an error, wake the responsible active bot automatically.
    if attention_kind != "error" || thread.status == "archived" || state.store.quotes_strangers(&thread.id) {
        return;
    }
    let Ok(bots) = state.store.list_project_bots(&thread.project_id) else {
        return;
    };
    let candidate = bots
        .iter()
        .find(|b| b.enabled && thread.led_by.as_deref() == Some(b.thread_id.as_str()))
        .or_else(|| bots.iter().find(|b| b.enabled && b.role == "terry"))
        .or_else(|| bots.iter().find(|b| b.enabled && b.role == "manager"))
        .cloned();
    let Some(bot) = candidate else {
        return;
    };
    let settings = state.store.bot_settings(&bot.id).unwrap_or_else(|_| BotSettings::default_for(&bot.id));
    if !settings.react_on_error || !bot_ready_for_autonomous_wake(state, &bot) {
        return;
    }
    let now = Utc::now();
    if !state.store.claim_bot_event_slot(&bot.id, now, 5).unwrap_or(false) {
        return;
    }
    let err_note = clip(attention_detail, 240);
    bot_brain::log_activity(
        &bot.id,
        "event_trigger",
        &format!("Auto-woke on thread error: {}", clip(&thread.title, 60)),
        &err_note,
        "working",
        Some(&thread.id),
        None,
    );
    let state_clone = state.clone();
    let thread_id = thread.id.clone();
    let thread_title = thread.title.clone();
    tokio::spawn(async move {
        let req = MasterMessageReq {
            content: format!(
                "Reactive Event Trigger (`on_thread_error`): worker thread **{}** (`{}`) just errored: {err_note}\n\n\
                 Inspect the thread (`nb_thread_read` / `nb_thread_tree`), diagnose whether it is an infra/disk/auth/model blocker or code issue, \
                 unblock or steer it cleanly (or hand off via `nb_bot_handoff`), and save any reusable lesson to `MEMORY.md`.",
                clip(&thread_title, 80),
                thread_id
            ),
            provider_id: Some(bot.provider_id.clone()),
            model: Some(bot.model.clone()),
            effort: Some(bot.effort.clone()),
            max_output_tokens: None,
            never_stop: false,
            by_agent: true,
        };
        let _ = send_or_queue(&state_clone, &bot.thread_id, req).await;
        state_clone.board_changed(&bot.project_id);
    });
}

fn bot_ready_for_autonomous_wake(state: &AppState, bot: &ProjectBot) -> bool {
    bot.enabled
        && !state.is_busy(&bot.thread_id)
        && !crate::api::is_stopped(state, &bot.thread_id)
        && state.find_provider(&bot.provider_id).is_some_and(|p| p.enabled)
        && state.store.get_thread(&bot.thread_id).ok().flatten().is_some_and(|t| t.project_id == bot.project_id && t.status != "archived")
}

/// Background autonomous scheduler (Grok Bot / Muse / Terry event & cadence loop):
/// Ticks every 60s to fire due (1) dynamic self-reminders, (2) named bot routines, and (3) heartbeat cadences.
pub fn spawn_bot_scheduler(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        interval.tick().await;
        loop {
            interval.tick().await;
            let now = Utc::now();

            // 1. Dynamic self-reminders (marked fired ONLY after dispatch starts)
            if let Ok(due_reminders) = state.store.due_bot_reminders(now) {
                for (bot, rem) in due_reminders {
                    if !bot_ready_for_autonomous_wake(&state, &bot) {
                        continue;
                    }
                    let req = MasterMessageReq {
                        content: format!(
                            "Self-reminder triggered for **{}**: {}\n\nFollow your Grok-Bot Operating Doctrine, verify live state with tools, act cleanly, and log durable takeaways to `MEMORY.md`.",
                            bot.name, rem.note
                        ),
                        provider_id: Some(bot.provider_id.clone()),
                        model: Some(bot.model.clone()),
                        effort: Some(bot.effort.clone()),
                        max_output_tokens: None,
                        never_stop: false,
                        by_agent: true,
                    };
                    match send_or_queue(&state, &bot.thread_id, req).await {
                        Ok(Some(_)) => {
                            let _ = state.store.mark_bot_reminder_fired(&rem.id, now);
                            bot_brain::log_activity(
                                &bot.id,
                                "reminder",
                                "Self-reminder triggered",
                                &rem.note,
                                "working",
                                Some(&bot.thread_id),
                                None,
                            );
                        }
                        Ok(None) => {}
                        Err(err) => {
                            bot_brain::log_activity(
                                &bot.id,
                                "turn_error",
                                "Reminder failed to start",
                                &format!("{err:?}"),
                                "alert",
                                Some(&bot.thread_id),
                                None,
                            );
                        }
                    }
                    state.board_changed(&bot.project_id);
                }
            }

            // 2. Named recurring routines (marked ran ONLY after dispatch starts)
            if let Ok(due_routines) = state.store.due_bot_routines(now) {
                for (bot, rtn) in due_routines {
                    if !bot_ready_for_autonomous_wake(&state, &bot) {
                        continue;
                    }
                    let req = MasterMessageReq {
                        content: format!(
                            "Scheduled Routine **{}** (every {}m) for **{}**:\n\n{}\n\nFollow your Grok-Bot Operating Doctrine & `HEARTBEAT.md`. Verify with real tools and leave an outcome-first pulse.",
                            rtn.name, rtn.interval_minutes, bot.name, rtn.prompt
                        ),
                        provider_id: Some(bot.provider_id.clone()),
                        model: Some(bot.model.clone()),
                        effort: Some(bot.effort.clone()),
                        max_output_tokens: None,
                        never_stop: false,
                        by_agent: true,
                    };
                    match send_or_queue(&state, &bot.thread_id, req).await {
                        Ok(Some(_)) => {
                            let _ = state.store.mark_bot_routine_ran(&rtn.id, now);
                            bot_brain::log_activity(
                                &bot.id,
                                "routine",
                                &format!("Routine started: {}", rtn.name),
                                &clip(&rtn.prompt, 240),
                                "working",
                                Some(&bot.thread_id),
                                None,
                            );
                        }
                        Ok(None) => {}
                        Err(err) => {
                            bot_brain::log_activity(
                                &bot.id,
                                "turn_error",
                                "Routine failed to start",
                                &format!("{err:?}"),
                                "alert",
                                Some(&bot.thread_id),
                                None,
                            );
                        }
                    }
                    state.board_changed(&bot.project_id);
                }
            }

            // 3. Standing heartbeat cadence
            let Ok(due) = state.store.due_scheduled_bots(now) else {
                continue;
            };
            for bot in due {
                if !bot_ready_for_autonomous_wake(&state, &bot) || state.store.get_project(&bot.project_id).ok().flatten().is_none() {
                    continue;
                }
                if bot.auto_adopt {
                    let _ = adopt_and_quiet(&state, &bot.project_id, &bot.thread_id);
                }
                let prompt = format!(
                    "Scheduled autonomous Grok-Bot check-in for **{}** (role: `{}`).\n\n\
                     Follow your Grok-Bot Operating Doctrine & `HEARTBEAT.md`: (1) inspect live state via `nb_thread_tree` (`scope: \"project\"`) and `nb_swarm_read`, \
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
                    by_agent: true,
                };
                match send_or_queue(&state, &bot.thread_id, req).await {
                    Ok(Some(_)) => {
                        let _ = state.store.record_bot_reflection(
                            &bot.id,
                            "working",
                            &format!("Scheduled {}m autonomous check-in started.", bot.cadence_minutes),
                            true,
                        );
                        bot_brain::log_activity(
                            &bot.id,
                            "checkin",
                            &format!("Scheduled {}m heartbeat check-in", bot.cadence_minutes),
                            "Evaluating HEARTBEAT.md checklist across project threads.",
                            "working",
                            Some(&bot.thread_id),
                            None,
                        );
                    }
                    Ok(None) => {}
                    Err(err) => {
                        let _ = state.store.record_bot_reflection(
                            &bot.id,
                            "alert",
                            &format!("Scheduled check-in failed to start: {}", clip(&format!("{err:?}"), 180)),
                            true,
                        );
                        bot_brain::log_activity(
                            &bot.id,
                            "turn_error",
                            "Heartbeat failed to start",
                            &format!("{err:?}"),
                            "alert",
                            Some(&bot.thread_id),
                            None,
                        );
                    }
                }
                state.board_changed(&bot.project_id);
            }
        }
    });
}

fn bot_brain_payload(state: &AppState, bot: &ProjectBot) -> Value {
    let project_title = state.store.get_project(&bot.project_id).ok().flatten().map(|p| p.title).unwrap_or_else(|| bot.project_id.clone());
    let thread = state.store.get_thread(&bot.thread_id).ok().flatten().filter(|t| t.project_id == bot.project_id && t.status != "archived");
    let (live_status, live_detail) = thread.as_ref().map(|t| live_thread_state(state, t)).unwrap_or(("idle", String::new()));
    let settings = state.store.bot_settings(&bot.id).unwrap_or_else(|_| BotSettings::default_for(&bot.id));
    let context_health = bot_context_health(state, bot, thread.as_ref(), &settings);
    let brain = bot_brain::ensure_brain(bot);
    let activity = bot_brain::read_activity(&bot.id, 60);
    let routines = state.store.list_bot_routines(&bot.id).unwrap_or_default();
    let reminders = state.store.list_bot_reminders(&bot.id).unwrap_or_default();
    let facts: Vec<Value> = state
        .store
        .bot_facts(&bot.id)
        .unwrap_or_default()
        .into_iter()
        .map(|f| json!({ "key": f.key, "content": f.content, "updated_at": f.updated_at }))
        .collect();
    let peers: Vec<Value> = state
        .store
        .list_project_bots(&bot.project_id)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.id != bot.id)
        .map(|p| json!({ "id": p.id, "name": p.name, "role": p.role, "avatar": p.avatar, "model": p.model, "enabled": p.enabled }))
        .collect();
    let fleet = fleet_snapshot(state, &bot.project_id);
    json!({
        "bot": {
            "id": bot.id,
            "project_id": bot.project_id,
            "project_title": project_title,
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
            "mood": if !bot.enabled { "paused" } else if live_status == "working" { "working" } else if live_status == "error" { "alert" } else { bot.mood.as_str() },
            "thread_active": thread.is_some(),
            "live_status": live_status,
            "live_detail": live_detail,
            "last_checkin_at": bot.last_checkin_at,
        },
        "brain": brain,
        "activity": activity,
        "routines": routines,
        "reminders": reminders,
        "settings": settings,
        "context_health": context_health,
        "facts": facts,
        "peers": peers,
        "threads": fleet["threads"],
        "available_providers": providers_json(state),
        "presets": bot_presets(),
    })
}

async fn all_bots_api(State(state): State<Arc<AppState>>, by: ByAgent) -> Response {
    if let Err(no) = crate::memory_api::only_the_person(by) {
        return no;
    }
    let projects = state.store.list_projects().unwrap_or_default();
    let proj_titles: HashMap<String, String> = projects.iter().map(|p| (p.id.clone(), p.title.clone())).collect();
    let bots = state.store.list_all_bots().unwrap_or_default();
    let (mut active, mut working, mut errored, mut pending_reminders, mut routines_count) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut rows = Vec::new();
    for bot in bots {
        let Some(project_title) = proj_titles.get(&bot.project_id) else {
            continue;
        };
        let thread =
            state.store.get_thread(&bot.thread_id).ok().flatten().filter(|t| t.project_id == bot.project_id && t.status != "archived");
        let thread_active = thread.is_some();
        let (live_status, live_detail) = thread.as_ref().map(|t| live_thread_state(&state, t)).unwrap_or(("idle", String::new()));
        if bot.enabled && thread_active {
            active += 1;
        }
        if live_status == "working" {
            working += 1;
        } else if live_status == "error" {
            errored += 1;
        }
        let settings = state.store.bot_settings(&bot.id).unwrap_or_else(|_| BotSettings::default_for(&bot.id));
        let ctx = bot_context_health(&state, &bot, thread.as_ref(), &settings);
        let r_cnt = state.store.list_bot_routines(&bot.id).map(|v| v.len()).unwrap_or(0);
        let rem_cnt = state.store.list_bot_reminders(&bot.id).map(|v| v.len()).unwrap_or(0);
        routines_count += r_cnt;
        pending_reminders += rem_cnt;
        let managed_count = state
            .store
            .list_threads(&bot.project_id, false)
            .unwrap_or_default()
            .into_iter()
            .filter(|t| t.status != "archived" && t.led_by.as_deref() == Some(bot.thread_id.as_str()))
            .count();
        let latest_activity = bot_brain::read_activity(&bot.id, 1).into_iter().next();
        rows.push(json!({
            "id": bot.id,
            "project_id": bot.project_id,
            "project_title": project_title,
            "thread_id": bot.thread_id,
            "name": bot.name,
            "role": bot.role,
            "avatar": bot.avatar,
            "mandate": bot.mandate,
            "provider_id": bot.provider_id,
            "model": bot.model,
            "cadence_minutes": bot.cadence_minutes,
            "auto_adopt": bot.auto_adopt,
            "enabled": bot.enabled,
            "mood": if !bot.enabled { "paused" } else if live_status == "working" { "working" } else if live_status == "error" { "alert" } else { bot.mood.as_str() },
            "thread_active": thread_active,
            "live_status": live_status,
            "live_detail": live_detail,
            "managed_count": managed_count,
            "routines_count": r_cnt,
            "pending_reminders_count": rem_cnt,
            "context_health": ctx,
            "settings": settings,
            "latest_activity": latest_activity,
            "last_checkin_at": bot.last_checkin_at,
        }));
    }
    let project_list: Vec<Value> = projects.into_iter().map(|p| json!({ "id": p.id, "title": p.title })).collect();
    Json(json!({
        "bots": rows,
        "projects": project_list,
        "presets": bot_presets(),
        "available_providers": providers_json(&state),
        "summary": {
            "total": rows.len(),
            "active": active,
            "working": working,
            "errored": errored,
            "routines_count": routines_count,
            "pending_reminders": pending_reminders,
        }
    }))
    .into_response()
}

async fn bot_brain_api(State(state): State<Arc<AppState>>, Path(bot_id): Path<String>, by: ByAgent) -> Response {
    if let Err(no) = crate::memory_api::only_the_person(by) {
        return no;
    }
    let Ok(Some(bot)) = state.store.project_bot(&bot_id) else {
        return fail(StatusCode::NOT_FOUND, "Bot not found.");
    };
    Json(bot_brain_payload(&state, &bot)).into_response()
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum BotBrainAction {
    SaveFile {
        file: String,
        content: String,
    },
    SaveSettings {
        fallback_provider_id: Option<String>,
        fallback_model: Option<String>,
        auto_rollover_percent: Option<i64>,
        react_on_error: Option<bool>,
        react_on_review: Option<bool>,
    },
    AddRoutine {
        name: String,
        prompt: String,
        interval_minutes: i64,
    },
    ToggleRoutine {
        routine_id: String,
        enabled: bool,
    },
    DeleteRoutine {
        routine_id: String,
    },
    AddReminder {
        note: String,
        in_minutes: i64,
    },
    CancelReminder {
        reminder_id: String,
    },
    Handoff {
        target_bot_id: String,
        message: String,
    },
    RolloverNow,
    SendPrompt {
        prompt: String,
    },
}

async fn bot_brain_change_api(
    State(state): State<Arc<AppState>>,
    Path(bot_id): Path<String>,
    by: ByAgent,
    Json(action): Json<BotBrainAction>,
) -> Response {
    if let Err(no) = crate::memory_api::only_the_person(by) {
        return no;
    }
    let Ok(Some(bot)) = state.store.project_bot(&bot_id) else {
        return fail(StatusCode::NOT_FOUND, "Bot not found.");
    };
    match action {
        BotBrainAction::SaveFile { file, content } => {
            if let Err(msg) = bot_brain::write_brain_file(&bot, &file, &content) {
                return fail(StatusCode::BAD_REQUEST, msg);
            }
            bot_brain::log_activity(
                &bot.id,
                "memory",
                &format!("Updated {file} brain file"),
                "Owner saved persistent brain file.",
                "focused",
                None,
                None,
            );
            state.board_changed(&bot.project_id);
            Json(bot_brain_payload(&state, &bot)).into_response()
        }
        BotBrainAction::SaveSettings { fallback_provider_id, fallback_model, auto_rollover_percent, react_on_error, react_on_review } => {
            let mut settings = state.store.bot_settings(&bot.id).unwrap_or_else(|_| BotSettings::default_for(&bot.id));
            if let Some(p) = fallback_provider_id {
                settings.fallback_provider_id = if p.trim().is_empty() { String::new() } else { canonical_provider_id(&state, p.trim()) };
            }
            if let Some(m) = fallback_model {
                settings.fallback_model = m.trim().to_string();
            }
            if let Some(pct) = auto_rollover_percent {
                settings.auto_rollover_percent = pct;
            }
            if let Some(v) = react_on_error {
                settings.react_on_error = v;
            }
            if let Some(v) = react_on_review {
                settings.react_on_review = v;
            }
            if let Err(e) = state.store.save_bot_settings(&settings) {
                return fail(StatusCode::BAD_REQUEST, format!("{e:#}"));
            }
            bot_brain::log_activity(
                &bot.id,
                "settings",
                "Updated autonomy & failover settings",
                &format!(
                    "Context Shield: {}% · Failover: {} · Auto-react errors: {}",
                    settings.auto_rollover_percent,
                    if settings.fallback_model.is_empty() {
                        "off".into()
                    } else {
                        format!("{}/{}", settings.fallback_provider_id, settings.fallback_model)
                    },
                    settings.react_on_error
                ),
                "focused",
                None,
                None,
            );
            state.board_changed(&bot.project_id);
            Json(bot_brain_payload(&state, &bot)).into_response()
        }
        BotBrainAction::AddRoutine { name, prompt, interval_minutes } => {
            match state.store.add_bot_routine(&bot.id, &name, &prompt, interval_minutes) {
                Ok(rtn) => {
                    bot_brain::log_activity(
                        &bot.id,
                        "routine",
                        &format!("Added routine: {}", rtn.name),
                        &format!("Runs every {}m", rtn.interval_minutes),
                        "focused",
                        None,
                        None,
                    );
                    state.board_changed(&bot.project_id);
                    Json(bot_brain_payload(&state, &bot)).into_response()
                }
                Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
            }
        }
        BotBrainAction::ToggleRoutine { routine_id, enabled } => {
            let _ = state.store.toggle_bot_routine(&bot.id, &routine_id, enabled);
            state.board_changed(&bot.project_id);
            Json(bot_brain_payload(&state, &bot)).into_response()
        }
        BotBrainAction::DeleteRoutine { routine_id } => {
            let _ = state.store.delete_bot_routine(&bot.id, &routine_id);
            state.board_changed(&bot.project_id);
            Json(bot_brain_payload(&state, &bot)).into_response()
        }
        BotBrainAction::AddReminder { note, in_minutes } => {
            let mins = in_minutes.clamp(1, 10080);
            let due = Utc::now() + chrono::Duration::minutes(mins);
            match state.store.add_bot_reminder(&bot.id, &note, due) {
                Ok(rem) => {
                    bot_brain::log_activity(&bot.id, "reminder", &format!("Reminder set (+{mins}m)"), &rem.note, "focused", None, None);
                    state.board_changed(&bot.project_id);
                    Json(bot_brain_payload(&state, &bot)).into_response()
                }
                Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
            }
        }
        BotBrainAction::CancelReminder { reminder_id } => {
            let _ = state.store.cancel_bot_reminder(&bot.id, &reminder_id);
            state.board_changed(&bot.project_id);
            Json(bot_brain_payload(&state, &bot)).into_response()
        }
        BotBrainAction::Handoff { target_bot_id, message } => {
            match dispatch_bot_handoff(&state, &bot, &target_bot_id, &message, false, None).await {
                Ok(()) => Json(bot_brain_payload(&state, &bot)).into_response(),
                Err(resp) => resp,
            }
        }
        BotBrainAction::RolloverNow => {
            let Some(thread) = state.store.get_thread(&bot.thread_id).ok().flatten() else {
                return fail(StatusCode::CONFLICT, "Bot thread is no longer active.");
            };
            if let Err(msg) = rollover_bot_context(&state, &bot, &thread, "manual refresh") {
                return fail(StatusCode::CONFLICT, msg);
            }
            state.board_changed(&bot.project_id);
            Json(bot_brain_payload(&state, &bot)).into_response()
        }
        BotBrainAction::SendPrompt { prompt } => {
            let clean = prompt.trim();
            if clean.is_empty() {
                return fail(StatusCode::BAD_REQUEST, "Write an instruction for the bot.");
            }
            if !bot.enabled {
                return fail(StatusCode::CONFLICT, format!("Resume {} before sending a command.", bot.name));
            }
            bot_brain::log_activity(&bot.id, "command", "Direct command sent", &clip(clean, 240), "working", Some(&bot.thread_id), None);
            let req = MasterMessageReq {
                content: clean.to_string(),
                provider_id: Some(bot.provider_id.clone()),
                model: Some(bot.model.clone()),
                effort: Some(bot.effort.clone()),
                max_output_tokens: None,
                never_stop: false,
                by_agent: false,
            };
            match send_or_queue(&state, &bot.thread_id, req).await {
                Ok(_) => {
                    state.board_changed(&bot.project_id);
                    Json(bot_brain_payload(&state, &bot)).into_response()
                }
                Err(err) => err.into_response(),
            }
        }
    }
}

async fn dispatch_bot_handoff(
    state: &Arc<AppState>,
    from: &ProjectBot,
    target_selector: &str,
    message: &str,
    by_agent: bool,
    asker: Option<&crate::in_sandbox::Asker>,
) -> Result<(), Response> {
    let msg = message.trim();
    if msg.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "Provide a handoff message."));
    }
    let selector = target_selector.trim();
    let bots = state.store.list_project_bots(&from.project_id).unwrap_or_default();
    let target = bots
        .into_iter()
        .find(|b| b.id != from.id && (b.id == selector || b.name.eq_ignore_ascii_case(selector) || b.role.eq_ignore_ascii_case(selector)));
    let Some(target) = target else {
        return Err(fail(StatusCode::NOT_FOUND, format!("No peer bot `{selector}` found in this project.")));
    };
    if !target.enabled {
        return Err(fail(StatusCode::CONFLICT, format!("{} is paused. Resume it first.", target.name)));
    }
    if state.store.get_thread(&target.thread_id).ok().flatten().is_none_or(|t| t.project_id != from.project_id || t.status == "archived") {
        return Err(fail(StatusCode::CONFLICT, format!("{}'s thread is no longer active.", target.name)));
    }
    if let Some(a) = asker
        && let Err(refused) = a.may_direct(state, &target.thread_id)
    {
        return Err(refused.into_response());
    }
    let req = MasterMessageReq {
        content: format!(
            "Bot-to-Bot Handoff from **{}** (`{}`):\n\n{}\n\nAct within your mandate, verify with real tools, and save durable outcomes to `MEMORY.md`.",
            from.name, from.role, msg
        ),
        provider_id: Some(target.provider_id.clone()),
        model: Some(target.model.clone()),
        effort: Some(target.effort.clone()),
        max_output_tokens: None,
        never_stop: false,
        by_agent,
    };
    match send_or_queue(state, &target.thread_id, req).await {
        Ok(_) => {
            bot_brain::log_activity(
                &from.id,
                "handoff",
                &format!("Handed off to {}", target.name),
                &clip(msg, 260),
                "satisfied",
                Some(&target.thread_id),
                Some(&target.name),
            );
            bot_brain::log_activity(
                &target.id,
                "handoff",
                &format!("Handoff from {}", from.name),
                &clip(msg, 260),
                "working",
                Some(&from.thread_id),
                Some(&from.name),
            );
            state.board_changed(&from.project_id);
            Ok(())
        }
        Err(err) => Err(err.into_response()),
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum BotAgentAction {
    MemoryRead,
    MemoryAppend { note: String },
    MemorySet { file: String, content: String },
    Remind { note: String, in_minutes: i64 },
    Handoff { target_bot: String, message: String },
}

/// Strictly scoped MCP endpoint for bots calling `nb_bot_memory`, `nb_bot_remind`, or `nb_bot_handoff`.
/// Resolves the calling bot exclusively from `chat_of_agent`, rejects subagent helpers and paused bots,
/// and enforces sandbox direction rules on handoffs.
async fn bot_agent_action_api(
    State(state): State<Arc<AppState>>,
    asker: crate::in_sandbox::Asker,
    headers: HeaderMap,
    Json(action): Json<BotAgentAction>,
) -> Response {
    if headers.contains_key(crate::nb_mcp::HELPER_HEADER) {
        return fail(StatusCode::FORBIDDEN, "Subagent helpers cannot mutate a parent bot's brain or dispatch bot handoffs.");
    }
    let Ok(Some(chat)) = crate::memory_api::chat_of_agent(&state, &headers, None) else {
        return fail(StatusCode::FORBIDDEN, "Bot tools require an active NB Code bot thread.");
    };
    if state.store.quotes_strangers(&chat.id) {
        return fail(StatusCode::FORBIDDEN, "Threads with outside content cannot mutate bot state.");
    }
    let Ok(Some(bot)) = state.store.project_bot_by_thread(&chat.id) else {
        return fail(StatusCode::FORBIDDEN, "Only a registered Project Bot thread can call this tool.");
    };
    if !bot.enabled {
        return fail(StatusCode::CONFLICT, format!("{} is paused. Resume it before using bot tools.", bot.name));
    }
    match action {
        BotAgentAction::MemoryRead => {
            let brain = bot_brain::ensure_brain(&bot);
            let reminders = state.store.list_bot_reminders(&bot.id).unwrap_or_default();
            Json(json!({ "ok": true, "bot": bot.name, "brain": brain, "reminders": reminders })).into_response()
        }
        BotAgentAction::MemoryAppend { note } => match bot_brain::append_memory_note(&bot, &note) {
            Ok(brain) => {
                bot_brain::log_activity(
                    &bot.id,
                    "memory",
                    "Saved durable note to MEMORY.md",
                    &clip(&note, 240),
                    "focused",
                    Some(&chat.id),
                    None,
                );
                state.board_changed(&bot.project_id);
                Json(json!({ "ok": true, "bot": bot.name, "memory_bytes": brain.memory.len() })).into_response()
            }
            Err(msg) => fail(StatusCode::BAD_REQUEST, msg),
        },
        BotAgentAction::MemorySet { file, content } => match bot_brain::write_brain_file(&bot, &file, &content) {
            Ok(_) => {
                bot_brain::log_activity(
                    &bot.id,
                    "memory",
                    &format!("Updated {file}"),
                    "Bot updated its persistent brain file.",
                    "focused",
                    Some(&chat.id),
                    None,
                );
                state.board_changed(&bot.project_id);
                Json(json!({ "ok": true, "bot": bot.name, "file": file })).into_response()
            }
            Err(msg) => fail(StatusCode::BAD_REQUEST, msg),
        },
        BotAgentAction::Remind { note, in_minutes } => {
            let mins = in_minutes.clamp(1, 10080);
            let due = Utc::now() + chrono::Duration::minutes(mins);
            match state.store.add_bot_reminder(&bot.id, &note, due) {
                Ok(rem) => {
                    bot_brain::log_activity(
                        &bot.id,
                        "reminder",
                        &format!("Self-reminder scheduled (+{mins}m)"),
                        &rem.note,
                        "focused",
                        Some(&chat.id),
                        None,
                    );
                    state.board_changed(&bot.project_id);
                    Json(json!({ "ok": true, "reminder": rem })).into_response()
                }
                Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
            }
        }
        BotAgentAction::Handoff { target_bot, message } => {
            match dispatch_bot_handoff(&state, &bot, &target_bot, &message, true, Some(&asker)).await {
                Ok(()) => Json(json!({ "ok": true, "from": bot.name, "target": target_bot })).into_response(),
                Err(resp) => resp,
            }
        }
    }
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
