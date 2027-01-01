//! Counts what every request to a model uses, and holds those that cost money to the user's limits.
use crate::code_review::instead_for_question;
use crate::governor::{Pressure, TurnPermit};
use crate::orchestrator::AppState;
use anyhow::{Result, anyhow, bail};
use chrono::{DateTime, Utc};
use nb_core::prices::{Price, PriceFrom, Tokens, price_book};
use nb_core::usage_log::{InputTokens, SpendingLimits, Used, normalize_token_usage};
use nb_core::{ProviderInstanceConfig, load_user_settings, new_id};
use nb_providers::outside_commands::{StepsAtWork, asks_for_commands, heed_step};
use nb_providers::{ModelRequest, StreamEvent, ToolContext, TurnOutcome, run_provider_turn};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Whose work it is. A helper's work counts for the thread that sent it.
pub struct Whose<'a> {
    pub project_id: &'a str,
    pub thread_id: Option<&'a str>,
    pub lane_id: Option<&'a str>,
}

/// Runs one turn, notes what it uses after each model call, and stops it at a limit.
pub async fn run_metered(
    state: &Arc<AppState>,
    whose: Whose<'_>,
    provider: &ProviderInstanceConfig,
    req: ModelRequest,
    tool_ctx: Option<ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
) -> Result<TurnOutcome> {
    run_metered_with_permit(state, whose, provider, req, tool_ctx, tx, false).await
}

/// Same as `run_metered`, for a caller that holds the turn's governor permit already (`execute_lane_background`, so waiting
/// subagents park BEFORE allocating prompts, tool schemas, or channels, and a second look that waited for its place first).
pub async fn run_metered_with_permit(
    state: &Arc<AppState>,
    whose: Whose<'_>,
    provider: &ProviderInstanceConfig,
    mut req: ModelRequest,
    tool_ctx: Option<ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
    has_place: bool,
) -> Result<TurnOutcome> {
    if let Some(closed) = crate::company::closed() {
        bail!(closed);
    }
    let is_single_question = tool_ctx.is_none() && req.resume_session_id.is_none();
    let instead = if is_single_question { instead_for_question(state, whose.project_id, whose.thread_id, provider)? } else { None };
    let provider = match &instead {
        Some((other, model)) => {
            (req.model, req.extra_body) = (model.clone(), other.extra_body.clone());
            other
        }
        None => provider,
    };
    // The log names the model that is really asked.
    let record = crate::activity::turn(state, &whose, provider, &req.model);
    let paid_by = nb_providers::paid_by(provider).await;
    if paid_by == "key" {
        let (today, thread) = state.store.paid(whose.thread_id)?;
        if let Some(reached) = reached(&load_user_settings().spending, today, thread) {
            bail!(reached);
        }
    }
    let asked = provider.clone();
    let mut meter = Meter {
        state: state.clone(),
        provider: provider.clone(),
        address: tokio::task::spawn_blocking(move || nb_providers::cli_bridges::server_address(&asked)).await?,
        used: Used {
            turn_id: new_id("use"),
            project_id: whose.project_id.into(),
            thread_id: whose.thread_id.map(String::from),
            lane_id: whose.lane_id.map(String::from),
            provider_id: provider.id.clone(),
            model: req.model.clone(),
            paid_by,
            ..Default::default()
        },
        counted: Tokens::default(),
        charged: 0.0,
        context: 0,
        began: Utc::now(),
        latest: Tokens::default(),
        read_at_start: Tokens::default(),
        untold: None,
        last_look: Instant::now(),
        stop: None,
    };
    let _governor_permit = if has_place { None } else { place_for(state, &whose, provider, &req, tool_ctx.as_ref()).await };

    // What runs elsewhere is nothing of this computer.
    let is_heeded = !asks_for_commands(provider, tool_ctx.as_ref()) && tool_ctx.as_ref().is_none_or(|ctx| ctx.away.is_none());
    let folder = PathBuf::from(&req.cwd);
    let mut coming = StepsAtWork::new();
    let (events, mut sent) = mpsc::channel(256);
    // Box the provider-driver future so callers (200 chats + 2,000 subagents) don't embed every
    // driver's stack frame inside their own async state machine.
    let mut turn = Box::pin(run_provider_turn(provider, req, tool_ctx, events));
    let mut cut_off = std::pin::pin!(crate::company::cut_off());
    // Subagents never prompt `pending_inputs`, so only interactive chats run the 1s work-clock tick.
    let track_interactive_wait = whose.lane_id.is_none();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let done = loop {
        tokio::select! {
            // Everything the turn said is read before it goes on, however much that is.
            biased;
            Some(event) = tokio::task::unconstrained(sent.recv()) => {
                // The reply may end with the call that reached the limit. Only more work has to stop.
                let goes_on = !matches!(event, StreamEvent::Usage { .. } | StreamEvent::HelperUsage { .. } | StreamEvent::Context(_) | StreamEvent::Session { .. } | StreamEvent::Done { .. } | StreamEvent::Error { .. });
                if goes_on && let Some(stop) = meter.stop.take() {
                    bail!(stop);
                }
                if is_heeded {
                    heed_step(&event, &folder, &mut coming);
                }
                meter.note(&event);
                record.note(&event);
                let _ = tx.send(event).await;
            }
            () = &mut cut_off => break Err(anyhow!("Nobody is signed in with a company account any more.")),
            _ = tick.tick(), if track_interactive_wait => meter.time_passed(),
            done = &mut turn => break done,
        }
    };
    while let Ok(event) = sent.try_recv() {
        if is_heeded {
            heed_step(&event, &folder, &mut coming);
        }
        meter.note(&event);
        record.note(&event);
        let _ = tx.send(event).await;
    }
    record.done(done.as_ref().err());
    done.map(|mut outcome| {
        outcome.model = outcome.model.or_else(|| instead.as_ref().map(|(_, model)| model.clone()));
        outcome
    })
}

