//! Goes on by itself with work a provider refused for now: too many requests, a used-up plan, a lost connection. The
//! same conversation goes on, so nothing that is done is done again. Never after the person pressed stop or wrote
//! something newer, and never when waiting solves nothing.

use crate::access::ByAgent;
use crate::api::{MasterMessageReq, TurnMessage, fail, fetch_live_status_cached, resumable_session, spawn_thread_turn_with};
use crate::orchestrator::AppState;
use crate::turn_failure::{TurnFailure, says_credit};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Datelike, Local, Months, NaiveDate, Offset, TimeDelta, TimeZone, Utc};
use nb_core::retries::{Retry, RetryReason, Whose};
use nb_core::{ProviderInstanceConfig, Thread};
use nb_providers::QuotaWindowSummary;
use nb_providers::usage::USED_UP_PERCENT;
use regex::Regex;
use serde_json::{Value, json};
use std::hash::BuildHasher;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

/// The `kind` of the line that stands above such a reply, and the state of a thread that waits for it.
pub const KIND: &str = "try_again";
pub const WAITING: &str = "waiting";

/// What the agent gets.
pub const GO_ON: &str = "[System: The provider refused to go on for a while, the connection was lost, or your program ended. NB Code tries again now. \
Go on with the task where it stopped, without repeating steps that are done.]";

/// Minutes until the next try, by how often in a row nothing got done.
const WAITS: [i64; 7] = [1, 2, 5, 10, 20, 30, 60];
/// Then it is up to the person. With the waits above that takes a day and a half.
const MOST_TRIES: u32 = 40;
/// A reply that was cut off goes on at once. One whose program ends again and again needs a person.
const MOST_CUT_OFF: u32 = 3;
const AFTER_CUT_OFF: TimeDelta = TimeDelta::seconds(5);
/// Threads that were refused together don't come back together. Only one starts in this time.
const APART: Duration = Duration::from_secs(5);
/// No plan takes longer until it resets, so a later time was misread.
const FARTHEST: TimeDelta = TimeDelta::days(32);

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/threads/{thread_id}/retry", post(now_api).delete(stop_api))
}

pub fn spawn(state: Arc<AppState>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(APART).await;
            tick(&state, Utc::now()).await;
        }
    });
}

/// Work that ended because the provider refused it.
pub struct Refused<'a> {
    pub whose: Whose,
    pub provider: &'a ProviderInstanceConfig,
    pub model: &'a str,
    pub failure: &'a TurnFailure,
    /// It took steps before that.
    pub got_on: bool,
    /// It said something or took steps, so it got the message.
    pub has_answered: bool,
    pub task: &'a str,
    pub max_output_tokens: Option<u32>,
    pub goal: Option<String>,
}

/// Plans the next try. `None` when waiting doesn't help, or it was tried often enough.
pub async fn wait(state: &AppState, refused: Refused<'_>) -> Option<Retry> {
    let failure = refused.failure;
    let room_at = opens(state, refused.provider, refused.model, failure).await?;
    let before = state.store.retry(refused.whose.id()).ok().flatten().map(|retry| retry.why).unwrap_or_default();
    let is_cut_off = failure.cause == "cut_off";
    if before.refused >= MOST_TRIES || (is_cut_off && before.cut_off >= MOST_CUT_OFF) {
        return None;
    }
    let is_same_task = before.refused > 0 && before.task == refused.task;
    let unheard = !refused.has_answered && if is_same_task { before.unheard } else { is_cut_off };
    let in_a_row = if refused.got_on { 0 } else { before.in_a_row };
    let luck = std::hash::RandomState::new().hash_one(()) as f64 / u64::MAX as f64;
    let taken: Vec<_> = state.store.waiting_retries().unwrap_or_default().into_iter().filter_map(|retry| retry.at).collect();
    let now = Utc::now();
    let at = if is_cut_off { apart(now + AFTER_CUT_OFF, &taken) } else { next_try(in_a_row, room_at, now, luck, &taken) };
    let retry = Retry {
        at: Some(at),
        why: RetryReason {
            cause: failure.cause.into(),
            reason: failure.what_happened().into(),
            refused: before.refused + 1,
            in_a_row: in_a_row + 1,
            cut_off: if is_cut_off { before.cut_off + 1 } else { 0 },
            unheard,
            task: refused.task.into(),
            max_output_tokens: refused.max_output_tokens,
            goal: refused.goal,
        },
        whose: refused.whose,
    };
    match state.store.save_retry(&retry) {
        Ok(()) => Some(retry),
        Err(e) => {
            tracing::warn!("the next try of {} could not be planned: {e:#}", retry.whose.id());
            None
        }
    }
}

