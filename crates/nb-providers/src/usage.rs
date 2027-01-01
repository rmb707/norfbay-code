use crate::claude_limits::probe_claude_limits;
use crate::codex_limits::probe_codex_limits;
use crate::copilot_limits::probe_copilot_limits;
use crate::makers;
use crate::muse_limits::probe_muse_limits;
use crate::nbrouter::NBRouterClient;
use crate::plan_limits::probe_plan_limits;
use chrono::{DateTime, Datelike, FixedOffset, TimeDelta, Utc};
use futures::future::join_all;
use nb_core::ProviderInstanceConfig;
use nb_core::makers::{Service, service_at};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::process::Command;

/// The pool that stands for the program that reads the accounts when it fails, so that whoever shows the pools can say so.
pub const ACCOUNT_PROGRAM: &str = "account-program";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct QuotaWindowSummary {
    /// The same from one reading to the next, and no other window of the account has it.
    #[serde(default)]
    pub id: String,
    pub label: String,
    pub model: Option<String>,
    pub used_percent: f64,
    pub left_percent: f64,
    pub duration_minutes: u64,
    pub resets_at_utc: Option<String>,
    pub resets_at_pacific: Option<String>,
    pub time_remaining_secs: Option<i64>,
    pub elapsed_percent: Option<f64>,
    pub expected_left_percent: Option<f64>,
    pub pace_ratio: Option<f64>,
    pub will_deplete_before_reset: bool,
    pub projected_depletion_secs: Option<i64>,
    pub shortfall_secs: Option<i64>,
    pub pace_state: String,
}

/// One of the accounts behind a server of your own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Subscription {
    /// The account it belongs to.
    pub name: String,
    /// Off when someone took it out of use on that server.
    pub on: bool,
    pub left_percent: Option<f64>,
    pub windows: Vec<QuotaWindowSummary>,
    #[serde(default)]
    pub disabled_reason: Option<String>,
    /// When the account as a whole is back, if the server says.
    #[serde(default)]
    pub resets_at: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub stale: bool,
}

/// Rented computing time, such as the hours of a plan for cloud machines.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ComputeHours {
    pub left: Option<f64>,
    pub total: Option<f64>,
    /// Machines that run now.
    pub active_count: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolQuota {
    pub pool: String,
    #[serde(default)]
    pub left_percent: Option<f64>,
    #[serde(default)]
    pub healthy_accounts: Option<u64>,
    #[serde(default)]
    pub total_accounts: Option<u64>,
    #[serde(default)]
    pub reset_pacific: Option<String>,
    /// "healthy" | "low" | "exhausted" | "unknown", or why the figures can't be trusted:
    /// "stale" | "error" | "signed_out" | "not_reported"
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub avg_left_percent: Option<f64>,
    #[serde(default)]
    pub used_percent: Option<f64>,
    #[serde(default)]
    pub elapsed_percent: Option<f64>,
    #[serde(default)]
    pub expected_left_percent: Option<f64>,
    #[serde(default)]
    pub pace_ratio: Option<f64>,
    #[serde(default)]
    pub will_deplete_before_reset: bool,
    #[serde(default)]
    pub projected_depletion_secs: Option<i64>,
    #[serde(default)]
    pub shortfall_secs: Option<i64>,
    #[serde(default)]
    pub pace_state: String, // "healthy" | "watch" | "depleting_early" | "critical" | "exhausted" | "unknown"
    #[serde(default)]
    pub resets_at_utc: Option<String>,
    #[serde(default)]
    pub window_label: Option<String>,
    #[serde(default)]
    pub duration_minutes: Option<u64>,
    #[serde(default)]
    pub weekly_window: Option<QuotaWindowSummary>,
    #[serde(default)]
    pub windows: Vec<QuotaWindowSummary>,
    /// The names of limits the plan has, but that nobody could read. Nothing else here says anything about them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// Every account behind a server of your own, the one with the most left first. The fields above are about that one.
    #[serde(default)]
    pub subscriptions: Vec<Subscription>,
    #[serde(default)]
    pub observed_at: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub hours: Option<ComputeHours>,
    #[serde(skip)]
    pub from_program: bool,
}

impl PoolQuota {
    fn has_figures(&self) -> bool {
        self.left_percent.is_some() || self.hours.is_some() || !self.windows.is_empty()
    }
}

/// With less of a limit than this, the next request is as good as refused.
pub const USED_UP_PERCENT: f64 = 2.0;

/// Whether a limit that is only for some models, such as `Fable` or `Claude/GPT`, counts for this one.
pub fn bucket_covers(bucket: &str, model: &str) -> bool {
    let model = model.to_lowercase();
    bucket.split('/').map(|name| name.trim().to_lowercase()).any(|name| !name.is_empty() && model.contains(&name))
}

impl QuotaWindowSummary {
    fn resets_at(&self) -> Option<DateTime<Utc>> {
        Some(DateTime::parse_from_rfc3339(self.resets_at_utc.as_deref()?).ok()?.to_utc())
    }

    /// What was left before a reset says nothing about what is left after it.
    pub fn still_counts(&self, now: DateTime<Utc>) -> bool {
        self.resets_at().is_none_or(|at| at > now)
    }

    /// When it is back, for sorting. One that doesn't say comes after all others.
    fn back(&self) -> DateTime<Utc> {
        self.resets_at().unwrap_or(DateTime::<Utc>::MAX_UTC)
    }
}

impl PoolQuota {
    /// The limits of the account that can do the most right now, and which of them ends its work first. A week with plenty
    /// left is no use while its five hours are used up. Limits for some models only are not among the second.
    pub fn best_account(&self, now: DateTime<Utc>) -> (&[QuotaWindowSummary], Option<&QuotaWindowSummary>) {
        let tightest = |windows: &'_ [QuotaWindowSummary]| -> Option<usize> {
            let general = windows.iter().enumerate().filter(|(_, window)| window.model.is_none() && window.still_counts(now));
            // Of two that are used up, it waits for the later one.
            let order = |a: &QuotaWindowSummary, b: &QuotaWindowSummary| {
                a.left_percent.total_cmp(&b.left_percent).then_with(|| b.back().cmp(&a.back()))
            };
            general.min_by(|(_, a), (_, b)| order(a, b)).map(|(at, _)| at)
        };
        let shared = self.subscriptions.iter().filter(|one| one.on).map(|one| one.windows.as_slice());
        let own = self.subscriptions.is_empty().then_some(self.windows.as_slice());
        let accounts = shared.chain(own).map(|windows| (windows, tightest(windows).map(|at| &windows[at])));
        accounts
            .max_by(|(_, a), (_, b)| {
                let left = |window: &Option<&QuotaWindowSummary>| window.map_or(-1.0, |window| window.left_percent);
                // Of two that are used up, the one that is back sooner.
                let back = |window: &Option<&QuotaWindowSummary>| window.map(|window| window.back());
                left(a).total_cmp(&left(b)).then_with(|| back(b).cmp(&back(a)))
            })
            .unwrap_or((&[], None))
    }

    /// How many percent can still be used right now. `None` when nobody knows, which is not the same as nothing.
    pub fn left_now(&self, now: DateTime<Utc>) -> Option<f64> {
        let says_nothing = self.windows.is_empty() && self.subscriptions.iter().all(|one| one.windows.is_empty());
        let (_, tightest) = self.best_account(now);
        tightest.map(|window| window.left_percent).or(self.left_percent.filter(|_| says_nothing))
    }

    pub fn is_used_up(&self, now: DateTime<Utc>) -> bool {
        self.left_now(now).is_some_and(|left| left <= USED_UP_PERCENT) || (self.status == "exhausted" && !self.began_anew(now))
    }

    /// Whether a used-up limit has started over since the figures were read. Then the status is from before that.
    fn began_anew(&self, now: DateTime<Utc>) -> bool {
        let shared = self.subscriptions.iter().filter(|one| one.on).flat_map(|one| &one.windows);
        let mut general = self.windows.iter().chain(shared).filter(|window| window.model.is_none());
        general.any(|window| window.left_percent <= USED_UP_PERCENT && !window.still_counts(now))
    }

    /// Whether the limit for this very model is used up, whatever the account has left for others.
    pub fn is_model_used_up(&self, model: &str, now: DateTime<Utc>) -> bool {
        self.best_account(now).0.iter().any(|window| {
            window.left_percent <= USED_UP_PERCENT
                && window.still_counts(now)
                && window.model.as_deref().is_some_and(|bucket| bucket_covers(bucket, model))
        })
    }
}

impl Default for PoolQuota {
    fn default() -> Self {
        Self {
            pool: String::new(),
            left_percent: None,
            healthy_accounts: None,
            total_accounts: None,
            reset_pacific: None,
            status: "unknown".into(),
            avg_left_percent: None,
            used_percent: None,
            elapsed_percent: None,
            expected_left_percent: None,
            pace_ratio: None,
            will_deplete_before_reset: false,
            projected_depletion_secs: None,
            shortfall_secs: None,
            pace_state: "unknown".into(),
            resets_at_utc: None,
            window_label: None,
            duration_minutes: None,
            weekly_window: None,
            windows: Vec::new(),
            missing: Vec::new(),
            subscriptions: Vec::new(),
            observed_at: None,
            error: None,
            note: None,
            hours: None,
            from_program: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderBalance {
    pub provider_id: String,
    pub display_name: String,
    pub currency: String,
    pub available: Option<f64>,
    pub total_credits: Option<f64>,
    pub total_usage: Option<f64>,
    pub usage_daily: Option<f64>,
    pub usage_weekly: Option<f64>,
    pub limit: Option<f64>,
    pub limit_remaining: Option<f64>,
    pub is_free_tier: Option<bool>,
    pub remaining_percent: Option<f64>,
    pub status: String, // "healthy" | "low" | "critical" | "exhausted" | "unknown"
    pub source: String, // "trustedrouter" | "openrouter" | "deepseek" | "compat"
    pub observed_at: String,
    /// Why its maker didn't say. Without the key or the maker's own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Where someone pays afterwards and has no balance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spending: Option<Spending>,
}

/// What a provider cost in a while.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Spending {
    pub amount: f64,
    pub currency: String,
    /// The most it may be. Only the provider knows that.
    pub limit: Option<f64>,
    /// The provider says that there is none. Without that, a missing limit is only unknown.
    pub no_limit: bool,
    /// The time it is for, such as "this month".
    pub when: String,
    /// What the limit holds, such as "this key", when it isn't the whole account.
    pub held: Option<String>,
    pub resets_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalNodeHealth {
    pub name: String,
    pub endpoint: String,
    pub ok: bool,
    pub slots: usize,
    pub context_window: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClusterAndSubStatus {
    pub observed_pacific: Option<String>,
    pub pools: Vec<PoolQuota>,
    pub local_router_ok: bool,
    pub local_models_count: usize,
    pub local_nodes: Vec<LocalNodeHealth>,
}

impl ClusterAndSubStatus {
    /// What is left for a provider. Several can use the same plan.
    pub fn pool_of(&self, provider_id: &str) -> Option<&PoolQuota> {
        find_pool(&self.pools, provider_id)
    }
}

fn find_pool<'a>(pools: &'a [PoolQuota], provider_id: &str) -> Option<&'a PoolQuota> {
    pools.iter().find(|p| p.pool == provider_id).or_else(|| {
        pools.iter().find(|p| {
            (!p.pool.is_empty() && provider_id.starts_with(&p.pool))
                || (provider_id == "claude-code" && p.pool.starts_with("claude"))
                || (provider_id == "codex" && p.pool.starts_with("codex"))
        })
    })
}

/// A second account of the same maker, such as `grok-work` beside `grok`, has a name that fits the pool of the first. When
/// nobody says what it has left, that is unknown, and not what the first one has.
fn keep_accounts_apart(pools: &mut Vec<PoolQuota>, providers: &[ProviderInstanceConfig]) {
    fn account(of: &ProviderInstanceConfig) -> [&Option<String>; 4] {
        [&of.home_path, &of.binary_path, &of.base_url, &of.api_key_ref]
    }
    let has_plan =
        |of: &&ProviderInstanceConfig| of.enabled && !["open_router", "local", "orchestrator"].contains(&of.provider_tier.as_str());
    for provider in providers.iter().filter(has_plan) {
        let Some(found) = find_pool(pools, &provider.id).filter(|pool| pool.pool != provider.id) else { continue };
        // The pool of a server that is no provider here is shared by those that go through it.
        if providers.iter().any(|other| other.id == found.pool && account(other) != account(provider)) {
            pools.push(PoolQuota { pool: provider.id.clone(), status: "not_reported".into(), ..Default::default() });
        }
    }
}

fn inferred_duration_minutes(id: &str, duration: u64, reset_secs: Option<i64>) -> u64 {
    if duration > 0 {
        return duration;
    }
    let id = id.to_ascii_lowercase();
    if id.contains("5h") || id.contains("five_hour") {
        300
    } else if id.contains("weekly") || id.contains("seven_day") || id.contains("7d") || id == "primary" {
        10_080
    } else if id == "totalpercentused" || id.starts_with("cursor-") {
        43_200
    } else if id == "subscription" {
        if reset_secs.unwrap_or(0) > 7 * 86_400 + 12 * 3_600 { 43_200 } else { 10_080 }
    } else {
        10_080
    }
}

pub fn compute_window_pace(
    now: DateTime<Utc>,
    id: &str,
    label: &str,
    model: Option<String>,
    used_percent: f64,
    left_percent: f64,
    duration_minutes: u64,
    resets_at_utc: Option<String>,
    resets_at_pacific: Option<String>,
) -> QuotaWindowSummary {
    let used_percent = used_percent.clamp(0.0, 100.0);
    let left_percent = left_percent.clamp(0.0, 100.0);
    let total_secs = (duration_minutes.max(1) * 60) as f64;
    let reset_dt = resets_at_utc.as_deref().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc));
    let rem_secs = reset_dt.map(|d| (d - now).num_seconds().max(0) as f64).unwrap_or(total_secs);
    let elapsed_secs = (total_secs - rem_secs).clamp(0.0, total_secs);
    let elapsed_percent = (elapsed_secs / total_secs) * 100.0;
    let expected_left_percent = (rem_secs / total_secs) * 100.0;

    let (pace_ratio, will_deplete, projected_secs, shortfall_secs, pace_state) = if left_percent <= 0.5 {
        (None, true, Some(0), Some(rem_secs as i64), "exhausted".to_string())
    } else if used_percent <= 0.5 {
        (Some(0.0), false, None, None, "healthy".to_string())
    } else if reset_dt.is_none() {
        // Without a reset time nobody can tell whether this lasts.
        (None, false, None, None, classify_pct(Some(left_percent)))
    } else {
        // Early-window noise floor: prevent 1% used in minute 1 from flashing panic,
        // while still catching genuine heavy bursts (>=10% used soon after reset).
        let effective_elapsed = if used_percent >= 10.0 { elapsed_secs.max(600.0) } else { elapsed_secs.max(1_800.0) };
        let effective_elapsed_pct = (effective_elapsed / total_secs) * 100.0;
        let ratio = used_percent / effective_elapsed_pct.max(0.0001);
        let burn_rate = used_percent / effective_elapsed.max(1.0);
        let projected = (left_percent / burn_rate).round() as i64;
        let shortfall = (rem_secs as i64) - projected;
        // A few percent right after a reset say nothing about the rest of a week.
        let too_little = used_percent < 10.0;
        let will = !too_little && ((shortfall > 1_800 && ratio > 1.05) || (left_percent < 15.0 && rem_secs > 3_600.0));
        let state = if will && (left_percent < 25.0 || projected < 86_400 || (ratio >= 4.0 && left_percent < 45.0)) {
            "critical"
        } else if will {
            "depleting_early"
        } else if ratio >= 0.85 && !too_little {
            "watch"
        } else {
            "healthy"
        };
        (Some(ratio), will, (!too_little).then_some(projected), (!too_little).then_some(shortfall), state.to_string())
    };

