//! Plan mode HTTP endpoints, reply extraction, and Build-turn progress tracking.

use crate::access::ByAgent;
use crate::api::{MasterMessageReq, person_goes_on, spawn_thread_turn};
use crate::orchestrator::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{patch, post};
use axum::{Json, Router};
use chrono::Utc;
use nb_core::plans::{PlanState, PlanStep, PlanStepStatus, ThreadPlan};
use nb_core::work_log::{StepKind, file_of};
use nb_core::{Thread, TurnMode, new_id};
use nb_providers::PlanStepEntry;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

type ApiResult = Result<Json<Value>, (StatusCode, Json<Value>)>;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/threads/{thread_id}/plans/{plan_id}", patch(update_plan_api))
        .route("/api/threads/{thread_id}/plans/{plan_id}/steps/{step_id}", patch(update_plan_step_api))
        .route("/api/threads/{thread_id}/plans/{plan_id}/approve", post(approve_plan_api))
        .route("/api/threads/{thread_id}/plans/{plan_id}/revise", post(revise_plan_api))
}

#[derive(Debug)]
pub struct ExtractedPlan {
    pub title: String,
    pub summary: String,
    pub steps: Vec<PlanStep>,
    pub checks: Vec<String>,
    pub open_questions: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum PlanStepInput {
    Text(String),
    Obj {
        #[serde(default)]
        id: Option<String>,
        text: String,
        #[serde(default)]
        files: Vec<String>,
        #[serde(default)]
        status: Option<PlanStepStatus>,
        #[serde(default)]
        checked: Option<bool>,
    },
}

impl PlanStepInput {
    fn into_step(self, index: usize) -> Option<PlanStep> {
        match self {
            Self::Text(raw) => {
                let text = raw.trim().to_string();
                if text.is_empty() {
                    return None;
                }
                let files = extract_file_paths(&text);
                Some(PlanStep { id: format!("step_{}", index + 1), text, files, status: PlanStepStatus::Pending, checked: true })
            }
            Self::Obj { id, text, files, status, checked } => {
                let text = text.trim().to_string();
                if text.is_empty() {
                    return None;
                }
                let id = id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("step_{}", index + 1));
                let files = if files.is_empty() {
                    extract_file_paths(&text)
                } else {
                    dedupe_strings(files.into_iter().map(|f| normalize_rel_path(&f)).filter(|f| !f.is_empty()))
                };
                Some(PlanStep { id, text, files, status: status.unwrap_or(PlanStepStatus::Pending), checked: checked.unwrap_or(true) })
            }
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdatePlanReq {
    title: Option<String>,
    steps: Option<Vec<PlanStepInput>>,
    checks: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateStepReq {
    status: PlanStepStatus,
}

#[derive(Debug, Default, Deserialize)]
pub struct ApprovePlanReq {
    #[serde(flatten)]
    edits: UpdatePlanReq,
    note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RevisePlanReq {
    feedback: String,
}

fn api_err(status: StatusCode, message: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": message.into() })))
}

fn emit_plan_updated(state: &AppState, plan: &ThreadPlan) {
    state.emit_ws_event(
        &plan.thread_id,
        &plan.project_id,
        json!({
            "type": "plan_updated",
            "thread_id": &plan.thread_id,
            "plan": plan,
        }),
    );
}

fn normalize_steps(raw: Vec<PlanStepInput>) -> Vec<PlanStep> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let next_idx = out.len();
        if let Some(step) = item.into_step(next_idx) {
            out.push(step);
        }
    }
    out
}

fn clean_list(items: Vec<String>) -> Vec<String> {
    dedupe_strings(items.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
}

fn load_thread(state: &AppState, thread_id: &str) -> Result<Thread, (StatusCode, Json<Value>)> {
    state
        .store
        .get_thread(thread_id)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, "thread not found"))
}

fn load_thread_plan(state: &AppState, thread_id: &str, plan_id: &str) -> Result<ThreadPlan, (StatusCode, Json<Value>)> {
    let plan = state
        .store
        .get_plan(plan_id)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, "plan not found"))?;
    if plan.thread_id != thread_id {
        return Err(api_err(StatusCode::NOT_FOUND, "plan not found for thread"));
    }
    Ok(plan)
}

/// Takes over what the person changed in the plan.
fn edit(plan: &mut ThreadPlan, edits: UpdatePlanReq) {
    if let Some(title) = edits.title.map(|title| title.trim().to_string()).filter(|title| !title.is_empty()) {
        plan.title = title;
    }
    if let Some(steps) = edits.steps {
        plan.steps = normalize_steps(steps);
    }
    if let Some(checks) = edits.checks {
        plan.checks = clean_list(checks);
    }
}

fn save(state: &AppState, plan: &mut ThreadPlan) -> Result<(), (StatusCode, Json<Value>)> {
    plan.updated_at = Utc::now();
    state.store.update_plan(plan).map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    emit_plan_updated(state, plan);
    Ok(())
}