/// When a provider that refused has room again, with nothing inside when that isn't known. `None` when waiting doesn't help.
pub async fn opens(
    state: &AppState,
    provider: &ProviderInstanceConfig,
    model: &str,
    failure: &TurnFailure,
) -> Option<Option<DateTime<Utc>>> {
    let told = told_reset(&failure.detail, Local::now());
    // What credit is left says nothing about a plan, so a plan's reset doesn't bring it back.
    let of_plan = told.is_none() && failure.cause == "usage_limit" && !says_credit(&failure.detail);
    let mut planned = None;
    if of_plan {
        // What the page shows can be from before the limit ran out, so a maker that can be asked is asked again. When it
        // doesn't say, or says that there is room, the work still goes on by itself: a plan always comes back.
        if let Some(windows) = nb_providers::plan_now(provider).await {
            return Some(all_back(&windows, model, Utc::now()));
        }
        planned = plan_reset(state, provider, model).await;
    }
    room_at(failure, told.or(planned), Utc::now())
}

fn room_at(failure: &TurnFailure, known: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Option<Option<DateTime<Utc>>> {
    if failure.cause != "usage_limit" {
        return failure.passes().then_some(known);
    }
    match known {
        // Nobody waits that long, and trying every few hours until then only repeats the refusal.
        Some(at) if at - now >= FARTHEST => None,
        Some(at) => Some(Some(at)),
        None => failure.passes().then_some(None),
    }
}

/// `luck` is between 0 and 1.
fn next_try(in_a_row: u32, room_at: Option<DateTime<Utc>>, now: DateTime<Utc>, luck: f64, taken: &[DateTime<Utc>]) -> DateTime<Utc> {
    let wait = WAITS[(in_a_row as usize).min(WAITS.len() - 1)] * 60;
    let mut at = now + TimeDelta::seconds(wait + (wait as f64 * 0.3 * luck) as i64);
    if let Some(room_at) = room_at.filter(|room_at| *room_at - now < FARTHEST) {
        // The clocks differ a little, and everyone else waits for the same moment.
        at = at.max(room_at + TimeDelta::seconds(15 + (180.0 * luck) as i64));
    }
    apart(at, taken)
}

fn apart(mut at: DateTime<Utc>, taken: &[DateTime<Utc>]) -> DateTime<Utc> {
    let apart = TimeDelta::from_std(APART).expect("a few seconds");
    while taken.iter().any(|other| (at - *other).abs() < apart) {
        at += apart;
    }
    at
}

/// When the plan of this provider has room again, as far as its usage says. That is once all its used-up limits are
/// back, so it is unknown when one of them doesn't say.
async fn plan_reset(state: &AppState, provider: &ProviderInstanceConfig, model: &str) -> Option<DateTime<Utc>> {
    let status = tokio::time::timeout(Duration::from_secs(5), fetch_live_status_cached(state)).await.ok()?;
    let pool = status.pools.into_iter().find(|pool| pool.pool == provider.id)?;
    all_back(&pool.windows, model, Utc::now())
}

fn all_back(windows: &[QuotaWindowSummary], model: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let model = model.to_lowercase();
    let used_up = windows.iter().filter(|window| {
        window.left_percent <= USED_UP_PERCENT
            && window.model.as_deref().is_none_or(|only| model.contains(&only.to_lowercase()))
            && window.still_counts(now)
    });
    let resets: Option<Vec<DateTime<Utc>>> = used_up.map(|window| window.resets_at_utc.as_deref()?.parse().ok()).collect();
    resets?.into_iter().max()
}

/// The time a refusal names, such as "resets 3pm" or "try again in 2 hours".
fn told_reset<Z: TimeZone>(text: &str, now: DateTime<Z>) -> Option<DateTime<Utc>> {
    static STAMP: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"(?:reset|again|retry)[^0-9\n]{0,40}(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d))"));
    static SECONDS: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?:limit reached\||reset[^0-9\n]{0,12})(\d{10})\b"));
    static WITHIN: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?:again|retry|resets?)\s+(?:in|after)\s+(?:about\s+)?((?:\d+(?:\.\d+)?\s*(?:days?|hours?|hrs?|minutes?|mins?|milliseconds?|ms|seconds?|secs?|d|h|m|s)[\s,]*(?:and\s+)?)+)",
        )
    });
    static IN_SECONDS: LazyLock<Regex> = LazyLock::new(|| pattern(r"resets?_in_seconds[^0-9\n]{1,4}(\d{1,8})\b"));
    static PART: LazyLock<Regex> = LazyLock::new(|| pattern(r"(\d+(?:\.\d+)?)\s*(d|h|ms|mil|m|s)"));
    static CLOCK: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?:resets?|again)\s+(?:at\s+|on\s+)?(?:(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\s+(\d{1,2})(?:st|nd|rd|th)?,?\s+(?:(\d{4}),?\s+)?(?:at\s+)?)?(\d{1,2})(?::(\d\d))?\s*([ap])\.?m\b\.?(\s*\(?utc)?",
        )
    });
    let utc_now = now.to_utc();
    if let Some(said) = STAMP.captures(text) {
        return said[1].parse().ok();
    }
    if let Some(said) = SECONDS.captures(text) {
        return DateTime::from_timestamp(said[1].parse().ok()?, 0);
    }
    if let Some(said) = IN_SECONDS.captures(text) {
        return Some(utc_now + TimeDelta::seconds(said[1].parse().ok()?));
    }
    if let Some(said) = WITHIN.captures(text) {
        let seconds: f64 = PART
            .captures_iter(&said[1])
            .map(|part| {
                let unit = match part[2].to_lowercase().as_str() {
                    "d" => 86_400.0,
                    "h" => 3_600.0,
                    "m" => 60.0,
                    "s" => 1.0,
                    _ => 0.001,
                };
                part[1].parse::<f64>().unwrap_or_default() * unit
            })
            .sum();
        return Some(utc_now + TimeDelta::seconds(seconds.min(1e9).ceil() as i64));
    }
    let said = CLOCK.captures(text)?;
    if said.get(7).is_some() && now.offset().fix().local_minus_utc() != 0 {
        return told_reset(text, utc_now);
    }
    let hour =
        said[4].parse::<u32>().ok().filter(|hour| (1..=12).contains(hour))? % 12 + if said[6].eq_ignore_ascii_case("p") { 12 } else { 0 };
    let minute = said.get(5).map_or(Some(0), |minute| minute.as_str().parse().ok())?;
    let today = now.date_naive();
    let on = |day: NaiveDate| Some(now.timezone().from_local_datetime(&day.and_hms_opt(hour, minute, 0)?).earliest()?.to_utc());
    let Some(month) = said.get(1) else {
        // A moment ago it has room by now. Any earlier, tomorrow is meant.
        return on(today).filter(|at| *at > utc_now - TimeDelta::minutes(10)).or_else(|| on(today.succ_opt()?));
    };
    let month = "janfebmaraprmayjunjulaugsepoctnovdec".find(&month.as_str().to_lowercase())? as u32 / 3 + 1;
    let year = said.get(3).map_or(Some(today.year()), |year| year.as_str().parse().ok())?;
    let day = NaiveDate::from_ymd_opt(year, month, said[2].parse().ok()?)?;
    // "Resets Jan 2", said in December.
    on(if said.get(3).is_none() && today - day > TimeDelta::days(60) { day.checked_add_months(Months::new(12))? } else { day })
}

