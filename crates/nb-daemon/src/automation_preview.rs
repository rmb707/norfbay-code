//! Shows what an automation would do before it's turned on: whether an example would start it, and exactly what the
//! agent would get.

use crate::api::fail;
use crate::automation_triggers::{self, About, Happening, after_event, file_event, names};
use crate::automations::{CreateReq, check};
use crate::code_host::{Activity, CheckState};
use crate::orchestrator::AppState;
use crate::pull_requests;
use crate::webhooks::Request;
use anyhow::{Context, Result};
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{Local, Utc};
use nb_core::{Automation, AutomationEvent, AutomationRun, AutomationThreadMode, Schedule};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

/// Times shown of one that starts by the clock.
const NEXT_TIMES: usize = 3;
const NAMED_FILES: usize = 5;

/// Something made up or picked to try an automation with. Each kind of automation reads its own part.
#[derive(Debug, Default, Deserialize)]
pub struct Example {
    /// What a service would send, and the kind of event it would name.
    body: Option<String>,
    event: Option<String>,
    /// Of a pull request or an issue. Without it, the one with the latest activity.
    number: Option<u64>,
    /// A file that would change.
    path: Option<String>,
    /// How the other automation would end.
    failed: Option<bool>,
}

#[derive(Deserialize)]
pub struct PreviewReq {
    #[serde(flatten)]
    automation: CreateReq,
    #[serde(default)]
    example: Example,
}

/// The event an example stands for: none when the clock starts it, or why it would start nothing.
pub async fn event_of(state: &AppState, automation: &Automation, example: &Example) -> Result<Result<Option<AutomationEvent>, String>> {
    Ok(match &automation.schedule {
        Schedule::Interval { .. } | Schedule::Daily { .. } => Ok(None),
        Schedule::Webhook { only_when, .. } => {
            let body = example.body.as_deref().unwrap_or_default();
            let kind = example.event.as_deref().map(str::trim).filter(|kind| !kind.is_empty());
            let sent = Request { kind, body: body.as_bytes() };
            match sent.unmet(only_when) {
                Some((condition, found)) => Err(match found {
                    Some(found) => format!("`{}` is {found} here, and not {}.", condition.field, condition.is),
                    None => format!("`{}` isn't in what was sent.", condition.field),
                }),
                None => Ok(Some(sent.event(nb_core::new_id("example")))),
            }
        }
        Schedule::Files { patterns } => {
            let path = PathBuf::from(example.path.as_deref().unwrap_or_default().trim().trim_start_matches("./"));
            if path.as_os_str().is_empty() {
                Err("Name a file to try it with.".into())
            } else if names(patterns, &path)? {
                Ok(Some(file_event(&[(&path, "changed")], Utc::now())))
            } else {
                Err(format!("None of the patterns names {}.", path.display()))
            }
        }
        Schedule::After { automation_id, result } => {
            let other = state.store.get_automation(automation_id)?.context("The automation it waits for is gone. Choose another.")?;
            let status = if example.failed == Some(true) { "failed" } else { "ok" };
            let run = AutomationRun {
                at: Utc::now(),
                status: status.into(),
                error: (status == "failed").then(|| "An example of what went wrong.".into()),
                thread_id: None,
                why: None,
                event: None,
                step: 0,
                ended_at: None,
            };
            if automation_triggers::wanted(*result, status) {
                Ok(Some(after_event(&other.title, &run, "This is where its last reply would be.")))
            } else {
                Err(format!("It only starts when “{}” {}.", other.title, if status == "ok" { "fails" } else { "finishes" }))
            }
        }
        schedule @ (Schedule::PullRequest { .. } | Schedule::Issue { .. } | Schedule::CheckFailed { .. }) => {
            let project = state.store.get_project(&automation.project_id)?.context("This project is gone.")?;
            let (host, repo) = pull_requests::site_of(state, &project).await.map_err(|problem| anyhow::anyhow!("{problem}"))?;
            let activity = host.activity(&repo).await.map_err(|problem| anyhow::anyhow!("{problem}"))?;
            match picked(schedule, &activity, example.number) {
                Ok(happening) => Ok(Some(happening.event(state).await)),
                Err(why) => Err(why),
            }
        }
    })
}