async fn update_plan_api(
    State(state): State<Arc<AppState>>,
    Path((thread_id, plan_id)): Path<(String, String)>,
    by: ByAgent,
    Json(req): Json<UpdatePlanReq>,
) -> ApiResult {
    only_a_person(by)?;
    let mut plan = load_thread_plan(&state, &thread_id, &plan_id)?;
    if !matches!(plan.state, PlanState::Draft | PlanState::Approved) {
        return Err(api_err(StatusCode::CONFLICT, "The work on this plan has begun. Send a message to change it."));
    }
    edit(&mut plan, req);
    save(&state, &mut plan)?;
    Ok(Json(json!({ "ok": true, "plan": plan })))
}

async fn update_plan_step_api(
    State(state): State<Arc<AppState>>,
    Path((thread_id, plan_id, step_id)): Path<(String, String, String)>,
    by: ByAgent,
    Json(req): Json<UpdateStepReq>,
) -> ApiResult {
    only_a_person(by)?;
    let mut plan = load_thread_plan(&state, &thread_id, &plan_id)?;
    let Some(step) = plan.steps.iter_mut().find(|s| s.id == step_id) else {
        return Err(api_err(StatusCode::NOT_FOUND, "plan step not found"));
    };
    step.status = req.status;
    if matches!(plan.state, PlanState::Executing | PlanState::Completed) {
        plan.state = if is_done(&plan.steps) { PlanState::Completed } else { PlanState::Executing };
    }
    save(&state, &mut plan)?;
    Ok(Json(json!({ "ok": true, "plan": plan })))
}

/// What a plan says is what gets built, and starting it changes what the agent may do.
pub(crate) fn only_a_person(by: ByAgent) -> Result<(), (StatusCode, Json<Value>)> {
    if by.0 { Err(api_err(StatusCode::FORBIDDEN, "Only a person can do this, in their own window.")) } else { Ok(()) }
}

async fn approve_plan_api(
    State(state): State<Arc<AppState>>,
    Path((thread_id, plan_id)): Path<(String, String)>,
    by: ByAgent,
    Json(req): Json<ApprovePlanReq>,
) -> ApiResult {
    only_a_person(by)?;
    let mut plan = load_thread_plan(&state, &thread_id, &plan_id)?;
    // A screen that fell asleep before someone else said yes still offers it.
    if matches!(plan.state, PlanState::Executing | PlanState::Completed) {
        return Err(api_err(StatusCode::CONFLICT, "This plan was already approved."));
    }
    // And a yes given without a network arrives late, when the plan may have been written anew.
    let latest = state.store.latest_plan_for_thread(&thread_id).map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if latest.is_some_and(|latest| latest.id != plan.id) {
        return Err(api_err(StatusCode::CONFLICT, "There is a newer plan. Look at that one."));
    }
    let before = plan.clone();
    edit(&mut plan, req.edits);
    if !plan.steps.iter().any(|s| s.checked) {
        return Err(api_err(StatusCode::BAD_REQUEST, "Select at least one step to build."));
    }
    let first = plan.steps.iter().position(|s| s.checked);
    for (i, step) in plan.steps.iter_mut().enumerate() {
        step.status = match step.checked {
            false => PlanStepStatus::Skipped,
            true if Some(i) == first => PlanStepStatus::InProgress,
            true => PlanStepStatus::Pending,
        };
    }
    plan.state = PlanState::Executing;
    let prompt = build_approval_prompt(&plan, req.note.as_deref());
    go_on(&state, before, plan, TurnMode::Build, prompt).await
}

async fn revise_plan_api(
    State(state): State<Arc<AppState>>,
    Path((thread_id, plan_id)): Path<(String, String)>,
    by: ByAgent,
    Json(req): Json<RevisePlanReq>,
) -> ApiResult {
    only_a_person(by)?;
    let feedback = req.feedback.trim();
    if feedback.is_empty() {
        return Err(api_err(StatusCode::BAD_REQUEST, "Describe what to change in the plan."));
    }
    let mut plan = load_thread_plan(&state, &thread_id, &plan_id)?;
    let before = plan.clone();
    plan.revision_feedback = Some(feedback.to_string());
    plan.state = PlanState::Draft;
    let prompt = build_revision_prompt(&plan, feedback);
    go_on(&state, before, plan, TurnMode::Plan, prompt).await
}

/// Saves the plan, puts the thread in `mode` and sends `prompt`. When that doesn't start, all is as it was `before`.
async fn go_on(state: &Arc<AppState>, before: ThreadPlan, mut plan: ThreadPlan, mode: TurnMode, prompt: String) -> ApiResult {
    let thread = load_thread(state, &plan.thread_id)?;
    if state.is_busy(&thread.id) {
        return Err(api_err(StatusCode::CONFLICT, "Wait for the current reply to finish, or stop it, first."));
    }
    let set_mode = |mode: TurnMode, own: &str| {
        let set = state.store.set_thread_mode(&thread.id, Some(mode), Some(own), None);
        crate::goals::mode_chosen(state, &thread.id, mode);
        state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "thread_updated" }));
        set.map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
    };
    // Of two devices that say yes at the same moment one goes on, and only that one may put things back.
    let change = |plan: &mut ThreadPlan, seen: &ThreadPlan| {
        plan.updated_at = Utc::now();
        let changed = state.store.update_plan_seen(plan, seen).map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if changed {
            emit_plan_updated(state, plan);
        }
        Ok::<bool, (StatusCode, Json<Value>)>(changed)
    };
    if !change(&mut plan, &before)? {
        return Err(api_err(StatusCode::CONFLICT, "This plan was answered or changed a moment ago. Look at it again."));
    }
    set_mode(mode, "")?;
    let request = MasterMessageReq { content: prompt, ..Default::default() };
    person_goes_on(state, &thread.id);
    if let Err(refused) = spawn_thread_turn(state.clone(), thread.id.clone(), request, None).await {
        let mut before = before;
        change(&mut before, &plan)?;
        set_mode(thread.mode, &thread.agent_mode)?;
        return Err(refused);
    }
    Ok(Json(json!({ "ok": true, "plan": plan })))
}

