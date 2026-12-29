//! Counts what every request to a model uses, and holds those that cost money to the user's limits.
use crate::code_review::instead_for_question;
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
    run_metered_with_permit(state, whose, provider, req, tool_ctx, tx, None).await
}

/// Same as `run_metered`, accepting a pre-acquired governor permit (used by `execute_lane_background`
/// so waiting subagents park BEFORE allocating prompts, tool schemas, or channels).
pub async fn run_metered_with_permit(
    state: &Arc<AppState>,
    whose: Whose<'_>,
    provider: &ProviderInstanceConfig,
    mut req: ModelRequest,
    tool_ctx: Option<ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
    pre_permit: Option<&crate::governor::GatePermit>,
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
    // Adaptive host resource governor: keeps OS process count, RAM, and CPU load bounded even with
    // 200 concurrent chats + 2,000 subagents, prioritizing interactive chats over background subagents.
    // Turns that share a program of Codex, Claude Code or an ACP agent charge ONE `NewProcess` permit for as many as work in one, plus a
    // lightweight `SharedProcess` permit for the turn itself.
    let _governor_permit: Option<crate::governor::TurnPermit> = if pre_permit.is_some() {
        None
    } else {
        let is_interactive = whose.lane_id.is_none();
        let owner_key = crate::governor::owner_key(whose.lane_id, whose.thread_id);
        let group = nb_providers::share_group(provider, &req, tool_ctx.as_ref()).await;
        let acquire = async {
            if let Some((group, most)) = group {
                let permit = crate::governor::acquire_shared_group_turn_for(group, most, is_interactive, owner_key).await;
                crate::governor::TurnPermit::SharedGroup(permit)
            } else {
                let cost = crate::governor::turn_cost_for(provider, false);
                crate::governor::TurnPermit::Single(crate::governor::acquire_turn_for(cost, is_interactive, owner_key).await)
            }
        };
        tokio::pin!(acquire);
        Some(tokio::select! {
            permit = &mut acquire => permit,
            _ = tokio::time::sleep(Duration::from_millis(200)) => {
                if let Some(lane_id) = whose.lane_id {
                    state.set_live_lane_activity(lane_id, "Waiting for memory");
                } else if let Some(thread_id) = whose.thread_id {
                    state.set_thread_activity(thread_id, "working", "Waiting for memory");
                }
                acquire.await
            }
        })
    };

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
}