    QuotaWindowSummary {
        id: id.to_string(),
        label: label.to_string(),
        model,
        used_percent,
        left_percent,
        duration_minutes,
        resets_at_utc,
        resets_at_pacific,
        time_remaining_secs: reset_dt.map(|_| rem_secs as i64),
        elapsed_percent: reset_dt.map(|_| elapsed_percent),
        expected_left_percent: reset_dt.map(|_| expected_left_percent),
        pace_ratio,
        will_deplete_before_reset: will_deplete,
        projected_depletion_secs: projected_secs,
        shortfall_secs,
        pace_state,
    }
}

fn window_label(id: &str, model: Option<&str>, duration_minutes: u64) -> String {
    let id = id.to_ascii_lowercase();
    let by_length = || match duration_minutes {
        300 => "5-hour",
        1_440 => "Daily",
        40_320..=44_640 => "Monthly",
        _ => "Weekly",
    };
    let base = match id.as_str() {
        "gemini-weekly" => return "Weekly (Gemini)".into(),
        "gemini-5h" => return "5-hour (Gemini)".into(),
        "3p-weekly" => return "Weekly (Claude/GPT)".into(),
        "3p-5h" => return "5-hour (Claude/GPT)".into(),
        "cursor-plan" | "plan" => "Plan",
        "cursor-auto" | "auto" => "Auto",
        "cursor-api" | "api" => "API",
        "muse-5h" | "five_hour" | "5h" => "5-hour",
        "muse-weekly" | "seven_day" | "7d" | "weekly" => "Weekly",
        "fable" | "seven_day_fable" => return "Weekly (Fable)".into(),
        "totalpercentused" => "Monthly",
        "subscription" => "Cycle",
        _ if id.contains("5h") => "5-hour",
        _ if id.contains("week") => "Weekly",
        _ => by_length(),
    };
    model.filter(|m| !m.is_empty()).map(|m| format!("{base} ({m})")).unwrap_or_else(|| base.to_string())
}

/// Several limits can come under one name, such as the week as a whole and the week of one model.
fn stable_id(pool: &str, id: &str, model: Option<&str>) -> String {
    if pool == "cursor" && ["plan", "auto", "api"].contains(&id) {
        return format!("cursor-{id}");
    }
    let Some(model) = model.filter(|m| !m.is_empty()) else { return id.to_string() };
    let model = model.to_ascii_lowercase().replace(' ', "_");
    if id.starts_with("3p-") || id.to_ascii_lowercase().contains(&model) { id.to_string() } else { format!("{id}_{model}") }
}

/// Antigravity counts the models of others apart from Google's own.
fn is_third_party(window: &QuotaWindowSummary) -> bool {
    window.id.starts_with("3p-") || window.model.as_deref() == Some("Claude/GPT")
}

/// Used up, and not back since.
fn is_spent(window: &QuotaWindowSummary) -> bool {
    (window.left_percent <= 0.0 || window.used_percent >= 100.0) && window.time_remaining_secs != Some(0)
}

/// A used-up limit of the plan itself, not of one model, stops the whole of it.
fn is_blocked(windows: &[QuotaWindowSummary]) -> bool {
    windows.iter().any(|window| window.model.is_none() && !is_third_party(window) && is_spent(window))
}

fn parse_window(now: DateTime<Utc>, value: &Value) -> Option<QuotaWindowSummary> {
    let id = value.get("id").and_then(Value::as_str)?.to_string();
    let percent = |camel: &str, snake: &str| value[camel].as_f64().or(value[snake].as_f64());
    let (used, left) = match (percent("usedPercent", "used_percent"), percent("leftPercent", "left_percent")) {
        (Some(used), Some(left)) => (used, left),
        (Some(used), None) => (used, 100.0 - used),
        (None, Some(left)) => (100.0 - left, left),
        (None, None) => return None,
    };
    let reset = value.get("resetsAt").or_else(|| value.get("resets_at")).and_then(Value::as_str).map(String::from);
    let reset_pacific = value.get("resetsAtPacific").or_else(|| value.get("resets_at_pacific")).and_then(Value::as_str).map(String::from);
    let reset_secs =
        reset.as_deref().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| (d.with_timezone(&Utc) - now).num_seconds());
    let duration = inferred_duration_minutes(
        &id,
        value.get("durationMinutes").or_else(|| value.get("duration_minutes")).and_then(Value::as_u64).unwrap_or(0),
        reset_secs,
    );
    // Antigravity has the same two limits once more for the models of others, and only their names say so.
    let model = value.get("model").and_then(Value::as_str).or(id.starts_with("3p-").then_some("Claude/GPT")).map(String::from);
    let label = window_label(&id, model.as_deref(), duration);
    Some(compute_window_pace(now, &id, &label, model, used, left, duration, reset, reset_pacific))
}

fn pick_primary_weekly_window(windows: &[QuotaWindowSummary]) -> Option<&QuotaWindowSummary> {
    let weekly = || windows.iter().filter(|w| w.duration_minutes >= 1_440);
    // A used-up month stops everything, however much of the week is left. Of several, the last one to come back.
    let spent = weekly().filter(|w| w.model.is_none() && !is_third_party(w) && is_spent(w)).max_by_key(|w| w.back());
    if spent.is_some() {
        return spent;
    }
    let most_left = |a: &&QuotaWindowSummary, b: &&QuotaWindowSummary| a.left_percent.total_cmp(&b.left_percent);
    weekly()
        .filter(|w| w.model.is_none() && !is_third_party(w))
        .max_by(most_left)
        .or_else(|| weekly().filter(|w| !is_third_party(w)).max_by(most_left))
        .or_else(|| weekly().max_by(most_left))
        .or_else(|| windows.first())
}

pub(crate) fn pool_from_windows(
    pool: String,
    windows: Vec<QuotaWindowSummary>,
    healthy_accounts: Option<u64>,
    total_accounts: Option<u64>,
    avg_left_percent: Option<f64>,
    explicit_exhausted: bool,
) -> PoolQuota {
    let windows: Vec<_> =
        windows.into_iter().map(|w| QuotaWindowSummary { id: stable_id(&pool, &w.id, w.model.as_deref()), ..w }).collect();
    let explicit_exhausted = explicit_exhausted || is_blocked(&windows);
    let weekly = pick_primary_weekly_window(&windows).cloned();
    // Work goes on once every used-up limit of the plan is back. Of those for single models, the first says something.
    let general = |w: &&QuotaWindowSummary| w.model.is_none() && !is_third_party(w);
    let spent = || windows.iter().filter(|w| is_spent(w));
    let back = spent().filter(general).max_by_key(|w| w.back()).or_else(|| spent().min_by_key(|w| w.back()));
    let back = back.map(|w| (w.resets_at_utc.clone(), w.resets_at_pacific.clone()));
    let mut p = PoolQuota { pool, healthy_accounts, total_accounts, windows, ..Default::default() };
    if let Some(w) = weekly {
        p.left_percent = Some(w.left_percent);
        p.avg_left_percent = avg_left_percent.or(Some(w.left_percent));
        p.used_percent = Some(w.used_percent);
        p.elapsed_percent = w.elapsed_percent;
        p.expected_left_percent = w.expected_left_percent;
        p.pace_ratio = w.pace_ratio;
        p.will_deplete_before_reset = w.will_deplete_before_reset || explicit_exhausted;
        p.projected_depletion_secs = w.projected_depletion_secs;
        p.shortfall_secs = w.shortfall_secs;
        p.pace_state = if explicit_exhausted { "exhausted".into() } else { w.pace_state.clone() };
        p.status = if explicit_exhausted { "exhausted".into() } else { classify_pct(Some(w.left_percent)) };
        p.reset_pacific = w.resets_at_pacific.clone();
        p.resets_at_utc = w.resets_at_utc.clone();
        p.window_label = Some(w.label.clone());
        p.duration_minutes = Some(w.duration_minutes);
        p.weekly_window = Some(w);
    }
    if let Some((utc, pacific)) = back {
        (p.resets_at_utc, p.reset_pacific) = (utc, pacific);
    }
    p
}

/// The first of these that is there, under either spelling.
fn text_of(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| value[*key].as_str()).filter(|text| !text.is_empty()).map(String::from)
}

fn number_of(value: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|key| num(value.get(*key)))
}

/// When a reading was taken.
const OBSERVED: &[&str] = &["observed_at", "observedAt", "observedUtc"];

/// What the server says about the reading itself: when it took it, and what went wrong.
fn note_reading(pool: &mut PoolQuota, said: &Value) {
    pool.observed_at = text_of(said, OBSERVED).or(pool.observed_at.take());
    pool.error = text_of(said, &["error", "hubError"]).or(pool.error.take());
    pool.note = text_of(said, &["note"]).or(pool.note.take());
    let status = said["status"].as_str().unwrap_or_default().to_ascii_lowercase();
    let failed = || if pool.has_figures() { "stale" } else { "error" }.to_string();
    pool.status = match status.as_str() {
        "signed_out" | "unauthorized" | "expired" | "auth_expired" | "login_required" => "signed_out".into(),
        "stale" | "error" | "failed" | "unavailable" => failed(),
        "available" if !pool.has_figures() && pool.note.is_some() && pool.error.is_none() => "healthy".into(),
        "not_reported" if !pool.has_figures() => "not_reported".into(),
        _ if pool.error.is_some() || said["stale"] == true => failed(),
        _ => return,
    };
}

pub fn parse_account_pools(val: &Value, now: DateTime<Utc>) -> Vec<PoolQuota> {
    let mut pools: Vec<PoolQuota> = Vec::new();
    let mut pool_avg_hint: BTreeMap<String, f64> = BTreeMap::new();
    let mut said_of: BTreeMap<String, &Value> = BTreeMap::new();

    if let Some(pmap) = val.get("pools").and_then(Value::as_object) {
        for (k, p) in pmap {
            let pool_id = p.get("providerInstanceId").and_then(Value::as_str).unwrap_or(k).to_string();
            let left = p.get("bestLeftPercent").and_then(Value::as_f64);
            let avg = p.get("avgLeftPercent").and_then(Value::as_f64);
            said_of.insert(pool_id.clone(), p);
            if let Some(a) = avg {
                pool_avg_hint.insert(pool_id.clone(), a);
            }
            pools.push(PoolQuota {
                pool: pool_id,
                left_percent: left,
                avg_left_percent: avg.or(left),
                healthy_accounts: p.get("healthyAccounts").and_then(Value::as_u64),
                total_accounts: p.get("totalAccounts").and_then(Value::as_u64),
                status: classify_pct(left),
                pace_state: classify_pct(left),
                ..Default::default()
            });
        }
    }

    let mut hubs: BTreeMap<String, Vec<Subscription>> = BTreeMap::new();
    for account in val["accounts"].as_array().into_iter().flatten() {
        let Some(hub) = account["hub"].as_str().or_else(|| account["provider"].as_str()).filter(|hub| !hub.is_empty()) else { continue };
        let windows: Vec<_> = account["windows"].as_array().into_iter().flatten().filter_map(|window| parse_window(now, window)).collect();
        let all = hubs.entry(hub.into()).or_default();
        all.push(Subscription {
            name: account["email"].as_str().map_or_else(|| format!("Subscription {}", all.len() + 1), String::from),
            on: account["enabled"] != false,
            left_percent: account["leftPercent"]
                .as_f64()
                .or_else(|| pick_primary_weekly_window(&windows).map(|window| window.left_percent)),
            disabled_reason: text_of(account, &["disabled_reason", "disabledReason"]),
            resets_at: text_of(account, &["resets_at", "resetsAt"]),
            error: text_of(account, &["error", "usageError"]),
            stale: account["stale"].as_bool().unwrap_or(false),
            windows: windows.into_iter().map(|w| QuotaWindowSummary { id: stable_id(hub, &w.id, w.model.as_deref()), ..w }).collect(),
        });
    }
    for (hub, mut subscriptions) in hubs {
        // Those that say nothing or are off come last. Of two that are used up, the one that is back sooner comes first.
        let left = |of: &Subscription| match of.on && !of.windows.is_empty() {
            true if is_blocked(&of.windows) => 0.0,
            true => of.left_percent.unwrap_or(0.0),
            false => -1.0,
        };
        let back_in = |of: &Subscription| of.windows.iter().filter_map(|window| window.time_remaining_secs).min().unwrap_or(i64::MAX);
        subscriptions.sort_by(|a, b| left(b).total_cmp(&left(a)).then(b.on.cmp(&a.on)).then(back_in(a).cmp(&back_in(b))));
        let total = subscriptions.iter().filter(|of| of.on).count() as u64;
        // One that reports nothing is unknown, not empty.
        let known: Vec<f64> = subscriptions.iter().filter(|of| of.on).filter_map(|of| of.left_percent).collect();
        let healthy =
            subscriptions.iter().filter(|of| of.on && !is_blocked(&of.windows) && of.left_percent.is_some_and(|l| l > 0.5)).count() as u64;
        let average = (!known.is_empty()).then(|| known.iter().sum::<f64>() / known.len() as f64);
        let average = pool_avg_hint.get(&hub).copied().or(average);
        let listed = pools.iter().position(|pool| pool.pool == hub).map(|at| pools.remove(at));
        if listed.is_none() && subscriptions.iter().all(|of| of.on && of.windows.is_empty() && of.error.is_none() && of.resets_at.is_none())
        {
            continue; // Nothing is known about this server.
        }
        let best = &subscriptions[0];
        let pool = if best.on && !best.windows.is_empty() {
            let used_up = healthy == 0 && known.len() as u64 == total && best.left_percent.is_some_and(|left| left <= 0.5);
            pool_from_windows(hub, best.windows.clone(), Some(healthy), Some(total), average, used_up)
        } else {
            listed.unwrap_or_else(|| PoolQuota { pool: hub, total_accounts: Some(total), ..Default::default() })
        };
        pools.push(PoolQuota { subscriptions, ..pool });
    }
    // What the server says about its own readings. So far these are all from the hub.
    let hub_stale = val["hubStale"].as_bool().unwrap_or(false);
    let hub_error = text_of(val, &["hubError"]);
    let hub_note = (hub_error.is_some() || hub_stale).then(|| {
        let mut obj = serde_json::Map::new();
        if let Some(why) = hub_error {
            obj.insert("error".into(), Value::String(why));
        }
        if hub_stale {
            obj.insert("stale".into(), Value::Bool(true));
        }
        Value::Object(obj)
    });
    for pool in &mut pools {
        // What it says about this one comes last, because it says more.
        for said in hub_note.iter().chain(said_of.get(&pool.pool).copied()) {
            note_reading(pool, said);
        }
    }

    // Cursor and Grok come beside the others, or among the providers asked directly.
    let direct = val["directProviders"].as_object().into_iter().flatten().map(|(key, said)| (key.as_str(), said));
    let beside = ["cursor", "grok"].into_iter().filter(|key| val["directProviders"][*key].is_null()).map(|key| (key, &val[key]));
    for (key, said) in direct.chain(beside.filter(|(_, said)| said.is_object())) {
        let explicit_exhausted = said["status"].as_str() == Some("exhausted");
        let windows: Vec<_> = said["windows"].as_array().into_iter().flatten().filter_map(|w| parse_window(now, w)).collect();
        let listed = pools.iter().position(|p| p.pool == key);
        let mut pool = match listed {
            _ if !windows.is_empty() => pool_from_windows(key.into(), windows, None, None, None, explicit_exhausted),
            Some(_) => continue,
            None => PoolQuota { pool: key.into(), status: "not_reported".into(), ..Default::default() },
        };
        note_reading(&mut pool, said);
        if let Some(at) = listed {
            pools.remove(at);
        }
        pools.push(pool);
    }

    // Rented hours come under whatever name they have, or several together under `hours`.
    let whole = val.as_object().into_iter().flatten();
    let whole = whole.filter(|(key, _)| !["accounts", "pools", "directProviders", "codexGate"].contains(&key.as_str()));
    let several = val["hours"].as_object().into_iter().flatten();
    pools.extend(whole.chain(several).filter_map(|(key, said)| pool_of_hours(key, said)));

    let taken = text_of(val, OBSERVED);
    for pool in &mut pools {
        pool.from_program = true;
        pool.observed_at = pool.observed_at.take().or_else(|| taken.clone());
    }
    pools
}