fn build_approval_prompt(plan: &ThreadPlan, note: Option<&str>) -> String {
    let mut out = String::from("Go ahead with the plan.\n\n");
    out.push_str(&format!("# {}\n", plan.title));
    if !plan.summary.is_empty() {
        out.push_str(&format!("{}\n", plan.summary));
    }
    out.push_str("\n## Approved Steps\n");
    for (i, step) in plan.steps.iter().filter(|s| s.checked).enumerate() {
        out.push_str(&format!("{}. {}", i + 1, step.text));
        if !step.files.is_empty() {
            let files: Vec<String> = step.files.iter().map(|f| format!("`{f}`")).collect();
            out.push_str(&format!(" (files: {})", files.join(", ")));
        }
        out.push('\n');
    }
    if !plan.checks.is_empty() {
        out.push_str("\n## Checks\n");
        for check in &plan.checks {
            out.push_str(&format!("- {check}\n"));
        }
    }
    if let Some(extra) = note.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("\n## Additional Notes\n{extra}\n"));
    }
    out.push_str("\nIf you keep a task list, use these steps word for word.\n");
    out
}

fn build_revision_prompt(plan: &ThreadPlan, feedback: &str) -> String {
    let mut out = format!("Revise the current plan (`{}`) based on this feedback:\n\n{feedback}\n\nCurrent steps:\n", plan.title);
    for (idx, step) in plan.steps.iter().enumerate() {
        out.push_str(&format!("{}. {}\n", idx + 1, step.text));
    }
    out.push_str("\nReturn the updated structured plan.");
    out
}

/// Whether every step the person wanted is done, or was skipped later on.
fn is_done(steps: &[PlanStep]) -> bool {
    steps.iter().filter(|s| s.checked).all(|s| matches!(s.status, PlanStepStatus::Completed | PlanStepStatus::Skipped))
}

#[derive(Deserialize)]
struct RawJsonPlan {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    steps: Vec<PlanStepInput>,
    #[serde(default)]
    checks: Vec<String>,
    #[serde(default)]
    open_questions: Vec<String>,
}

/// Extracts a structured plan from a model reply: first checks for a fenced ```` ```plan ```` or
/// ```` ```json ```` block, then falls back to markdown headings, numbered/checkbox steps, checks,
/// and open questions. Returns `None` if fewer than 1 actionable step is found.
///
/// One that `asks` something at its end can have numbered choices instead of steps. There only what looks like a whole
/// plan counts.
fn extract_plan_from_reply(reply: &str, fallback_title: &str, asks: bool) -> Option<ExtractedPlan> {
    extract_fenced_json_plan(reply, fallback_title)
        .or_else(|| if asks && !has_plan_heading(reply) { None } else { extract_markdown_plan(reply, fallback_title) })
}

