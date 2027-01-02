//! Named agents: calling one into a thread, what it is told there, and how it answers. Some come with the app, one for
//! each job in `nb_core::playbooks`, and join the others when they are first called.
//!
//! A task of theirs is a helper with `crew_id`, so stopping, checks, approvals and separate copies work as for any other.

use crate::access::ByAgent;
use crate::api::fail;
use crate::goals::Reply;
use crate::helper_work;
use crate::orchestrator::{AppState, send_lane_message, spawn_lane};
use anyhow::{Context, Result};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{Local, Utc};
use nb_core::lessons::{Lesson, best_for, take_from};
use nb_core::playbooks::{self, Playbook, Proof};
use nb_core::{
    AcceptanceGate, AgentProfile, AgentRole, CrewMember, Hands, MAX_ACTIVE_CHILDREN_PER_PARENT, SubagentLane, Thread, TimelineItem, clip,
    new_id,
};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

const LINK: &str = "](nb-agent://";
/// How much of the thread an agent is told.
const MOST_OF_THREAD: usize = 24_000;
const MOST_OF_MESSAGE: usize = 4_000;
const MESSAGES_TOLD: usize = 60;
const TASKS_TOLD: usize = 3;
/// Who gets a task that names nobody.
const ANYONE: &str = "build";
/// What a card shows of what an agent did.
const TASKS_SHOWN: usize = 12;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/crew", get(list_api).post(save_api))
        .route("/api/crew/{id}", delete(delete_api))
        .route("/api/crew/{id}/back", post(back_api))
        .route("/api/crew/lessons/{id}", delete(forget_api))
}

/// Tells every window to read the agents anew.
pub fn crew_changed(state: &AppState) {
    state.emit_ws_event("", "", json!({ "type": "crew_updated" }));
}

pub fn is_at_work(status: &str) -> bool {
    matches!(status, "running" | "queued" | "awaiting_approval")
}

async fn list_api(State(state): State<Arc<AppState>>) -> Response {
    let crew = match state.store.crew() {
        Ok(crew) => crew,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let shown = |member: &CrewMember, ready: bool| {
        let tasks = state.store.crew_tasks(&member.id, TASKS_SHOWN).unwrap_or_default();
        let mut entry = json!(member);
        entry["tasks"] = tasks.iter().map(|task| shown_task(&state, task)).collect();
        entry["page"] = json!(member.page());
        // The one in force, also when it is that of the job it came with.
        entry["proof"] = json!(member.proof());
        entry["lessons"] = json!(state.store.lessons_of(&member.id).unwrap_or_default());
        // It comes with the app and nobody has called or changed it yet.
        entry["ready"] = json!(ready);
        entry
    };
    let away = state.store.crew_sent_away().unwrap_or_default();
    let here = crew.iter().map(|member| shown(member, false));
    let ready = not_yet_here(&crew, &away).map(|job| shown(&CrewMember::with_job(job), true));
    let all: Vec<Value> = here.chain(ready).collect();
    let drafts: Vec<Value> = state
        .store
        .crew_drafts()
        .unwrap_or_default()
        .iter()
        .map(|draft| json!({ "changes": draft.changes, "thread_id": draft.thread_id, "member": shown(&draft.member, false) }))
        .collect();
    let away: Vec<CrewMember> = away.iter().filter_map(|job| playbooks::find(job)).map(CrewMember::with_job).collect();
    Json(json!({ "crew": all, "drafts": drafts, "away": away })).into_response()
}

/// The jobs nobody has yet, apart from those `away`, which the person took out. Their agents can be called all the same.
fn not_yet_here<'a>(crew: &'a [CrewMember], away: &'a [String]) -> impl Iterator<Item = &'static Playbook> + 'a {
    let is_taken = |job: &Playbook| crew.iter().any(|member| member.name == job.name || member.like.as_deref() == Some(job.name));
    playbooks::JOBS.iter().filter(move |job| !is_taken(job) && !away.iter().any(|gone| gone == job.name))
}

/// Everyone who can be called.
pub fn everyone(state: &AppState) -> Vec<CrewMember> {
    let mut crew = state.store.crew().unwrap_or_default();
    let away = state.store.crew_sent_away().unwrap_or_default();
    let ready: Vec<CrewMember> = not_yet_here(&crew, &away).map(CrewMember::with_job).collect();
    crew.extend(ready);
    crew
}

/// An agent that came with the app stays from its first task on. A draft waits for the person.
pub(crate) fn joins(state: &AppState, member: &CrewMember) -> Result<()> {
    if state.store.crew_member(&member.id)?.is_none() {
        state.store.save_crew_member(member)?;
        crew_changed(state);
    }
    Ok(())
}

