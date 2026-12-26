//! Agent runs that start by themselves: HTTP API and the ticker that starts and settles them.
//! `automation_triggers` and `webhooks` notice what they wait for.

use crate::access::ByAgent;
use crate::api::{KEPT, MasterMessageReq, ask_in_chat, fail, is_stopped, queue_message, start_shown_with};
use crate::automation_preview::{self, Example};
use crate::automation_triggers::{self, Looks};
use crate::fleet_harness::from_agent;
use crate::in_sandbox::Asker;
use crate::new_threads::{self, NewThread, Opener};
use crate::orchestrator::AppState;
use crate::pull_requests;
use anyhow::{Context, Result, bail};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Local, Utc};
use nb_core::globs;
use nb_core::{Automation, AutomationEvent, AutomationRun, AutomationStep, AutomationThreadMode, Schedule, Thread, TimelineItem, new_id};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

const TICK: Duration = Duration::from_secs(15);
/// A run missed by more than this (Mac asleep, NB Code closed) is skipped, not run late.
const LATE_LIMIT_MINUTES: i64 = 60;
/// While a run goes on, its next step shouldn't have to wait long.
const TICK_WHILE_RUNNING: Duration = Duration::from_secs(2);
/// Something that keeps happening must not use up the owner's limits.
const MOST_STARTS_AN_HOUR: usize = 20;
const MOST_STEPS: usize = 10;
/// How long a step waits for the person.
const APPROVAL_WAIT: Duration = Duration::from_secs(7 * 24 * 3600);
const STILL_GOING: &str = "The previous run is still going.";
const GO_ON: &str = "Continue";
const STOP_HERE: &str = "Stop here";

/// Rung when something happened that shouldn't wait for the next tick.
static BELL: Notify = Notify::const_new();

pub fn wake() {
    BELL.notify_one();
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/automations", get(list).post(create))
        .route("/api/automations/{id}", put(update).delete(remove))
        .route("/api/automations/{id}/run", post(run_now))
        .route("/api/automations/preview", post(automation_preview::preview))
}

#[derive(Deserialize)]
pub struct CreateReq {
    project_id: String,
    title: String,
    prompt: String,
    #[serde(default)]
    steps: Vec<AutomationStep>,
    schedule: Schedule,
    thread_mode: Option<AutomationThreadMode>,
    provider_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    enabled: Option<bool>,
}

/// Keeps "field absent" apart from "field set to null".
fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

#[derive(Deserialize, Default)]
struct UpdateReq {
    project_id: Option<String>,
    title: Option<String>,
    prompt: Option<String>,
    steps: Option<Vec<AutomationStep>>,
    schedule: Option<Schedule>,
    thread_mode: Option<AutomationThreadMode>,
    #[serde(default, deserialize_with = "present")]
    provider_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    model: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    effort: Option<Option<String>>,
    enabled: Option<bool>,
}

fn apply(automation: &mut Automation, req: UpdateReq) {
    let (schedule, enabled) = (automation.schedule.clone(), automation.enabled);
    if let Some(v) = req.project_id {
        automation.project_id = v;
    }
    if let Some(v) = req.title {
        automation.title = v.trim().to_string();
    }
    if let Some(v) = req.prompt {
        automation.prompt = v.trim().to_string();
    }
    if let Some(v) = req.steps {
        automation.steps = v;
    }
    if let Some(v) = req.schedule {
        automation.schedule = v;
    }
    if let Some(v) = req.thread_mode {
        automation.thread_mode = v;
    }
    if let Some(v) = req.provider_id {
        automation.provider_id = v;
    }
    if let Some(v) = req.model {
        automation.model = v;
    }
    if let Some(v) = req.effort {
        automation.effort = v;
    }
    if let Some(v) = req.enabled {
        automation.enabled = v;
    }
    // An edit that leaves the schedule alone keeps the time of the next run.
    if automation.schedule != schedule || automation.enabled != enabled {
        automation.next_run_at = automation.enabled.then(|| automation.schedule.next_run()).flatten();
    }
}

pub fn check(state: &AppState, automation: &Automation) -> Result<()> {
    automation.schedule.validate()?;
    if automation.title.is_empty() || automation.prompt.is_empty() {
        bail!("an automation needs a title and a prompt");
    }
    if automation.steps.len() > MOST_STEPS || automation.steps.iter().any(|step| step.prompt.trim().is_empty()) {
        bail!("each step needs a prompt, and there can be {MOST_STEPS} after the first");
    }
    if let Schedule::Files { patterns } = &automation.schedule {
        for pattern in patterns {
            globs::compile(pattern)?;
        }
    }
    // Two that wait for each other would never stop.
    let mut at = automation.schedule.clone();
    let mut passed = HashSet::from([automation.id.clone()]);
    while let Schedule::After { automation_id, .. } = &at {
        if !passed.insert(automation_id.clone()) {
            bail!("this automation would start itself again");
        }
        let Some(other) = state.store.get_automation(automation_id)? else {
            // One whose other was deleted can still be turned off.
            anyhow::ensure!(!automation.enabled, "the automation it waits for is gone; choose another");
            break;
        };
        at = other.schedule;
    }
    state.store.get_project(&automation.project_id)?.context("project not found")?;
    if let Some(id) = &automation.provider_id
        && state.find_provider(id).is_none()
    {
        bail!("provider `{id}` is not set up");
    }
    Ok(())
}