/// Rented hours, if that is what `said` is about.
fn pool_of_hours(name: &str, said: &Value) -> Option<PoolQuota> {
    let hours = ComputeHours {
        left: number_of(said, &["hours_left", "hoursLeft", "remainingHours"]),
        total: number_of(said, &["hours_total", "hoursTotal", "includedHours"]),
        active_count: number_of(said, &["active_count", "activeCount", "activeHosts"]).map(|n| n as u64),
    };
    if hours.left.is_none() && hours.total.is_none() {
        return None;
    }
    let left = number_of(said, &["leftPercent", "left_percent"])
        .or_else(|| hours.left.zip(hours.total).filter(|(_, total)| *total > 0.0).map(|(left, total)| left / total * 100.0));
    let mut pool = PoolQuota {
        pool: name.into(),
        left_percent: left,
        avg_left_percent: left,
        resets_at_utc: text_of(said, &["periodEnd", "period_end", "resetsAt", "resets_at"]),
        reset_pacific: text_of(said, &["periodEndPacific", "period_end_pacific"]),
        status: classify_pct(left),
        pace_state: classify_pct(left),
        hours: Some(hours),
        ..Default::default()
    };
    note_reading(&mut pool, said);
    Some(pool)
}

/// The pool that says that the program could not tell.
fn failed_pool(why: &str, now: DateTime<Utc>) -> PoolQuota {
    PoolQuota {
        pool: ACCOUNT_PROGRAM.into(),
        status: "error".into(),
        error: Some(why.into()),
        observed_at: Some(now.to_rfc3339()),
        ..Default::default()
    }
}

/// Adds what a provider itself said, unless the program has figures for it. An error there hides no figures from here.
fn add_native(pools: &mut Vec<PoolQuota>, native: PoolQuota) {
    if pools.iter().any(|pool| pool.pool == native.pool && (pool.has_figures() || (pool.note.is_some() && pool.error.is_none()))) {
        return;
    }
    pools.retain(|pool| pool.pool != native.pool);
    pools.push(native);
}

/// The last good reading under each name, and when it was taken.
type LastGood<T> = BTreeMap<String, (DateTime<Utc>, T)>;

/// `new`, or the last good reading while new ones come back empty. After 15 minutes it is unknown again.
fn or_last_good<T: Clone>(last: &mut LastGood<T>, name: &str, new: Option<T>, now: DateTime<Utc>) -> Option<T> {
    if let Some(reading) = &new {
        last.insert(name.into(), (now, reading.clone()));
        return new;
    }
    last.get(name).filter(|(taken, _)| now - *taken < TimeDelta::minutes(15)).map(|(_, reading)| reading.clone())
}

/// Puts the last good figures back where none came. When that is because something failed, they are kept for a day
/// and marked as old, with what failed.
fn fill_in_pools(last: &mut LastGood<PoolQuota>, pools: &mut Vec<PoolQuota>, failure: Option<&str>, now: DateTime<Utc>) {
    // What was left before a reset says nothing about what is left after it.
    let has_reset = |pool: &PoolQuota| {
        let reset = pool.resets_at_utc.as_deref().and_then(|at| DateTime::parse_from_rfc3339(at).ok());
        reset.is_some_and(|at| at <= now)
    };
    let names: BTreeSet<String> = last.keys().cloned().chain(pools.iter().map(|pool| pool.pool.clone())).collect();
    for name in names {
        let at = pools.iter().position(|pool| pool.pool == name);
        if let Some(at) = at
            && pools[at].has_figures()
        {
            if pools[at].status != "stale" {
                last.insert(name, (now, pools[at].clone()));
                continue;
            }
            // A reading the program itself marked stale must not renew its 24h window or outlive its reset.
            let taken = last.get(&name).map(|(taken, _)| *taken).or_else(|| {
                pools[at].observed_at.as_deref().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|dt| dt.with_timezone(&Utc))
            });
            if taken.is_some_and(|taken| now - taken >= TimeDelta::hours(24)) {
                pools.remove(at);
                continue;
            }
            if has_reset(&pools[at]) {
                let observed_at = pools[at].observed_at.clone();
                let error = pools[at].error.clone().or_else(|| failure.map(String::from));
                pools[at] = PoolQuota { pool: name, status: "error".into(), error, observed_at, ..Default::default() };
            }
            continue;
        }
        let Some((taken, old)) = last.get(&name) else { continue };
        let why = at.and_then(|at| pools[at].error.clone()).or_else(|| failure.filter(|_| old.from_program).map(String::from));
        let kept_for = if why.is_some() { TimeDelta::hours(24) } else { TimeDelta::minutes(15) };
        let signed_out = at.is_some_and(|at| pools[at].status == "signed_out");
        let mut good = old.clone();
        if now - *taken >= kept_for || (why.is_none() && has_reset(&good)) {
            continue;
        }
        if let Some(why) = why {
            if has_reset(&good) {
                good = PoolQuota { pool: name.clone(), status: "error".into(), observed_at: good.observed_at, ..Default::default() };
            } else {
                good.status = "stale".into();
            }
            if signed_out {
                good.status = "signed_out".into();
            }
            good.error = Some(why);
        }
        match at {
            Some(at) => pools[at] = good,
            None => pools.push(good),
        }
    }
}

fn enabled_nodes() -> Vec<nb_core::LocalNodeConfig> {
    nb_core::load_user_settings().local_nodes.into_iter().filter(|n| n.enabled).collect()
}

fn primary_router_url(nodes: &[nb_core::LocalNodeConfig]) -> String {
    nodes
        .iter()
        .find(|n| n.id.contains("4100") || nb_core::fleet::is_at_port(&n.base_url, &[4100, 4000]))
        .map(|n| format!("{}/models", n.base_url.trim_end_matches('/')))
        .unwrap_or_else(|| "http://127.0.0.1:4100/v1/models".into())
}

/// `local_router_ok` of `fetch_live_status` without the rest, which takes seconds.
pub async fn local_router_answers() -> bool {
    probe_router(&primary_router_url(&enabled_nodes())).await.0
}

/// Fetches what the subscriptions have left, local router health,
/// and live health of the user's configured local cluster nodes without storing secrets
/// or hardcoding private network IPs.
pub async fn fetch_live_status(providers: &[ProviderInstanceConfig]) -> ClusterAndSubStatus {
    fetch_status(providers, false).await
}

/// The same. With `fresh`, the person's own program is told not to answer from what it kept.
pub async fn fetch_status(providers: &[ProviderInstanceConfig], fresh: bool) -> ClusterAndSubStatus {
    let cfg = nb_core::load_user_settings();
    let program = account_program(cfg.usage_command.as_deref(), std::env::home_dir().as_deref(), fresh);
    let configured_nodes = enabled_nodes();
    let primary_router_url = primary_router_url(&configured_nodes);

    let (sub_answer, router_res, native_agy, native_claude, native_codex, native_muse, native_copilot, plans) = tokio::join!(
        run_account_program(program, Duration::from_secs(25)),
        probe_router(&primary_router_url),
        probe_antigravity_usage(Utc::now()),
        probe_claude_limits(providers),
        probe_codex_limits(providers),
        probe_muse_limits(providers),
        probe_copilot_limits(providers),
        probe_plan_limits(providers, fresh),
    );
    let now = Utc::now();
    let (sub_json, failure) = match sub_answer {
        Some(answer) => (answer.json, answer.failure),
        None => (None, None),
    };
    let observed_pacific = sub_json.as_ref().and_then(|v| v.get("observedPacific")).and_then(Value::as_str).map(String::from);
    let mut pools = sub_json.as_ref().map(|val| parse_account_pools(val, now)).unwrap_or_default();

    // Standalone NB Code never depends on T3 Code being open to keep Antigravity weekly % live!
    if let Some(agy_pool) = native_agy {
        let already_has_weekly = pools.iter().any(|p| p.pool == "antigravity" && p.weekly_window.is_some());
        if !already_has_weekly {
            pools.retain(|p| p.pool != "antigravity");
            pools.push(agy_pool);
        }
    }

    // Muse Code names its two windows by their place in its answer.
    let native_muse = native_muse.map(|mut pool| {
        for window in pool.windows.iter_mut().chain(pool.weekly_window.iter_mut()) {
            window.id = match window.id.as_str() {
                "window" => "muse-5h".into(),
                "weekly" => "muse-weekly".into(),
                _ => continue,
            };
        }
        pool
    });
    for native in [native_claude, native_codex, native_muse, native_copilot].into_iter().flatten().chain(plans) {
        add_native(&mut pools, native);
    }

    for pool in &mut pools {
        pool.observed_at.get_or_insert_with(|| now.to_rfc3339());
    }
    static LAST_POOLS: Mutex<LastGood<PoolQuota>> = Mutex::new(BTreeMap::new());
    if let Ok(mut last) = LAST_POOLS.lock() {
        fill_in_pools(&mut last, &mut pools, failure.as_deref(), now);
    }
    keep_accounts_apart(&mut pools, providers);
    if let Some(why) = &failure {
        pools.push(failed_pool(why, now));
    }

    let (local_router_ok, local_models_count) = router_res;

    // Probe all enabled configured local nodes concurrently so `ok` strictly matches live reachability!
    let mut probe_handles = Vec::with_capacity(configured_nodes.len());
    for node in configured_nodes {
        probe_handles.push(tokio::spawn(async move {
            let base = node.base_url.trim_end_matches('/');
            let models_url = if base.ends_with("/v1") { format!("{base}/models") } else { format!("{base}/v1/models") };
            let health_url = format!("{}/health", base.trim_end_matches("/v1"));
            let ok = probe_http(&models_url).await || probe_http(&health_url).await;
            let ctx_label = if node.context_window >= 1_000_000 {
                format!("{}M", node.context_window / 1_000_000)
            } else {
                format!("{}K", node.context_window / 1000)
            };
            LocalNodeHealth {
                name: node.name,
                endpoint: base.trim_end_matches("/v1").to_string(),
                ok,
                slots: node.slots,
                context_window: ctx_label,
                detail: if ok { format!("{} · prio {} · online", node.model, node.priority) } else { "offline / standby".into() },
            }
        }));
    }

    let mut local_nodes = Vec::with_capacity(probe_handles.len());
    for h in probe_handles {
        if let Ok(nh) = h.await {
            local_nodes.push(nh);
        }
    }

    ClusterAndSubStatus { observed_pacific, pools, local_router_ok, local_models_count, local_nodes }
}

fn classify_pct(left: Option<f64>) -> String {
    match left {
        None => "unknown".into(),
        Some(p) if p <= 0.5 => "exhausted".into(),
        Some(p) if p < 15.0 => "low".into(),
        Some(_) => "healthy".into(),
    }
}

/// The person's own program and its arguments, from `usage_command` in their settings. Most people have none, and
/// then nothing runs: each agent is asked for its own limits.
fn account_program(command: Option<&str>, home: Option<&Path>, fresh: bool) -> Option<(PathBuf, Vec<String>)> {
    let mut words = command?.split_whitespace();
    let named = words.next()?;
    let program = match named.strip_prefix("~/").zip(home) {
        Some((rest, home)) => home.join(rest),
        None => named.into(),
    };
    let mut args: Vec<String> = words.map(String::from).collect();
    if fresh && !args.iter().any(|arg| arg == "--refresh") {
        args.push("--refresh".into());
    }
    Some((program, args))
}

struct ProgramAnswer {
    json: Option<Value>,
    failure: Option<String>,
}

fn stderr_summary(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let line = text.lines().rev().map(str::trim).find(|line| !line.is_empty())?;
    let redacted = nb_core::redact_text(line);
    let summary: String = redacted.chars().take(240).collect();
    (!summary.is_empty()).then_some(summary)
}

/// What that program says. It asks every account, which can take a while.
/// Programs such as `sub-usage --json` exit non-zero when a remote hub is unreachable while still printing
/// valid JSON with `hubError`, stale hub pools, and live local providers; keep the JSON and report the real cause.
async fn run_account_program(program: Option<(PathBuf, Vec<String>)>, limit: Duration) -> Option<ProgramAnswer> {
    let (program, args) = program?;
    let run = Command::new(program).args(args).stdin(std::process::Stdio::null()).kill_on_drop(true).output();
    let answer = match tokio::time::timeout(limit, run).await {
        Err(_) => {
            ProgramAnswer { json: None, failure: Some(format!("the usage program did not answer within {} seconds", limit.as_secs())) }
        }
        Ok(Err(error)) => ProgramAnswer { json: None, failure: Some(format!("the usage program could not start: {error}")) },
        Ok(Ok(out)) => {
            let parsed = serde_json::from_slice::<Value>(&out.stdout).ok();
            if out.status.success() {
                match parsed {
                    Some(val) => {
                        let hub_err = text_of(&val, &["hubError"]);
                        ProgramAnswer { json: Some(val), failure: hub_err }
                    }
                    None => ProgramAnswer { json: None, failure: Some("the usage program printed something that isn't JSON".to_string()) },
                }
            } else {
                let json = parsed.filter(Value::is_object);
                let why = json
                    .as_ref()
                    .and_then(|val| text_of(val, &["hubError", "error"]))
                    .or_else(|| stderr_summary(&out.stderr).map(|err| format!("the usage program failed ({}): {err}", out.status)))
                    .unwrap_or_else(|| format!("the usage program failed ({})", out.status));
                ProgramAnswer { json, failure: Some(why) }
            }
        }
    };
    if let Some(why) = &answer.failure {
        tracing::warn!("usage: {why}");
    }
    Some(answer)
}

fn is_us_pacific_dst(dt: DateTime<Utc>) -> bool {
    use chrono::{Datelike, NaiveDate, Timelike, Weekday};
    let year = dt.year();
    // US Pacific DST starts 2nd Sunday in March at 02:00 PST (10:00 UTC)
    let mar1 = NaiveDate::from_ymd_opt(year, 3, 1).unwrap();
    let days_to_sun_mar = (7 + Weekday::Sun.num_days_from_monday() as i64 - mar1.weekday().num_days_from_monday() as i64) % 7;
    let dst_start_day = 1 + days_to_sun_mar + 7; // 2nd Sunday
    let dst_start = NaiveDate::from_ymd_opt(year, 3, dst_start_day as u32).unwrap().and_hms_opt(10, 0, 0).unwrap().and_utc();

    // US Pacific DST ends 1st Sunday in November at 02:00 PDT (09:00 UTC)
    let nov1 = NaiveDate::from_ymd_opt(year, 11, 1).unwrap();
    let days_to_sun_nov = (7 + Weekday::Sun.num_days_from_monday() as i64 - nov1.weekday().num_days_from_monday() as i64) % 7;
    let dst_end_day = 1 + days_to_sun_nov; // 1st Sunday
    let dst_end = NaiveDate::from_ymd_opt(year, 11, dst_end_day as u32).unwrap().and_hms_opt(9, 0, 0).unwrap().and_utc();

    let _ = dt.hour();
    dt >= dst_start && dt < dst_end
}

/// A time in words, in US Pacific time. The app only shows it when the exact time is missing, and otherwise
/// uses the time zone of the person who looks.
pub(crate) fn format_pacific_reset(dt: DateTime<Utc>) -> String {
    let (offset_secs, tz_abbr) = if is_us_pacific_dst(dt) { (-7 * 3600, "PDT") } else { (-8 * 3600, "PST") };
    let tz = FixedOffset::east_opt(offset_secs).unwrap_or_else(|| FixedOffset::east_opt(-8 * 3600).unwrap());
    let local = dt.with_timezone(&tz);
    local.format(&format!("%b %-d, %-I:%M %p {tz_abbr}")).to_string()
}