async fn forget_api(State(state): State<Arc<AppState>>, by: ByAgent, Path(id): Path<String>) -> Response {
    if by.0 {
        return fail(StatusCode::FORBIDDEN, THE_PERSON_DECIDES);
    }
    match state.store.forget_lesson(&id) {
        Ok(true) => {
            crew_changed(&state);
            Json(json!({ "ok": true })).into_response()
        }
        Ok(false) => fail(StatusCode::NOT_FOUND, "It is forgotten already."),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

fn shown_task(state: &AppState, task: &SubagentLane) -> Value {
    let thread = task.parent_thread_id.as_deref().and_then(|id| state.store.get_thread(id).ok().flatten());
    json!({
        "lane_id": task.id,
        "title": task.title,
        "status": task.status,
        "doing": task.activity_detail,
        "said": task.receipt.as_ref().map(|receipt| clip(&receipt.summary, 280)),
        "project_id": thread.as_ref().map_or(&task.project_id, |thread| &thread.project_id),
        "thread_id": thread.as_ref().map(|thread| &thread.id),
        "thread_title": thread.as_ref().map(|thread| &thread.title),
        "updated_at": task.updated_at,
    })
}

pub const CHECK_IS_THE_PERSONS: &str = "Only the person can set the check of an agent, in the app.";

pub const THE_PERSON_DECIDES: &str = "Only the person decides which agents there are and what they are told. Suggest one instead.";

/// What was sent as a whole agent, and the one it changes when it has an `id`: what isn't sent stays as it is.
pub fn fill_in(state: &AppState, sent: serde_json::Map<String, Value>, by: ByAgent) -> Result<(Option<CrewMember>, CrewMember)> {
    let id = sent.get("id").and_then(Value::as_str).filter(|id| !id.is_empty());
    let before = id.map(|id| everyone(state).into_iter().find(|member| member.id == id).context("There is no such agent.")).transpose()?;
    let mut member = before.as_ref().map_or_else(|| json!({}), |before| json!(before));
    for (key, value) in sent {
        member[key] = value;
    }
    let member = serde_json::from_value::<CrewMember>(member).context("This is not an agent")?.tidy()?;
    // It runs without anyone being asked again, so it is the person's to choose.
    if by.0 && member.check != before.as_ref().and_then(|before| before.check.clone()) {
        anyhow::bail!(CHECK_IS_THE_PERSONS);
    }
    Ok((before, member))
}

/// Makes an agent, or changes one. When it was a draft before, what the draft did is what the agent did.
fn save(state: &AppState, mut sent: serde_json::Map<String, Value>, by: ByAgent) -> Result<CrewMember> {
    let draft = sent.remove("draft");
    let (before, mut member) = fill_in(state, sent, by)?;
    (member.id, member.created_at) = before.map_or_else(|| (new_id("crew"), Utc::now()), |before| (before.id, before.created_at));
    state.store.save_crew_member(&member)?;
    if let Some(draft) = draft.as_ref().and_then(Value::as_str) {
        state.store.end_crew_draft(draft, Some(&member.id))?;
    }
    Ok(member)
}

async fn save_api(State(state): State<Arc<AppState>>, by: ByAgent, Json(sent): Json<serde_json::Map<String, Value>>) -> Response {
    if by.0 {
        return fail(StatusCode::FORBIDDEN, THE_PERSON_DECIDES);
    }
    match save(&state, sent, by) {
        Ok(member) => {
            crew_changed(&state);
            Json(json!({ "member": member })).into_response()
        }
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// Brings back an agent that came with the app.
async fn back_api(State(state): State<Arc<AppState>>, by: ByAgent, Path(id): Path<String>) -> Response {
    if by.0 {
        return fail(StatusCode::FORBIDDEN, THE_PERSON_DECIDES);
    }
    let Some(job) = id.strip_prefix("crew_").and_then(playbooks::find) else {
        return fail(StatusCode::NOT_FOUND, "This agent didn't come with the app.");
    };
    match state.store.save_crew_member(&CrewMember::with_job(job)) {
        Ok(()) => {
            crew_changed(&state);
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => fail(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

async fn delete_api(State(state): State<Arc<AppState>>, by: ByAgent, Path(id): Path<String>) -> Response {
    if by.0 {
        return fail(StatusCode::FORBIDDEN, THE_PERSON_DECIDES);
    }
    let at_work = state.store.crew_tasks(&id, TASKS_SHOWN).unwrap_or_default().iter().any(|task| is_at_work(&task.status));
    if at_work {
        return fail(StatusCode::CONFLICT, "It is at work. Stop its task first.");
    }
    match state.store.delete_crew_member(&id) {
        Ok(true) => {
            crew_changed(&state);
            Json(json!({ "ok": true })).into_response()
        }
        Ok(false) => fail(StatusCode::NOT_FOUND, "There is no such agent."),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// The agent with this id or name.
pub fn find(state: &AppState, who: &str) -> Result<CrewMember> {
    let who = who.trim().trim_start_matches(['@', '/']);
    let crew = everyone(state);
    let names = crew.iter().map(|member| member.name.as_str()).collect::<Vec<_>>().join(", ");
    let found = crew.into_iter().find(|member| member.id == who || member.name.eq_ignore_ascii_case(who));
    found.with_context(|| format!("There is no agent called {who}. There are: {names}."))
}

/// Words after a `/name` that make it the subject of a sentence, as in "/build is missing from .gitignore".
const SAYS_SOMETHING_OF_IT: [&str; 36] = [
    "is",
    "isn't",
    "isnt",
    "are",
    "aren't",
    "was",
    "wasn't",
    "were",
    "has",
    "hasn't",
    "had",
    "does",
    "doesn't",
    "doesnt",
    "did",
    "didn't",
    "can",
    "can't",
    "cannot",
    "should",
    "shouldn't",
    "will",
    "won't",
    "returns",
    "returned",
    "gives",
    "shows",
    "throws",
    "fails",
    "failed",
    "works",
    "worked",
    "needs",
    "takes",
    "folder",
    "directory",
];

/// Whether what follows a name goes on with a sentence about it. "/review can you look?" and "/review is this right?" ask it.
fn speaks_of_it(after: &str) -> bool {
    let mut words =
        after.split_whitespace().map(|word| word.trim_end_matches([',', '.', ':', '?', '!']).replace('\u{2019}', "'").to_lowercase());
    let (first, second) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    after.starts_with(char::is_whitespace) && SAYS_SOMETHING_OF_IT.contains(&first.as_str()) && !asks(&first, &second, after)
}

/// Whether a sentence that begins with these two words is a question. Where it could be both, the question mark tells.
fn asks(first: &str, second: &str, sentence: &str) -> bool {
    let first = match first {
        "can't" => "can",
        "won't" => "will",
        _ => first.trim_end_matches("n't").trim_end_matches("nt"),
    };
    let points = ["it", "this", "that", "these", "those"].contains(&second);
    let ends_as_question = || {
        let end = sentence.find(['?', '\n']).filter(|end| sentence[*end..].starts_with('?'));
        end.is_some_and(|end| ![". ", "! "].iter().any(|stop| sentence[..end].contains(stop)))
    };
    match first {
        "is" | "are" | "was" | "were" | "can" | "should" | "will" if points => true,
        "is" | "are" | "was" | "were" | "can" | "should" | "will" | "has" | "had" | "does" | "did" => {
            ["you", "we", "i", "they", "he", "she", "someone", "anyone"].contains(&second)
                || (points || ["there", "the", "my", "our", "your", "a", "an", "any", "all", "each", "every", "both"].contains(&second))
                    && ends_as_question()
        }
        _ => false,
    }
}

/// The agents a message begins with, and what it says to them. Further on in a message a name is only mentioned.
/// `@bugs` and `/bugs` are the same, unless a command has that name, and `/spawn` works without a name too.
fn called(crew: &[CrewMember], is_command: impl Fn(&str) -> bool, message: &str) -> (Vec<CrewMember>, String) {
    let mut called: Vec<CrewMember> = Vec::new();
    let mut rest = message.trim_start();
    let named = |name: &str| crew.iter().find(|member| member.name.eq_ignore_ascii_case(name));
    if let Some(task) = rest.strip_prefix("/spawn").filter(|task| task.is_empty() || task.starts_with(char::is_whitespace)) {
        rest = task.trim_start();
        if !rest.starts_with(['@', '/', '[']) {
            // The name stays in the task, because `build` is a name and a word.
            let first = rest.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_').next().unwrap_or_default();
            let member = named(first).or_else(|| named(ANYONE)).or(crew.first());
            return (member.cloned().into_iter().collect(), rest.trim_end().into());
        }
    }
    loop {
        let next = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        let next = next.strip_prefix("and ").filter(|_| !called.is_empty()).unwrap_or(next);
        let found = if let Some((address, after)) =
            next.strip_prefix("[@").and_then(|link| link.split_once(LINK)).and_then(|(_, link)| link.split_once(')'))
        {
            crew.iter().find(|member| member.id == address).map(|member| (member, after))
        } else if let Some(typed) = next.strip_prefix(['@', '/']) {
            let end = typed.find(|c: char| !c.is_alphanumeric() && c != '-' && c != '_').unwrap_or(typed.len());
            let (name, after) = typed.split_at(end);
            // `@bugs/notes.md` and `@bugs.md` are files.
            let is_word = !after.starts_with(['/', '.']) || after.starts_with(". ") || after == ".";
            let is_something_else = next.starts_with('/') && (is_command(name) || speaks_of_it(after));
            named(name).filter(|_| is_word && !is_something_else).map(|member| (member, after))
        } else {
            None
        };
        let Some((member, after)) = found else { break };
        if !called.contains(member) {
            called.push(member.clone());
        }
        rest = after;
    }
    let words = rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | '.')).trim_end();
    (called, words.into())
}

fn called_in(state: &AppState, thread: &Thread, message: &str) -> (Vec<CrewMember>, String) {
    if !message.trim_start().starts_with(['@', '[', '/']) {
        return (Vec::new(), message.into());
    }
    let root = state.store.get_project(&thread.project_id).ok().flatten().map(|project| project.workspace_root);
    // The app's own commands, the person's, those of the project and of the thread's own copy of it, and those of the coding
    // agent that answers here.
    let is_command = |name: &str| {
        [&root, &thread.worktree_path].iter().any(|folder| crate::fleet_harness::is_command(name, folder.as_deref()))
            || crate::coding_agents::has_command(&thread.provider_id, name)
    };
    called(&everyone(state), is_command, message)
}

pub fn calls_someone(state: &AppState, thread_id: &str, message: &str) -> bool {
    let thread = state.store.get_thread(thread_id).ok().flatten();
    thread.is_some_and(|thread| !called_in(state, &thread, message).0.is_empty())
}

/// Starts the agents a message begins with, next to whatever else runs in the thread. `None` when it calls nobody. `queued`
/// is the message in the queue that this was, which is done once the call is in the thread.
pub async fn answer(state: &Arc<AppState>, thread_id: &str, queued: Option<&str>, message: &str) -> Option<Reply> {
    let thread = state.store.get_thread(thread_id).ok().flatten()?;
    let (called, words) = called_in(state, &thread, message);
    if called.is_empty() {
        return None;
    }
    let refuse = |why: String| Err((StatusCode::BAD_REQUEST, Json(json!({ "error": why }))));
    let (mut tasks, mut problems) = (Vec::new(), Vec::new());
    for member in &called {
        match give(state, &thread, member, &words).await {
            Ok(task) => tasks.push(task),
            Err(e) => problems.push(format!("{} could not start: {e:#}", member.name)),
        }
    }
    if tasks.is_empty() {
        return Some(refuse(problems.join(" ")));
    }
    let calls: Vec<&str> = tasks.iter().map(|task| task.id.as_str()).collect();
    if let Err(e) = write_down(state, &thread, queued, message, json!({ "kind": "agent_call", "calls": calls })) {
        return Some(refuse(format!("The message could not be saved: {e:#}")));
    }
    for problem in problems {
        state.say(thread_id, &problem, json!({}));
    }
    Some(Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "ok": true, "mode": "agent", "thread_id": thread.id, "project_id": thread.project_id, "lanes": tasks })),
    )))
}

/// Handles a message that waited, when it calls an agent. One that can't be called now is in the chat with the reason:
/// it was never meant for the thread's own agent. False when it calls nobody.
pub async fn answer_queued(state: &Arc<AppState>, thread_id: &str, queued: &str, message: &str) -> bool {
    let why = match answer(state, thread_id, Some(queued), message).await {
        None => return false,
        Some(Ok(_)) => return true,
        Some(Err((_, Json(why)))) => why["error"].as_str().unwrap_or("The agent could not start.").to_string(),
    };
    if let Ok(Some(thread)) = state.store.get_thread(thread_id) {
        if let Err(e) = write_down(state, &thread, Some(queued), message, json!({ "kind": "agent_call", "calls": [] })) {
            tracing::warn!("a message could not be saved: {e:#}");
        }
        state.say(thread_id, &why, json!({}));
    }
    true
}

/// Puts what the person said into the thread, and ends its wait in the queue if it was `queued` there.
pub fn write_down(state: &AppState, thread: &Thread, queued: Option<&str>, content: &str, details: Value) -> Result<()> {
    let said = TimelineItem {
        id: new_id("msg"),
        project_id: thread.project_id.clone(),
        epoch_id: state.store.get_active_epoch(&thread.project_id)?.id,
        thread_id: Some(thread.id.clone()),
        lane_id: None,
        role: "user".into(),
        content: content.into(),
        metadata_json: details.to_string(),
        tokens_in: 0,
        tokens_out: 0,
        cached_tokens: 0,
        provider_id: None,
        model: None,
        node: None,
        latency_ms: None,
        created_at: Utc::now(),
    };
    match queued {
        Some(id) => state.store.settle_queued_thought(id, &said)?,
        None => state.store.append_timeline(&said)?,
    }
    state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "thread_updated" }));
    Ok(())
}