fn pattern(pattern: &str) -> Regex {
    Regex::new(&format!("(?i){pattern}")).expect("the pattern is valid")
}

/// "Tries again at 3:42 PM. Claude is getting too many requests." The time first: a narrow list cuts off the end.
pub fn in_words(retry: &Retry) -> String {
    let at = retry.at.unwrap_or_else(Utc::now).with_timezone(&Local);
    let day = if at.date_naive() == Local::now().date_naive() { "" } else { "%a, %b %-d, " };
    format!("Tries again at {}. {}", at.format(&format!("{day}%-I:%M %p")), retry.why.reason)
}

pub fn waits(state: &AppState, thread_id: &str) -> bool {
    state.store.retry(thread_id).ok().flatten().is_some_and(|retry| retry.at.is_some())
}

/// Whether `provider_id` currently has a chat or helper waiting on a quota or rate-limit reset.
pub fn provider_waits_for_quota(state: &AppState, provider_id: &str) -> bool {
    let now = Utc::now();
    state.store.waiting_retries().unwrap_or_default().into_iter().any(|retry| {
        if retry.at.is_none_or(|at| at <= now) {
            return false;
        }
        if !matches!(retry.why.cause.as_str(), "rate_limit" | "usage_limit") {
            return false;
        }
        match &retry.whose {
            Whose::Thread(id) => state.store.get_thread(id).ok().flatten().is_some_and(|t| t.provider_id == provider_id),
            Whose::Helper(id) => state.store.get_lane(id).ok().flatten().is_some_and(|l| l.provider_id == provider_id),
        }
    })
}