pub fn parse_antigravity_cli_usage_json(val: &Value, now: DateTime<Utc>) -> Option<PoolQuota> {
    if val.get("status").and_then(Value::as_str) != Some("SUCCESS") {
        return None;
    }
    let groups = val.pointer("/command/data/groups").and_then(Value::as_array)?;
    let mut windows: Vec<QuotaWindowSummary> = Vec::new();
    for group in groups {
        let gname = group.get("name").and_then(Value::as_str).unwrap_or("").trim();
        let is_third_party_group = gname.to_ascii_lowercase().contains("claude") || gname.to_ascii_lowercase().contains("gpt");
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for bucket in buckets {
            let Some(id) = bucket.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(rem_frac) = bucket.get("remaining_fraction").and_then(Value::as_f64) else {
                continue;
            };
            if !rem_frac.is_finite() {
                continue;
            }
            let left = (rem_frac.clamp(0.0, 1.0) * 1000.0).round() / 10.0;
            let used = ((100.0 - left).max(0.0) * 10.0).round() / 10.0;
            let win_kind = bucket.get("window").and_then(Value::as_str).unwrap_or("");
            let is_3p = is_third_party_group || id.starts_with("3p-");
            let model_tag = if is_3p { Some("Claude/GPT".to_string()) } else { None };
            let duration_mins = if win_kind.eq_ignore_ascii_case("5h") || id.contains("5h") {
                300
            } else if win_kind.eq_ignore_ascii_case("weekly") || id.contains("week") {
                10_080
            } else {
                inferred_duration_minutes(id, 0, None)
            };
            let raw_reset = bucket.get("reset_time").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
            let parsed_reset =
                raw_reset.and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc)).filter(|d| d.timestamp() > 0);
            let reset_utc = parsed_reset.map(|d| d.to_rfc3339());
            let reset_pacific = parsed_reset.map(format_pacific_reset);
            let lbl = window_label(id, model_tag.as_deref(), duration_mins);
            windows.push(compute_window_pace(now, id, &lbl, model_tag, used, left, duration_mins, reset_utc, reset_pacific));
        }
    }
    if windows.is_empty() {
        return None;
    }
    let gemini_exhausted = windows.iter().find(|w| w.id == "gemini-weekly").map(|w| w.left_percent <= 0.5).unwrap_or(false);
    Some(pool_from_windows("antigravity".to_string(), windows, Some(if gemini_exhausted { 0 } else { 1 }), Some(1), None, gemini_exhausted))
}

/// Asks Antigravity itself. Kept for a minute, whether or not it answered, because asking starts a program.
/// Whoever asks meanwhile gets the same answer.
async fn probe_antigravity_usage(now: DateTime<Utc>) -> Option<PoolQuota> {
    static KEPT: tokio::sync::Mutex<Option<(Instant, Option<PoolQuota>)>> = tokio::sync::Mutex::const_new(None);
    let mut kept = KEPT.lock().await;
    if let Some((at, pool)) = kept.as_ref()
        && at.elapsed() < Duration::from_secs(60)
    {
        return pool.clone();
    }
    let answer = match nb_core::AntigravityCopy::find() {
        Some(copy) => own_antigravity_usage(&copy.program, &copy.profile, nb_core::nb_home_dir().join("antigravity-usage")).await,
        None => match nb_core::find_cli("agy") {
            Some(exe) => antigravity_usage(&mut Command::new(exe)).await,
            None => None,
        },
    };
    let pool = answer.and_then(|answer| parse_antigravity_cli_usage_json(&answer, now));
    *kept = Some((Instant::now(), pool.clone()));
    pool
}

async fn antigravity_usage(cmd: &mut Command) -> Option<Value> {
    let run = cmd
        .args(["usage", "--json"])
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(10), run).await.ok()?.ok()?;
    out.status.success().then(|| serde_json::from_slice(&out.stdout).ok())?
}

/// The login is in a profile, but this command only reads it from a home folder.
async fn own_antigravity_usage(exe: &Path, profile: &Path, home: PathBuf) -> Option<Value> {
    let acp_dir = profile.join("antigravity-acp");
    let unified_session = "antigravity-oauth-token-unified-session";
    let is_unified = acp_dir.join(unified_session).is_file() && acp_dir.join("antigravity-oauth-token-unified").is_file();
    let token = if is_unified { "antigravity-oauth-token-unified" } else { "antigravity-oauth-token" };
    if !acp_dir.join(token).is_file() {
        return None;
    }
    // A copy of the login goes in here. It must not stay when the page that asked for the usage is closed.
    let home = nb_core::files::Temporary::at(home);
    let cli_dir = home.join(".gemini/antigravity-cli");
    // Closed to others from the start.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut private = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut private, 0o700);
    private.create(&*home).ok()?;
    let copied = std::fs::create_dir_all(&cli_dir).is_ok()
        && std::fs::copy(acp_dir.join(token), cli_dir.join(token)).is_ok()
        && (!is_unified || std::fs::write(cli_dir.join(unified_session), "").is_ok());
    if !copied {
        return None;
    }
    let mut cmd = Command::new(exe);
    cmd.current_dir(&*home)
        .env("HOME", &*home)
        .env("USERPROFILE", &*home)
        .env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1")
        .env("AGY_ACP_FORCE_FILE_STORAGE", "1")
        .env("SSH_CONNECTION", "127.0.0.1 0 127.0.0.1 0");
    antigravity_usage(&mut cmd).await
}

async fn probe_router(url: &str) -> (bool, usize) {
    let Ok(client) = Client::builder().timeout(Duration::from_secs(3)).build() else {
        return (false, 0);
    };
    match client.get(url).send().await {
        Ok(r) if r.status().is_success() => {
            let v: Value = r.json().await.unwrap_or_default();
            (true, v.get("data").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0))
        }
        _ => (false, 0),
    }
}

async fn probe_http(url: &str) -> bool {
    let Ok(client) = Client::builder().timeout(Duration::from_secs(2)).build() else {
        return false;
    };
    matches!(client.get(url).send().await, Ok(r) if r.status().is_success())
}

pub(crate) fn num(v: Option<&Value>) -> Option<f64> {
    v.and_then(|x| x.as_f64().or_else(|| x.as_str().and_then(|s| s.parse().ok())))
}

fn classify_balance(available: Option<f64>, remaining_pct: Option<f64>) -> String {
    match available {
        Some(v) if v <= 0.01 => "exhausted",
        Some(v) if v < 2.0 || remaining_pct.is_some_and(|r| r < 12.0) => "critical",
        Some(v) if v < 5.0 || remaining_pct.is_some_and(|r| r < 25.0) => "low",
        Some(_) => "healthy",
        None => "unknown",
    }
    .into()
}

pub fn apply_credits_json(out: &mut ProviderBalance, v: &Value) {
    let d = v.get("data").unwrap_or(v);
    if let Some(tc) = num(d.get("total_credits")) {
        out.total_credits = Some(tc);
    }
    if let Some(tu) = num(d.get("total_usage")) {
        out.total_usage = Some(tu);
    }
    // Kimi calls it `available_balance`. What someone owes there is below zero.
    let avail = num(d.get("available"))
        .or_else(|| num(d.get("available_balance")))
        .or_else(|| out.total_credits.zip(out.total_usage).map(|(t, u)| (t - u).max(0.0)))
        .or_else(|| {
            // DeepSeek keeps one balance per currency.
            let all = v.get("balance_infos").and_then(Value::as_array)?;
            let one = all.iter().find(|x| x["currency"] == "USD").or_else(|| all.first())?;
            if let Some(currency) = one["currency"].as_str().filter(|code| code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase()))
            {
                out.currency = currency.into();
            }
            num(one.get("total_balance"))
        });
    if avail.is_some() {
        out.available = avail;
    }
}

pub fn apply_key_json(out: &mut ProviderBalance, v: &Value) {
    let d = v.get("data").unwrap_or(v);
    out.usage_daily = num(d.get("usage_daily")).or(out.usage_daily);
    out.usage_weekly = num(d.get("usage_weekly")).or(out.usage_weekly);
    out.limit = num(d.get("limit")).or(out.limit);
    out.limit_remaining = num(d.get("limit_remaining")).or(out.limit_remaining);
    out.is_free_tier = d.get("is_free_tier").and_then(Value::as_bool).or(out.is_free_tier);
    if out.total_usage.is_none() {
        out.total_usage = num(d.get("usage"));
    }
}

pub fn finalize_balance(out: &mut ProviderBalance) {
    if out.available.is_none() && out.limit_remaining.is_some() {
        out.available = out.limit_remaining;
    }
    out.remaining_percent = match (out.available, out.total_credits) {
        (Some(a), Some(t)) if t > 0.0 => Some((a / t * 100.0).clamp(0.0, 100.0)),
        _ => match (out.limit_remaining, out.limit) {
            (Some(r), Some(l)) if l > 0.0 => Some((r / l * 100.0).clamp(0.0, 100.0)),
            _ => None,
        },
    };
    let effective_avail = match (out.available, out.limit_remaining) {
        (Some(a), Some(lr)) => Some(a.min(lr)),
        (a, lr) => a.or(lr),
    };
    out.status = classify_balance(effective_avail, out.remaining_percent);
}

async fn fetch_json_if_ok(client: &Client, url: &str, key: &str) -> Option<Value> {
    let resp = client.get(url).bearer_auth(key).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().await.ok()
}

fn kimi_host(provider: &ProviderInstanceConfig) -> Option<&'static str> {
    let (service, host) = service_at(provider.base_url.as_deref()?)?;
    (service == Service::Kimi).then_some(host)
}

/// Which service a provider's balance comes from. Decided by its address and not its name, because
/// the provider's key is sent there.
fn balance_source(provider: &ProviderInstanceConfig) -> &'static str {
    let host = provider.base_url.as_deref().and_then(|url| reqwest::Url::parse(url).ok());
    let host = host.as_ref().and_then(|url| url.host_str()).unwrap_or_default();
    let at = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
    if kimi_host(provider).is_some() {
        "kimi"
    } else if provider.base_url.as_deref().and_then(service_at).is_some_and(|(service, _)| service == Service::Mistral) {
        "mistral"
    } else if provider.id == crate::nbrouter::NBROUTER_PROVIDER_ID {
        "nbrouter"
    } else if provider.id == "fleet-trustedrouter" || at("trustedrouter.com") || at("trustedrouter.ai") {
        "trustedrouter"
    } else if at("openrouter.ai") {
        "openrouter"
    } else if at("deepseek.com") {
        "deepseek"
    } else {
        "compat"
    }
}

const CAP_OF_MISTRAL: &str = "https://api.mistral.ai/v1/admin/spending-cap";
const LIMITS_OF_MISTRAL: &str = "https://api.mistral.ai/v1/billing/spending-limits/me";

/// What was spent at Mistral. An admin key learns it for the whole organization, and an ordinary one for the limits that
/// hold it.
async fn with_spending(out: ProviderBalance, provider: &ProviderInstanceConfig) -> ProviderBalance {
    static LAST: Mutex<LastGood<ProviderBalance>> = Mutex::new(BTreeMap::new());
    let admin_key = nb_core::load_user_settings().admin_key_refs.get(&provider.id).cloned();
    let is_admin = admin_key.is_some();
    let asks = ProviderInstanceConfig { api_key_ref: admin_key.or(provider.api_key_ref.clone()), ..provider.clone() };
    let key = crate::openai_compat::resolve_runtime_api_key(&asks);
    let account = format!("{} {is_admin} {}", provider.id, key.as_deref().unwrap_or_default());
    let said = match key {
        // `/v1/admin/spend-limit` says the same until March 2027.
        Some(key) => makers::ask(if is_admin { CAP_OF_MISTRAL } else { LIMITS_OF_MISTRAL }, &key).await,
        None => Err(makers::Refusal::Key),
    };
    spending_or_last(&mut LAST.lock().unwrap_or_else(PoisonError::into_inner), out, is_admin, &account, said, Utc::now())
}

/// The new figure, or the last good one with its age and with what failed: NB Code's own count in another currency would
/// look like a sudden change.
fn spending_or_last(
    last: &mut LastGood<ProviderBalance>,
    mut out: ProviderBalance,
    is_admin: bool,
    account: &str,
    said: Result<Value, makers::Refusal>,
    now: DateTime<Utc>,
) -> ProviderBalance {
    let understood = said.and_then(|said| {
        let understood = if is_admin { apply_spending(&mut out, &said) } else { apply_own_limits(&mut out, &said) };
        understood.ok_or_else(|| makers::Refusal::Other(makers::UNREADABLE.into()))
    });
    let refusal = match understood {
        Ok(()) => {
            finalize_balance(&mut out);
            last.insert(account.into(), (now, out.clone()));
            return out;
        }
        Err(refusal) => refusal,
    };
    let why = match refusal {
        makers::Refusal::Key if is_admin => "It did not accept the admin key. Enter it again in Settings → Providers.".into(),
        refusal => refusal.to_string(),
    };
    let still_counts = |(taken, old): &&(DateTime<Utc>, ProviderBalance)| {
        let Some(spending) = &old.spending else { return false };
        let reset = spending.resets_at.as_deref().and_then(|at| DateTime::parse_from_rfc3339(at).ok());
        // Mistral's months are those of UTC.
        let is_this_month = (taken.year(), taken.month()) == (now.year(), now.month());
        now - *taken < TimeDelta::hours(24) && is_this_month && reset.is_none_or(|at| at > now)
    };
    match last.get(account).filter(still_counts) {
        Some((_, old)) => ProviderBalance { error: Some(why), ..old.clone() },
        // Nobody set anything up to learn more than NB Code's own count, so there is nothing to put right.
        None => ProviderBalance { error: is_admin.then_some(why), ..out },
    }
}

fn currency_of(said: &Value) -> Option<String> {
    said.as_str().filter(|code| code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase())).map(String::from)
}

/// `None` when the answer doesn't say how much it was. It counts only what is billed beyond what a plan includes.
fn apply_spending(out: &mut ProviderBalance, said: &Value) -> Option<()> {
    let of = &said["limits"]["completion"];
    let used = num(of.get("usage")).filter(|used| *used >= 0.0)?;
    let limit = num(of.get("usage_limit")).filter(|limit| *limit >= 0.0);
    let spending = Spending {
        amount: used,
        currency: currency_of(&said["limits"]["currency"])?,
        limit,
        no_limit: limit.is_none() && of["no_monthly_limit"] == true,
        when: "this month".into(),
        ..Default::default()
    };
    spent(out, spending, of["monthly_limit_reached"] == true);
    Some(())
}

fn spent(out: &mut ProviderBalance, spending: Spending, is_reached: bool) {
    out.currency = spending.currency.clone();
    out.total_usage = Some(spending.amount);
    out.limit = spending.limit;
    out.limit_remaining = spending.limit.map(|limit| if is_reached { 0.0 } else { (limit - spending.amount).max(0.0) });
    out.spending = Some(spending);
}