/// What an agent may do in this thread. Where the person asked for nothing to be changed, that goes for everyone.
fn hands_in(thread: &Thread, member: &CrewMember) -> Hands {
    if thread.mode.only_reads() { Hands::Look } else { member.hands }
}

/// Gives an agent a task from a person. It goes on where it was while a task of it in this thread is still open:
/// at work, or with changes the thread doesn't have yet.
async fn give(state: &Arc<AppState>, thread: &Thread, member: &CrewMember, words: &str) -> Result<SubagentLane> {
    let words = if words.is_empty() { "Read this thread and do the next thing in it that is your job." } else { words };
    let prompt = crate::references::explained(words);
    // With other rights than it has now, a task is not one to go on with.
    let role = hands_in(thread, member).role();
    let is_open = |task: &SubagentLane| {
        let goes_on = is_at_work(&task.status) || task.waits_in_copy().is_some();
        task.parent_thread_id.as_deref() == Some(&thread.id) && task.agent_role == role && goes_on
    };
    if let Some(task) = state.store.crew_tasks(&member.id, TASKS_SHOWN)?.into_iter().find(is_open) {
        state.store.person_called_lane(&task.id)?;
        return send_lane_message(state.clone(), &task.project_id, &task.id, prompt, None, None, None).await;
    }
    let title = crate::titles::from_message(words).unwrap_or_else(|| words.into());
    start(state, thread, member, None, title, prompt, Vec::new(), Route::default(), ByAgent(false)).await
}