/// What the page shows of it.
pub fn for_page(state: &AppState, thread_id: &str) -> Value {
    let waiting = state.store.retry(thread_id).ok().flatten().filter(|retry| retry.at.is_some());
    waiting.map_or(Value::Null, |retry| json!({ "at": retry.at, "reason": retry.why.reason, "refused": retry.why.refused }))
}

/// Starts at most one due retry per provider account per tick so threads refused by the same
/// provider come back one after another, while unrelated providers can recover concurrently.
pub async fn tick(state: &Arc<AppState>, now: DateTime<Utc>) {
    let mut started_providers = std::collections::HashSet::<String>::new();
    for retry in state.store.waiting_retries().unwrap_or_default() {
        if retry.at.is_none_or(|at| at > now) {
            return;
        }
        let provider_key = match &retry.whose {
            Whose::Thread(id) => state.store.get_thread(id).ok().flatten().map(|t| t.provider_id).unwrap_or_default(),
            Whose::Helper(id) => state.store.get_lane(id).ok().flatten().map(|l| l.provider_id).unwrap_or_default(),
        };
        if started_providers.contains(&provider_key) {
            continue;
        }
        let started = match &retry.whose {
            Whose::Thread(id) => start_thread(state, id, &retry.why).await,
            Whose::Helper(id) => start_helper(state, id).await.is_ok_and(|started| started),
        };
        if started {
            started_providers.insert(provider_key);
        }
    }
}

/// `false` when it can't start now, or is not wanted any more.
async fn start_thread(state: &Arc<AppState>, thread_id: &str, why: &RetryReason) -> bool {
    let Ok(Some(thread)) = state.store.get_thread(thread_id) else { return false };
    if !is_wanted(state, &thread) {
        forget(state, &thread);
        return false;
    }
    let mut content = GO_ON.to_string();
    // An agent that goes on with its own conversation remembers the task, when it got it.
    let resumes = state.find_provider(&thread.provider_id).is_some_and(|provider| resumable_session(&thread, &provider).is_some());
    if (!resumes || why.unheard) && !why.task.trim().is_empty() {
        content.push_str(&format!("\n\nOriginal request:\n{}", why.task.trim()));
    }
    // On the model the thread has now: the person may have chosen another one meanwhile.
    let req = MasterMessageReq { content, max_output_tokens: why.max_output_tokens, ..Default::default() };
    let message = TurnMessage::Shown { text: "Tried again".into(), details: json!({ "kind": KIND }), task: why.task.clone() };
    match spawn_thread_turn_with(state.clone(), thread_id.into(), req, None, message).await {
        Ok(_) => true,
        // Someone wrote a message or stopped it at this moment, or its files are being moved.
        Err((StatusCode::CONFLICT | StatusCode::LOCKED, _)) => false,
        Err((_, Json(body))) => {
            forget(state, &thread);
            let why = body["error"].as_str().unwrap_or("Send a message to go on.");
            state.say(thread_id, &format!("The work did not go on by itself. {why}"), json!({ "interrupted": true }));
            state.set_thread_activity(thread_id, "error", "Did not go on by itself");
            state.emit_ws_event(thread_id, &thread.project_id, json!({ "type": "thread_updated" }));
            false
        }
    }
}