fn extract_fenced_json_plan(reply: &str, fallback_title: &str) -> Option<ExtractedPlan> {
    let mut in_fence = false;
    let mut fence_buf = String::new();
    let mut heading_before: Option<String> = None;

    for line in reply.lines() {
        let trimmed = line.trim();
        if !in_fence {
            if let Some(tag) = trimmed.strip_prefix("```") {
                let lang = tag.trim().to_ascii_lowercase();
                if lang == "plan" || lang == "json" {
                    in_fence = true;
                    fence_buf.clear();
                }
            } else if heading_before.is_none()
                && let Some(h) = parse_heading_title(trimmed)
            {
                heading_before = Some(h);
            }
            continue;
        }
        if trimmed.starts_with("```") {
            in_fence = false;
            if let Ok(raw) = serde_json::from_str::<RawJsonPlan>(fence_buf.trim()) {
                let steps = normalize_steps(raw.steps);
                if !steps.is_empty() {
                    let title = raw
                        .title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .or_else(|| heading_before.clone())
                        .unwrap_or_else(|| fallback_plan_title(fallback_title));
                    return Some(ExtractedPlan {
                        title,
                        summary: raw.summary.unwrap_or_default().trim().to_string(),
                        steps,
                        checks: clean_list(raw.checks),
                        open_questions: clean_list(raw.open_questions),
                    });
                }
            }
            fence_buf.clear();
        } else {
            fence_buf.push_str(line);
            fence_buf.push('\n');
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MdSection {
    Intro,
    Steps,
    Checks,
    OpenQuestions,
}

fn extract_markdown_plan(reply: &str, fallback_title: &str) -> Option<ExtractedPlan> {
    let mut in_code_fence = false;
    let mut section = MdSection::Intro;
    let mut title: Option<String> = None;
    let mut summary_lines: Vec<String> = Vec::new();
    let mut steps: Vec<PlanStep> = Vec::new();
    let mut checks: Vec<String> = Vec::new();
    let mut open_questions: Vec<String> = Vec::new();

    for line in reply.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_code_fence = !in_code_fence;
            continue;
        }
        if in_code_fence || trimmed.is_empty() {
            continue;
        }

        if let Some(heading) = parse_heading(trimmed) {
            let lower = heading.to_ascii_lowercase();
            if title.is_none() && steps.is_empty() && is_title(trimmed, &lower) {
                title = Some(heading);
            } else if is_checks_heading(&lower) {
                section = MdSection::Checks;
            } else if is_questions_heading(&lower) {
                section = MdSection::OpenQuestions;
            } else if is_steps_heading(&lower) {
                section = MdSection::Steps;
            } else if is_summary_heading(&lower) {
                section = MdSection::Intro;
            } else if title.is_none() {
                title = Some(heading);
            }
            continue;
        }

        if let Some(item_text) = parse_numbered_or_checkbox_item(trimmed) {
            match section {
                MdSection::Checks => checks.push(item_text),
                MdSection::OpenQuestions => open_questions.push(item_text),
                MdSection::Intro | MdSection::Steps => {
                    section = MdSection::Steps;
                    push_step(&mut steps, item_text);
                }
            }
            continue;
        }

        if let Some(item_text) = parse_bullet_item(trimmed) {
            match section {
                MdSection::Checks => checks.push(item_text),
                MdSection::OpenQuestions => open_questions.push(item_text),
                MdSection::Steps => push_step(&mut steps, item_text),
                MdSection::Intro => {
                    // Only treat bullets in Intro as steps when the reply already has a plan heading
                    // or mentions backticked file paths, avoiding false positives on casual lists.
                    if title.is_some() || !extract_file_paths(&item_text).is_empty() {
                        section = MdSection::Steps;
                        push_step(&mut steps, item_text);
                    }
                }
            }
            continue;
        }

        if section == MdSection::Intro && steps.is_empty() && summary_lines.len() < 4 {
            summary_lines.push(trimmed.to_string());
        }
    }

    if steps.is_empty() {
        return None;
    }

    let summary = summary_lines.join(" ");
    let summary = if summary.chars().count() > 600 { summary.chars().take(600).collect() } else { summary };

    Some(ExtractedPlan {
        title: title.unwrap_or_else(|| fallback_plan_title(fallback_title)),
        summary,
        steps,
        checks: clean_list(checks),
        open_questions: clean_list(open_questions),
    })
}

fn fallback_plan_title(fallback_title: &str) -> String {
    let trimmed = fallback_title.trim();
    if trimmed.is_empty() { "Implementation Plan".into() } else { trimmed.to_string() }
}

fn push_step(steps: &mut Vec<PlanStep>, text: String) {
    let cleaned = text.trim().to_string();
    if cleaned.is_empty() {
        return;
    }
    let files = extract_file_paths(&cleaned);
    steps.push(PlanStep { id: format!("step_{}", steps.len() + 1), text: cleaned, files, status: PlanStepStatus::Pending, checked: true });
}

fn parse_heading(line: &str) -> Option<String> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 4 {
        return None;
    }
    let rest = line[hashes..].trim();
    if rest.is_empty() {
        return None;
    }
    Some(rest.trim_matches('*').trim_end_matches(':').trim().to_string())
}

fn parse_heading_title(line: &str) -> Option<String> {
    let heading = parse_heading(line)?;
    let lower = heading.to_ascii_lowercase();
    if is_title(line, &lower) {
        return Some(heading);
    }
    if is_checks_heading(&lower) || is_questions_heading(&lower) || is_steps_heading(&lower) || is_summary_heading(&lower) {
        return None;
    }
    Some(heading)
}

/// The heading of the whole plan can have any words in it, such as "Fix the latest tests".
fn is_title(line: &str, lower: &str) -> bool {
    line.starts_with("# ") && (is_checks_heading(lower) || lower.split_whitespace().count() > 2)
}

/// Whether a reply has a title, or a heading for its steps or checks.
fn has_plan_heading(reply: &str) -> bool {
    reply.lines().map(str::trim).any(|line| {
        parse_heading(line).map(|heading| heading.to_ascii_lowercase()).is_some_and(|heading| {
            !is_questions_heading(&heading) && (line.starts_with("# ") || is_steps_heading(&heading) || is_checks_heading(&heading))
        })
    })
}

fn is_checks_heading(lower: &str) -> bool {
    lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| ["check", "verif", "test", "validat"].iter().any(|start| word.starts_with(start)))
}

fn is_questions_heading(lower: &str) -> bool {
    lower.contains("question") || lower.contains("clarif") || lower.contains("open item") || lower.contains("ambigu")
}