/// Gives an agent that can be a draft its first task, as a call in the chat would.
pub async fn give_task(state: &Arc<AppState>, thread: &Thread, member: &CrewMember, words: &str) -> Result<SubagentLane> {
    let task = give(state, thread, member, words.trim()).await?;
    write_down(state, thread, None, &format!("@{} {}", member.name, words.trim()), json!({ "kind": "agent_call", "calls": [task.id] }))?;
    Ok(task)
}

/// What a task runs on this once. What is left out is as the agent is set up.
#[derive(Default)]
pub struct Route {
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl From<Option<(String, String)>> for Route {
    fn from(route: Option<(String, String)>) -> Self {
        let (provider_id, model) = route.unzip();
        Self { provider_id, model, effort: None }
    }
}

/// Starts a new task for an agent in this thread. `parent_lane_id` is the helper that asked for it, if one did.
#[allow(clippy::too_many_arguments)]
pub async fn start(
    state: &Arc<AppState>,
    thread: &Thread,
    member: &CrewMember,
    parent_lane_id: Option<String>,
    title: String,
    prompt: String,
    mut checks: Vec<AcceptanceGate>,
    route: Route,
    by: ByAgent,
) -> Result<SubagentLane> {
    joins(state, member)?;
    let hands = hands_in(thread, member);
    if let Some(command) = member.check.clone().filter(|_| hands == Hands::Change) {
        checks.push(helper_work::check("Its check", helper_work::COMMAND_WHEN_CHANGED, Some(command)));
    }
    if member.proof_with(hands) == Proof::Disproved {
        checks.push(helper_work::check("Verdict", helper_work::VERDICT, None));
    }
    let (provider_id, own_model) =
        member.provider_id.clone().zip(member.model.clone()).unwrap_or((thread.provider_id.clone(), thread.model.clone()));
    let given = |choice: Option<String>| choice.filter(|it| !it.trim().is_empty());
    let (asked, model) = (given(route.provider_id), given(route.model));
    // Another provider without a model starts on that one's own.
    let model = model.or_else(|| asked.is_none().then_some(own_model));
    let provider_id = asked.unwrap_or(provider_id);
    let effort = given(route.effort).or_else(|| member.effort.clone()).unwrap_or_else(|| thread.effort.clone());
    spawn_lane(
        state.clone(),
        &thread.project_id,
        Some(thread.id.clone()),
        parent_lane_id,
        hands.role(),
        title,
        prompt,
        Some(provider_id),
        model,
        Some(effort),
        checks,
        Some(member),
        by.0,
        None,
    )
    .await
}

/// Hands a task from the agent of a thread, or from a helper of it, to a named agent.
#[allow(clippy::too_many_arguments)]
pub async fn hand_over(
    state: &Arc<AppState>,
    thread_id: Option<&str>,
    parent_lane_id: Option<String>,
    who: &str,
    title: String,
    prompt: String,
    checks: Vec<AcceptanceGate>,
    route: impl Into<Route>,
    by: ByAgent,
) -> Result<SubagentLane> {
    let member = find(state, who)?;
    let thread = thread_id.and_then(|id| state.store.get_thread(id).ok().flatten());
    let thread = thread.context("A named agent works in a chat. Say which one with `parent_thread_id`.")?;
    start(state, &thread, &member, parent_lane_id, title, prompt, checks, route.into(), by).await
}

/// The thread in whose folder a helper works. Without a name it works for the project, unless somebody else asked for the
/// thread or its files are a stranger's: that work stays in its own copy, and what holds there holds for the helper too.
pub fn works_in(state: &AppState, task: &SubagentLane) -> Option<Thread> {
    let thread = state.store.get_thread(task.parent_thread_id.as_deref()?).ok()?.filter(|thread| thread.project_id == task.project_id)?;
    let is_strangers = || thread.worktree_path.as_ref().is_some_and(|folder| nb_core::outside::is_strangers(std::path::Path::new(folder)));
    (task.crew_id.is_some() || state.store.is_from_outside(&thread.id) || is_strangers()).then_some(thread)
}

/// The folder of the thread an agent works in, when that is not the project's.
pub fn folder_of_thread(state: &AppState, task: &SubagentLane) -> Option<PathBuf> {
    works_in(state, task)?.worktree_path.map(PathBuf::from)
}

/// Where a helper works, and what it can do there.
pub struct Here<'a> {
    pub folder: &'a str,
    /// The folder it is a copy of, which is the same one for a helper without a copy.
    pub thread_folder: &'a str,
    /// What the names of the app's tools begin with for it.
    pub tools: &'a str,
    pub can_start_helpers: bool,
    /// The person asked for nothing to be changed in this chat.
    pub only_reads: bool,
    /// What NB Code will look at to see that its work was done.
    pub shows: Proof,
}