/// Waits for a turn's place on this computer, and says so while that takes a moment. `None` when it needs none of its own.
///
/// Adaptive host resource governor: keeps OS process count, RAM, and CPU load bounded even with 200 concurrent chats + 2,000
/// subagents, prioritizing interactive chats over background subagents. Turns that share a program of Codex, Claude Code or an
/// ACP agent charge ONE `NewProcess` permit for as many as work in one, plus a lightweight `SharedProcess` permit for the turn.
pub async fn place_for(
    state: &AppState,
    whose: &Whose<'_>,
    provider: &ProviderInstanceConfig,
    req: &ModelRequest,
    tool_ctx: Option<&ToolContext>,
) -> Option<TurnPermit> {
    let is_interactive = whose.lane_id.is_none();
    let owner_key = crate::governor::owner_key(whose.lane_id, whose.thread_id);
    let group = nb_providers::share_group(provider, req, tool_ctx).await;
    // An agent on another computer is no program of this one. One in a container is.
    let is_elsewhere = tool_ctx.and_then(|ctx| ctx.away.as_ref()).is_some_and(|away| !away.is_container());
    let cost = crate::governor::turn_cost_for(provider, is_elsewhere);
    // A helper that was given a place for its turns repairs its work and is read in that one. Were each to wait for a second
    // one with the first in hand, all of them could end up waiting for each other.
    if group.is_none() && !is_interactive && owner_key.as_deref().is_some_and(|key| crate::governor::has_place(key, cost)) {
        return None;
    }
    let acquire = async {
        if let Some((group, most)) = group {
            let permit = crate::governor::acquire_shared_group_turn_for(group, most, is_interactive, owner_key).await;
            TurnPermit::SharedGroup(permit)
        } else {
            TurnPermit::Single(crate::governor::acquire_turn_for(cost, is_interactive, owner_key).await)
        }
    };
    Some(shown_waiting(state, whose.lane_id, whose.thread_id, acquire).await)
}

/// Waits for a place. A wait that takes a moment is shown, and what was shown before comes back when it is over, however it
/// ends.
pub async fn shown_waiting<T>(state: &AppState, lane_id: Option<&str>, thread_id: Option<&str>, place: impl Future<Output = T>) -> T {
    tokio::pin!(place);
    tokio::select! {
        place = &mut place => place,
        _ = tokio::time::sleep(Duration::from_millis(200)) => {
            let _shown = Waiting::show(state, lane_id, thread_id);
            place.await
        }
    }
}