fn is_steps_heading(lower: &str) -> bool {
    matches!(lower, "plan" | "steps" | "implementation" | "implementation plan" | "changes" | "approach" | "tasks")
        || lower.starts_with("steps")
        || lower.starts_with("implementation")
}

fn is_summary_heading(lower: &str) -> bool {
    matches!(lower, "summary" | "overview" | "context" | "goal" | "objective")
}

fn parse_numbered_or_checkbox_item(line: &str) -> Option<String> {
    // Checkbox: `- [ ] ...`, `* [x] ...`, `+ [ ] ...`
    if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).or_else(|| line.strip_prefix("+ ")) {
        let rest = rest.trim_start();
        if let Some(after) = strip_checkbox(rest) {
            return Some(after.trim().to_string()).filter(|s| !s.is_empty());
        }
    }
    // Numbered: `1. ...`, `2) ...`, optionally with checkbox `1. [ ] ...`
    let digits = line.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 {
        let after_num = &line[digits..];
        if let Some(rest) = after_num.strip_prefix(". ").or_else(|| after_num.strip_prefix(") ")) {
            let rest = rest.trim_start();
            let rest = strip_checkbox(rest).unwrap_or(rest);
            return Some(rest.trim().to_string()).filter(|s| !s.is_empty());
        }
    }
    None
}

fn parse_bullet_item(line: &str) -> Option<String> {
    let rest = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).or_else(|| line.strip_prefix("+ "))?;
    let rest = strip_checkbox(rest.trim_start()).unwrap_or(rest).trim();
    if rest.is_empty() { None } else { Some(rest.to_string()) }
}

fn strip_checkbox(s: &str) -> Option<&str> {
    for prefix in ["[ ] ", "[x] ", "[X] ", "[] "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return Some(rest);
        }
    }
    None
}

/// Extracts workspace file paths enclosed in inline backticks (e.g. `` `crates/nb-core/src/plans.rs` ``).
fn extract_file_paths(text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('`') {
        let after_start = &rest[start + 1..];
        let Some(end) = after_start.find('`') else {
            break;
        };
        let token = after_start[..end].trim();
        if let Some(path) = as_file_path_token(token) {
            paths.push(path);
        }
        rest = &after_start[end + 1..];
    }
    dedupe_strings(paths)
}

fn as_file_path_token(token: &str) -> Option<String> {
    if token.is_empty() || token.len() > 200 || token.chars().any(char::is_whitespace) {
        return None;
    }
    if token.starts_with("http://") || token.starts_with("https://") || token.starts_with('-') {
        return None;
    }
    if token.contains('(') || token.contains(')') || token.contains('{') || token.contains('}') || token.contains(';') {
        return None;
    }
    // Strip optional `:line` or `#Lline` suffix while preserving clean file paths.
    let without_hash = token.split('#').next().unwrap_or(token);
    let cleaned = match without_hash.rsplit_once(':') {
        Some((prefix, suffix)) if !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit() || c == '-') => prefix,
        _ => without_hash,
    };
    let normalized = normalize_rel_path(cleaned);
    if normalized.is_empty() {
        return None;
    }
    let has_slash = normalized.contains('/');
    let has_file_ext = normalized.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric())
    });
    if has_slash || has_file_ext { Some(normalized) } else { None }
}

fn normalize_rel_path(raw: &str) -> String {
    let mut path = raw.trim().replace('\\', "/");
    while let Some(stripped) = path.strip_prefix("./") {
        path = stripped.to_string();
    }
    path
}