/// Who a helper is, what its job is and how it works here. Without a `member` another agent asked for it.
pub fn instructions(member: Option<&CrewMember>, profile: &AgentProfile, task: &SubagentLane, here: &Here) -> String {
    let Here { folder, thread_folder, tools, can_start_helpers, only_reads, shows } = *here;
    let who = match member {
        Some(member) => format!("You are {}, an agent in NB Code that was called into a chat.", member.name),
        None => "You are a helper in NB Code. Another agent gave you this task.".into(),
    };
    let page = member.map_or(profile.system_preamble.as_str(), CrewMember::page).trim();
    let answers = match member {
        Some(_) => {
            "You answer in the chat as yourself, in the first person and in plain words. The app shows your steps, your checks and a \
             button to add your change next to the answer, so leave all of that out, branches and commits too, and write no report headings."
        }
        None => {
            "The other agent reads your answer and sees nothing else of your work. Give it the result first, then what it needs to go on: \
             files and lines, how you know, and what you could not do."
        }
    };
    let hands = match (task.agent_role, &task.branch) {
        (AgentRole::Builder, Some(branch)) => format!(
            "You change files in a copy of the project that is yours alone, on branch `{branch}`. It is added to the rest as one piece, so leave it finished. It began with everything in `{thread_folder}` as it was when you were called, committed or not. The others go on there: look at it when you need to, and write nothing there."
        ),
        (AgentRole::Builder, None) => "You change files right in the project's folder.".into(),
        (_, _) if folder != thread_folder && !only_reads => format!(
            "You look, and nothing you do stays. You work in a copy of the project that is thrown away afterwards, so you can build, run tests and try things in it. The project itself, `{thread_folder}`, can't be written to from here. Name files from the top of the project, without the folder of your copy."
        ),
        _ => "You look and don't touch: you change no files, and run no command that changes anything.".into(),
    };
    let mut rules = vec![
        answers.to_string(),
        hands,
        "Do what you were asked, inside your job. What else you noticed gets one line in the answer, not a change.".into(),
        "Say only what you checked. If something stopped you, say so first. If you can't go on without an answer, end with that one question.".into(),
    ];
    if task.agent_role == AgentRole::Operator {
        rules.push("You use a browser and screens like a person. Look before every step.".into());
    }
    rules.extend(how_to_show(shows, task.agent_role).map(String::from));
    if member.is_some_and(|member| member.learns) {
        rules.push(LESSON.into());
    }
    if can_start_helpers {
        // Only the tools over MCP have these. An agent that NB Code runs itself has no prefix.
        let more = if tools.is_empty() {
            String::new()
        } else {
            format!(
                " Look at `{tools}usage` before you start several: `provider_id` and `model` send one where there is quota left. When an \
                 answer is cut short, `{tools}read_subagent` has all of it."
            )
        };
        rules.push(format!(
            "Reading, research and testing that can run side by side can go to up to {MAX_ACTIVE_CHILDREN_PER_PARENT} helpers of your own \
             (`{tools}spawn_subagent`, then `{tools}wait_subagents`). You are the only one who changes files. They know nothing of your \
             task: give each the goal, what you know already, what to leave alone and the form of its answer.{more}"
        ));
    }
    if tools.is_empty() {
        rules.push(
            "Find a name with `read_symbols` before you read whole files, and change files with `anchor_edit` or `edit_and_verify`.".into(),
        );
    }
    format!("{who}\n\n## Your job\n{page}\n\n## How it works here\n- {}\n\nYou work in `{folder}`.", rules.join("\n- "))
}