/// Whether the refusal is still the last word: the person has not stopped the thread, put it away or gone back in it. An older
/// version of NB Code, used in between, would not have ended the wait either.
fn is_wanted(state: &AppState, thread: &Thread) -> bool {
    let latest = state.store.list_thread_timeline(&thread.id, 20).unwrap_or_default();
    let last = latest.iter().rev().find(|item| matches!(item.role.as_str(), "user" | "assistant"));
    let refused = |details: &str| serde_json::from_str::<Value>(details).is_ok_and(|details| details["failure"].is_object());
    thread.status == "active" && !thread.stopped_by_person && last.is_some_and(|last| refused(&last.metadata_json))
}

fn forget(state: &AppState, thread: &Thread) -> bool {
    let waited = waits(state, &thread.id);
    let _ = state.store.forget_retry(&thread.id);
    if waited {
        state.clear_thread_activity(&thread.id);
        state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "thread_updated" }));
    }
    waited
}

/// The person doesn't want it to go on. `false` when it didn't wait.
pub fn stop(state: &Arc<AppState>, thread_id: &str) -> bool {
    let Ok(Some(thread)) = state.store.get_thread(thread_id) else { return false };
    let waited = forget(state, &thread);
    if waited {
        crate::leading::changed(state, thread_id);
    }
    waited
}

/// Sends a helper on. `false` when it no longer waits.
pub async fn start_helper(state: &Arc<AppState>, lane_id: &str) -> anyhow::Result<bool> {
    let Some(lane) = state.store.get_lane(lane_id)?.filter(|lane| lane.status == "queued") else {
        state.store.forget_retry(lane_id)?;
        return Ok(false);
    };
    if !state.store.begin_retry(lane_id)? {
        return Ok(false);
    }
    let Err(e) = crate::orchestrator::go_on_with_lane(state.clone(), &lane.project_id, lane_id).await else { return Ok(true) };
    let why = format!("It could not go on: {e:#}");
    state.store.forget_retry(lane_id)?;
    crate::orchestrator::did_not_begin(state, &lane, &why).await;
    Err(e)
}

async fn now_api(State(state): State<Arc<AppState>>, Path(thread_id): Path<String>) -> Response {
    let waiting = state.store.retry(&thread_id).ok().flatten().filter(|retry| retry.at.is_some());
    let Some(retry) = waiting else { return fail(StatusCode::CONFLICT, "Nothing waits here any more.") };
    if start_thread(&state, &thread_id, &retry.why).await {
        return Json(json!({ "ok": true })).into_response();
    }
    fail(StatusCode::CONFLICT, "It could not go on now.")
}