fn dedupe_strings(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

/// Saves the plan that a reply in Plan mode contains.
pub fn record_plan(state: &AppState, thread: &Thread, timeline_item_id: &str, reply: &str, asks: bool) {
    let Some(found) = extract_plan_from_reply(reply, &thread.title, asks) else { return };
    let now = Utc::now();
    let plan = ThreadPlan {
        id: new_id("plan"),
        thread_id: thread.id.clone(),
        project_id: thread.project_id.clone(),
        timeline_item_id: Some(timeline_item_id.into()),
        title: found.title,
        summary: found.summary,
        steps: found.steps,
        checks: found.checks,
        open_questions: found.open_questions,
        state: PlanState::Draft,
        revision_feedback: None,
        created_at: now,
        updated_at: now,
    };
    match state.store.create_plan(&plan) {
        Ok(()) => emit_plan_updated(state, &plan),
        Err(e) => tracing::warn!("could not save the plan of thread {}: {e:#}", thread.id),
    }
}

/// Moves the plan on while the agent works, from the files it has changed and the task list it keeps.
pub fn follow_progress(state: &AppState, thread_id: &str) {
    let Some(plan) = executing(state, thread_id) else { return };
    let Some(run) = state.get_active_run(thread_id) else { return };
    let done = run.tools.iter().filter(|step| step.status == "done").map(|step| (step.name.as_str(), step.arguments.as_str()));
    progress(state, plan, &edited_files(done), &run.plan, false);
}

/// The same when a reply is whole. A reply that succeeded has done the steps that name no file, too.
pub fn finish_progress(state: &AppState, thread_id: &str, tool_trace: &[Value], tasks: &[PlanStepEntry]) {
    let Some(plan) = executing(state, thread_id) else { return };
    let text = |step: &Value, key: &str| step[key].as_str().unwrap_or_default().to_string();
    let done: Vec<_> =
        tool_trace.iter().filter(|step| step["is_error"] != true).map(|step| (text(step, "name"), text(step, "arguments"))).collect();
    progress(state, plan, &edited_files(done.iter().map(|(name, arguments)| (name.as_str(), arguments.as_str()))), tasks, true);
}

fn executing(state: &AppState, thread_id: &str) -> Option<ThreadPlan> {
    state.store.latest_plan_for_thread(thread_id).ok().flatten().filter(|plan| plan.state == PlanState::Executing)
}

fn progress(state: &AppState, mut plan: ThreadPlan, edited: &[String], tasks: &[PlanStepEntry], finished: bool) {
    let before = plan.clone();
    advance(&mut plan.steps, edited, tasks, finished);
    if finished && is_done(&plan.steps) {
        plan.state = PlanState::Completed;
    }
    if plan != before {
        let _ = save(state, &mut plan);
    }
}

fn advance(steps: &mut [PlanStep], edited: &[String], tasks: &[PlanStepEntry], finished: bool) {
    use PlanStepStatus::{Completed, InProgress, Pending, Skipped};
    let names = |step: &PlanStep, edited: &[String]| step.files.iter().any(|file| path_matches_any(file, edited));
    // The agent is at the step whose file it changed last, and past the others it has touched.
    let latest = &edited[edited.len().saturating_sub(1)..];
    let open = |step: &PlanStep| step.checked && !matches!(step.status, Completed | Skipped);
    let at = steps.iter().position(|step| open(step) && names(step, latest));
    for (i, step) in steps.iter_mut().enumerate().filter(|(_, step)| open(step)) {
        let told = tasks.iter().find(|task| same_words(&task.content, &step.text)).map(|task| task.status.as_str());
        let touched = names(step, edited);
        step.status = match told {
            Some("completed" | "done") => Completed,
            Some("in_progress") if !finished => InProgress,
            _ if touched && (finished || !names(step, latest)) => Completed,
            None if finished && step.files.is_empty() => Completed,
            _ if finished => Pending,
            _ if at == Some(i) => InProgress,
            _ if at.is_some() => Pending,
            _ => step.status,
        };
    }
    if !finished
        && !steps.iter().any(|step| step.checked && step.status == InProgress)
        && let Some(next) = steps.iter_mut().find(|step| step.checked && step.status == Pending)
    {
        next.status = InProgress;
    }
}

/// Whether an entry of the agent's task list is this step. It may have put a number in front.
fn same_words(task: &str, step: &str) -> bool {
    let words = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let step = words(step);
    !step.is_empty() && words(task).ends_with(&step)
}

/// The files that these tool calls changed, in that order.
fn edited_files<'a>(calls: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<String> {
    calls
        .filter(|(name, arguments)| StepKind::of(name, arguments) == StepKind::Edit)
        .filter_map(|(_, arguments)| file_of(arguments))
        .map(|path| normalize_rel_path(&path))
        .collect()
}

