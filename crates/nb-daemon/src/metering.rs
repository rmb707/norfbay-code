//! Counts what every request to a model uses, and holds those that cost money to the user's limits.
use crate::code_review::instead_for_question;
use crate::orchestrator::AppState;
use anyhow::{Result, anyhow, bail};
use chrono::Utc;
use nb_core::prices::{PriceFrom, Tokens, price_book};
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
    mut req: ModelRequest,
    tool_ctx: Option<ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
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
    let mut meter = Meter {
        state: state.clone(),
        provider: provider.clone(),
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
        untold: None,
        last_look: Instant::now(),
        stop: None,
    };
    // What runs elsewhere is nothing of this computer.
    let is_heeded = !asks_for_commands(provider, tool_ctx.as_ref()) && tool_ctx.as_ref().is_none_or(|ctx| ctx.away.is_none());
    let folder = PathBuf::from(&req.cwd);
    let mut coming = StepsAtWork::new();
    let (events, mut sent) = mpsc::channel(256);
    let turn = run_provider_turn(provider, req, tool_ctx, events);
    tokio::pin!(turn);
    let mut cut_off = std::pin::pin!(crate::company::cut_off());
    let mut tick = tokio::time::interval(Duration::from_secs(1));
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
            _ = tick.tick() => meter.time_passed(),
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
    /// What is not in the store yet.
    used: Used,
    counted: Tokens,
    /// What the provider said the turn cost so far.
    charged: f64,
    /// The size of the latest request. Some models cost more above a size.
    context: i64,
    /// What a call used that hasn't told it yet, by its size. Servers tell only at the end, so one that is stopped never does.
    untold: Option<Tokens>,
    last_look: Instant,
    stop: Option<String>,
}

impl Meter {
    fn note(&mut self, event: &StreamEvent) {
        match event {
            StreamEvent::Meta { model, .. } if !model.is_empty() => self.used.model = model.clone(),
            StreamEvent::Context(size) => self.context = size.tokens,
            StreamEvent::CallStarted { read } => {
                self.settle();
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
                self.save(self.used.model.clone(), charged);
            }
            StreamEvent::HelperUsage { model, tokens } => {
                self.used.tokens = normalize_token_usage(InputTokens::IncludeCached, *tokens);
                self.save(model.clone(), None);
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
    fn settle(&mut self) {
        if let Some(untold) = self.untold.take().filter(|untold| *untold != Tokens::default()) {
            self.used.tokens = Tokens { written: untold.written / 4, ..untold };
            self.save(self.used.model.clone(), None);
        }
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

    fn save(&mut self, model: String, charged: Option<f64>) {
        self.time_passed();
        let mut used = Used { model, ..self.used.clone() };
        (used.price_usd, used.price_from) = match charged {
            _ if used.paid_by == "local" || used.tokens == Tokens::default() && charged.is_none() => (Some(0.0), None),
            Some(cost) => (Some(cost), Some("provider")),
            None => match price_book().price(&self.provider, &used.model, self.context) {
                Some((price, from)) => (Some(price.of(used.tokens)), Some(if from == PriceFrom::Own { "own" } else { "list" })),
                None => (None, None),
            },
        };
        (self.used.tokens, self.used.worked_ms) = (Tokens::default(), 0);
        // One at a time, so that of two replies at once exactly one sees the total pass a mark.
        static LEDGER: Mutex<()> = Mutex::new(());
        let turn = LEDGER.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(error) = self.state.store.add_usage(&used, Utc::now()) {
            tracing::warn!("usage: {error:#}");
            return;
        }
        // Read each time: a limit can change while an agent works for hours.
        let limits = if used.paid_by == "key" { load_user_settings().spending } else { SpendingLimits::default() };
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

/// A reply that is stopped has worked until then too.
impl Drop for Meter {
    fn drop(&mut self) {
        self.settle();
        self.time_passed();
        if self.used.worked_ms > 0 && self.counted != Tokens::default() {
            self.save(self.used.model.clone(), None);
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