/// Says what a turn waits for, until it is dropped.
struct Waiting<'a> {
    state: &'a AppState,
    doing: &'static str,
    /// Whose words were replaced, and what they were.
    lane: Option<(&'a str, Option<String>)>,
    thread: Option<(&'a str, Option<(String, String)>)>,
}

impl<'a> Waiting<'a> {
    fn show(state: &'a AppState, lane_id: Option<&'a str>, thread_id: Option<&'a str>) -> Self {
        // While the system is not short of memory, it is the number of programs that is full.
        let doing = match crate::governor::current_pressure() {
            Pressure::Normal => "Waiting for a free place",
            _ => "Waiting for memory",
        };
        let (mut lane, mut thread) = (None, None);
        if let Some(id) = lane_id {
            lane = Some((id, state.live_lane_activity.read().expect("live_lane_activity lock").get(id).cloned()));
            state.set_live_lane_activity(id, doing);
        } else if let Some(id) = thread_id {
            thread = Some((id, state.live_threads.read().expect("live_threads lock").get(id).cloned()));
            state.set_thread_activity(id, "working", doing);
        }
        Self { state, doing, lane, thread }
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if let Some((id, before)) = self.lane.take() {
            self.state.put_back_lane_activity(id, self.doing, before);
        }
        if let Some((id, before)) = self.thread.take() {
            self.state.put_back_thread_activity(id, self.doing, before);
        }
    }
}

struct Meter {
    state: Arc<AppState>,
    provider: ProviderInstanceConfig,
    /// Where its requests really go.
    address: String,
    /// What is not in the store yet.
    used: Used,
    counted: Tokens,
    /// What the provider said the turn cost so far.
    charged: f64,
    /// The size of the latest request. Some models cost more above a size.
    context: i64,
    /// When the call began that is counted next. Of an agent that doesn't say it, when the one before was counted.
    began: DateTime<Utc>,
    /// What was counted last.
    latest: Tokens,
    /// What the call at work read, if that was counted as it began: at the price of that moment.
    read_at_start: Tokens,
    /// What a call used that hasn't told it yet, by its size. Servers tell only at the end, so one that is stopped never does.
    untold: Option<Tokens>,
    last_look: Instant,
    stop: Option<String>,
}

impl Meter {
    fn note(&mut self, event: &StreamEvent) {
        self.note_at(event, Utc::now());
    }

    fn note_at(&mut self, event: &StreamEvent, at: DateTime<Utc>) {
        match event {
            StreamEvent::Meta { model, .. } if !model.is_empty() => self.used.model = model.clone(),
            StreamEvent::Context(size) => self.context = size.tokens,
            StreamEvent::CallStarted { read } => {
                self.settle(at);
                self.began = at;
                self.read_at_start = if *read == 0 { self.latest } else { Tokens::default() };
                // Within a turn, a server that keeps a cache has the call before in it.
                let cached = if self.counted.cached > 0 { self.context.min(*read) } else { 0 };
                self.untold = Some(Tokens { read: *read, cached, ..Default::default() });
            }
            StreamEvent::TextDelta { text } | StreamEvent::ReasoningDelta { text } => self.wrote(text),
            StreamEvent::Usage { prompt_tokens, completion_tokens, cached_tokens, cache_write_tokens, cost_usd, .. } => {
                self.untold = None;
                let told =
                    Tokens { read: *prompt_tokens, cached: *cached_tokens, cache_writes: *cache_write_tokens, written: *completion_tokens };
                let now = normalize_token_usage(InputTokens::IncludeCached, told);
                self.used.tokens = now.since(self.counted);
                self.counted = now;
                let charged = cost_usd.map(|cost| (cost - self.charged).max(0.0));
                self.charged = cost_usd.unwrap_or(self.charged);
                self.latest = self.used.tokens;
                self.save_call(charged, at);
            }
            StreamEvent::HelperUsage { model, tokens } => {
                self.used.tokens = normalize_token_usage(InputTokens::IncludeCached, *tokens);
                self.save(model.clone(), None, Tokens::default(), at);
            }
            _ => {}
        }
    }

    fn wrote(&mut self, text: &str) {
        if let Some(untold) = &mut self.untold {
            // Kept in letters until it is settled, because the pieces are smaller than a token.
            untold.written += text.len() as i64;
        }
    }

    /// Counts what a call used that ended without telling.
    fn settle(&mut self, at: DateTime<Utc>) {
        if let Some(untold) = self.untold.take().filter(|untold| *untold != Tokens::default()) {
            self.used.tokens = Tokens { written: untold.written / 4, ..untold };
            self.save_call(None, at);
        }
    }

    /// Counts a call that ends now, or what it read as it begins.
    fn save_call(&mut self, charged: Option<f64>, at: DateTime<Utc>) {
        let read_at_start = std::mem::take(&mut self.read_at_start);
        self.save(self.used.model.clone(), charged, read_at_start, at);
        self.began = at;
    }

    fn price(&self, model: &str, at: &[DateTime<Utc>]) -> Option<(Price, PriceFrom)> {
        price_book().price(&self.provider, &self.address, model, self.context, at)
    }

    /// Waiting for the user to answer is not work.
    fn time_passed(&mut self) {
        let passed = self.last_look.elapsed();
        self.last_look = Instant::now();
        let asks =
            self.used.thread_id.as_ref().is_some_and(|id| self.state.pending_inputs.read().expect("pending_inputs lock").contains_key(id));
        if !asks {
            self.used.worked_ms += passed.as_millis() as i64;
        }
    }

    fn save(&mut self, model: String, charged: Option<f64>, read_at_start: Tokens, at: DateTime<Utc>) {
        self.time_passed();
        let mut used = Used { model, ..self.used.clone() };
        (used.price_usd, used.price_from) = match charged {
            _ if used.paid_by == "local" || used.tokens == Tokens::default() && charged.is_none() => (Some(0.0), None),
            Some(cost) => (Some(cost), Some("provider")),
            None => match self.price(&used.model, &[self.began, at]) {
                Some((price, from)) => {
                    // Now that its end is known, what it read may cost more than it did as it began.
                    let before = self.price(&used.model, &[self.began]).map_or(0.0, |(before, _)| before.of(read_at_start));
                    let cost = price.of(used.tokens) + price.of(read_at_start) - before;
                    (Some(cost), Some(if from == PriceFrom::Own { "own" } else { "list" }))
                }
                None => (None, None),
            },
        };
        (self.used.tokens, self.used.worked_ms) = (Tokens::default(), 0);
        // Fast batched usage persistence for non-key turns (local/subscription/mock): queues in RAM
        // in ~100ns and flushes up to 256 rows per single SQLite WAL commit on a background task,
        // preventing 4,400+ synchronous writer-mutex locks on Tokio worker threads.
        if used.paid_by != "key" {
            let queued = self.state.store.queue_usage(used, at);
            schedule_usage_flush(self.state.store.clone(), queued >= 64);
            return;
        }
        // Only serialize behind LEDGER when paid_by == "key" (spending-limit accounting).
        static LEDGER: Mutex<()> = Mutex::new(());
        let turn = LEDGER.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(error) = self.state.store.add_usage(&used, at) {
            tracing::warn!("usage: {error:#}");
            return;
        }
        // Read each time: a limit can change while an agent works for hours.
        let limits = load_user_settings().spending;
        if limits == SpendingLimits::default() {
            return;
        }
        let Ok((today, thread)) = self.state.store.paid(used.thread_id.as_deref()) else { return };
        drop(turn);
        self.stop = reached(&limits, today, thread);
        if let Some(text) = self.stop.is_none().then(|| warning(&limits, used.price_usd.unwrap_or(0.0), today, thread)).flatten() {
            let thread_id = used.thread_id.as_deref().unwrap_or_default();
            self.state.emit_ws_event(thread_id, &used.project_id, json!({ "type": "spending_warning", "text": text }));
        }
    }
}

pub(crate) fn save_usage(store: &nb_core::Store) {
    if let Err(error) = store.flush_usage() {
        tracing::warn!("what replies used is not saved yet: {error:#}");
    }
}

fn schedule_usage_flush(store: nb_core::Store, urgent: bool) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static FLUSH_SCHEDULED: AtomicBool = AtomicBool::new(false);
    if FLUSH_SCHEDULED.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            if !urgent {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let st = store.clone();
            let _ = tokio::task::spawn_blocking(move || save_usage(&st)).await;
            FLUSH_SCHEDULED.store(false, Ordering::Release);
            // Drain any items queued right as we finished flushing.
            let _ = tokio::task::spawn_blocking(move || save_usage(&store)).await;
        });
    } else {
        save_usage(&store);
        FLUSH_SCHEDULED.store(false, Ordering::Release);
    }
}