/// The one limit that stops this key first, of those for the key and for its owner. Most have none, and then nothing is
/// written. `None` when the answer isn't understood: a limit that can't be read may be the one that is used up.
/// docs.mistral.ai/openapi.yaml, `GetMySpendingLimitsResponse`, December 28, 2026.
fn apply_own_limits(out: &mut ProviderBalance, said: &Value) -> Option<()> {
    let of_owner = said.get("user")?.get("limits").into_iter().map(|limits| (limits, "you"));
    let of_keys = said["api_keys"].as_array()?.iter().map(|key| (&key["limits"], "this key"));
    let mut found = Vec::new();
    for (limits, held) in of_owner.chain(of_keys) {
        for limit in limits.as_array()? {
            // A limit on everything can leave the API to a more exact one.
            let counts_api = limit["products"].as_array()?.iter().any(|product| product == "api");
            if !counts_api {
                continue;
            }
            let spending = Spending {
                amount: num(limit.get("used"))?,
                currency: currency_of(&limit["currency"])?,
                limit: Some(num(limit.get("amount"))?),
                no_limit: false,
                when: time_of_limit(limit)?,
                held: Some(held.into()),
                resets_at: limit["resets_at"].as_str().map(String::from),
            };
            found.push((limit["reached"] == true, spending));
        }
    }
    let back = |spending: &Spending| {
        let at = spending.resets_at.as_deref().and_then(|at| DateTime::parse_from_rfc3339(at).ok());
        at.map_or(DateTime::<Utc>::MAX_UTC, |at| at.to_utc())
    };
    let used = |spending: &Spending| spending.amount / spending.limit.unwrap_or_default().max(0.01);
    // Of those that are reached, the last one to come back.
    let first = found.into_iter().max_by(|(a_reached, a), (b_reached, b)| {
        let by_return = || if *a_reached { back(a).cmp(&back(b)) } else { std::cmp::Ordering::Equal };
        a_reached.cmp(b_reached).then_with(by_return).then_with(|| used(a).total_cmp(&used(b)))
    });
    if let Some((is_reached, spending)) = first {
        spent(out, spending, is_reached);
    }
    // A limit of others, such as the whole organization, isn't listed. It only says that it is reached.
    let blocked = said.get("blocked")?.get("api")?;
    if !blocked.is_null() {
        out.limit_remaining = Some(0.0);
        let what = match blocked["reason"].as_str().unwrap_or_default() {
            "spend_limit_user" => ": your spending limit is used up",
            "spend_limit_api_key" => ": the spending limit of this key is used up",
            "spend_limit_workspace" => ": the spending limit of its workspace is used up",
            "spend_limit_org" => ": the spending limit of its organization is used up",
            "api_budget_exhausted" => ": the API budget of your plan is used up",
            _ => "",
        };
        out.error = Some(format!("Mistral refuses this key now{what}."));
    }
    Some(())
}

/// How long a limit of Mistral's counts, for a sentence.
fn time_of_limit(limit: &Value) -> Option<String> {
    let (count, period) = (limit["period_count"].as_u64()?, limit["period"].as_str()?);
    Some(match (count, period, limit["anchor"] == "calendar") {
        (_, "none", _) => "in all".into(),
        (1, "day", true) => "today".into(),
        (1, "minute" | "hour" | "week" | "month" | "year", true) => format!("this {period}"),
        (1, "minute" | "hour" | "day" | "week" | "month" | "year", _) => format!("in 1 {period}"),
        (_, "minute" | "hour" | "day" | "week" | "month" | "year", _) => format!("in {count} {period}s"),
        _ => return None,
    })
}

async fn fetch_balance(provider: ProviderInstanceConfig, client: Client) -> ProviderBalance {
    let now = Utc::now().to_rfc3339();
    let source = balance_source(&provider);
    let mut out = ProviderBalance {
        provider_id: provider.id.clone(),
        display_name: provider.display_name.clone(),
        currency: "USD".into(),
        available: None,
        total_credits: None,
        total_usage: None,
        usage_daily: None,
        usage_weekly: None,
        limit: None,
        limit_remaining: None,
        is_free_tier: None,
        remaining_percent: None,
        status: "unknown".into(),
        source: source.into(),
        observed_at: now,
        error: None,
        spending: None,
    };

    if source == "mistral" {
        return with_spending(out, &provider).await;
    }

    let Some(key) = crate::openai_compat::resolve_runtime_api_key(&provider) else {
        return out;
    };
    if source == "nbrouter" {
        let url = provider.base_url.clone().unwrap_or_default();
        let Ok(router) = NBRouterClient::new(url) else { return out };
        let asked = tokio::time::timeout(Duration::from_millis(3_500), router.get_balance(&key)).await;
        return match asked {
            Ok(Ok(balance)) => NBRouterClient::to_provider_balance(&provider.id, &provider.display_name, &balance),
            _ => out,
        };
    }
    let base = provider.base_url.as_deref().unwrap_or("").trim_end_matches('/');

    let (credits_url, key_urls): (Option<String>, Vec<String>) = match source {
        "trustedrouter" => {
            (Some("https://trustedrouter.com/v1/credits".into()), if base.is_empty() { vec![] } else { vec![format!("{base}/key")] })
        }
        "openrouter" => (
            Some("https://openrouter.ai/api/v1/credits".into()),
            vec!["https://openrouter.ai/api/v1/key".into(), "https://openrouter.ai/api/v1/auth/key".into()],
        ),
        "deepseek" => (Some("https://api.deepseek.com/user/balance".into()), vec![]),
        "kimi" => {
            let host = kimi_host(&provider).unwrap_or_default();
            // The amount comes without its currency, which goes by the side the account is on.
            out.currency = if host.ends_with(".cn") { "CNY" } else { "USD" }.into();
            (Some(format!("https://{host}/v1/users/me/balance")), vec![])
        }
        _ => (
            if base.is_empty() { None } else { Some(format!("{base}/credits")) },
            if base.is_empty() { vec![] } else { vec![format!("{base}/key"), format!("{base}/auth/key")] },
        ),
    };

    let mut refused = None;
    let credits_fut = async {
        match (&credits_url, source) {
            (Some(url), "kimi") => match makers::ask(url, &key).await {
                Ok(said) => Some(said),
                Err(refusal) => {
                    refused = Some(refusal.to_string());
                    None
                }
            },
            (Some(url), _) => fetch_json_if_ok(&client, url, &key).await,
            _ => None,
        }
    };
    let key_fut = async {
        for url in &key_urls {
            if let Some(v) = fetch_json_if_ok(&client, url, &key).await {
                return Some(v);
            }
        }
        None
    };

    let (credits_json, key_json) = tokio::join!(credits_fut, key_fut);
    if let Some(v) = credits_json {
        apply_credits_json(&mut out, &v);
    }
    if let Some(v) = key_json {
        apply_key_json(&mut out, &v);
    }
    finalize_balance(&mut out);
    out.error = refused;

    static LAST_BALANCES: Mutex<LastGood<ProviderBalance>> = Mutex::new(BTreeMap::new());
    // Another key or address is another account, with a balance of its own.
    let account = format!("{} {base} {key}", provider.id);
    let new = (out.status != "unknown").then(|| out.clone());
    let good = LAST_BALANCES.lock().ok().and_then(|mut last| or_last_good(&mut last, &account, new, Utc::now()));
    // The old figure comes with what failed.
    good.map(|good| ProviderBalance { error: out.error.clone(), ..good }).unwrap_or(out)
}

