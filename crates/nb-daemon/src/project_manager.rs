//! Dedicated Project Manager Bot (e.g. Grok or Helium) that tracks and coordinates every thread
//! in a project without losing sight of Vision & Tracker or Current Project Direction.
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
use nb_core::manager::ProjectManager;
use nb_core::{Thread, ThreadKind, TurnMode, clip, load_user_settings};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/projects/{id}/manager", get(status_api).post(change_api))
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

fn fleet_snapshot(state: &AppState, project_id: &str, manager: Option<&ProjectManager>) -> Value {
    let mgr_id = manager.map(|m| m.thread_id.as_str());
    let all = state.store.list_threads(project_id, false).unwrap_or_default();
    let mut managed = 0usize;
    let mut unled = 0usize;
    let mut working = 0usize;
    let mut needs_input = 0usize;
    let mut errored = 0usize;
    let mut rows = Vec::new();
    for thread in all {
        if thread.status == "archived" || Some(thread.id.as_str()) == mgr_id || state.store.quotes_strangers(&thread.id) {
            continue;
        }
        let is_managed = mgr_id.is_some_and(|id| thread.led_by.as_deref() == Some(id));
        let is_unled = thread.kind != ThreadKind::Master && thread.led_by.is_none();
        if is_managed {
            managed += 1;
        } else if is_unled {
            unled += 1;
        }
        let (status, detail) = live_thread_state(state, &thread);
        if status == "working" {
            working += 1;
        } else if matches!(status, "input" | "approval") {
            needs_input += 1;
        } else if status == "error" {
            errored += 1;
        }
        rows.push(json!({
            "id": thread.id,
            "title": thread.title,
            "kind": thread.kind,
            "led_by": thread.led_by,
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
    let thread_active = mgr_id
        .is_some_and(|id| state.store.get_thread(id).ok().flatten().is_some_and(|t| t.project_id == project_id && t.status != "archived"));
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
        "manager": manager,
        "thread_active": thread_active,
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

/// Live, server-grounded fleet snapshot injected on every turn of the Project Manager Bot
/// so it never loses track of the project, its directions, or its active threads across resets.
pub fn pulse_brief(state: &AppState, project_id: &str, manager_thread_id: &str) -> String {
    let all = state.store.list_threads(project_id, false).unwrap_or_default();
    let mut entries: Vec<(u8, String, String)> = Vec::new();
    let (mut managed, mut unled, mut working, mut waiting, mut errored) = (0usize, 0usize, 0usize, 0usize, 0usize);

    for thread in all {
        if thread.status == "archived" || thread.id == manager_thread_id || state.store.quotes_strangers(&thread.id) {
            continue;
        }
        let is_managed = thread.led_by.as_deref() == Some(manager_thread_id);
        let is_unled = thread.kind != ThreadKind::Master && thread.led_by.is_none();
        if is_managed {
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
            "master"
        } else if is_managed {
            "managed"
        } else if thread.led_by.is_some() {
            "led-other"
        } else {
            "unmanaged"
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
    let mut brief = format!(
        "\n\n## Project Manager Pulse\nYou are this project's dedicated Manager Bot. Keep every thread aligned with Vision & Tracker and Current Project Direction without losing track of the project.\n\
         - Call `nb_thread_tree` with `scope: \"project\"` to inspect every active thread (led and unmanaged) and pending inputs.\n\
         - Use `nb_thread_manage` (`action: \"lead\"`) to adopt unmanaged threads, `nb_thread_send` to unblock or correct drifting threads using Current Project Direction (`nb_swarm_read`), and `@director` / `@review` for visual or code checks.\n\
         - Never contradict pinned owner directions. Escalate only real owner decisions (spending, publishing, credentials, or product direction).\n\
         {summary}\n"
    );
    if shown.is_empty() {
        brief.push_str("- No other active threads in this project yet.\n");
    } else {
        brief.push_str(&shown.join("\n"));
        brief.push('\n');
    }
    brief
}

async fn status_api(State(state): State<Arc<AppState>>, Path(project_id): Path<String>, by: ByAgent, headers: HeaderMap) -> Response {
    if by.0 {
        let Ok(Some(chat)) = crate::memory_api::chat_of_agent(&state, &headers, None) else {
            return fail(StatusCode::FORBIDDEN, "Project manager status requires a project chat.");
        };
        if chat.project_id != project_id || state.store.quotes_strangers(&chat.id) {
            return fail(StatusCode::FORBIDDEN, "This chat cannot read another project's manager.");
        }
    }
    if state.store.get_project(&project_id).ok().flatten().is_none() {
        return fail(StatusCode::NOT_FOUND, "Project not found.");
    }
    let manager = match state.store.project_manager(&project_id) {
        Ok(m) => m,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    Json(fleet_snapshot(&state, &project_id, manager.as_ref())).into_response()
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum ManagerAction {
    Configure { provider_id: String, model: String, effort: Option<String>, auto_adopt: Option<bool>, enabled: Option<bool> },
    AdoptAll,
    CheckIn { note: Option<String> },
    Pause,
    Resume,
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
        ManagerAction::Configure { provider_id, model, effort, auto_adopt, enabled } => {
            let provider_id = canonical_provider_id(&state, provider_id.trim());
            let Some(provider) = state.find_provider(&provider_id) else {
                return fail(StatusCode::BAD_REQUEST, format!("Unknown provider `{provider_id}`."));
            };
            if !provider.enabled {
                return fail(StatusCode::BAD_REQUEST, format!("Provider `{}` is disabled in Settings.", provider.display_name));
            }
            let model = if model.trim().is_empty() { provider.default_model.clone() } else { model.trim().to_string() };
            let gov = load_user_settings().model_governance;
            let picks_itself = matches!(provider_id.as_str(), "persistent-orchestrator" | "frontier-orchestrator");
            if !picks_itself && !gov.is_model_enabled(&provider_id, &model) {
                return fail(StatusCode::BAD_REQUEST, format!("Model `{model}` is disabled in Settings."));
            }
            let effort = gov.resolve_effort(effort.as_deref().unwrap_or(&project.default_effort));
            let existing = state.store.project_manager(&project_id).ok().flatten();
            let auto_adopt = auto_adopt.unwrap_or_else(|| existing.as_ref().is_none_or(|m| m.auto_adopt));
            let enabled = enabled.unwrap_or(true);

            let thread_id = match existing
                .as_ref()
                .and_then(|m| state.store.get_thread(&m.thread_id).ok().flatten())
                .filter(|t| t.project_id == project_id && t.status != "archived")
            {
                Some(thread) => {
                    if let Err(e) = state.store.update_thread(&thread.id, None, None, Some(&provider_id), Some(&model), Some(&effort), None)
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
                        title: "Project Manager".into(),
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

            let manager = ProjectManager {
                project_id: project_id.clone(),
                thread_id: thread_id.clone(),
                provider_id,
                model,
                effort,
                auto_adopt,
                enabled,
                updated_at: Utc::now().to_rfc3339(),
            };
            if let Err(e) = state.store.save_project_manager(&manager) {
                return fail(StatusCode::BAD_REQUEST, format!("{e:#}"));
            }
            let adopted = if enabled && auto_adopt { adopt_and_quiet(&state, &project_id, &thread_id) } else { Vec::new() };
            state.emit_ws_event(&thread_id, &project_id, json!({ "type": "thread_updated" }));
            state.board_changed(&project_id);
            let mut body = fleet_snapshot(&state, &project_id, Some(&manager));
            body["adopted"] = json!(adopted);
            Json(body).into_response()
        }
        ManagerAction::AdoptAll => {
            let Some(manager) = state.store.project_manager(&project_id).ok().flatten() else {
                return fail(StatusCode::CONFLICT, "Configure a Project Manager Bot first.");
            };
            let adopted = adopt_and_quiet(&state, &project_id, &manager.thread_id);
            state.board_changed(&project_id);
            let mut body = fleet_snapshot(&state, &project_id, Some(&manager));
            body["adopted"] = json!(adopted);
            Json(body).into_response()
        }
        ManagerAction::Pause | ManagerAction::Resume => {
            let Some(mut manager) = state.store.project_manager(&project_id).ok().flatten() else {
                return fail(StatusCode::CONFLICT, "Configure a Project Manager Bot first.");
            };
            manager.enabled = matches!(action, ManagerAction::Resume);
            if let Err(e) = state.store.save_project_manager(&manager) {
                return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
            }
            if manager.enabled && manager.auto_adopt {
                let _ = adopt_and_quiet(&state, &project_id, &manager.thread_id);
            }
            state.board_changed(&project_id);
            Json(fleet_snapshot(&state, &project_id, Some(&manager))).into_response()
        }
        ManagerAction::CheckIn { note } => {
            let Some(manager) = state.store.project_manager(&project_id).ok().flatten() else {
                return fail(StatusCode::CONFLICT, "Configure a Project Manager Bot first.");
            };
            if !manager.enabled {
                return fail(StatusCode::CONFLICT, "Resume the Project Manager Bot before checking in.");
            }
            if state
                .store
                .get_thread(&manager.thread_id)
                .ok()
                .flatten()
                .is_none_or(|t| t.project_id != project_id || t.status == "archived")
            {
                return fail(
                    StatusCode::CONFLICT,
                    "The Manager Bot thread is no longer active in this project. Reconfigure the manager to start a new one.",
                );
            }
            let adopted = if manager.auto_adopt { adopt_and_quiet(&state, &project_id, &manager.thread_id) } else { Vec::new() };
            let extra = note.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let prompt = match extra {
                Some(n) => format!("Project check-in: {n}\n\nInspect every active thread with nb_thread_tree (scope: \"project\"), compare against Current Project Direction and Vision & Tracker, unblock or steer drifting threads, and give a crisp status pulse."),
                None => "Project check-in: inspect every active thread with nb_thread_tree (scope: \"project\"), verify alignment with Current Project Direction and Vision & Tracker, unblock or steer any stalled/drifting thread, and give a crisp status pulse.".into(),
            };
            let req = MasterMessageReq {
                content: prompt,
                provider_id: Some(manager.provider_id.clone()),
                model: Some(manager.model.clone()),
                effort: Some(manager.effort.clone()),
                max_output_tokens: None,
                never_stop: false,
                by_agent: false,
            };
            match send_or_queue(&state, &manager.thread_id, req).await {
                Ok(started) => {
                    state.board_changed(&project_id);
                    let mut body = fleet_snapshot(&state, &project_id, Some(&manager));
                    body["adopted"] = json!(adopted);
                    body["started"] = json!(started.is_some());
                    Json(body).into_response()
                }
                Err(err) => err.into_response(),
            }
        }
    }
}

fn adopt_and_quiet(state: &AppState, project_id: &str, manager_thread_id: &str) -> Vec<String> {
    let adopted = state.store.adopt_unled_project_threads(project_id, manager_thread_id).unwrap_or_default();
    for tid in &adopted {
        if let Ok(Some(t)) = state.store.get_thread(tid) {
            crate::leading::nothing_new(state, &t);
            state.emit_ws_event(&t.id, &t.project_id, json!({ "type": "thread_updated" }));
        }
    }
    adopted
}