async fn stop_api(State(state): State<Arc<AppState>>, Path(thread_id): Path<String>, by: ByAgent) -> Response {
    if !by.0
        && let Err(e) = state.store.set_stopped_by_person(&thread_id, true)
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({ "ok": true, "stopped": stop(&state, &thread_id) })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn at(time: &str) -> DateTime<Utc> {
        time.parse().unwrap()
    }

    #[test]
    fn a_time_the_provider_names_is_understood() {
        // Three in the afternoon in a place eight hours behind.
        let now = at("2026-12-24T23:00:00Z").with_timezone(&FixedOffset::west_opt(8 * 3600).unwrap());
        for (text, expected) in [
            ("Claude usage limit reached. Your limit will reset at 5pm (America/Los_Angeles)", Some("2026-12-25T01:00:00Z")),
            ("You've hit your limit · resets 3:30 PM", Some("2026-12-24T23:30:00Z")),
            ("5-hour limit reached ∙ resets 2am", Some("2026-12-25T10:00:00Z")),
            ("resets 12am", Some("2026-12-25T08:00:00Z")),
            ("resets 2:55pm", Some("2026-12-24T22:55:00Z")),
            ("resets at 1am (UTC)", Some("2026-12-25T01:00:00Z")),
            ("Weekly limit reached, resets Jan 2, 9am", Some("2027-01-02T17:00:00Z")),
            ("Try again at Dec 26th, 2026 3:42 PM.", Some("2026-12-26T23:42:00Z")),
            ("Claude AI usage limit reached|1798160400", Some("2026-12-25T01:00:00Z")),
            ("X is limiting requests (HTTP 429). Try again in about 60 minutes.", Some("2026-12-25T00:00:00Z")),
            ("You've hit your usage limit. Try again in 1 day 2 hours 5 minutes.", Some("2026-12-26T01:05:00Z")),
            ("Please retry in 32.5s.", Some("2026-12-24T23:00:33Z")),
            ("Please try again in 1h2m.", Some("2026-12-25T00:02:00Z")),
            (r#"{"resets_in_seconds":7200}"#, Some("2026-12-25T01:00:00Z")),
            (r#"{"type":"usage_limit_reached","resets_at":1798160400}"#, Some("2026-12-25T01:00:00Z")),
            ("quota exceeded, resets at 2026-12-25T01:00:00Z", Some("2026-12-25T01:00:00Z")),
            ("Too many requests. Wait a moment, then try again.", None),
            ("Try again in a moment.", None),
            ("Usage limit reached, wait until it resets.", None),
            ("resets 31pm", None),
        ] {
            assert_eq!(told_reset(text, now), expected.map(at), "{text}");
        }
    }

    #[test]
    fn waits_grow_and_a_known_reset_is_waited_for() {
        let now = at("2026-12-24T23:00:00Z");
        let minutes = |tries, luck| (next_try(tries, None, now, luck, &[]) - now).num_minutes();
        assert_eq!((0..9).map(|tries| minutes(tries, 0.0)).collect::<Vec<_>>(), [1, 2, 5, 10, 20, 30, 60, 60, 60]);
        assert!(minutes(6, 1.0) > 70, "not all at the same moment");

        let reset = now + TimeDelta::hours(3);
        let [early, late] = [0.0, 1.0].map(|luck| next_try(0, Some(reset), now, luck, &[]) - reset);
        assert!(early > TimeDelta::zero() && late > early + TimeDelta::minutes(2), "{early} {late}");
        assert_eq!(next_try(0, Some(now - TimeDelta::hours(1)), now, 0.0, &[]), now + TimeDelta::minutes(1));
        assert_eq!(next_try(0, Some(now + TimeDelta::days(400)), now, 0.0, &[]), now + TimeDelta::minutes(1), "misread");
        let taken = [60, 65, 72].map(|seconds| now + TimeDelta::seconds(seconds));
        assert_eq!(next_try(0, None, now, 0.0, &taken), now + TimeDelta::seconds(80));
    }

    #[test]
    fn a_used_up_limit_with_a_name_waits_only_for_a_reset_that_is_known() {
        let now: DateTime<Utc> = "2026-12-28T12:00:00Z".parse().unwrap();
        let of = |error: &str| TurnFailure::from_error("Mine", Some("stream_failed"), error);
        let plain = of("Mistral stopped here: a limit of your account is used up.");
        assert_eq!(room_at(&plain, None, now), None, "it would be sent again and again");
        let soon = now + TimeDelta::hours(3);
        assert_eq!(room_at(&plain, Some(soon), now), Some(Some(soon)));
        assert_eq!(room_at(&plain, Some(now + TimeDelta::days(200)), now), None);
        // Others go on as they did.
        assert_eq!(room_at(&of("You've hit your usage limit."), None, now), Some(None));
        assert_eq!(room_at(&of("HTTP 429: slow down"), None, now), Some(None));
        assert_eq!(room_at(&of("HTTP 401: no"), None, now), None);
    }

    #[test]
    fn a_plan_is_back_once_every_used_up_limit_is() {
        let now: DateTime<Utc> = "2026-12-28T12:00:00Z".parse().unwrap();
        let limit = |reset: Option<&str>| {
            nb_providers::usage::compute_window_pace(now, "5h", "5-hour", None, 100.0, 0.0, 300, reset.map(String::from), None)
        };
        let (soon, later) = (limit(Some("2026-12-28T14:00:00Z")), limit(Some("2026-12-31T00:00:00Z")));
        assert_eq!(all_back(&[soon.clone(), later], "", now), "2026-12-31T00:00:00Z".parse().ok());
        assert_eq!(all_back(&[soon, limit(None)], "", now), None);
        assert_eq!(all_back(&[], "", now), None);
    }

    /// Only a build for tests can ask a stand-in.
    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn a_plan_that_just_refused_is_asked_when_it_is_back() {
        use std::sync::Mutex;
        let reset = Utc::now().timestamp() + 3 * 3600;
        // Each question gets the next answer: a share, or none that can be read.
        let answers = Arc::new(Mutex::new([Some(100), Some(99), Some(96), Some(0), None].into_iter()));
        let quota = move || {
            let used = answers.lock().unwrap().next().flatten();
            let limit = json!({ "type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": used, "nextResetTime": reset * 1000 });
            async move { Json(json!({ "code": 200, "success": true, "data": { "limits": [limit] } })) }
        };
        let maker = Router::new().fallback(axum::routing::get(quota));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        // The address of the stand-in comes from the environment, which other tests share. So this runs in a program of its own.
        if std::env::var_os("NB_TEST_ALONE").is_none() {
            tokio::spawn(async move { axum::serve(listener, maker).await });
            let mut alone = tokio::process::Command::new(std::env::current_exe().unwrap());
            alone.args(["--exact", "retries::tests::a_plan_that_just_refused_is_asked_when_it_is_back", "--nocapture"]);
            let done = alone.env("NB_TEST_ALONE", reset.to_string()).env("NB_TEST_MAKERS", address).output().await.unwrap();
            let said = String::from_utf8_lossy(&done.stdout);
            assert!(done.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&done.stderr));
            return;
        }
        let reset = std::env::var("NB_TEST_ALONE").unwrap().parse().unwrap();
        let provider: ProviderInstanceConfig = serde_json::from_value(json!({
            "id": "glm-plan", "display_name": "GLM", "driver": "claude_cli", "enabled": true, "is_open_weight": true,
            "provider_tier": "frontier", "base_url": "https://api.z.ai/api/anthropic", "default_model": "glm-5.4", "allowed_models": [],
            "extra_body": { "env": { "ANTHROPIC_AUTH_TOKEN": "of-the-stand-in" } }
        }))
        .unwrap();
        let (state, ..) = crate::orchestrator::tests::make_test_state();
        *state.providers.write().unwrap() = vec![provider.clone()];
        let refused = TurnFailure::from_error("GLM", Some("claude_cli_failed"), "GLM stopped here: the 5-hour limit is used up.");
        let back = Some(DateTime::from_timestamp(reset, 0));
        for (answer, expected) in [
            ("used up", back),
            ("99%, which the rest of the app calls used up", back),
            ("96%, right after it refused", Some(None)),
            ("0%", Some(None)),
            ("nothing it can read, while what it said before is still there", Some(None)),
        ] {
            assert_eq!(opens(&state, &provider, "glm-5.4", &refused).await, expected, "{answer}");
        }
        let locked = ProviderInstanceConfig { extra_body: None, api_key_ref: Some("env:NB_TEST_NO_KEY".into()), ..provider.clone() };
        assert_eq!(opens(&state, &locked, "glm-5.4", &refused).await, Some(None), "its key can't be read now");
        let credit = TurnFailure::from_error("GLM", Some("claude_cli_failed"), "GLM stopped here: the credit on your account is used up.");
        assert_eq!(opens(&state, &provider, "glm-5.4", &credit).await, None, "no wait brings that back");
    }

    #[test]
    fn only_what_time_solves_is_tried_again() {
        for (error, passes) in [
            ("HTTP 429: slow down", true),
            ("HTTP 529: overloaded", true),
            ("connection reset by peer", true),
            ("You've hit your usage limit.", true),
            ("Boat could not create: 24 active VMs already (cap 20)", true),
            ("HTTP 429: You exceeded your current quota, check your billing details", false),
            ("HTTP 401: no", false),
            ("HTTP 400: bad request", false),
        ] {
            assert_eq!(TurnFailure::from_error("X", None, error).passes(), passes, "{error}");
        }
        assert_eq!(TurnFailure::from_error("X", None, "HTTP 429").what_happened(), "X is getting too many requests.");
    }
}