pub async fn fetch_provider_balances(providers: &[ProviderInstanceConfig]) -> Vec<ProviderBalance> {
    let client = Client::builder().timeout(Duration::from_millis(3_500)).build().unwrap_or_default();
    let jobs = providers
        .iter()
        .filter(|p| p.enabled && (p.provider_tier == "open_router" || balance_source(p) != "compat"))
        .filter(|p| p.base_url.as_deref().and_then(|url| nb_core::makers::glm_plan_problem(&p.driver, url)).is_none())
        .cloned()
        .map(|p| fetch_balance(p, client.clone()));
    join_all(jobs).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::{answer, server};
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn a_limit_without_a_reset_is_not_back_with_another_one() {
        let now = "2026-12-28T12:00:00Z".parse().unwrap();
        let limit = |id: &str, minutes: u64, reset: Option<&str>| {
            compute_window_pace(now, id, id, None, 100.0, 0.0, minutes, reset.map(String::from), None)
        };
        let soon = Some("2026-12-28T14:00:00Z");
        let pool = |windows| pool_from_windows("plan".into(), windows, None, None, None, false);
        let unknown = pool(vec![limit("5h", 300, soon), limit("monthly", 43_200, None)]);
        assert_eq!(
            (unknown.status.as_str(), unknown.resets_at_utc.as_deref(), unknown.reset_pacific.as_deref()),
            ("exhausted", None, None)
        );
        assert_eq!(unknown.best_account(now).1.unwrap().id, "monthly", "it waits for the one nobody knows");
        let weeks = pool(vec![limit("weekly", 10_080, Some("2026-12-30T00:00:00Z")), limit("monthly", 43_200, None)]);
        assert_eq!((weeks.window_label.as_deref(), weeks.resets_at_utc), (Some("monthly"), None));
        let known = pool(vec![limit("5h", 300, soon), limit("monthly", 43_200, Some("2027-01-17T00:00:00Z"))]);
        assert_eq!(known.resets_at_utc.as_deref(), Some("2027-01-17T00:00:00Z"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_copied_login_goes_however_the_question_ends() {
        use std::os::unix::fs::PermissionsExt;
        let folder = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-usage")));
        let (profile, home, exe) = (folder.join("profile"), folder.join("home"), folder.join("agy"));
        std::fs::create_dir_all(profile.join("antigravity-acp")).unwrap();
        std::fs::write(profile.join("antigravity-acp/antigravity-oauth-token"), "made up").unwrap();
        let program = |script: &str| {
            std::fs::write(&exe, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let login = ".gemini/antigravity-cli/antigravity-oauth-token";

        program(&format!("read -r login < {login}; echo \"{{\\\"login\\\":\\\"$login\\\"}}\""));
        assert_eq!(own_antigravity_usage(&exe, &profile, home.clone()).await, Some(json!({ "login": "made up" })));
        assert!(!home.exists());

        // The page is closed before the program answers.
        program("exec sleep 30");
        let asking = own_antigravity_usage(&exe, &profile, home.clone());
        tokio::select! {
            _ = asking => panic!("it answered"),
            _ = async { while !home.join(login).exists() { tokio::time::sleep(Duration::from_millis(5)).await } } => {}
        }
        assert!(!home.exists());
    }

    #[test]
    fn pace_healthy_when_on_track_for_weeks_end() {
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        let reset = "2026-12-27T00:00:00Z".to_string(); // 3.5d left out of 7d (50% elapsed)
        let w = compute_window_pace(now, "seven_day", "Weekly", None, 32.0, 68.0, 10_080, Some(reset), None);
        assert!(!w.will_deplete_before_reset);
        assert_eq!(w.pace_state, "healthy");
        assert!(w.pace_ratio.unwrap() < 0.7);
    }

    #[test]
    fn pace_depleting_early_when_burning_moderately_ahead_of_week() {
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        let reset = "2026-12-27T00:00:00Z".to_string(); // 50% elapsed
        let w = compute_window_pace(now, "gemini-weekly", "Weekly", None, 66.0, 34.0, 10_080, Some(reset), None);
        assert!(w.will_deplete_before_reset);
        assert_eq!(w.pace_state, "depleting_early");
        assert!(w.shortfall_secs.unwrap() > 86_400);
    }

    #[test]
    fn pace_critical_for_heavy_burn_right_after_reset() {
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 7, 11, 0).unwrap();
        let reset = "2026-12-26T22:35:04Z".to_string(); // ~6.64d left out of 7d
        let w = compute_window_pace(now, "primary", "Weekly", None, 62.0, 38.0, 10_080, Some(reset), None);
        assert!(w.will_deplete_before_reset);
        assert_eq!(w.pace_state, "critical");
        assert!(w.projected_depletion_secs.unwrap() < 36_000);
        assert!(w.shortfall_secs.unwrap() > 5 * 86_400);
    }

    #[test]
    fn the_two_weeks_of_antigravity_stay_apart() {
        let now = Utc.with_ymd_and_hms(2026, 12, 24, 0, 0, 0).unwrap();
        let sample = json!({ "directProviders": { "antigravity": { "status": "available", "windows": [
            { "id": "gemini-weekly", "leftPercent": 76.4, "resetsAt": "2026-12-28T00:00:00Z" },
            { "id": "gemini-5h", "leftPercent": 5.8, "resetsAt": "2026-12-24T03:00:00Z" },
            { "id": "3p-weekly", "leftPercent": 0.0, "resetsAt": "2026-12-29T00:00:00Z" },
            { "id": "3p-5h", "leftPercent": 100.0 },
        ] } } });
        let pools = parse_account_pools(&sample, now);
        let limits: Vec<_> = pools[0].windows.iter().map(|w| (w.label.as_str(), w.model.as_deref())).collect();
        assert_eq!(
            limits,
            [
                ("Weekly (Gemini)", None),
                ("5-hour (Gemini)", None),
                ("Weekly (Claude/GPT)", Some("Claude/GPT")),
                ("5-hour (Claude/GPT)", Some("Claude/GPT"))
            ]
        );
        assert_eq!(pools[0].left_now(now), Some(5.8), "the tightest limit decides, and that of other models doesn't count");
        assert!(pools[0].is_model_used_up("claude-opus-5-5", now) && !pools[0].is_model_used_up("gemini-4-neon", now));
        let later = Utc.with_ymd_and_hms(2026, 12, 24, 4, 0, 0).unwrap();
        assert_eq!(pools[0].left_now(later), Some(76.4), "the five hours began anew");
    }

    #[test]
    fn a_second_account_never_shows_the_figures_of_the_first() {
        let now = Utc::now();
        let provider = |id: &str, own: Value| -> ProviderInstanceConfig {
            let mut config = json!({
                "id": id, "display_name": id, "driver": "grok_acp", "enabled": true, "is_open_weight": false,
                "provider_tier": "frontier", "default_model": "auto", "allowed_models": [],
            });
            config.as_object_mut().unwrap().extend(own.as_object().unwrap().clone());
            serde_json::from_value(config).unwrap()
        };
        let other_program = json!({ "binary_path": "/opt/work/grok" });
        let providers = [provider("grok", json!({})), provider("grok-work", other_program), provider("grok-fast", json!({}))];
        let read = |direct: Value| {
            let mut pools = parse_account_pools(&json!({ "directProviders": direct }), now);
            keep_accounts_apart(&mut pools, &providers);
            let status = ClusterAndSubStatus { pools, ..Default::default() };
            ["grok", "grok-work", "grok-fast"].map(|id| status.pool_of(id).and_then(|pool| pool.left_percent))
        };
        let week = |left: f64| json!({ "windows": [{ "id": "grok-weekly", "leftPercent": left }] });
        assert_eq!(read(json!({ "grok": week(46.0) })), [Some(46.0), None, Some(46.0)], "the same sign-in shares its plan");
        assert_eq!(read(json!({ "grok": week(46.0), "grok-work": week(92.0) })), [Some(46.0), Some(92.0), Some(46.0)]);
        for own in [json!({ "api_key_ref": "work" }), json!({ "home_path": "/work" }), json!({ "base_url": "https://example.com" })] {
            let mut pools = parse_account_pools(&json!({ "directProviders": { "grok": week(46.0) } }), now);
            keep_accounts_apart(&mut pools, &[provider("grok", json!({})), provider("grok-work", own)]);
            assert_eq!(pools.len(), 2);
        }
        // A server that is no provider here stands for those that go through it.
        let mut shared = parse_account_pools(&json!({ "directProviders": { "gro": week(30.0) } }), now);
        keep_accounts_apart(&mut shared, &providers);
        assert_eq!(shared.len(), 1);
    }

    #[test]
    fn what_is_left_is_that_of_the_best_account_and_unknown_is_not_empty() {
        let now = Utc.with_ymd_and_hms(2026, 12, 24, 0, 0, 0).unwrap();
        let window = |left: f64, reset: &str| {
            compute_window_pace(now, "seven_day", "Weekly", None, 100.0 - left, left, 10_080, Some(reset.into()), None)
        };
        let account = |on: bool, windows: Vec<QuotaWindowSummary>| Subscription {
            name: "a".into(),
            on,
            left_percent: None,
            windows,
            disabled_reason: None,
            resets_at: None,
            error: None,
            stale: false,
        };
        let of = |subscriptions: Vec<Subscription>| PoolQuota { pool: "hub".into(), subscriptions, ..Default::default() };
        let (soon, late) = ("2026-12-25T00:00:00Z", "2026-12-30T00:00:00Z");
        let pool = of(vec![
            account(true, vec![window(90.0, late), window(1.0, soon)]),
            account(true, vec![window(40.0, late)]),
            account(false, vec![window(99.0, late)]),
        ]);
        assert_eq!(pool.left_now(now), Some(40.0));
        let empty = of(vec![account(true, vec![window(0.0, late)]), account(true, vec![window(0.0, soon)])]);
        assert!(empty.is_used_up(now));
        assert_eq!(empty.best_account(now).1.unwrap().resets_at_utc.as_deref(), Some(soon), "the account that is back first");
        let silent = of(vec![account(true, vec![])]);
        assert_eq!((silent.left_now(now), silent.is_used_up(now)), (None, false));
        assert!(!PoolQuota::default().is_used_up(now));
    }

    #[test]
    fn a_plan_that_was_used_up_is_open_again_after_its_reset() {
        let now = Utc.with_ymd_and_hms(2026, 12, 24, 0, 0, 0).unwrap();
        let window = |id: &str, left: f64, reset: Option<&str>| {
            compute_window_pace(now, id, id, None, 100.0 - left, left, 300, reset.map(String::from), None)
        };
        let of = |windows: Vec<QuotaWindowSummary>, says_so: bool| pool_from_windows("plan".into(), windows, None, None, None, says_so);
        let (hours, week) = ("2026-12-24T03:00:00Z", "2026-12-30T00:00:00Z");
        let after = Utc.with_ymd_and_hms(2026, 12, 24, 9, 0, 0).unwrap();

        let plan = of(vec![window("5h", 0.0, Some(hours)), window("week", 40.0, Some(week))], false);
        assert_eq!((plan.status.as_str(), plan.is_used_up(now), plan.is_used_up(after)), ("exhausted", true, false));
        let only = of(vec![window("5h", 0.0, Some(hours))], false);
        assert_eq!((only.is_used_up(now), only.is_used_up(after), only.left_now(after)), (true, false, None));

        let both = of(vec![window("5h", 0.0, Some(hours)), window("week", 0.0, Some(week))], false);
        assert!(both.is_used_up(after), "the week is still used up");
        let silent = of(vec![window("5h", 0.0, None)], false);
        assert!(silent.is_used_up(after), "nobody knows when it is back");
        let told = of(vec![window("5h", 60.0, Some(hours)), window("week", 60.0, Some(week))], true);
        assert!(told.is_used_up(after), "the program says so for another reason");
    }

    #[test]
    fn exhausted_window_reports_full_reset_shortfall() {
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).unwrap();
        let reset = "2026-12-20T05:00:00Z".to_string();
        let w = compute_window_pace(now, "gemini-5h", "5-hour", None, 100.0, 0.0, 300, Some(reset), None);
        assert_eq!(w.pace_state, "exhausted");
        assert_eq!(w.projected_depletion_secs, Some(0));
        assert_eq!(w.shortfall_secs, Some(18_000));
    }

    #[test]
    fn a_server_for_several_accounts_names_each_and_counts_as_the_best_one() {
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 7, 10, 0).unwrap();
        let sample = json!({
            "pools": {
                "claude": {
                    "providerInstanceId": "team-hub",
                    "totalAccounts": 3,
                    "healthyAccounts": 1,
                    "bestLeftPercent": 17.0,
                    "avgLeftPercent": 5.7
                }
            },
            "accounts": [
                { "provider": "claude", "hub": "team-hub", "email": "off@example.com", "enabled": false, "leftPercent": null, "windows": [] },
                { "provider": "claude", "hub": "team-hub", "enabled": true, "leftPercent": null, "windows": [] },
                {
                    "provider": "claude",
                    "hub": "team-hub",
                    "email": "most@example.com",
                    "enabled": true,
                    "leftPercent": 17.0,
                    "windows": [
                        { "id": "seven_day", "model": null, "usedPercent": 83, "leftPercent": 17.0, "durationMinutes": 10080, "resetsAt": "2026-12-26T04:00:00Z", "resetsAtPacific": "Dec 25, 8:00 PM PST" },
                        { "id": "seven_day", "model": "Fable", "usedPercent": 85, "leftPercent": 15.0, "durationMinutes": 10080, "resetsAt": "2026-12-26T04:00:00Z", "resetsAtPacific": "Dec 25, 8:00 PM PST" }
                    ]
                },
                {
                    "provider": "claude",
                    "hub": "team-hub",
                    "email": "soon@example.com",
                    "enabled": true,
                    "leftPercent": 0.0,
                    "windows": [
                        { "id": "seven_day", "model": null, "usedPercent": 100, "leftPercent": 0.0, "durationMinutes": 10080, "resetsAt": "2026-12-20T13:00:00Z", "resetsAtPacific": "Dec 20, 5:00 AM PST" }
                    ]
                }
            ],
            "directProviders": {
                "antigravity": {
                    "status": "available",
                    "windows": [
                        { "id": "gemini-5h", "usedPercent": 34, "leftPercent": 66.0, "resetsAt": "2026-12-20T07:52:43Z", "resetsAtPacific": "Dec 19, 11:52 PM PST" },
                        { "id": "gemini-weekly", "usedPercent": 13, "leftPercent": 87.0, "resetsAt": "2026-12-26T21:51:20Z", "resetsAtPacific": "Dec 26, 1:51 PM PST" }
                    ]
                }
            }
        });
        let pools = parse_account_pools(&sample, now);
        let claude = pools.iter().find(|p| p.pool == "team-hub").unwrap();
        let shared: Vec<_> = claude.subscriptions.iter().map(|of| (of.name.as_str(), of.on, of.left_percent, of.windows.len())).collect();
        let expected = [
            ("most@example.com", true, Some(17.0), 2),
            ("soon@example.com", true, Some(0.0), 1),
            ("Subscription 2", true, None, 0),
            ("off@example.com", false, None, 0),
        ];
        assert_eq!(shared, expected);
        assert_eq!((claude.healthy_accounts, claude.total_accounts), (Some(1), Some(3)));
        assert_eq!(claude.left_percent, Some(17.0));
        assert_eq!(claude.avg_left_percent, Some(5.7));
        assert_eq!(claude.windows.len(), 2);
        assert_eq!(claude.pace_state, "critical");

        let ag = pools.iter().find(|p| p.pool == "antigravity").unwrap();
        assert_eq!(ag.left_percent, Some(87.0));
        assert_eq!(ag.weekly_window.as_ref().unwrap().id, "gemini-weekly");
        assert_eq!(ag.windows.len(), 2);
    }

    #[test]
    fn parses_trustedrouter_openrouter_and_deepseek_balances() {
        let mut tr = ProviderBalance {
            provider_id: "fleet-trustedrouter".into(),
            display_name: "TrustedRouter".into(),
            currency: "USD".into(),
            available: None,
            total_credits: None,
            total_usage: None,
            usage_daily: None,
            usage_weekly: None,
            limit: None,
            limit_remaining: None,
            is_free_tier: None,
            remaining_percent: None,
            status: "unknown".into(),
            source: "trustedrouter".into(),
            observed_at: String::new(),
            error: None,
            spending: None,
        };
        apply_credits_json(&mut tr, &json!({"data":{"total_credits":25.3,"total_usage":12.90805,"available":12.39195}}));
        apply_key_json(&mut tr, &json!({"data":{"usage_daily":1.264316,"usage_weekly":12.90805,"limit":null,"limit_remaining":null}}));
        finalize_balance(&mut tr);
        assert!((tr.available.unwrap() - 12.39195).abs() < 1e-4);
        assert!((tr.usage_daily.unwrap() - 1.264316).abs() < 1e-4);
        assert_eq!(tr.status, "healthy");

        let mut or = tr.clone();
        or.available = None;
        or.total_credits = None;
        or.total_usage = None;
        or.usage_daily = None;
        or.usage_weekly = None;
        or.source = "openrouter".into();
        apply_key_json(&mut or, &json!({"data":{"limit":10.0,"limit_remaining":1.5,"usage_daily":0.8,"is_free_tier":false}}));
        finalize_balance(&mut or);
        assert_eq!(or.available, Some(1.5));
        assert_eq!(or.remaining_percent, Some(15.0));
        assert_eq!(or.status, "critical");

        let mut ds = or.clone();
        ds.available = None;
        ds.limit = None;
        ds.limit_remaining = None;
        ds.source = "deepseek".into();
        apply_credits_json(&mut ds, &json!({"is_available":true,"balance_infos":[{"currency":"USD","total_balance":"4.20"}]}));
        finalize_balance(&mut ds);
        assert_eq!(ds.available, Some(4.2));
        assert_eq!(ds.status, "low");
    }

    #[test]
    fn parses_native_antigravity_cli_usage_json() {
        let now = DateTime::parse_from_rfc3339("2026-12-21T00:46:00Z").unwrap().with_timezone(&Utc);
        let sample = json!({
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "window": "weekly",
                                    "remaining_fraction": 0.692775,
                                    "reset_time": "2026-12-26T21:51:20Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "window": "5h",
                                    "remaining_fraction": 0.698314,
                                    "reset_time": "2026-12-21T01:06:01Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {
                                    "id": "3p-weekly",
                                    "window": "weekly",
                                    "remaining_fraction": 0.50,
                                    "reset_time": "2026-12-26T00:44:00Z"
                                }
                            ]
                        }
                    ]
                }
            }
        });
        let pool = parse_antigravity_cli_usage_json(&sample, now).expect("antigravity pool");
        assert_eq!(pool.pool, "antigravity");
        assert_eq!(pool.left_percent, Some(69.3));
        assert_eq!(pool.weekly_window.as_ref().unwrap().id, "gemini-weekly");
        assert!(pool.reset_pacific.as_deref().unwrap_or("").contains("PST"));
        assert_eq!(pool.windows.len(), 3);
        let p3 = pool.windows.iter().find(|w| w.id == "3p-weekly").unwrap();
        assert_eq!(p3.left_percent, 50.0);
        assert_eq!(p3.model.as_deref(), Some("Claude/GPT"));
    }

    #[test]
    fn what_is_not_reported_is_unknown() {
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 7, 10, 0).unwrap();
        let pools = parse_account_pools(
            &json!({ "accounts": [
                { "hub": "a", "windows": [{ "id": "weekly", "resetsAt": "2026-12-26T04:00:00Z" }] },
                { "hub": "b", "leftPercent": 40.0, "windows": [{ "id": "weekly", "usedPercent": 60 }] },
                { "hub": "b" },
            ] }),
            now,
        );
        // An empty window is not a full one, and a silent account does not halve the average.
        assert_eq!(pools.len(), 1);
        assert_eq!((pools[0].left_percent, pools[0].avg_left_percent), (Some(40.0), Some(40.0)));
        // No reset time, so no forecast either.
        assert_eq!((pools[0].pace_state.as_str(), pools[0].projected_depletion_secs), ("healthy", None));
    }

    #[test]
    fn a_key_only_goes_to_the_service_it_belongs_to() {
        let mut provider: ProviderInstanceConfig = serde_json::from_value(json!({
            "id": "my-openrouter-proxy", "display_name": "Proxy", "driver": "open_ai_compat", "enabled": true, "is_open_weight": false,
            "provider_tier": "open_router", "base_url": "https://proxy.example.com/openrouter.ai/v1", "default_model": "m", "allowed_models": []
        }))
        .unwrap();
        assert_eq!(balance_source(&provider), "compat");
        provider.base_url = Some("https://openrouter.ai.example.com/v1".into());
        assert_eq!(balance_source(&provider), "compat");
        provider.base_url = Some("https://openrouter.ai/api/v1".into());
        assert_eq!(balance_source(&provider), "openrouter");
        provider.base_url = Some("https://api.deepseek.com".into());
        assert_eq!(balance_source(&provider), "deepseek");
        for (address, host) in [
            ("https://api.moonshot.ai/v1", Some("api.moonshot.ai")),
            ("https://api.moonshot.cn/v1", Some("api.moonshot.cn")),
            ("http://api.moonshot.ai/v1", None),
            ("https://api.moonshot.ai.example.com/v1", None),
            ("https://api.kimi.ai/coding/v1", None),
        ] {
            provider.base_url = Some(address.into());
            assert_eq!((kimi_host(&provider), balance_source(&provider) == "kimi"), (host, host.is_some()), "{address}");
        }
        for (address, source) in [("https://api.mistral.ai/v1", "mistral"), ("https://api.mistral.ai.example.com/v1", "compat")] {
            provider.base_url = Some(address.into());
            assert_eq!(balance_source(&provider), source, "{address}");
        }
    }

    #[test]
    fn a_balance_keeps_its_currency() {
        let mut balance = ProviderBalance {
            provider_id: "d".into(),
            display_name: "D".into(),
            currency: "USD".into(),
            available: None,
            total_credits: None,
            total_usage: None,
            usage_daily: None,
            usage_weekly: None,
            limit: None,
            limit_remaining: None,
            is_free_tier: None,
            remaining_percent: None,
            status: String::new(),
            source: "deepseek".into(),
            observed_at: String::new(),
            error: None,
            spending: None,
        };
        apply_credits_json(&mut balance, &json!({ "balance_infos": [{ "currency": "CNY", "total_balance": "110.00" }] }));
        assert_eq!((balance.currency.as_str(), balance.available), ("CNY", Some(110.0)));

        // Kimi's answer names no currency, and can be below zero.
        balance.available = None;
        let kimi = json!({ "code": 0, "data": { "available_balance": -0.5, "voucher_balance": 0, "cash_balance": -0.5 }, "scode": "0x0", "status": true });
        apply_credits_json(&mut balance, &kimi);
        finalize_balance(&mut balance);
        assert_eq!((balance.currency.as_str(), balance.available, balance.status.as_str()), ("CNY", Some(-0.5), "exhausted"));
        balance.available = None;
        apply_credits_json(&mut balance, &json!({ "code": 0, "data": { "balance": "plenty" }, "status": true }));
        finalize_balance(&mut balance);
        assert_eq!((balance.available, balance.status.as_str()), (None, "unknown"));

        let spent = |usage: Value, limit: Value, reached: bool| json!({ "limits": { "currency": "EUR", "completion": { "usage": usage, "usage_limit": limit, "monthly_limit_reached": reached, "no_monthly_limit": limit.is_null() } } });
        let mut read = |said: Value| {
            (balance.available, balance.limit, balance.limit_remaining, balance.total_usage) = (None, None, None, None);
            let understood = apply_spending(&mut balance, &said).is_some();
            finalize_balance(&mut balance);
            (understood, balance.total_usage, balance.limit, balance.available, balance.status.clone())
        };
        assert_eq!(read(spent(json!(12.5), json!(50), false)), (true, Some(12.5), Some(50.0), Some(37.5), "healthy".into()));
        assert_eq!(read(spent(json!(49.0), json!(50), true)), (true, Some(49.0), Some(50.0), Some(0.0), "exhausted".into()));
        assert_eq!(
            read(spent(json!(12.5), json!(null), false)),
            (true, Some(12.5), None, None, "unknown".into()),
            "no limit is not a full one"
        );
        assert_eq!(read(spent(json!("much"), json!(50), false)), (false, None, None, None, "unknown".into()));
        assert_eq!(read(json!({ "completion": 5 })), (false, None, None, None, "unknown".into()));
        assert_eq!(balance.currency, "EUR");

        let no_limit = |said: Value| {
            let mut out = balance.clone();
            apply_spending(&mut out, &said).unwrap();
            out.spending.unwrap().no_limit
        };
        assert!(no_limit(spent(json!(1), json!(null), false)));
        assert!(!no_limit(json!({ "limits": { "currency": "EUR", "completion": { "usage": 1 } } })), "unknown isn't none");
    }

    fn mistral() -> ProviderBalance {
        let empty = json!({ "provider_id": "m", "display_name": "Mistral", "currency": "USD", "status": "unknown", "source": "mistral", "observed_at": "" });
        serde_json::from_value(empty).unwrap()
    }

    #[test]
    fn an_ordinary_key_of_mistral_knows_the_limits_that_hold_it() {
        let limit = |product: &str, products: Value, (used, amount): (f64, u64), more: Value| {
            let mut limit = json!({ "product": product, "products": products, "used": used, "amount": amount, "currency": "EUR",
                "period": "month", "period_count": 1, "anchor": "calendar", "resets_at": "2027-01-01T00:00:00Z", "reached": used >= amount as f64 });
            limit.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            limit
        };
        let said = |owner: Value, key: Value, blocked: Value| json!({ "user": { "exempt": false, "limits": owner }, "api_keys": [{ "api_key_id": "x", "limits": key }], "blocked": { "api": blocked, "vibe": null } });
        let read = |said: Value| {
            let mut out = mistral();
            apply_own_limits(&mut out, &said).map(|()| {
                finalize_balance(&mut out);
                out
            })
        };
        let month = limit("all", json!(["api", "vibe_and_studio"]), (42.17, 100), json!({}));
        let day = limit("api", json!(["api"]), (4.5, 5), json!({ "period": "day" }));
        let vibe = limit("vibe_code", json!(["vibe_code"]), (9.0, 9), json!({}));
        // Not the one with the most spent, but the one that ends first. What is only for Vibe doesn't count.
        let out = read(said(json!([month, vibe]), json!([day]), json!(null))).unwrap();
        let spending = out.spending.unwrap();
        assert_eq!((spending.amount, spending.limit, spending.currency.as_str()), (4.5, Some(5.0), "EUR"));
        assert_eq!((spending.when.as_str(), spending.held.as_deref(), out.available), ("today", Some("this key"), Some(0.5)));

        // Of two that are reached, the later one. One that never resets is the last.
        let fixed = limit("api", json!(["api"]), (7.0, 7), json!({ "period": "none", "resets_at": null }));
        let spent_day = limit("api", json!(["api"]), (6.0, 5), json!({ "period": "day", "resets_at": "2026-12-29T00:00:00Z" }));
        let out = read(said(json!([month, fixed]), json!([spent_day]), json!(null))).unwrap();
        assert_eq!((out.spending.unwrap().when.as_str(), out.status.as_str()), ("in all", "exhausted"));

        // Without a limit there is nothing to say, unless others are stopped too.
        let none = read(said(json!([]), json!([]), json!(null))).unwrap();
        assert_eq!((none.spending, none.available, none.error), (None, None, None));
        let blocked = json!({ "reason": "spend_limit_org", "message": "somebody's own words", "limit": null });
        let stopped = read(said(json!([month]), json!([]), blocked)).unwrap();
        assert_eq!(stopped.status, "exhausted");
        assert_eq!(stopped.error.as_deref(), Some("Mistral refuses this key now: the spending limit of its organization is used up."));

        // The key of a service has no owner.
        let service = json!({ "user": null, "api_keys": [], "blocked": { "api": null } });
        assert!(read(service).unwrap().spending.is_none());
        let strange = limit("api", json!(["api"]), (1.0, 5), json!({ "period": "moon" }));
        for unclear in [json!({}), json!({ "user": null, "api_keys": [] }), said(json!([strange]), json!([]), json!(null))] {
            assert!(read(unclear).is_none());
        }
    }

    #[test]
    fn a_silent_mistral_keeps_its_last_figure_with_its_age() {
        let mut last = LastGood::new();
        let cap = || Ok(json!({ "limits": { "currency": "EUR", "completion": { "usage": 41.2, "usage_limit": 150 } } }));
        let silent = || Err(makers::Refusal::Other("It could not be reached".into()));
        let mut ask = |said, at: &str, is_admin: bool| {
            let out = ProviderBalance { observed_at: at.into(), ..mistral() };
            spending_or_last(&mut last, out, is_admin, if is_admin { "admin" } else { "key" }, said, at.parse().unwrap())
        };
        assert!(ask(silent(), "2026-12-30T09:00:00Z", true).spending.is_none(), "there is none before");
        let good = ask(cap(), "2026-12-30T10:00:00Z", true);
        let kept = ask(silent(), "2026-12-30T20:00:00Z", true);
        assert_eq!((&kept.spending, kept.available), (&good.spending, Some(150.0 - 41.2)));
        assert_eq!((kept.observed_at.as_str(), kept.error.as_deref()), ("2026-12-30T10:00:00Z", Some("It could not be reached.")));
        assert!(ask(silent(), "2026-12-31T10:00:00Z", true).spending.is_none(), "a day later it is unknown");
        ask(cap(), "2026-12-31T23:50:00Z", true);
        assert!(ask(silent(), "2027-01-01T00:10:00Z", true).spending.is_none(), "another month has another figure");
        // Whoever set up no admin key isn't told that it failed.
        assert_eq!(ask(silent(), "2027-01-01T00:20:00Z", false).error, None);
    }

    #[test]
    fn a_plan_that_does_not_answer_keeps_its_last_reading_with_its_age() {
        let (then, now) = (Utc.with_ymd_and_hms(2026, 12, 28, 10, 0, 0).unwrap(), Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap());
        let week = compute_window_pace(then, "weekly", "Weekly", None, 20.0, 80.0, 10_080, Some("2026-12-31T00:00:00Z".into()), None);
        let read =
            PoolQuota { observed_at: Some(then.to_rfc3339()), ..pool_from_windows("kimi".into(), vec![week], None, None, None, false) };
        let failed =
            PoolQuota { pool: "kimi".into(), status: "error".into(), error: Some("It could not be reached.".into()), ..Default::default() };
        let mut last = LastGood::new();
        fill_in_pools(&mut last, &mut vec![read], None, then);
        let mut pools = vec![failed];
        fill_in_pools(&mut last, &mut pools, None, now);
        assert_eq!((pools[0].status.as_str(), pools[0].left_percent), ("stale", Some(80.0)));
        assert_eq!((pools[0].observed_at.clone(), pools[0].error.as_deref()), (Some(then.to_rfc3339()), Some("It could not be reached.")));
    }

    #[test]
    fn one_empty_reading_does_not_blank_a_good_one() {
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        let mut last = LastGood::new();
        let left = |pools: &[PoolQuota], name: &str| pools.iter().find(|pool| pool.pool == name).and_then(|pool| pool.left_percent);
        let read = |last: &mut LastGood<PoolQuota>, reading: Value, now| {
            let mut pools = parse_account_pools(&reading, now);
            fill_in_pools(last, &mut pools, None, now);
            pools
        };
        let good = json!({ "directProviders": {
            "cursor": { "windows": [{ "id": "weekly", "usedPercent": 40.0, "resetsAt": "2026-12-26T00:00:00Z" }] },
            "codex": { "windows": [{ "id": "weekly", "usedPercent": 99.0, "resetsAt": "2026-12-23T12:05:00Z" }] },
        } });
        read(&mut last, good, now);
        let pools = read(&mut last, json!({ "pools": { "cursor": {} } }), now + TimeDelta::minutes(1));
        assert_eq!((pools.len(), left(&pools, "cursor"), left(&pools, "codex")), (2, Some(60.0), Some(1.0)));
        let pools = read(&mut last, json!({}), now + TimeDelta::minutes(6));
        assert_eq!((left(&pools, "cursor"), left(&pools, "codex")), (Some(60.0), None), "Codex has been reset since");
        assert_eq!(
            left(&read(&mut last, json!({}), now + TimeDelta::minutes(20)), "cursor"),
            None,
            "an old reading is not shown as today's"
        );
    }

    #[tokio::test]
    async fn one_lost_answer_does_not_blank_a_balance() {
        let answer = answer(200, "", r#"{ "total_credits": 20, "total_usage": 5 }"#);
        let (url, asked) = server(vec![answer.clone(), answer]).await;
        let mut provider: ProviderInstanceConfig = serde_json::from_value(json!({
            "id": "balance-test", "display_name": "Router", "driver": "open_ai_compat", "enabled": true, "is_open_weight": false,
            "provider_tier": "open_router", "base_url": url, "api_key_ref": "env:PATH", "default_model": "m", "allowed_models": []
        }))
        .unwrap();
        assert_eq!(fetch_provider_balances(&[provider.clone()]).await[0].available, Some(15.0));
        asked.await.unwrap();
        assert_eq!(fetch_provider_balances(&[provider.clone()]).await[0].available, Some(15.0));
        provider.base_url = Some(format!("{url}/other"));
        assert_eq!(fetch_provider_balances(&[provider]).await[0].available, None, "another address is another account");
    }

    fn window(id: &str, used: f64, resets: &str) -> Value {
        json!({ "id": id, "usedPercent": used, "resetsAt": resets })
    }

    #[test]
    fn antigravity_has_four_limits_and_googles_own_week_leads() {
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        let week = "2026-12-27T00:00:00Z";
        // No model is named, and the others' week has more left.
        let windows = [
            window("gemini-weekly", 80.0, week),
            window("3p-weekly", 5.0, week),
            window("gemini-5h", 30.0, week),
            window("3p-5h", 10.0, week),
        ];
        let pools = parse_account_pools(&json!({ "directProviders": { "antigravity": { "windows": windows } } }), now);
        let seen: Vec<(&str, &str)> = pools[0].windows.iter().map(|w| (w.id.as_str(), w.label.as_str())).collect();
        assert_eq!(
            seen,
            [
                ("gemini-weekly", "Weekly (Gemini)"),
                ("3p-weekly", "Weekly (Claude/GPT)"),
                ("gemini-5h", "5-hour (Gemini)"),
                ("3p-5h", "5-hour (Claude/GPT)"),
            ]
        );
        assert_eq!((pools[0].weekly_window.as_ref().unwrap().id.as_str(), pools[0].left_percent), ("gemini-weekly", Some(20.0)));
    }

    #[test]
    fn the_week_of_one_model_has_an_id_of_its_own() {
        let now = Utc::now();
        let windows = [
            json!({ "id": "seven_day", "usedPercent": 10 }),
            json!({ "id": "seven_day", "model": "Fable", "usedPercent": 20 }),
            json!({ "id": "five_hour", "usedPercent": 30 }),
        ];
        let pools = parse_account_pools(&json!({ "accounts": [{ "hub": "team-hub", "windows": windows }] }), now);
        for windows in [&pools[0].windows, &pools[0].subscriptions[0].windows] {
            let seen: Vec<(&str, &str)> = windows.iter().map(|w| (w.id.as_str(), w.label.as_str())).collect();
            assert_eq!(seen, [("seven_day", "Weekly"), ("seven_day_fable", "Weekly (Fable)"), ("five_hour", "5-hour")]);
        }
    }

    #[test]
    fn a_used_up_five_hours_says_when_it_is_back_and_not_the_week() {
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        let windows = [window("muse-weekly", 40.0, "2026-12-28T00:00:00Z"), window("muse-5h", 100.0, "2026-12-23T14:00:00Z")];
        let pools = parse_account_pools(&json!({ "directProviders": { "muse": { "windows": windows } } }), now);
        assert_eq!(pools[0].windows.iter().map(|w| w.label.as_str()).collect::<Vec<_>>(), ["Weekly", "5-hour"]);
        assert_eq!(pools[0].resets_at_utc.as_deref(), Some("2026-12-23T14:00:00Z"));
        assert_eq!((pools[0].status.as_str(), pools[0].left_percent), ("exhausted", Some(60.0)));
    }

    #[test]
    fn a_few_percent_right_after_a_reset_forecast_nothing() {
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        let reset = "2026-12-30T11:50:00Z".to_string();
        let w = compute_window_pace(now, "seven_day", "Weekly", None, 3.0, 97.0, 10_080, Some(reset), None);
        assert_eq!((w.pace_state.as_str(), w.will_deplete_before_reset, w.projected_depletion_secs), ("healthy", false, None));
    }

    #[test]
    fn a_switched_off_account_keeps_why_its_limits_and_when_it_is_back() {
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        let back = "2026-12-28T00:00:00Z";
        let off = json!({ "hub": "codex-team", "email": "off@example.com", "enabled": false, "disabled_reason": "used up", "resetsAt": back,
            "windows": [window("primary", 100.0, back)] });
        let on = json!({ "hub": "codex-team", "email": "on@example.com", "windows": [window("primary", 20.0, back)] });
        let pools = parse_account_pools(&json!({ "accounts": [off, on] }), now);
        let off = &pools[0].subscriptions[1];
        assert_eq!(
            (off.name.as_str(), off.on, off.disabled_reason.as_deref(), off.resets_at.as_deref()),
            ("off@example.com", false, Some("used up"), Some(back))
        );
        assert_eq!((off.windows[0].label.as_str(), off.windows[0].left_percent), ("Weekly", 0.0));
        // It doesn't count.
        assert_eq!((pools[0].healthy_accounts, pools[0].total_accounts, pools[0].left_percent), (Some(1), Some(1), Some(80.0)));
    }

    #[test]
    fn compute_hours_cursor_and_grok_are_read_as_reported() {
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        let pools = parse_account_pools(
            &json!({
                "observedAt": "2026-12-23T11:59:00Z",
                "compute-hours": { "hours_left": 1531.0, "hours_total": 2917.0, "active_count": 58 },
                "cursor": { "status": "available" },
                "directProviders": { "extra-hub": { "windows": [{ "id": "extra-hub", "usedPercent": 25, "durationMinutes": 43200 }] } },
            }),
            now,
        );
        let pool = |name: &str| pools.iter().find(|p| p.pool == name).unwrap();
        let hours = pool("compute-hours").hours.as_ref().unwrap();
        assert_eq!((hours.left, hours.total, hours.active_count), (Some(1531.0), Some(2917.0), Some(58)));
        assert_eq!((pool("compute-hours").healthy_accounts, pool("compute-hours").left_percent.map(f64::round)), (None, Some(52.0)));
        assert_eq!((pool("cursor").status.as_str(), pool("cursor").left_percent), ("not_reported", None));
        assert_eq!(pool("cursor").observed_at.as_deref(), Some("2026-12-23T11:59:00Z"));
        assert_eq!(pool("extra-hub").windows[0].label, "Monthly");

        let windows = [
            json!({ "id": "cursor-plan", "usedPercent": 1 }),
            json!({ "id": "auto", "usedPercent": 2 }),
            json!({ "id": "cursor-api", "usedPercent": 3 }),
        ];
        let pools = parse_account_pools(&json!({ "directProviders": { "cursor": { "windows": windows } } }), now);
        let seen: Vec<(&str, &str)> = pools[0].windows.iter().map(|w| (w.id.as_str(), w.label.as_str())).collect();
        assert_eq!(seen, [("cursor-plan", "Plan"), ("cursor-auto", "Auto"), ("cursor-api", "API")]);
    }

    #[test]
    fn what_the_hub_could_not_read_is_marked_as_old() {
        let now = Utc::now();
        let pools = parse_account_pools(
            &json!({ "hubError": "the hub did not answer", "accounts": [{ "hub": "team-hub", "leftPercent": 40, "windows": [{ "id": "seven_day", "usedPercent": 60 }] }] }),
            now,
        );
        assert_eq!(
            (pools[0].status.as_str(), pools[0].error.as_deref(), pools[0].left_percent),
            ("stale", Some("the hub did not answer"), Some(40.0))
        );
    }

    #[test]
    fn a_full_answer_keeps_the_pools_that_could_not_be_read() {
        let now = Utc.with_ymd_and_hms(2026, 12, 25, 12, 0, 0).unwrap();
        let answer = json!({
            "observedUtc": "2026-12-25T11:59:00Z",
            "hubError": "one server is slow",
            "pools": {
                "codex": { "providerInstanceId": "codex-team", "bestLeftPercent": 61, "healthyAccounts": 1, "totalAccounts": 1 },
                "xai": {
                    "providerInstanceId": "extra-hub", "status": "unavailable", "error": "no accounts",
                    "healthyAccounts": 0, "totalAccounts": 0, "observedAt": "2026-12-25T11:58:00Z"
                }
            },
            "accounts": [
                { "provider": "codex", "hub": "codex-team", "email": "on@example.com", "enabled": true, "leftPercent": 61,
                  "windows": [{ "id": "primary", "usedPercent": 39, "durationMinutes": 10080, "resetsAt": "2026-12-28T12:00:00Z" }] },
                { "provider": "codex", "hub": "codex-team", "email": "off@example.com", "enabled": false, "disabledReason": "used up",
                  "resetsAt": "2026-12-27T12:00:00Z", "windows": [] }
            ],
            "directProviders": {
                "cursor": { "status": "available", "windows": [
                    { "id": "cursor-plan", "usedPercent": 7, "resetsAt": "2027-01-14T12:00:00Z" },
                    { "id": "cursor-auto", "usedPercent": 29, "resetsAt": "2027-01-14T12:00:00Z" }
                ] },
                "grok": { "status": "expired", "stale": true, "windows": [{ "id": "grok", "usedPercent": 12, "resetsAt": "2026-12-30T12:00:00Z" }] },
                "muse": { "windows": [], "error": "the login has no plan" }
            },
            "compute-hours": { "remainingHours": 1531.4, "includedHours": 2917, "activeHosts": 58, "periodEnd": "2027-01-03T00:00:00Z" }
        });
        let mut pools = parse_account_pools(&answer, now);
        let pool = |name: &str| pools.iter().find(|pool| pool.pool == name).unwrap();

        let hours = pool("compute-hours").hours.as_ref().unwrap();
        assert_eq!((hours.left, hours.total, hours.active_count), (Some(1531.4), Some(2917.0), Some(58)));
        assert_eq!(pool("compute-hours").observed_at.as_deref(), Some("2026-12-25T11:59:00Z"));

        let empty = pool("extra-hub");
        assert_eq!((empty.status.as_str(), empty.error.as_deref(), empty.total_accounts), ("error", Some("no accounts"), Some(0)));
        assert_eq!(empty.observed_at.as_deref(), Some("2026-12-25T11:58:00Z"), "its own time, not that of the whole answer");

        let labels: Vec<_> = pool("cursor").windows.iter().map(|window| (window.id.as_str(), window.label.as_str())).collect();
        assert_eq!(labels, [("cursor-plan", "Plan"), ("cursor-auto", "Auto")]);
        assert_eq!((pool("grok").status.as_str(), pool("grok").left_percent), ("signed_out", Some(88.0)));
        assert_eq!((pool("muse").status.as_str(), pool("muse").error.as_deref()), ("error", Some("the login has no plan")));

        let codex = pool("codex-team");
        assert_eq!((codex.status.as_str(), codex.left_percent, codex.total_accounts), ("stale", Some(61.0), Some(1)));
        let off = &codex.subscriptions[1];
        assert_eq!(
            (off.on, off.disabled_reason.as_deref(), off.resets_at.as_deref()),
            (false, Some("used up"), Some("2026-12-27T12:00:00Z"))
        );

        // What Muse itself says counts for more than that error, but not for more than figures.
        let native = |name: &str| PoolQuota { pool: name.into(), left_percent: Some(5.0), ..Default::default() };
        add_native(&mut pools, native("muse"));
        add_native(&mut pools, native("cursor"));
        let left = |name: &str| pools.iter().filter(|pool| pool.pool == name).map(|pool| pool.left_percent).collect::<Vec<_>>();
        assert_eq!((left("muse"), left("cursor")), (vec![Some(5.0)], vec![Some(93.0)]));
    }

    #[test]
    fn old_figures_are_marked_as_old_and_a_sign_in_that_ended_says_so() {
        let now = Utc.with_ymd_and_hms(2026, 12, 25, 12, 0, 0).unwrap();
        let read = |said: Value| parse_account_pools(&json!({ "directProviders": { "grok": said } }), now);
        let windows = json!([{ "id": "grok", "usedPercent": 12, "resetsAt": "2026-12-30T12:00:00Z" }]);
        assert_eq!(read(json!({ "stale": true, "windows": windows }))[0].status, "stale");
        assert_ne!(read(json!({ "stale": false, "windows": windows }))[0].status, "stale");

        let mut last = LastGood::new();
        fill_in_pools(&mut last, &mut read(json!({ "windows": windows })), None, now);
        let mut pools = read(json!({ "status": "expired", "error": "sign in again" }));
        fill_in_pools(&mut last, &mut pools, None, now);
        assert_eq!((pools[0].status.as_str(), pools[0].left_percent), ("signed_out", Some(88.0)));
    }

    #[tokio::test]
    async fn without_a_usage_command_no_program_runs() {
        let home = Path::new("/home/someone");
        for nothing in [None, Some(""), Some("  ")] {
            let program = account_program(nothing, Some(home), true);
            assert_eq!(program, None);
            assert!(run_account_program(program, Duration::from_secs(5)).await.is_none());
        }
        // So nothing failed either, and there is nothing to say about accounts.
        let mut pools = parse_account_pools(&json!({}), Utc::now());
        fill_in_pools(&mut LastGood::new(), &mut pools, None, Utc::now());
        assert!(pools.is_empty());
    }

    #[test]
    fn a_usage_command_is_a_program_and_its_arguments() {
        let read = |command: &str, fresh: bool| {
            let (program, args) = account_program(Some(command), Some(Path::new("/home/someone")), fresh).unwrap();
            (program, args.join(" "))
        };
        assert_eq!(read("~/bin/fake-usage-cli  --json", false), ("/home/someone/bin/fake-usage-cli".into(), "--json".into()));
        assert_eq!(read("fake-usage-cli --json", true), ("fake-usage-cli".into(), "--json --refresh".into()));
        assert_eq!(read("fake-usage-cli --refresh", true).1, "--refresh", "once is enough");
    }

    #[test]
    fn rented_hours_can_have_any_name() {
        let hours = |answer: Value| -> Vec<(String, Option<f64>)> {
            let pools = parse_account_pools(&answer, Utc::now());
            pools.into_iter().map(|pool| (pool.pool, pool.hours.and_then(|hours| hours.left))).collect()
        };
        assert_eq!(hours(json!({ "my-cloud": { "hoursLeft": 3 } })), [("my-cloud".into(), Some(3.0))]);
        assert_eq!(hours(json!({ "hours": { "hours_left": 4 } })), [("hours".into(), Some(4.0))]);
        let two = json!({ "hours": { "east": { "remainingHours": 5 }, "west": { "remainingHours": 6 } } });
        assert_eq!(hours(two), [("east".into(), Some(5.0)), ("west".into(), Some(6.0))]);
        assert_eq!(hours(json!({ "codexGate": { "remainingHours": 7 }, "about": { "version": 2 }, "note": "hoursLeft" })), []);
    }

    #[tokio::test]
    async fn a_program_that_fails_or_hangs_leaves_the_last_figures_marked_as_old() {
        let folder = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-usage-program")));
        std::fs::create_dir_all(&*folder).unwrap();
        let script = |name: &str, body: &str| Some((crate::stand_in::stand_in(&folder.join(name), body), vec![]));
        let limit = Duration::from_secs(5);
        let missing = run_account_program(Some((folder.join("none"), vec![])), limit).await.unwrap().failure.unwrap();
        assert!(missing.contains("could not start"), "{missing}");
        let failed = run_account_program(script("fails", "exit 3"), limit).await.unwrap().failure.unwrap();
        assert!(failed.contains("failed"), "{failed}");
        let with_stderr = run_account_program(
            script(
                "stderr",
                "echo 'Traceback (most recent call last):' >&2\necho 'URLError: host down for ghp_abcdefghijklmnopqrstuvwxyz0123456789' >&2\nexit 1",
            ),
            limit,
        )
        .await
        .unwrap();
        assert!(with_stderr.json.is_none());
        let stderr_msg = with_stderr.failure.unwrap();
        assert!(stderr_msg.contains("URLError: host down") && !stderr_msg.contains("ghp_"), "{stderr_msg}");
        let partial = run_account_program(
            script(
                "partial",
                r#"printf '%s\n' '{"hubError":"hub usage unreachable: timed out","hubStale":true,"directProviders":{"cursor":{"windows":[{"id":"cursor-plan","usedPercent":25,"resetsAt":"2026-12-28T00:00:00Z"}]}}}'
exit 1"#,
            ),
            limit,
        )
        .await
        .unwrap();
        assert_eq!(partial.failure.as_deref(), Some("hub usage unreachable: timed out"));
        let partial_pools = parse_account_pools(partial.json.as_ref().unwrap(), Utc.with_ymd_and_hms(2026, 12, 27, 8, 40, 0).unwrap());
        let partial_cursor = partial_pools.iter().find(|p| p.pool == "cursor").unwrap();
        assert_eq!((partial_cursor.status.as_str(), partial_cursor.left_percent), ("healthy", Some(75.0)));
        let garbled = run_account_program(script("garbles", "echo busy"), limit).await.unwrap().failure.unwrap();
        assert!(garbled.contains("isn't JSON"), "{garbled}");
        let slow = run_account_program(script("hangs", "exec sleep 30"), Duration::from_millis(200)).await.unwrap().failure.unwrap();
        assert!(slow.contains("did not answer"), "{slow}");

        let now = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        let good = json!({ "directProviders": {
            "cursor": { "windows": [window("cursor-plan", 40.0, "2026-12-28T00:00:00Z")] },
            "codex": { "windows": [window("primary", 99.0, "2026-12-23T13:00:00Z")] },
        } });
        let mut last = LastGood::new();
        let mut pools = parse_account_pools(&good, now);
        fill_in_pools(&mut last, &mut pools, None, now);
        let mut after = |minutes: i64| {
            let mut pools = Vec::new();
            fill_in_pools(&mut last, &mut pools, Some(&failed), now + TimeDelta::minutes(minutes));
            pools
        };
        // Long after the quarter of an hour that an empty answer is bridged.
        let kept = after(30);
        let cursor = kept.iter().find(|p| p.pool == "cursor").unwrap();
        assert_eq!((cursor.status.as_str(), cursor.left_percent, cursor.error.as_deref()), ("stale", Some(60.0), Some(failed.as_str())));
        assert_eq!(cursor.observed_at, None, "it says when it was read, not when it was asked again");
        let codex = after(90).into_iter().find(|p| p.pool == "codex").unwrap();
        assert_eq!((codex.status.as_str(), codex.left_percent), ("error", None), "reset since, so only the failure is known");
        assert!(after(25 * 60).is_empty());
    }

    #[test]
    fn parses_fresh_window_note_and_account_usage_error_and_stale() {
        let now = Utc.with_ymd_and_hms(2026, 12, 25, 18, 0, 0).unwrap();
        let val = json!({
            "accounts": [
                {
                    "provider": "claude",
                    "hub": "team-hub",
                    "email": "cached@example.com",
                    "enabled": true,
                    "stale": true,
                    "usageError": "rate_limited",
                    "windows": [window("seven_day", 30.0, "2026-12-30T00:00:00Z")]
                },
                {
                    "provider": "claude",
                    "hub": "team-hub",
                    "email": "blocked@example.com",
                    "enabled": true,
                    "error": "rate_limited",
                    "windows": []
                }
            ],
            "directProviders": {
                "muse": { "status": "available", "windows": [], "note": "Fresh window — no use yet" }
            }
        });
        let pools = parse_account_pools(&val, now);
        let hub = pools.iter().find(|p| p.pool == "team-hub").unwrap();
        let cached = hub.subscriptions.iter().find(|s| s.name == "cached@example.com").unwrap();
        assert_eq!((cached.stale, cached.error.as_deref()), (true, Some("rate_limited")));
        let blocked = hub.subscriptions.iter().find(|s| s.name == "blocked@example.com").unwrap();
        assert_eq!((blocked.stale, blocked.error.as_deref()), (false, Some("rate_limited")));
        let muse = pools.iter().find(|p| p.pool == "muse").unwrap();
        assert_eq!(
            (muse.status.as_str(), muse.note.as_deref(), muse.error.as_deref()),
            ("healthy", Some("Fresh window — no use yet"), None)
        );
    }

    #[test]
    fn stale_program_readings_do_not_renew_ttl_and_drop_figures_after_reset() {
        let t0 = Utc.with_ymd_and_hms(2026, 12, 23, 12, 0, 0).unwrap();
        let live = json!({
            "observedUtc": "2026-12-23T12:00:00Z",
            "accounts": [
                { "provider": "claude", "hub": "claude-hub", "email": "a@example.com", "enabled": true, "windows": [window("seven_day", 30.0, "2026-12-28T00:00:00Z")] },
                { "provider": "codex", "hub": "codex-hub2", "email": "b@example.com", "enabled": true, "windows": [window("primary", 95.0, "2026-12-23T14:00:00Z")] }
            ]
        });
        let stale_json = json!({
            "observedUtc": "2026-12-23T12:00:00Z",
            "hubError": "hub usage unreachable: timed out",
            "hubStale": true,
            "accounts": [
                { "provider": "claude", "hub": "claude-hub", "email": "a@example.com", "enabled": true, "windows": [window("seven_day", 30.0, "2026-12-28T00:00:00Z")] },
                { "provider": "codex", "hub": "codex-hub2", "email": "b@example.com", "enabled": true, "windows": [window("primary", 95.0, "2026-12-23T14:00:00Z")] }
            ],
            "directProviders": {
                "cursor": { "windows": [window("cursor-plan", 20.0, "2026-12-28T00:00:00Z")] }
            }
        });
        let mut last = LastGood::new();
        let mut initial = parse_account_pools(&live, t0);
        fill_in_pools(&mut last, &mut initial, None, t0);

        // Repeated stale reads across 23 hours must not renew the 24h window, and a pool past its reset becomes unknown.
        for hours in [3, 12, 23] {
            let now = t0 + TimeDelta::hours(hours);
            let mut pools = parse_account_pools(&stale_json, now);
            fill_in_pools(&mut last, &mut pools, Some("hub usage unreachable: timed out"), now);
            let claude = pools.iter().find(|p| p.pool == "claude-hub").unwrap();
            assert_eq!((claude.status.as_str(), claude.left_percent), ("stale", Some(70.0)), "at +{hours}h");
            let codex = pools.iter().find(|p| p.pool == "codex-hub2").unwrap();
            assert_eq!(
                (codex.status.as_str(), codex.left_percent, codex.windows.is_empty()),
                ("error", None, true),
                "reset at +2h must clear stale figures at +{hours}h"
            );
            assert_eq!(codex.error.as_deref(), Some("hub usage unreachable: timed out"));
            let cursor = pools.iter().find(|p| p.pool == "cursor").unwrap();
            assert_eq!((cursor.status.as_str(), cursor.left_percent), ("healthy", Some(80.0)));
        }

        // At +25h, even after repeated stale reads, the stale hub readings expire while live cursor remains.
        let expired_now = t0 + TimeDelta::hours(25);
        let mut pools = parse_account_pools(&stale_json, expired_now);
        fill_in_pools(&mut last, &mut pools, Some("hub usage unreachable: timed out"), expired_now);
        assert!(pools.iter().all(|p| p.pool != "claude-hub" && p.pool != "codex-hub2"), "{pools:?}");
        assert!(pools.iter().any(|p| p.pool == "cursor" && p.status == "healthy"));

        // Without prior in-memory cache (e.g. after daemon restart), observedUtc still bounds TTL and clears past-reset pools.
        let mut fresh_last = LastGood::new();
        let mut after_reset = parse_account_pools(&stale_json, t0 + TimeDelta::hours(3));
        fill_in_pools(&mut fresh_last, &mut after_reset, Some("hub usage unreachable: timed out"), t0 + TimeDelta::hours(3));
        let codex = after_reset.iter().find(|p| p.pool == "codex-hub2").unwrap();
        assert_eq!((codex.status.as_str(), codex.left_percent), ("error", None));
        let mut after_day = parse_account_pools(&stale_json, t0 + TimeDelta::hours(25));
        fill_in_pools(&mut fresh_last, &mut after_day, Some("hub usage unreachable: timed out"), t0 + TimeDelta::hours(25));
        assert!(after_day.iter().all(|p| p.pool != "claude-hub" && p.pool != "codex-hub2"), "{after_day:?}");
    }
}