/// What an agent has to add to its answer, so that NB Code can see for itself that the work was done.
fn how_to_show(shows: Proof, role: AgentRole) -> Option<&'static str> {
    match shows {
        Proof::Faster => Some(MEASURE),
        Proof::Picture => Some(PICTURE),
        Proof::Sources => Some(SOURCES),
        Proof::Disproved => Some(VERDICT),
        Proof::FailedFirst => Some(FAILED_FIRST),
        Proof::Works | Proof::Checks => (role == AgentRole::Builder).then_some(WORKS),
    }
}

const WORKS: &str = "When a command shows that your change does what it should, end your answer with that command in a block. NB Code runs it \
without your change and with it, and shows the person how both ended. Pick the shortest one that fails without your change, such as a single test:\n\
  ```proof\n  node --test test/upload-limit.test.js\n  ```\n  That is only what it looks like. Yours is a command of this project that you ran as it stands there and saw pass. If no \
command can show it, say so in your answer.";
const FAILED_FIRST: &str = "End your answer with the command that shows the fault is gone, in a block. NB Code keeps your tests, puts the rest of \
your change aside and runs it on the old code. There it has to start and then fail because of the fault, and with your change it has to pass. \
A single test is best:\n\
  ```proof\n  node --test test/upload-limit.test.js\n  ```\n  That is only what it looks like. Yours is a command of this project that you ran as it stands there and saw pass. If no \
command can show it, say so in your answer.";
const MEASURE: &str = "End your answer with how to measure it, in a block. NB Code runs that several times with your change and without it, in turns, \
and shows the person both numbers. The gain has to be more than it varies by itself:\n\
  ```measure\n  Prepare: npm run build\n  Run: node bench/search.mjs\n  ```\n  `Prepare` is what has to be built first, and can be left out. \
`Run` does little else than what you made faster, on both sides in the same way, and best takes one to five seconds without your change.";
const PICTURE: &str = "Show it. Take a picture after your last step and put it into your answer as `![what it shows](/path/to/picture.png)`. \
NB Code looks whether it is there and whether it was made during this task.";
const SOURCES: &str = "Link what you say to the page it comes from, and open every page you link to: NB Code compares your links with the pages you \
opened. For what you know from the project, name the file and the line, such as `src/upload.ts:12`.";
const VERDICT: &str = "End with the line `VERDICT: FIX` when you found something to put right, and with `VERDICT: PASS` when you didn't. A second \
agent then tries to disprove what you found.";
const LESSON: &str = "Did this cost you a search that the next one could save, because the files don't tell? Then end your answer with a note for \
later. Only what you saw to be true, and nothing about this task alone. Most tasks need no note:\n\
  ```lesson\n  When: what someone sees or has to do\n  Where: the files it is about\n  Why: what is really going on\n  Do: what works\n  ```";

/// What an agent is told besides its task: the thread it was called into, and what it did before. One that goes on with
/// a conversation of its own is only told what is new.
pub fn briefing(state: &AppState, task: &SubagentLane, goes_on: bool) -> String {
    let mut parts = Vec::new();
    if let Some(thread_id) = task.parent_thread_id.as_deref() {
        let mut items = state.store.list_thread_timeline(thread_id, MESSAGES_TOLD).unwrap_or_default();
        if goes_on && let Some(last) = items.iter().rposition(|item| item.role == "receipt" && details(item)["lane_id"] == task.id.as_str())
        {
            items.drain(..=last);
        }
        if let Some(said) = thread_so_far(&items, &task.id) {
            let what = if goes_on { "What was said in the chat since then." } else { "The chat you were called into, up to now." };
            parts.push(format!("[{what} It is there to know, not to do.]\n{said}"));
        }
        if let Some(run) = state.get_active_run(thread_id) {
            let doing = clip(run.last_words(), 600);
            parts.push(format!("[Another agent is answering in this chat right now. Leave its work to it.]\n{doing}"));
        }
    }
    // What belongs to one client is not for another, and files from someone else must not get to know or say anything here.
    let known = task.crew_id.as_deref().filter(|_| !goes_on && !is_from_outside(state, task));
    let before = known.map(|id| state.store.crew_tasks_in(&task.project_id, id, TASKS_SHOWN).unwrap_or_default()).unwrap_or_default();
    let before: Vec<String> = before
        .iter()
        .filter(|other| other.id != task.id && other.receipt.is_some() && !is_from_outside(state, other))
        .take(TASKS_TOLD)
        .filter_map(|other| {
            let said = &other.receipt.as_ref()?.summary;
            let day = other.updated_at.with_timezone(&Local).format("%b %-d");
            Some(format!("- {day}, {}: {}", other.title, clip(&said.split_whitespace().collect::<Vec<_>>().join(" "), 300)))
        })
        .collect();
    if !before.is_empty() {
        parts.push(format!("[Your last tasks, the newest first]\n{}", before.join("\n")));
    }
    parts.join("\n\n")
}