/// A reply that is stopped has worked until then too.
impl Drop for Meter {
    fn drop(&mut self) {
        let now = Utc::now();
        self.settle(now);
        self.time_passed();
        if self.used.worked_ms > 0 && self.counted != Tokens::default() {
            self.save_call(None, now);
        }
    }
}

fn dollars(usd: f64) -> String {
    if usd.fract() == 0.0 { format!("${usd}") } else { format!("${usd:.2}") }
}

/// Why nothing more may be spent.
fn reached(limits: &SpendingLimits, today: f64, thread: f64) -> Option<String> {
    if let Some(limit) = limits.day.filter(|limit| limit.stop && today >= limit.usd) {
        return Some(format!(
            "Your spending limit of {} for today is reached. Raise it in Settings → Usage, or go on tomorrow.",
            dollars(limit.usd)
        ));
    }
    let limit = limits.thread.filter(|limit| limit.stop && thread >= limit.usd)?;
    Some(format!("This thread reached your spending limit of {}. Raise it in Settings → Usage, or start a new thread.", dollars(limit.usd)))
}

/// What to say when the last request passed a mark: the amount itself, or most of it where work stops.
fn warning(limits: &SpendingLimits, spent: f64, today: f64, thread: f64) -> Option<String> {
    let passed = |limit: nb_core::usage_log::SpendingLimit, total: f64| {
        let mark = if limit.stop { limit.usd * 0.8 } else { limit.usd };
        total >= mark && total - spent < mark
    };
    if let Some(limit) = limits.day.filter(|limit| passed(*limit, today)) {
        let what = format!("{} of {} spent today", dollars(today), dollars(limit.usd));
        return Some(if limit.stop { format!("{what}. Agents stop at the limit.") } else { format!("{what}.") });
    }
    let limit = limits.thread.filter(|limit| passed(*limit, thread))?;
    let what = format!("This thread spent {} of {}", dollars(thread), dollars(limit.usd));
    Some(if limit.stop { format!("{what}. It stops at the limit.") } else { format!("{what}.") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_call_that_reaches_into_a_busy_hour_costs_what_that_hour_does() {
        let (state, _, thread) = crate::orchestrator::tests::make_test_state();
        let provider = crate::orchestrator::tests::make_mock_provider("deepseek", "deepseek-v4-pro", None, true);
        // Early on a Monday. The busy hours are from one to four.
        let at = |time: &str| format!("2026-12-28T{time}Z").parse::<DateTime<Utc>>().unwrap();
        let used = |read, written| StreamEvent::Usage {
            prompt_tokens: read,
            completion_tokens: written,
            cached_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            latency_ms: 0,
            cost_usd: None,
        };
        // What these calls cost, in the price outside of busy hours.
        let cost = |calls: &[(&str, StreamEvent)]| {
            let mut meter = Meter {
                state: state.clone(),
                provider: provider.clone(),
                address: "https://api.deepseek.com/v1".into(),
                used: Used {
                    turn_id: new_id("use"),
                    provider_id: provider.id.clone(),
                    thread_id: Some(thread.id.clone()),
                    model: "deepseek-v4-pro".into(),
                    paid_by: "key",
                    ..Default::default()
                },
                counted: Tokens::default(),
                charged: 0.0,
                context: 0,
                began: at("00:30:00"),
                latest: Tokens::default(),
                read_at_start: Tokens::default(),
                untold: None,
                last_look: Instant::now(),
                stop: None,
            };
            let before = state.store.paid(Some(&thread.id)).unwrap().1;
            for (time, event) in calls {
                meter.note_at(event, at(time));
            }
            let paid = state.store.paid(Some(&thread.id)).unwrap().1 - before;
            let usual = meter.price("deepseek-v4-pro", &[]).unwrap().0;
            paid / usual.of(Tokens { read: 1000, written: 100, ..Default::default() })
        };
        let starts = |read| StreamEvent::CallStarted { read };
        for (what, calls, times) in [
            ("before", vec![("00:40:00", starts(900)), ("00:50:00", used(1000, 100))], 1.0),
            ("into it", vec![("00:59:00", starts(900)), ("01:01:00", used(1000, 100))], 2.0),
            ("out of it", vec![("03:59:00", starts(900)), ("04:01:00", used(1000, 100))], 2.0),
            ("after", vec![("04:01:00", starts(900)), ("04:02:00", used(1000, 100))], 1.0),
            ("without a begin", vec![("00:40:00", used(0, 0)), ("01:01:00", used(1000, 100))], 2.0),
            (
                "read and written counted apart",
                vec![("00:59:00", used(1000, 0)), ("00:59:00", starts(0)), ("01:01:00", used(1000, 100))],
                2.0,
            ),
            (
                "the call after it",
                vec![
                    ("00:50:00", used(1000, 0)),
                    ("00:50:00", starts(0)),
                    ("00:51:00", used(1000, 100)),
                    ("00:52:00", starts(900)),
                    ("01:01:00", used(2000, 200)),
                ],
                3.0,
            ),
        ] {
            let cost = cost(&calls);
            assert!((cost - times).abs() < 1e-6, "{what}: {cost} instead of {times}");
        }
    }

    #[tokio::test]
    async fn a_wait_for_a_place_is_said_and_taken_back() {
        // Nothing beside this one may say that the computer is short of memory meanwhile.
        let _alone = crate::governor::lock_for_test().await;
        crate::governor::record_sample(Some(8 << 30), 16 << 30, 1, None);
        let (state, _, thread) = crate::orchestrator::tests::make_test_state();
        let of_thread = || state.live_threads.read().unwrap().get(&thread.id).cloned();
        let of_lane = || state.live_lane_activity.read().unwrap().get("lane").cloned();
        let working = |detail: &str| Some(("working".to_string(), detail.to_string()));
        const WAITS: &str = "Waiting for a free place";
        let is_said = || of_lane().as_deref() == Some(WAITS) || of_thread() == working(WAITS);
        // A wait that ends when it is told to. It is said once it has taken a moment.
        let wait = async |lane: Option<&'static str>| {
            let (free, place) = tokio::sync::oneshot::channel::<()>();
            let (state, thread) = (state.clone(), thread.id.clone());
            let waiting = tokio::spawn(async move { shown_waiting(&state, lane, Some(&thread), place).await });
            for _ in 0..1000 {
                if is_said() {
                    return (free, waiting);
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            panic!("nothing said that it waits");
        };

        state.set_thread_activity(&thread.id, "working", "Reading a.txt");
        let (free, waiting) = wait(None).await;
        free.send(()).unwrap();
        waiting.await.unwrap().unwrap();
        assert_eq!(of_thread(), working("Reading a.txt"));

        // One that was stopped meanwhile stays stopped.
        let (free, waiting) = wait(None).await;
        state.clear_thread_activity(&thread.id);
        free.send(()).unwrap();
        waiting.await.unwrap().unwrap();
        assert_eq!(of_thread(), None);

        // What is asked beside a turn leaves an idle thread idle.
        let (free, waiting) = wait(None).await;
        free.send(()).unwrap();
        waiting.await.unwrap().unwrap();
        assert_eq!(of_thread(), None);

        // A helper that is stopped while it waits leaves nothing of the wait.
        state.set_live_lane_activity("lane", "A second agent looks at it…");
        let (_free, waiting) = wait(Some("lane")).await;
        waiting.abort();
        assert!(waiting.await.is_err_and(|e| e.is_cancelled()));
        assert_eq!(of_lane().as_deref(), Some("A second agent looks at it…"));
    }

    #[tokio::test]
    async fn a_helper_with_a_place_needs_no_second_one() {
        // Nothing beside this one may have taken all places meanwhile.
        let _alone = crate::governor::lock_for_test().await;
        let (state, project, thread) = crate::orchestrator::tests::make_test_state();
        let api = crate::orchestrator::tests::make_mock_provider("api", "m", None, true);
        let mut claude = api.clone();
        claude.driver = nb_core::ProviderDriverKind::ClaudeCli;
        for provider in [claude, api] {
            let lane = new_id("lane");
            let request = ModelRequest {
                project_id: project.id.clone(),
                epoch_id: String::new(),
                lane_id: Some(lane.clone()),
                cwd: std::env::temp_dir().display().to_string(),
                model: "m".into(),
                effort: String::new(),
                mode: Default::default(),
                speed: String::new(),
                agent_mode: String::new(),
                system_prompt: String::new(),
                messages: Vec::new(),
                tools: Vec::new(),
                extra_body: None,
                max_output_tokens: None,
                context_window_override: None,
                resume_session_id: None,
                steering_inbox: None,
                goal: None,
                goes_on: false,
            };
            let whose = Whose { project_id: &project.id, thread_id: Some(&thread.id), lane_id: Some(&lane) };
            let place = async || {
                let wait = place_for(&state, &whose, &provider, &request, None);
                tokio::time::timeout(Duration::from_secs(20), wait).await.expect("it has to get in")
            };
            let first = place().await;
            assert!(first.is_some(), "it has none yet: {:?}", provider.driver);
            assert!(place().await.is_none(), "it has one: {:?}", provider.driver);
            drop(first);
            assert!(place().await.is_some(), "it was given back: {:?}", provider.driver);
        }
    }
}