fn save(state: &AppState, automation: &Automation) -> Result<()> {
    state.store.save_automation(automation)?;
    state.emit_ws_event(
        automation.last_thread_id.as_deref().unwrap_or(""),
        &automation.project_id,
        json!({ "type": "automation_updated", "automation": automation }),
    );
    Ok(())
}

async fn list(State(state): State<Arc<AppState>>) -> Response {
    match state.store.list_automations() {
        // Daily times follow this computer's clock, which can differ from the reader's.
        Ok(automations) => Json(json!({
            "waiting": automations.iter().filter_map(|a| Some((a.id.clone(), state.store.waiting_events(&a.id).ok().filter(|n| *n > 0)?))).collect::<std::collections::BTreeMap<_, _>>(),
            "automations": automations,
            "utc_offset_minutes": Local::now().offset().local_minus_utc() / 60,
        }))
        .into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

impl From<CreateReq> for Automation {
    fn from(req: CreateReq) -> Self {
        let enabled = req.enabled.unwrap_or(true);
        Automation {
            id: new_id("auto"),
            project_id: req.project_id,
            title: req.title.trim().to_string(),
            prompt: req.prompt.trim().to_string(),
            steps: req.steps,
            next_run_at: enabled.then(|| req.schedule.next_run()).flatten(),
            schedule: req.schedule,
            thread_mode: req.thread_mode.unwrap_or(AutomationThreadMode::New),
            provider_id: req.provider_id,
            model: req.model,
            effort: req.effort,
            enabled,
            sandbox_mode: None,
            last_run_at: None,
            last_status: None,
            last_error: None,
            last_thread_id: None,
            problem: None,
            runs: Vec::new(),
            created_at: Utc::now(),
        }
    }
}

/// Whether more people could start it than before.
fn lets_in_more(before: Option<&Schedule>, after: &Schedule) -> bool {
    let everyone = |schedule: &Schedule| match schedule {
        Schedule::PullRequest { everyone, .. } | Schedule::Issue { everyone, .. } | Schedule::CheckFailed { everyone, .. } => *everyone,
        _ => false,
    };
    let unsigned = matches!((before, after), (Some(Schedule::Webhook { signed: true, .. }), Schedule::Webhook { signed: false, .. }));
    unsigned || (everyone(after) && !before.is_some_and(everyone))
}

const ONLY_THE_PERSON: &str = "Only the user can let more people start an automation. They do that under Automations. Leave out `everyone`, keep `signed`, or leave out `schedule` to keep the one it has.";

async fn create(State(state): State<Arc<AppState>>, ByAgent(by_agent): ByAgent, asker: Asker, Json(req): Json<CreateReq>) -> Response {
    let automation = Automation { sandbox_mode: asker.sandbox(), ..req.into() };
    if let Err(refused) = asker.stays_in(&automation.project_id) {
        return refused.into_response();
    }
    if by_agent && lets_in_more(None, &automation.schedule) {
        return fail(StatusCode::FORBIDDEN, ONLY_THE_PERSON);
    }
    match check(&state, &automation).and_then(|_| save(&state, &automation)) {
        Ok(()) => {
            wake();
            Json(json!({ "automation": automation })).into_response()
        }
        Err(e) => fail(StatusCode::BAD_REQUEST, e),
    }
}

async fn update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    ByAgent(by_agent): ByAgent,
    asker: Asker,
    Json(req): Json<UpdateReq>,
) -> Response {
    let Ok(Some(mut automation)) = state.store.get_automation(&id) else {
        return fail(StatusCode::NOT_FOUND, "automation not found");
    };
    let before = (automation.schedule.clone(), automation.enabled, automation.project_id.clone());
    // Once the person saves what it does, it is theirs.
    automation.sandbox_mode = if !by_agent && req.prompt.is_some() { None } else { automation.sandbox_mode.max(asker.sandbox()) };
    apply(&mut automation, req);
    if let Err(refused) = asker.stays_in(&automation.project_id) {
        return refused.into_response();
    }
    if by_agent && lets_in_more(Some(&before.0), &automation.schedule) {
        return fail(StatusCode::FORBIDDEN, ONLY_THE_PERSON);
    }
    let looks_elsewhere = before != (automation.schedule.clone(), automation.enabled, automation.project_id.clone());
    if looks_elsewhere {
        automation.problem = None;
    }
    let saved = check(&state, &automation).and_then(|_| save(&state, &automation));
    match saved.and_then(|_| if looks_elsewhere { state.store.forget_watch(&automation.id) } else { Ok(()) }) {
        Ok(()) => {
            wake();
            Json(json!({ "automation": automation })).into_response()
        }
        Err(e) => fail(StatusCode::BAD_REQUEST, e),
    }
}

async fn remove(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match state.store.delete_automation(&id) {
        Ok(true) => Json(json!({ "ok": true })).into_response(),
        Ok(false) => fail(StatusCode::NOT_FOUND, "automation not found"),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// Held while a run of one automation starts, so "Run now" and the ticker can't both start it.
struct StartClaim {
    state: Arc<AppState>,
    id: String,
}

impl StartClaim {
    fn take(state: &Arc<AppState>, id: &str) -> Option<Self> {
        let mut starting = state.starting_automations.write().expect("starting_automations lock");
        starting.insert(id.to_string()).then(|| Self { state: state.clone(), id: id.to_string() })
    }
}

impl Drop for StartClaim {
    fn drop(&mut self) {
        self.state.starting_automations.write().expect("starting_automations lock").remove(&self.id);
    }
}

#[derive(Deserialize, Default)]
struct RunReq {
    /// As if this had happened.
    example: Option<Example>,
    /// When the run started that is to be done again.
    again: Option<DateTime<Utc>>,
}

async fn run_now(State(state): State<Arc<AppState>>, Path(id): Path<String>, req: Option<Json<RunReq>>) -> Response {
    let Json(req) = req.unwrap_or_default();
    let Some(_claim) = StartClaim::take(&state, &id) else {
        return fail(StatusCode::CONFLICT, STILL_GOING);
    };
    let Ok(Some(automation)) = state.store.get_automation(&id) else {
        return fail(StatusCode::NOT_FOUND, "automation not found");
    };
    if is_going(&state, &automation) {
        return fail(StatusCode::CONFLICT, STILL_GOING);
    }
    let started = async {
        if let Some(at) = req.again {
            let run = automation.runs.iter().find(|run| run.at == at).context("This run isn't kept any more.")?;
            if run.step > 0 && automation.latest_run() == Some(run) && run.step <= automation.steps.len() {
                return start_step(&state, &automation, run.clone(), "").await;
            }
            let event = run.event.as_deref().and_then(|key| state.store.automation_event(&id, key).ok().flatten());
            let why = run.why.clone().unwrap_or_else(|| "You started it".into());
            return start(&state, &automation, why, event).await;
        }
        if let Some(example) = &req.example {
            let event = automation_preview::event_of(&state, &automation, example).await?;
            let event = event.map_err(|why| anyhow::anyhow!("This example wouldn't start it. {why}"))?;
            let why = event.as_ref().map_or_else(|| "You started it".into(), |event| format!("You tried it: {}", event.why));
            return start(&state, &automation, why, event).await;
        }
        start(&state, &automation, "You started it".into(), None).await
    };
    match started.await {
        Ok(thread_id) => Json(json!({ "ok": true, "thread_id": thread_id })).into_response(),
        Err(e) => fail(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

/// The run that goes on or was the last. One from before runs were kept is known by its end only.
fn latest(automation: &Automation) -> AutomationRun {
    automation.latest_run().cloned().unwrap_or_else(|| AutomationRun {
        at: automation.last_run_at.unwrap_or_else(Utc::now),
        status: automation.last_status.clone().unwrap_or_default(),
        error: None,
        thread_id: automation.last_thread_id.clone(),
        why: None,
        event: None,
        step: 0,
        ended_at: None,
    })
}

/// Whether its last run still works or waits for the person, or its thread is busy with something else.
fn is_going(state: &AppState, automation: &Automation) -> bool {
    matches!(automation.last_status.as_deref(), Some("running" | "waiting"))
        || (automation.thread_mode == AutomationThreadMode::Continue
            && automation.last_thread_id.as_deref().is_some_and(|id| state.is_busy(id)))
}

/// Changes the stored automation. It is read again first, so an edit or a deletion made while a run
/// was starting is kept.
fn record(state: &AppState, id: &str, change: impl FnOnce(&mut Automation)) -> Result<()> {
    if let Some(mut automation) = state.store.get_automation(id)? {
        change(&mut automation);
        save(state, &automation)?;
    }
    Ok(())
}

/// Starts one run and records the outcome on the automation, whatever it is. It's written down before it starts, so
/// one that a crash cut off shows.
async fn start(state: &Arc<AppState>, automation: &Automation, why: String, event: Option<AutomationEvent>) -> Result<String> {
    let mut run = AutomationRun {
        at: Utc::now(),
        status: "running".into(),
        error: None,
        thread_id: None,
        why: Some(why),
        event: event.as_ref().map(|event| event.key.clone()),
        step: 0,
        ended_at: None,
    };
    record(state, &automation.id, |a| a.record_run(run.clone()))?;
    let launched = launch(state, automation, &run, event.as_ref()).await;
    match &launched {
        Ok(thread_id) => {
            run.thread_id = Some(thread_id.clone());
            record(state, &automation.id, |a| a.record_run(run))?;
        }
        Err(e) => end(state, automation, run, "failed", Some(format!("{e:#}")), "")?,
    }
    launched
}

/// Writes down how a run ended, and tells the automations that wait for it.
fn end(state: &AppState, automation: &Automation, mut run: AutomationRun, status: &str, error: Option<String>, reply: &str) -> Result<()> {
    (run.status, run.error, run.ended_at) = (status.into(), error, Some(Utc::now()));
    automation_triggers::tell_followers(state, automation, &run, reply)?;
    record(state, &automation.id, |a| a.record_run(run))
}

async fn launch(state: &Arc<AppState>, automation: &Automation, run: &AutomationRun, event: Option<&AutomationEvent>) -> Result<String> {
    let thread = thread_for(state, automation, event).await?;
    let mut sent = automation_triggers::message(&automation.prompt, event);
    let pull = event.and_then(|event| event.pull_request.as_deref());
    if let Some((url, copy)) = pull.zip(thread.worktree_path.as_deref())
        && pull_requests::is_behind(state, url, copy).await
    {
        sent += "\n\n[This folder isn't at the latest commit of the pull request. Get that first, without losing anything that is here.]";
    }
    send(state, automation, run, &thread.id, &automation.prompt, sent).await?;
    Ok(thread.id)
}

/// Where a run works.
async fn thread_for(state: &Arc<AppState>, automation: &Automation, event: Option<&AutomationEvent>) -> Result<Thread> {
    let previous = match (automation.thread_mode, &automation.last_thread_id) {
        (AutomationThreadMode::Continue, Some(id)) => {
            // The automation may have moved to another project since its last run.
            state.store.get_thread(id)?.filter(|t| t.status != "archived" && t.project_id == automation.project_id)
        }
        _ => None,
    };
    let project = state.store.get_project(&automation.project_id)?.context("This project is gone.")?;
    let made_by = Opener { asker: Asker::held_to(automation.sandbox_mode), ..Opener::PERSON };
    if let Some(thread) = previous {
        return crate::in_sandbox::pass_on(state, &made_by.asker, &project, thread);
    }
    let project = state.store.get_project(&automation.project_id)?.context("This project is gone.")?;
    if automation.thread_mode == AutomationThreadMode::Copy {
        return match event.and_then(|event| event.pull_request.as_deref()) {
            Some(url) => {
                pull_requests::thread_for_pull(state, &made_by, &project, url).await.map_err(|problem| anyhow::anyhow!("{problem}"))
            }
            None => pull_requests::new_thread(state, &made_by, &project, &automation.title, None).await.map_err(anyhow::Error::msg),
        };
    }
    let new = NewThread {
        title: automation.title.clone(),
        provider_id: automation.provider_id.clone(),
        model: automation.model.clone(),
        effort: automation.effort.clone(),
        ..Default::default()
    };
    new_threads::open(state, &project, &made_by, new).await
}

/// Sends a prompt of an automation. The conversation shows the prompt, and what came with it on request. In a chat the
/// person stopped it waits for them, once however often its time comes.
async fn send(
    state: &Arc<AppState>,
    automation: &Automation,
    run: &AutomationRun,
    thread_id: &str,
    shown: &str,
    sent: String,
) -> Result<()> {
    if is_stopped(state, thread_id) {
        let kept = from_agent(&format!("the automation “{}”", automation.title)) + &sent;
        let waiting = state.store.list_queued_thoughts_for_thread(&automation.project_id, thread_id)?;
        if !waiting.iter().any(|message| message.content == kept) {
            queue_message(state, &automation.project_id, thread_id, &kept).await.map_err(|(_, Json(why))| anyhow::anyhow!("{why}"))?;
        }
        bail!(KEPT);
    }
    let details = json!({
        "kind": "automation",
        "automation": automation.title,
        "why": run.why,
        "step": run.step + 1,
        "steps": automation.steps.len() + 1,
        "sent": (sent != shown).then_some(&sent),
    });
    let request = MasterMessageReq {
        content: sent,
        provider_id: automation.provider_id.clone(),
        model: automation.model.clone(),
        effort: automation.effort.clone(),
        ..Default::default()
    };
    start_shown_with(state, thread_id, shown.into(), details, request).await.map_err(anyhow::Error::msg)
}

/// Starts step `run.step`, which isn't the first, in the thread of the run. `added` is what the person said to it.
async fn start_step(state: &Arc<AppState>, automation: &Automation, mut run: AutomationRun, added: &str) -> Result<String> {
    let thread_id = run.thread_id.clone().context("The thread of this run is gone.")?;
    let step = automation.steps.get(run.step - 1).context("This step was taken out.")?;
    let prompt = if added.is_empty() { step.prompt.clone() } else { format!("{}\n\n{added}", step.prompt) };
    (run.status, run.error, run.ended_at) = ("running".into(), None, None);
    record(state, &automation.id, |a| a.record_run(run.clone()))?;
    let started = send(state, automation, &run, &thread_id, &prompt, prompt.clone()).await;
    if let Err(e) = &started {
        end(state, automation, run, "failed", Some(format!("{e:#}")), "")?;
    }
    started.map(|()| thread_id)
}

/// The run is over: writes down how it ended, or goes on with its next step.
async fn settle(state: &Arc<AppState>, automation: &Automation) -> Result<()> {
    let mut run = latest(automation);
    let Some(thread_id) = &run.thread_id else {
        return end(state, automation, run, "failed", Some("NB Code stopped before this run could start.".into()), "");
    };
    let timeline = state.store.list_thread_timeline(thread_id, 20)?;
    let details = |item: &TimelineItem| serde_json::from_str::<Value>(&item.metadata_json).unwrap_or_default();
    let sent = timeline.iter().rev().map(details).find(|details| details["kind"] == "automation");
    if sent.is_some_and(|sent| sent["step"] != run.step + 1) {
        return end(state, automation, run, "failed", Some("NB Code stopped before this step could start.".into()), "");
    }
    let (status, error) = outcome(&timeline);
    if status == "ok"
        && let Some(next) = automation.steps.get(run.step)
    {
        run.step += 1;
        if next.ask_first {
            run.status = "waiting".into();
            return record(state, &automation.id, |a| a.record_run(run));
        }
        return start_step(state, automation, run, "").await.map(drop);
    }
    let reply = timeline.iter().rev().find(|item| item.role == "assistant").map_or("", |item| item.content.as_str());
    end(state, automation, run, status, error, reply)
}

/// Asks in the thread whether the next step may start. After a restart it asks again.
fn ask_to_go_on(state: &Arc<AppState>, automation: &Automation, run: AutomationRun) {
    static ASKING: LazyLock<Mutex<HashSet<(String, DateTime<Utc>)>>> = LazyLock::new(Default::default);
    let asking = || ASKING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (Some(thread_id), Some(step)) = (run.thread_id.clone(), automation.steps.get(run.step.wrapping_sub(1))) else { return };
    let question = format!(
        "“{}” is done with step {} of {}. Go on with the next one?\n\n{}",
        automation.title,
        run.step,
        automation.steps.len() + 1,
        step.prompt
    );
    let me = (automation.id.clone(), run.at);
    if !asking().insert(me.clone()) {
        return;
    }
    let (state, id) = (state.clone(), automation.id.clone());
    tokio::spawn(async move {
        let still_waits = || {
            let now = state.store.get_automation(&id).ok().flatten()?;
            (latest(&now) == run).then_some(now)
        };
        let gone = async {
            while still_waits().is_some() {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        };
        let options = vec![GO_ON.into(), STOP_HERE.into()];
        let answer = tokio::select! {
            (_, answer) = ask_in_chat(&state, &thread_id, question, options, Some("Or say what to change".into()), APPROVAL_WAIT) => Some(answer),
            () = gone => None,
        };
        // Someone may have written to the thread meanwhile.
        while answer.is_some() && state.is_busy(&thread_id) {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        // `tick` would take a step that is written down and not yet sent for one that a crash cut off.
        let claim = async {
            loop {
                match StartClaim::take(&state, &id) {
                    Some(claim) => break claim,
                    None => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        };
        let claim = claim.await;
        if let (Some(answer), Some(automation)) = (answer, still_waits()) {
            let said = answer.ok().flatten();
            let done = match said.as_deref().map(str::trim) {
                None | Some(STOP_HERE) => {
                    let ended = AutomationRun { status: "stopped".into(), ended_at: Some(Utc::now()), ..run.clone() };
                    record(&state, &id, |a| a.record_run(ended))
                }
                Some(GO_ON) => start_step(&state, &automation, run.clone(), "").await.map(drop),
                Some(more) => start_step(&state, &automation, run.clone(), more).await.map(drop),
            };
            if let Err(e) = done {
                tracing::warn!("automation {id}: {e:#}");
            }
        }
        asking().remove(&me);
        drop(claim);
        wake();
    });
}

/// Reads how a finished run ended from its latest messages. Receipts and summaries can follow the
/// reply.
fn outcome(latest: &[TimelineItem]) -> (&'static str, Option<String>) {
    let last = latest.iter().rev().find(|m| matches!(m.role.as_str(), "user" | "assistant"));
    let Some(last) = last.filter(|m| m.role == "assistant") else {
        return ("failed", Some("The run ended without a reply.".into()));
    };
    let metadata: Value = serde_json::from_str(&last.metadata_json).unwrap_or_default();
    if let Some(reason) = metadata["failure"]["reason"].as_str() {
        return ("failed", Some(reason.into()));
    }
    if metadata["interrupted"].as_bool() == Some(true) {
        let skipped = last.content.chars().count().saturating_sub(300);
        return ("failed", Some(last.content.chars().skip(skipped).collect()));
    }
    if metadata["stopped_by_user"].as_bool() == Some(true) {
        return ("stopped", None);
    }
    if metadata["awaiting_approval"].as_bool() == Some(true) {
        return ("failed", Some("The run paused for your approval. Open its thread to answer.".into()));
    }
    ("ok", None)
}

pub async fn tick(state: &Arc<AppState>, looks: &mut Looks) -> Result<()> {
    for listed in state.store.list_automations()? {
        let Some(_claim) = StartClaim::take(state, &listed.id) else { continue };
        // Starting the ones before it can take a while; it may have been edited since.
        if let Some(automation) = state.store.get_automation(&listed.id)?
            && let Err(e) = tick_one(state, looks, automation).await
        {
            tracing::warn!("automation {}: {e:#}", listed.id);
        }
    }
    Ok(())
}

async fn tick_one(state: &Arc<AppState>, looks: &mut Looks, automation: Automation) -> Result<()> {
    let run = latest(&automation);
    match run.status.as_str() {
        "running" if !run.thread_id.as_deref().is_some_and(|id| state.is_busy(id) || crate::retries::waits(state, id)) => {
            settle(state, &automation).await?
        }
        // The step it waits to start was taken out meanwhile, so it's done.
        "waiting" if run.step > automation.steps.len() => end(state, &automation, run, "ok", None, "")?,
        "waiting" => ask_to_go_on(state, &automation, run),
        _ => {}
    }
    let Some(automation) = state.store.get_automation(&automation.id)?.filter(|a| a.enabled) else { return Ok(()) };
    let going = is_going(state, &automation);
    if automation.schedule.waits_for_event() {
        return tick_event(state, looks, automation, going).await;
    }
    tick_clock(state, automation, going).await
}

/// Starts the next event that waits, one at a time.
async fn tick_event(state: &Arc<AppState>, looks: &mut Looks, mut automation: Automation, going: bool) -> Result<()> {
    let looked = automation_triggers::look(state, looks, &automation, going).await;
    let mut problem = looked.err().map(|e| format!("{e:#}"));
    let waiting = state.store.waiting_events(&automation.id)?;
    let hour_ago = Utc::now() - chrono::Duration::hours(1);
    let too_many = waiting > 0 && state.store.events_started_since(&automation.id, hour_ago)? >= MOST_STARTS_AN_HOUR;
    if too_many {
        problem = Some(format!("It started {MOST_STARTS_AN_HOUR} times in the last hour. {waiting} more wait until that is over."));
    }
    if problem != automation.problem {
        automation.problem = problem;
        save(state, &automation)?;
    }
    if going || too_many {
        return Ok(());
    }
    let Some(event) = state.store.take_event(&automation.id)? else { return Ok(()) };
    start(state, &automation, event.why.clone(), Some(event)).await.map(drop)
}

async fn tick_clock(state: &Arc<AppState>, mut automation: Automation, going: bool) -> Result<()> {
    let now = Utc::now();
    let Some(due) = automation.next_run_at.filter(|at| *at <= now) else {
        // The clock or the time zone of this computer was another one when the time was worked out.
        let next = automation.schedule.next_run();
        let daily = matches!(automation.schedule, Schedule::Daily { .. });
        if next.zip(automation.next_run_at).is_some_and(|(next, planned)| next < planned || (daily && next != planned)) {
            automation.next_run_at = next;
            save(state, &automation)?;
        }
        return Ok(());
    };
    // Move the schedule on before starting, so a crash mid-run can't start it twice.
    automation.next_run_at = automation.schedule.next_run();
    let late = (now - due).num_minutes() > LATE_LIMIT_MINUTES;
    if going {
        automation.last_error = Some(STILL_GOING.into());
    } else if late {
        automation.record_run(AutomationRun {
            at: due,
            status: "skipped".into(),
            error: Some("NB Code was not running at the scheduled time.".into()),
            thread_id: None,
            why: None,
            event: None,
            step: 0,
            ended_at: None,
        });
    }
    save(state, &automation)?;
    if !going && !late {
        start(state, &automation, "On schedule".into(), None).await?;
    }
    Ok(())
}

/// Waits for `resumed` first. Until the runs an update cut off are back, they look finished, and a
/// due automation could take over a thread that is about to resume.
pub fn spawn_ticker(state: Arc<AppState>, resumed: JoinHandle<()>) {
    tokio::spawn(async move {
        let _ = resumed.await;
        let mut looks = Looks::default();
        // The checks make it shorter.
        let every = std::env::var("NB_AUTOMATION_TICK_MS").ok().and_then(|ms| ms.parse().ok()).map_or(TICK, Duration::from_millis);
        loop {
            if let Err(e) = tick(&state, &mut looks).await {
                tracing::warn!("automation tick failed: {e:#}");
            }
            let going = state.store.list_automations().is_ok_and(|all| all.iter().any(|a| a.last_status.as_deref() == Some("running")));
            let pause = if going { every.min(TICK_WHILE_RUNNING) } else { every };
            let _ = tokio::time::timeout(pause, BELL.notified()).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: &str, content: &str, metadata: Value) -> TimelineItem {
        TimelineItem {
            id: "m".into(),
            project_id: "p".into(),
            epoch_id: "e".into(),
            thread_id: None,
            lane_id: None,
            role: role.into(),
            content: content.into(),
            metadata_json: metadata.to_string(),
            tokens_in: 0,
            tokens_out: 0,
            cached_tokens: 0,
            provider_id: None,
            model: None,
            node: None,
            latency_ms: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn only_a_complete_reply_counts_as_ok() {
        let done = message("assistant", "Done.", json!({}));
        assert_eq!(outcome(std::slice::from_ref(&done)), ("ok", None));
        assert_eq!(outcome(&[done.clone(), message("summary", "So far", json!({}))]).0, "ok");
        let cut = message("assistant", "Half\n\n⚠ Interrupted: quota", json!({ "interrupted": true }));
        let (status, error) = outcome(&[cut]);
        assert_eq!(status, "failed");
        assert!(error.unwrap().ends_with("Interrupted: quota"));
        for (metadata, says) in [
            (json!({ "interrupted": true, "failure": { "reason": "Router is overloaded." } }), "Router is overloaded."),
            (json!({ "awaiting_approval": true }), "The run paused for your approval. Open its thread to answer."),
        ] {
            assert_eq!(outcome(&[message("assistant", "Half", metadata)]), ("failed", Some(says.into())));
        }
        assert_eq!(outcome(&[message("assistant", "Half", json!({ "stopped_by_user": true }))]), ("stopped", None));
        assert_eq!(outcome(&[done, message("user", "hi", json!({}))]).0, "failed");
        assert_eq!(outcome(&[]).0, "failed");
    }

    #[tokio::test]
    async fn recording_a_run_keeps_edits_and_deletions() {
        let (state, project, _) = crate::orchestrator::tests::make_test_state();
        let mut automation = scheduled(&project.id);
        state.store.save_automation(&automation).unwrap();
        automation.title = "Renamed while it was starting".into();
        state.store.save_automation(&automation).unwrap();
        record(&state, "a", |a| a.last_status = Some("running".into())).unwrap();
        let stored = state.store.get_automation("a").unwrap().unwrap();
        assert_eq!((stored.title, stored.last_status), (automation.title, Some("running".into())));

        state.store.delete_automation("a").unwrap();
        record(&state, "a", |a| a.last_status = Some("ok".into())).unwrap();
        assert!(state.store.get_automation("a").unwrap().is_none());
    }

    #[tokio::test]
    async fn only_one_caller_can_start_an_automation() {
        let (state, project, _) = crate::orchestrator::tests::make_test_state();
        let automation = scheduled(&project.id);
        state.store.save_automation(&automation).unwrap();

        let claim = StartClaim::take(&state, "a").unwrap();
        assert!(StartClaim::take(&state, "b").is_some());
        let refused = run_now(State(state.clone()), Path("a".into()), None).await;
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        tick(&state, &mut Looks::default()).await.unwrap();
        assert_eq!(state.store.get_automation("a").unwrap().unwrap(), automation);

        drop(claim);
        let state_in_task = state.clone();
        let crashed = tokio::spawn(async move {
            let _claim = StartClaim::take(&state_in_task, "a").unwrap();
            panic!("the run failed to start");
        });
        assert!(crashed.await.is_err());
        assert!(StartClaim::take(&state, "a").is_some());
    }

    #[tokio::test]
    async fn runs_are_judged_only_after_interrupted_ones_resume() {
        let (state, project, thread) = crate::orchestrator::tests::make_test_state();
        let mut automation = scheduled(&project.id);
        automation.next_run_at = None;
        automation.last_status = Some("running".into());
        automation.last_run_at = Some(Utc::now() - chrono::Duration::minutes(5));
        automation.last_thread_id = Some(thread.id.clone());
        state.store.save_automation(&automation).unwrap();
        let status = || state.store.get_automation("a").unwrap().unwrap().last_status.unwrap();

        let (resume, wait) = tokio::sync::oneshot::channel::<()>();
        spawn_ticker(state.clone(), tokio::spawn(async move { wait.await.unwrap() }));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(status(), "running");

        resume.send(()).unwrap();
        for _ in 0..3000 {
            if status() != "running" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(status(), "failed");
    }

    #[tokio::test]
    async fn an_automation_moved_to_another_project_leaves_the_old_chat_alone() {
        let (state, old, thread) = crate::orchestrator::tests::make_test_state();
        let new = state.store.upsert_project(&nb_core::Project { id: "other".into(), ..old.clone() }).unwrap();
        let mut automation = scheduled(&old.id);
        automation.thread_mode = AutomationThreadMode::Continue;
        automation.last_thread_id = Some(thread.id.clone());
        (automation.provider_id, automation.model) = (Some("fleet-local".into()), Some("local-coder".into()));
        let started_in = |a: Automation| {
            let state = state.clone();
            async move { state.store.get_thread(&launch(&state, &a, &latest(&a), None).await.unwrap()).unwrap().unwrap() }
        };
        assert_eq!(started_in(automation.clone()).await.id, thread.id);
        state.stop_run(&thread.id);

        automation.project_id = new.id.clone();
        assert_eq!(started_in(automation).await.project_id, new.id);
    }

    fn scheduled(project_id: &str) -> Automation {
        Automation {
            steps: vec![],
            problem: None,
            id: "a".into(),
            project_id: project_id.into(),
            title: "T".into(),
            prompt: "P".into(),
            schedule: Schedule::Interval { minutes: 30 },
            thread_mode: AutomationThreadMode::New,
            provider_id: Some("claude-second".into()),
            model: Some("claude-opus-5-6".into()),
            effort: None,
            enabled: true,
            sandbox_mode: None,
            next_run_at: Some(Utc::now()),
            last_run_at: None,
            last_status: None,
            last_error: None,
            last_thread_id: None,
            runs: Vec::new(),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn updates_can_clear_a_model_and_leave_other_fields_alone() {
        let mut automation = scheduled("p");
        apply(&mut automation, serde_json::from_value(json!({ "model": null })).unwrap());
        assert_eq!(automation.model, None);
        assert_eq!(automation.provider_id.as_deref(), Some("claude-second"));
        assert!(automation.next_run_at.is_some());
        apply(&mut automation, serde_json::from_value(json!({ "enabled": false })).unwrap());
        assert_eq!(automation.next_run_at, None);
    }

    #[test]
    fn an_edit_that_keeps_the_schedule_keeps_the_next_run() {
        let mut automation = scheduled("p");
        let next = automation.next_run_at;
        let edit = json!({ "title": "New", "schedule": { "kind": "interval", "minutes": 30 }, "enabled": true });
        apply(&mut automation, serde_json::from_value(edit).unwrap());
        assert_eq!((automation.title.as_str(), automation.next_run_at), ("New", next));
        let sooner = json!({ "schedule": { "kind": "interval", "minutes": 5 } });
        apply(&mut automation, serde_json::from_value(sooner).unwrap());
        assert_ne!(automation.next_run_at, next);
    }

    #[tokio::test]
    async fn a_missed_run_and_a_finished_run_are_both_in_the_history() {
        let (state, project, thread) = crate::orchestrator::tests::make_test_state();
        let mut automation = scheduled(&project.id);
        let due = Utc::now() - chrono::Duration::hours(3);
        automation.next_run_at = Some(due);
        state.store.save_automation(&automation).unwrap();
        tick(&state, &mut Looks::default()).await.unwrap();
        let mut stored = state.store.get_automation("a").unwrap().unwrap();
        assert_eq!((stored.runs[0].at, stored.runs[0].status.as_str()), (due, "skipped"));

        stored.record_run(AutomationRun {
            at: Utc::now() - chrono::Duration::minutes(5),
            status: "running".into(),
            error: None,
            thread_id: Some(thread.id.clone()),
            ..latest(&stored)
        });
        state.store.save_automation(&stored).unwrap();
        tick(&state, &mut Looks::default()).await.unwrap();
        let stored = state.store.get_automation("a").unwrap().unwrap();
        let statuses: Vec<_> = stored.runs.iter().map(|r| r.status.as_str()).collect();
        assert_eq!(statuses, ["failed", "skipped"]);
        assert_eq!(stored.last_thread_id, Some(thread.id));
    }

    #[test]
    fn automations_saved_before_runs_were_kept_still_load() {
        let mut saved = serde_json::to_value(scheduled("p")).unwrap();
        saved.as_object_mut().unwrap().remove("runs");
        assert!(serde_json::from_value::<Automation>(saved).unwrap().runs.is_empty());
    }
}