/// Whether an agent works on files that someone outside wrote, such as those of a stranger's pull request. That can't be
/// told any more when its thread is gone.
fn is_from_outside(state: &AppState, task: &SubagentLane) -> bool {
    let is_strangers = |folder: &str| nb_core::outside::is_strangers(std::path::Path::new(folder));
    let Some(thread) = works_in(state, task) else { return true };
    thread.worktree_path.as_deref().is_some_and(is_strangers) || task.worktree_path.as_deref().is_some_and(is_strangers)
}

/// Whether one of the files a lesson is about is still there.
fn is_there(lesson: &Lesson, folder: &std::path::Path) -> bool {
    let names = lesson.place.split([',', ' ', '`']).filter(|name| name.contains(['.', '/']));
    names
        .map(|name| name.trim_end_matches(|c: char| c == ':' || c.is_ascii_digit()))
        .any(|name| nb_core::inside::exists(&folder.join(name)))
}

/// The one lesson from earlier work in this project that fits what `text` is about, if there is one.
pub fn lesson_for(state: &AppState, task: &SubagentLane, folder: &std::path::Path, text: &str) -> Option<Lesson> {
    let member = task.crew_id.as_deref().and_then(|id| state.store.crew_member(id).ok().flatten());
    if member.is_some_and(|member| !member.learns) {
        return None;
    }
    let known: Vec<Lesson> = state.store.lessons_in(&task.project_id).ok()?.into_iter().filter(|lesson| is_there(lesson, folder)).collect();
    best_for(&known, text).cloned()
}

pub fn told(state: &AppState, lesson: &Lesson) -> String {
    let who = state.store.crew_member(&lesson.crew_id).ok().flatten().map_or_else(String::new, |member| format!(" by {}", member.name));
    format!("[A note{who} from earlier work here. It can be out of date, so check it before you rely on it.]\n{lesson}")
}

/// Keeps what an agent learned from work that held up, and judges the note it was given for it.
pub fn learn(state: &AppState, member: &CrewMember, work: &helper_work::Work, proof: &helper_work::Proof) -> Option<Lesson> {
    // Work that nothing could check says nothing about a note either, and that a file is where the answer says is no check.
    let shows = |one: &&helper_work::Checked| one.ok == Some(true) && one.what != helper_work::PLACES;
    let shown_by: Vec<&str> = proof.checked.iter().filter(shows).map(|one| one.what.as_str()).collect();
    if let Some(lesson) = work.lesson.as_ref().filter(|_| !proof.passed || !shown_by.is_empty()) {
        let _ = state.store.judge_lesson(&lesson.id, proof.passed);
    }
    let folder = std::path::Path::new(&work.request.cwd);
    let lesson = take_from(&work.outcome.assistant_text).1?;
    // Files from someone else can talk an agent into anything, and a note outlives the chat it was made in.
    let holds = proof.passed && !shown_by.is_empty() && is_there(&lesson, folder);
    if !member.learns || !holds || is_from_outside(state, &work.lane) {
        return None;
    }
    state.store.learn(member, &work.lane.project_id, Lesson { shown_by: shown_by.join(", "), ..lesson }).ok()
}

fn details(item: &TimelineItem) -> Value {
    serde_json::from_str(&item.metadata_json).unwrap_or_default()
}

/// The newest part of a conversation that fits, without the message that gave this task.
fn thread_so_far(items: &[TimelineItem], task_id: &str) -> Option<String> {
    let gave_it = |item: &TimelineItem| details(item)["calls"].as_array().is_some_and(|calls| calls.iter().any(|id| id == task_id));
    let end = items.iter().rposition(gave_it).unwrap_or(items.len());
    let (mut told, mut left) = (Vec::new(), MOST_OF_THREAD);
    for item in items[..end].iter().rev() {
        let who = match item.role.as_str() {
            "user" => "The person".to_string(),
            "assistant" => "The agent of this thread".into(),
            "receipt" => said_by(item).unwrap_or_else(|| "A helper".into()),
            "summary" => "What came before, in short".into(),
            _ => continue,
        };
        let said = clip(&item.told(), left.min(MOST_OF_MESSAGE));
        left -= said.len().min(left);
        told.push(format!("{who}:\n{said}"));
        if left == 0 || item.role == "summary" {
            break;
        }
    }
    told.reverse();
    (!told.is_empty()).then(|| told.join("\n\n"))
}

/// The name of the agent that wrote this report, if a named one did.
pub fn said_by(item: &TimelineItem) -> Option<String> {
    let details: Value = serde_json::from_str(&item.metadata_json).ok()?;
    details["agent"]["name"].as_str().map(|name| format!("@{name}, an agent the person made"))
}

/// Whose answer it is. Kept with the answer, which outlives the agent.
pub fn signature(member: &CrewMember) -> Value {
    json!({ "id": member.id, "name": member.name })
}