/// Treats a pull request, an issue or the main branch that is there now as if it had just happened.
fn picked<'a>(schedule: &Schedule, activity: &'a Activity, number: Option<u64>) -> Result<Happening<'a>, String> {
    let find = |all: &'a [crate::code_host::Active], what: &str| {
        all.iter().find(|it| number.is_none_or(|number| it.number == number)).ok_or_else(|| match number {
            Some(number) => format!("There is no open {what} #{number} among the latest 50."),
            None => format!("The repository has no open {what} to try it with."),
        })
    };
    let (everyone, it, why, about) = match schedule {
        Schedule::Issue { opened, everyone, .. } => {
            let issue = find(&activity.issues, "issue")?;
            (*everyone, issue, format!("Issue #{} was {}", issue.number, if *opened { "opened" } else { "changed" }), About::Issue(issue))
        }
        Schedule::PullRequest { opened, everyone, .. } => {
            let pull = find(&activity.pulls, "pull request")?;
            if pull.draft {
                return Err(format!("#{} is a draft. It counts once it's ready for review.", pull.number));
            }
            (*everyone, pull, format!("#{} {}", pull.number, if *opened { "was opened" } else { "got new commits" }), About::Pull(pull))
        }
        Schedule::CheckFailed { pull_requests: false, .. } => {
            let main = activity.main.as_ref().ok_or("The repository has no main branch yet.")?;
            return Ok(Happening {
                key: nb_core::new_id("example"),
                why: format!("Checks of {} failed", main.name),
                about: About::Main(main),
            });
        }
        Schedule::CheckFailed { everyone, .. } => {
            let failing = activity.pulls.iter().find(|pull| number.is_none() && pull.checks == Some(CheckState::Failed));
            let pull = failing.map_or_else(|| find(&activity.pulls, "pull request"), Ok)?;
            (*everyone, pull, format!("Checks of #{} failed", pull.number), About::FailedPull(pull))
        }
        _ => return Err("Nothing happens on GitHub for this one.".into()),
    };
    if !it.trusted && !everyone {
        return Err(format!("#{} is by {}, who can't write to the repository.", it.number, it.author));
    }
    Ok(Happening { key: nb_core::new_id("example"), why, about })
}

pub async fn preview(State(state): State<Arc<AppState>>, Json(req): Json<PreviewReq>) -> Response {
    let automation = Automation::from(req.automation);
    match shown(&state, &automation, &req.example).await {
        Ok(preview) => Json(preview).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

async fn shown(state: &AppState, automation: &Automation, example: &Example) -> Result<Value> {
    check(state, automation)?;
    let project = state.store.get_project(&automation.project_id)?.context("This project is gone.")?;
    let event = event_of(state, automation, example).await?;
    let mut times = Vec::new();
    let mut after = Local::now();
    while let Some(next) = automation.schedule.next_after(after).filter(|_| times.len() < NEXT_TIMES) {
        times.push(next);
        after = next.with_timezone(&Local);
    }
    let named = match &automation.schedule {
        Schedule::Files { patterns } => {
            let files = automation_triggers::files(state, automation, patterns).await?;
            Some(json!({ "count": files.len(), "some": files.keys().take(NAMED_FILES).collect::<Vec<_>>() }))
        }
        _ => None,
    };
    let (starts, why, message) = match &event {
        Ok(event) => {
            let why = event.as_ref().map(|event| event.why.clone());
            (true, why, Some(automation_triggers::message(&automation.prompt, event.as_ref())))
        }
        Err(why) => (false, Some(why.clone()), None),
    };
    let on_a_branch = event.ok().flatten().is_some_and(|event| event.pull_request.is_some());
    Ok(json!({
        "starts": starts,
        "why": why,
        "message": message,
        "times": times,
        "files": named,
        "model": automation.model.as_ref().unwrap_or(&project.default_model),
        "supervision": project.autonomy_policy,
        "on_the_pull_requests_branch": automation.thread_mode == AutomationThreadMode::Copy && on_a_branch,
    }))
}