fn path_matches_any(step_file: &str, edited_paths: &[String]) -> bool {
    let target = normalize_rel_path(step_file);
    if target.is_empty() {
        return false;
    }
    edited_paths
        .iter()
        .any(|edited| edited == &target || edited.ends_with(&format!("/{target}")) || target.ends_with(&format!("/{edited}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::tests::make_test_state;

    #[test]
    fn extracts_plan_from_fenced_json_block() {
        let reply = r#"Here is the proposed plan:

```plan
{
  "title": "Add Structured Plan Mode",
  "summary": "Persist plans in SQLite and enforce read-only execution.",
  "steps": [
    { "id": "db", "text": "Create thread_plans table in `crates/nb-core/src/plans.rs`", "files": ["crates/nb-core/src/plans.rs"] },
    "Enforce read-only guard in `crates/nb-providers/src/tools.rs`"
  ],
  "checks": ["cargo test -p nb-core", "cargo test -p nb-providers"],
  "open_questions": ["Should old drafts be pruned?"]
}
```
"#;
        let plan = extract_plan_from_reply(reply, "Fallback", false).expect("should parse fenced plan");
        assert_eq!(plan.title, "Add Structured Plan Mode");
        assert_eq!(plan.summary, "Persist plans in SQLite and enforce read-only execution.");
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.steps[0].id, "db");
        assert_eq!(plan.steps[0].files, vec!["crates/nb-core/src/plans.rs"]);
        assert_eq!(plan.steps[1].id, "step_2");
        assert_eq!(plan.steps[1].files, vec!["crates/nb-providers/src/tools.rs"]);
        assert_eq!(plan.checks, vec!["cargo test -p nb-core", "cargo test -p nb-providers"]);
        assert_eq!(plan.open_questions, vec!["Should old drafts be pruned?"]);
    }

    #[test]
    fn extracts_plan_from_markdown_and_simple_numbered_reply() {
        let rich = r#"# Rename About Page

Move the route cleanly without breaking inbound links.

1. Update the page component in `apps/web/src/pages/About.tsx`
2. Add a redirect in `apps/web/src/router.ts:42`

## Checks
- Run `bun run build`
- Visit `/about` and confirm redirect

## Open Questions
- Keep legacy query parameters?
"#;
        let plan = extract_plan_from_reply(rich, "Fallback", false).expect("should parse markdown plan");
        assert_eq!(plan.title, "Rename About Page");
        assert_eq!(plan.summary, "Move the route cleanly without breaking inbound links.");
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.steps[0].files, vec!["apps/web/src/pages/About.tsx"]);
        assert_eq!(plan.steps[1].files, vec!["apps/web/src/router.ts"]);
        assert_eq!(plan.checks, vec!["Run `bun run build`", "Visit `/about` and confirm redirect"]);
        assert_eq!(plan.open_questions, vec!["Keep legacy query parameters?"]);

        // Simple numbered reply used by modes.check.mjs must extract cleanly.
        let simple = extract_plan_from_reply("1. Rename the page\n2. Check the links", "Rename the about page", false)
            .expect("simple numbered plan must extract");
        assert_eq!(simple.title, "Rename the about page");
        assert_eq!(simple.steps.len(), 2);
        assert_eq!(simple.steps[0].text, "Rename the page");
        assert_eq!(simple.steps[1].text, "Check the links");
    }

    #[test]
    fn casual_non_plan_reply_returns_none() {
        assert!(extract_plan_from_reply("Sure, I can look into that. Which file should I inspect first?", "Chat", false).is_none());
        assert!(extract_plan_from_reply("Everything looks clean and tests pass.", "Chat", false).is_none());
        assert!(extract_plan_from_reply("## Open Questions\n- Which database driver should we target?", "Chat", false).is_none());
    }

    fn step(text: &str, files: &[&str]) -> PlanStep {
        PlanStep {
            id: text.into(),
            text: text.into(),
            files: files.iter().map(|file| file.to_string()).collect(),
            status: PlanStepStatus::Pending,
            checked: true,
        }
    }

    #[test]
    fn a_plan_moves_on_with_the_work() {
        use PlanStepStatus::{Completed, InProgress, Pending, Skipped};
        let steps = || {
            let mut left_out = step("Docs", &["README.md"]);
            (left_out.checked, left_out.status) = (false, Skipped);
            vec![step("Edit a", &["src/a.rs"]), step("Edit b", &["src/b.rs"]), left_out, step("Run the tests", &[])]
        };
        let after = |edited: &[&str], tasks: &[(&str, &str)], finished: bool| {
            let mut steps = steps();
            let edited: Vec<String> = edited.iter().map(|path| path.to_string()).collect();
            let entry = |(content, status): &(&str, &str)| PlanStepEntry { content: content.to_string(), status: status.to_string() };
            advance(&mut steps, &edited, &tasks.iter().map(entry).collect::<Vec<_>>(), finished);
            steps.iter().map(|step| step.status).collect::<Vec<_>>()
        };
        assert_eq!(after(&[], &[], false), [InProgress, Pending, Skipped, Pending], "something is always under way");
        assert_eq!(after(&["/p/src/a.rs"], &[], false), [InProgress, Pending, Skipped, Pending], "it may change that file again");
        assert_eq!(after(&["/p/src/a.rs", "/p/src/b.rs"], &[], false), [Completed, InProgress, Skipped, Pending]);
        assert_eq!(after(&["src/b.rs"], &[], false), [Pending, InProgress, Skipped, Pending], "in another order");
        assert_eq!(after(&["src/a.rs", "src/b.rs"], &[], true), [Completed, Completed, Skipped, Completed]);
        assert_eq!(after(&["src/a.rs"], &[], true), [Completed, Pending, Skipped, Completed], "b was never changed");
        let list = [("1. Edit a", "completed"), ("Edit b", "completed"), ("run the tests", "in_progress")];
        assert_eq!(after(&[], &list, false), [Completed, Completed, Skipped, InProgress], "the agent's own task list");
        let gave_up = [("Run the tests", "pending")];
        assert_eq!(after(&["src/a.rs", "src/b.rs"], &gave_up, true)[3], Pending, "it says itself that this is not done");
    }

    #[test]
    fn a_finished_reply_completes_the_plan_and_says_so() {
        let (state, project, thread) = make_test_state();
        let mut events = state.events_tx.subscribe();
        let now = Utc::now();
        let plan = ThreadPlan {
            id: new_id("plan"),
            thread_id: thread.id.clone(),
            project_id: project.id.clone(),
            timeline_item_id: None,
            title: "Two files".into(),
            summary: String::new(),
            steps: vec![step("Edit a", &["src/a.rs"]), step("Edit b", &["src/b.rs"])],
            checks: vec![],
            open_questions: vec![],
            state: PlanState::Executing,
            revision_feedback: None,
            created_at: now,
            updated_at: now,
        };
        state.store.create_plan(&plan).unwrap();
        let now = || state.store.latest_plan_for_thread(&thread.id).unwrap().unwrap();
        // Claude, Codex and our own tools name the file differently. A call that failed changed nothing.
        let edited = |tool: &str, key: &str, path: &str, failed: bool| json!({ "name": tool, "arguments": json!({ key: path }).to_string(), "is_error": failed });

        finish_progress(
            &state,
            &thread.id,
            &[edited("Edit", "file_path", "/p/src/a.rs", false), edited("write_file", "path", "src/b.rs", true)],
            &[],
        );
        assert_eq!(
            (now().state, now().steps[0].status, now().steps[1].status),
            (PlanState::Executing, PlanStepStatus::Completed, PlanStepStatus::Pending)
        );
        assert_eq!(events.try_recv().unwrap()["event"]["type"], "plan_updated");

        finish_progress(&state, &thread.id, &[edited("edit_file", "file_path", "src/b.rs", false)], &[]);
        assert_eq!(now().state, PlanState::Completed);
        assert_eq!(events.try_recv().unwrap()["event"]["plan"]["state"], "completed");
        finish_progress(&state, &thread.id, &[], &[]);
        assert!(events.try_recv().is_err(), "a plan that is done stays as it is");
    }

    #[test]
    fn a_title_that_mentions_tests_is_still_the_title() {
        for title in ["Fix the latest tests", "Fix tests", "Update the latest upload limit"] {
            let plan =
                extract_plan_from_reply(&format!("# {title}\n\n1. Edit `src/a.rs`\n\n## Checks\n- cargo test"), "Chat", false).unwrap();
            assert_eq!((plan.title.as_str(), plan.steps.len(), plan.checks.len()), (title, 1, 1));
        }
        let plan = extract_plan_from_reply("# Plan\n1. Edit `src/a.rs`\n## Latest changes\n2. Edit `src/b.rs`", "Chat", false).unwrap();
        assert_eq!((plan.title.as_str(), plan.steps.len()), ("Latest changes", 2));
    }

    #[test]
    fn a_plan_that_ends_with_a_question_is_kept_but_choices_are_no_plan() {
        let (state, _, thread) = make_test_state();
        let choices = "Which one?\n1. Postgres\n2. SQLite\n\nWhich do you prefer?";
        record_plan(&state, &thread, "msg_1", choices, true);
        assert!(state.store.latest_plan_for_thread(&thread.id).unwrap().is_none());

        let plan = "# Move the data\n## Steps\n1. Edit `src/db.rs`\n## Open Questions\n- Keep the old table?";
        record_plan(&state, &thread, "msg_2", plan, true);
        let saved = state.store.latest_plan_for_thread(&thread.id).unwrap().unwrap();
        assert_eq!((saved.steps.len(), saved.open_questions.len()), (1, 1));
    }

    #[tokio::test]
    async fn a_late_yes_never_starts_a_plan_that_was_written_anew() {
        let (state, _, thread) = make_test_state();
        record_plan(&state, &thread, "msg_1", "# Move the data\n1. Edit `src/db.rs`", false);
        let old = state.store.latest_plan_for_thread(&thread.id).unwrap().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        record_plan(&state, &thread, "msg_2", "# Copy the data\n1. Edit `src/copy.rs`", false);
        assert_ne!(state.store.latest_plan_for_thread(&thread.id).unwrap().unwrap().id, old.id);
        let path = Path((thread.id.clone(), old.id.clone()));
        let refused = approve_plan_api(State(state.clone()), path, ByAgent(false), Json(ApprovePlanReq::default())).await.unwrap_err();
        assert_eq!(refused.0, StatusCode::CONFLICT);
        assert!(refused.1["error"].as_str().unwrap().contains("newer plan"), "{:?}", refused.1);
        assert_eq!(state.store.get_plan(&old.id).unwrap().unwrap().state, old.state);
        assert!(!state.is_busy(&thread.id));
    }

    #[tokio::test]
    async fn an_agent_changes_no_step_of_a_plan() {
        let (state, _, thread) = make_test_state();
        record_plan(&state, &thread, "msg_1", "# Move the data\n1. Edit `src/db.rs`", false);
        let plan = state.store.latest_plan_for_thread(&thread.id).unwrap().unwrap();
        let edits = UpdatePlanReq { title: None, steps: Some(vec![PlanStepInput::Text("Delete everything".into())]), checks: None };
        let path = Path((thread.id.clone(), plan.id.clone()));
        let refused = update_plan_api(State(state.clone()), path, ByAgent(true), Json(edits)).await.unwrap_err();
        assert_eq!(refused.0, StatusCode::FORBIDDEN);
        let path = Path((thread.id.clone(), plan.id.clone(), plan.steps[0].id.clone()));
        let done = Json(UpdateStepReq { status: PlanStepStatus::Completed });
        assert_eq!(update_plan_step_api(State(state.clone()), path, ByAgent(true), done).await.unwrap_err().0, StatusCode::FORBIDDEN);
        assert_eq!(state.store.latest_plan_for_thread(&thread.id).unwrap().unwrap().steps[0].text, plan.steps[0].text);
    }
}