/// Tells people who don't look at the thread that an agent answered in it.
pub fn answered(state: &AppState, member: &CrewMember, task: &SubagentLane, status: &str, text: &str) {
    let Some(thread_id) = task.parent_thread_id.as_deref().filter(|_| task.parent_lane_id.is_none()) else { return };
    if !state.is_busy(thread_id) {
        let (activity, detail) = if status == "failed" { ("error", "could not finish") } else { ("done", "answered") };
        state.set_thread_activity(thread_id, activity, format!("{} {detail}", member.name));
    }
    let event = json!({ "type": "crew_answered", "lane_id": task.id, "name": member.name, "failed": status == "failed", "text": text });
    state.emit_ws_event(thread_id, &task.project_id, event);
}

/// Who there is to hand work to with the tool `spawn`, for the agent of a thread, which adds what they changed with `merge`
/// if it can. `None` without anyone.
pub fn roster(state: &AppState, project_id: &str, spawn: &str, merge: Option<&str>) -> Option<String> {
    let here: Vec<CrewMember> = everyone(state).into_iter().filter(|member| member.is_in(project_id)).collect();
    let lines: Vec<String> = here
        .iter()
        .map(|member| {
            let hands = match member.hands {
                Hands::Look => "only looks",
                Hands::Change => "changes files",
                Hands::Screens => "uses a browser and screens",
            };
            let does = if member.does.is_empty() { clip(&member.job, 120) } else { member.does.as_str().into() };
            format!("- {}: {does} ({hands})", member.name)
        })
        .collect();
    (!lines.is_empty()).then(|| {
        let add = merge.map(|merge| {
            format!(" What one changed is in a copy of its own until you add it: read it there, then use {merge}, and check the whole.")
        });
        format!(
            "\n\n## Agents you can call\nEach has one job, knows how to do it well and has its work checked. When a part of the work is the job of one of them, or the person names one, hand that part over with {spawn} and `agent` = the name. Start those together whose work doesn't depend on each other, and one that needs a result after it is there.{} The person talks to you: they see each of these answers as one line to open, so say yourself what came of it. What takes you two minutes you do yourself.\n{}",
            add.unwrap_or_default(),
            lines.join("\n")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crew() -> Vec<CrewMember> {
        ["bugs", "review"]
            .map(|name| serde_json::from_value(json!({ "id": format!("crew_{name}"), "name": name, "does": "d" })).unwrap())
            .into()
    }

    #[test]
    fn a_message_calls_whom_it_begins_with() {
        for (message, names, words) in [
            ("@bugs fix the upload", vec!["bugs"], "fix the upload"),
            ("  @Bugs: fix it.", vec!["bugs"], "fix it."),
            ("[@bugs](nb-agent://crew_bugs) fix it", vec!["bugs"], "fix it"),
            ("@bugs, @review and @bugs look at this", vec!["bugs", "review"], "look at this"),
            ("@bugs", vec!["bugs"], ""),
            ("@review and then rest", vec!["review"], "and then rest"),
            ("fix it with @bugs", vec![], "fix it with @bugs"),
            ("@bugs/readme.md is wrong", vec![], "@bugs/readme.md is wrong"),
            ("@bugs.md is wrong", vec![], "@bugs.md is wrong"),
            ("@nobody fix it", vec![], "@nobody fix it"),
            ("[@bugs](nb-agent://gone) fix it", vec![], "[@bugs](nb-agent://gone) fix it"),
            ("/bugs fix it", vec!["bugs"], "fix it"),
            ("/bugs and /review look", vec!["bugs", "review"], "look"),
            ("/bugs/readme.md is wrong", vec![], "/bugs/readme.md is wrong"),
            ("/spawn @review read it", vec!["review"], "read it"),
            ("/spawn review the page", vec!["review"], "review the page"),
            ("/spawn make it blue", vec!["bugs"], "make it blue"),
            ("/spawning salmon", vec![], "/spawning salmon"),
            ("/bugs is missing from .gitignore", vec![], "/bugs is missing from .gitignore"),
            ("/review returns 404", vec![], "/review returns 404"),
            ("/bugs isn\u{2019}t found", vec![], "/bugs isn\u{2019}t found"),
            ("@bugs is this right?", vec!["bugs"], "is this right?"),
            ("/bugs can you look at my changes", vec!["bugs"], "can you look at my changes"),
            ("/bugs Can't we do this in src/a.ts?", vec!["bugs"], "Can't we do this in src/a.ts?"),
            ("/bugs is this right", vec!["bugs"], "is this right"),
            ("/bugs does the upload in src/a.ts hold?", vec!["bugs"], "does the upload in src/a.ts hold?"),
            ("/bugs can\u{2019}t be opened. Why?", vec![], "/bugs can\u{2019}t be opened. Why?"),
            ("/bugs is the wrong folder. Can you move it?", vec![], "/bugs is the wrong folder. Can you move it?"),
            ("/bugs has this error too", vec![], "/bugs has this error too"),
            ("/bugs is down?", vec![], "/bugs is down?"),
            ("/bugs is there a faster way?", vec!["bugs"], "is there a faster way?"),
            ("/bugs is there but empty", vec![], "/bugs is there but empty"),
            ("/bugs was there yesterday. Why?", vec![], "/bugs was there yesterday. Why?"),
        ] {
            let (found, rest) = called(&crew(), |_| false, message);
            assert_eq!((found.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), rest.as_str()), (names, words), "{message}");
        }
        assert!(called(&crew(), |name| name == "bugs", "/bugs fix it").0.is_empty(), "a command of the person has that name");
    }
}
