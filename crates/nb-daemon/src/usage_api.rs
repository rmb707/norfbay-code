//! `/api/usage/*`: what agents used, what it cost, the user's limits and prices, and how long the plans last.
use crate::orchestrator::AppState;
use anyhow::{Context, Result};
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveTime, Utc};
use nb_core::makers::{Service, service_at};
use nb_core::prices::{self, Price, PriceFrom, price_book};
use nb_core::usage_log::{SpendingLimits, UsageLine, Which, today};
use nb_core::{ProviderInstanceConfig, Store, edit_user_settings, load_user_settings, save_user_settings};
use nb_providers::cli_bridges::server_address;
use nb_providers::usage::{ACCOUNT_PROGRAM, LocalNodeHealth, Spending, fetch_status};
use nb_providers::{ClusterAndSubStatus, PoolQuota, ProviderBalance, QuotaWindowSummary, fetch_provider_balances};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// Makers change prices every few months, and bring new models every few weeks.
const PRICES_LAST_DAYS: i64 = 3;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/usage", get(report))
        .route("/api/usage/export", get(export))
        .route("/api/usage/plans", get(plans))
        .route("/api/usage/headroom", get(crate::quota_router::headroom_handler))
        .route("/api/usage/limits", put(set_limits))
        .route("/api/usage/prices", get(price_table).put(set_price))
        .route("/api/usage/prices/refresh", post(refresh))
}

struct ApiError(StatusCode, anyhow::Error);

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": format!("{:#}", self.1) }))).into_response()
    }
}

fn wrong(error: anyhow::Error) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, error)
}

#[derive(Debug, Default, Deserialize)]
pub struct UsageQuery {
    /// The last so many days, today included. `from` and `to` go before it.
    days: Option<u64>,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    project_id: Option<String>,
    thread_id: Option<String>,
    provider_id: Option<String>,
    model: Option<String>,
}

impl UsageQuery {
    fn which(self) -> Which {
        let to = self.to.unwrap_or_else(today);
        let from = self.from.unwrap_or_else(|| to - Days::new(self.days.unwrap_or(30).clamp(1, 3660) - 1));
        Which {
            from: from.min(to),
            to,
            project_id: self.project_id,
            thread_id: self.thread_id,
            provider_id: self.provider_id,
            model: self.model,
        }
    }
}

fn names(state: &AppState) -> Value {
    let providers = state.providers.read().expect("providers lock");
    providers.iter().map(|provider| (provider.id.clone(), json!(provider.display_name))).collect::<serde_json::Map<_, _>>().into()
}

pub fn report_json(state: &AppState, query: UsageQuery) -> Result<Value> {
    let which = query.which();
    let mut report = json!(state.store.usage_report(&which)?);
    report["from"] = json!(which.from);
    report["to"] = json!(which.to);
    report["agent_names"] = names(state);
    report["limits"] = json!(load_user_settings().spending);
    report["prices_as_of"] = json!(price_book().as_of());
    Ok(report)
}

/// For what goes through all of the usage: with a year of it that takes a second, and nobody else should wait.
async fn aside<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await?
}

async fn report(State(state): State<Arc<AppState>>, Query(query): Query<UsageQuery>) -> Result<Json<Value>, ApiError> {
    Ok(Json(aside(move || report_json(&state, query)).await?))
}

async fn export(State(state): State<Arc<AppState>>, Query(query): Query<UsageQuery>) -> Result<Response, ApiError> {
    let which = query.which();
    let agents = names(&state);
    let name = format!("nb-code-usage-{}-to-{}.csv", which.from, which.to);
    let headers = [
        (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
    ];
    let table = aside(move || Ok(csv(&state.store.usage_lines(&which)?, &agents))).await?;
    Ok((headers, table).into_response())
}

fn csv(lines: &[UsageLine], agents: &Value) -> String {
    // Spreadsheets run a cell that starts like a formula, and thread titles come from anywhere.
    let text = |value: &str| {
        let guard = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) { "'" } else { "" };
        format!("\"{guard}{}\"", value.replace('"', "\"\""))
    };
    let mut out = String::from(
        "Day,Project,Thread,Agent,Model,Paid by,Replies,Tokens in,From cache,Written to cache,Tokens out,Working minutes,Price in USD\r\n",
    );
    for line in lines {
        let agent = agents[&line.provider_id].as_str().unwrap_or(&line.provider_id);
        let paid_by = match line.paid_by.as_str() {
            "key" => "API key",
            "plan" => "Subscription",
            "local" => "This computer",
            _ => "",
        };
        let sum = &line.sum;
        // An amount that leaves something out would look like the whole one.
        let price = if sum.unpriced_tokens > 0 { String::new() } else { format!("{:.6}", sum.price_usd) };
        out += &[
            line.day.clone(),
            text(&line.project),
            text(&line.thread),
            text(agent),
            text(&line.model),
            paid_by.into(),
            sum.replies.to_string(),
            sum.tokens_in.to_string(),
            sum.cached.to_string(),
            sum.cache_writes.to_string(),
            sum.tokens_out.to_string(),
            format!("{:.1}", sum.worked_ms as f64 / 60_000.0),
            price,
        ]
        .join(",");
        out += "\r\n";
    }
    out
}

async fn set_limits(Json(limits): Json<SpendingLimits>) -> Result<Json<Value>, ApiError> {
    let amounts = [limits.day, limits.thread];
    if amounts.iter().flatten().any(|limit| !limit.usd.is_finite() || limit.usd <= 0.0) {
        return Err(wrong(anyhow::anyhow!("A limit is an amount above zero, such as 5 or 2.50.")));
    }
    let mut settings = edit_user_settings();
    settings.spending = limits;
    save_user_settings(&settings)?;
    Ok(Json(json!({ "limits": limits })))
}

#[derive(Serialize)]
struct PriceRow {
    provider_id: String,
    model: String,
    price: Option<Price>,
    own: bool,
    /// This is the published price outside of busy hours, when it doubles.
    off_peak: bool,
}

async fn price_table(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let table = aside(move || {
        let book = price_book();
        let mut rows = Vec::new();
        let mut asked = Asked::default();
        for (provider_id, model) in state.store.models_that_cost()? {
            let provider = asked.provider(&state, &provider_id);
            let found = provider.as_ref().and_then(|(provider, address)| book.price(provider, address, &model, 0, &[]));
            rows.push(PriceRow {
                price: found.map(|(price, _)| price),
                own: found.is_some_and(|(_, from)| from == PriceFrom::Own),
                off_peak: provider.is_some_and(|(provider, address)| book.has_busy_hours(&provider, &address, &model)),
                provider_id,
                model,
            });
        }
        Ok(json!({ "rows": rows, "as_of": book.as_of(), "agent_names": names(&state) }))
    });
    Ok(Json(table.await?))
}

/// Providers with the address they really send to, each looked up once: a long list has many models of the same ones.
#[derive(Default)]
struct Asked(BTreeMap<String, Option<(ProviderInstanceConfig, String)>>);

impl Asked {
    fn provider(&mut self, state: &AppState, id: &str) -> Option<(ProviderInstanceConfig, String)> {
        let found = self.0.entry(id.into()).or_insert_with(|| {
            let provider = state.find_provider(id)?;
            let address = server_address(&provider);
            Some((provider, address))
        });
        found.clone()
    }
}

#[derive(Deserialize)]
struct SetPrice {
    provider_id: String,
    model: String,
    /// `None` goes back to the published price.
    price: Option<Price>,
}

async fn set_price(State(state): State<Arc<AppState>>, Json(req): Json<SetPrice>) -> Result<Json<Value>, ApiError> {
    prices::set_own_price(&req.provider_id, &req.model, req.price).map_err(wrong)?;
    match req.price {
        Some(price) => state.store.price_usage(&req.provider_id, &req.model, price, true).map(drop)?,
        None => {
            state.store.forget_own_price(&req.provider_id, &req.model)?;
            fill_in_prices(&state).await?;
        }
    }
    price_table(State(state)).await
}

/// Prices for replies that have none: the model was new, or they are from before prices were kept.
async fn fill_in_prices(state: &Arc<AppState>) -> Result<()> {
    let state = state.clone();
    aside(move || {
        let book = price_book();
        let mut asked = Asked::default();
        for (provider_id, model) in state.store.unpriced_models()? {
            let Some((provider, address)) = asked.provider(&state, &provider_id) else { continue };
            let price = |at: &[DateTime<Utc>]| book.price(&provider, &address, &model, 0, at);
            if book.has_busy_hours(&provider, &address, &model) {
                state.store.price_usage_by_hour(&provider_id, &model, |at| price(at).map(|(price, _)| price))?;
            } else if let Some((price, from)) = price(&[]) {
                state.store.price_usage(&provider_id, &model, price, from == PriceFrom::Own)?;
            }
        }
        Ok(())
    })
    .await
}

async fn refresh(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let fetched = fetch_prices(prices::PRICE_LIST_URL).await;
    fetched.map_err(|error| {
        ApiError(StatusCode::BAD_GATEWAY, error.context("The prices could not be updated. The ones from before still count"))
    })?;
    fill_in_prices(&state).await?;
    price_table(State(state)).await
}

async fn fetch_prices(url: &str) -> Result<()> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("NB-Code/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(120))
        .build()?;
    // The list has seven megabytes, and a tenth of that packed.
    let answer = client.get(url).header(header::ACCEPT_ENCODING, "gzip").send().await.context("models.dev did not answer")?;
    let answer = answer.error_for_status().context("models.dev refused")?;
    let packed = answer.headers().get(header::CONTENT_ENCODING).is_some_and(|kind| kind == "gzip");
    let body = answer.bytes().await.context("the connection to models.dev broke")?;
    let day = today().to_string();
    tokio::task::spawn_blocking(move || {
        const MOST: u64 = 64 * 1024 * 1024;
        let mut list = Vec::new();
        if packed {
            flate2::read::GzDecoder::new(&body[..]).take(MOST).read_to_end(&mut list).context("models.dev sent a damaged list")?;
        } else {
            list = body.to_vec();
        }
        prices::take_price_list(&list, &day)
    })
    .await?
}

/// Settles what earlier versions did not note, and from then on keeps the prices up to date and an eye on the plans.
pub fn start(state: Arc<AppState>) {
    let watched = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(10 * 60)).await;
            // Asking starts the agent's program, which is not worth it while nobody uses it.
            if watched.store.used_a_plan_since(Utc::now() - chrono::TimeDelta::minutes(30)).unwrap_or(false) {
                let pools = crate::api::fetch_live_status_cached(&watched).await.pools;
                if let Err(error) = note_plans(&watched.store, &pools) {
                    tracing::warn!("usage: {error:#}");
                }
            }
        }
    });
    tokio::spawn(async move {
        let unsettled = state.store.unsettled_providers().unwrap_or_default();
        let providers = state.providers.read().expect("providers lock").clone();
        for provider in providers.iter().filter(|p| p.enabled || unsettled.contains(&p.id)) {
            let paid_by = nb_providers::paid_by(provider).await;
            if let Err(error) = state.store.settle_provider(&provider.id, paid_by) {
                tracing::warn!("usage: {error:#}");
            }
        }
        if let Err(error) = fill_in_prices(&state).await {
            tracing::warn!("usage: {error:#}");
        }
        tokio::time::sleep(Duration::from_secs(5 * 60)).await;
        loop {
            let fetched = price_book().as_of().parse::<NaiveDate>().unwrap_or_default();
            if (today() - fetched).num_days() >= PRICES_LAST_DAYS && load_user_settings().updates.auto_check_enabled {
                let updated = async {
                    fetch_prices(prices::PRICE_LIST_URL).await?;
                    fill_in_prices(&state).await
                };
                match updated.await {
                    Ok(()) => tracing::info!("usage: the prices of models are up to date"),
                    Err(error) => tracing::info!("usage: no new prices: {error:#}"),
                }
            }
            tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
        }
    });
}

/// One provider, subscription or computer, with what is left of it as far as anyone says.
#[derive(Debug, Default, Serialize)]
struct PlanRow {
    id: String,
    name: Option<String>,
    /// `plan`, `balance`, `hours` or `local`.
    kind: &'static str,
    /// `ok`, `stale`, `exhausted`, `signed_out`, `not_reported` or `error`.
    status: String,
    /// When the figures were read.
    observed_at: Option<String>,
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    windows: Vec<PlanWindow>,
    /// The names of limits nobody could read.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    missing: Vec<String>,
    /// Every account behind a server of your own.
    subscriptions: Vec<PlanAccount>,
    /// How many of them aren't used up.
    with_some_left: Option<u64>,
    balance: Option<PlanBalance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    spent: Option<PlanSpent>,
    hours: Option<PlanHours>,
    local: Option<PlanLocal>,
}

#[derive(Debug, Serialize)]
struct PlanAccount {
    name: String,
    on: bool,
    windows: Vec<PlanWindow>,
    disabled_reason: Option<String>,
    resets_at: Option<String>,
    error: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    stale: bool,
}

#[derive(Debug, Serialize)]
struct PlanBalance {
    remaining_usd: Option<f64>,
    currency: String,
    low: bool,
}

/// What it cost, for a provider that has no balance to report.
#[derive(Debug, Clone, Serialize, PartialEq)]
struct PlanSpent {
    #[serde(flatten)]
    spending: Spending,
    /// NB Code added it up from its own replies, and what was used elsewhere is not in it.
    counted_here: bool,
    /// Some replies have no known price and are missing in it.
    partial: bool,
}

#[derive(Debug, Serialize)]
struct PlanHours {
    left: Option<f64>,
    total: Option<f64>,
    used_percent: Option<f64>,
    active_count: Option<u64>,
    resets_at: Option<String>,
}

#[derive(Debug, Serialize)]
struct PlanLocal {
    online: usize,
    total: usize,
    nodes: Vec<PlanNode>,
}

/// Without its address, which is nobody else's business.
#[derive(Debug, Serialize)]
struct PlanNode {
    name: String,
    ok: bool,
    slots: usize,
    context_window: String,
}

#[derive(Debug, Serialize)]
struct PlanWindow {
    id: String,
    label: String,
    /// The models it is for, when it isn't for all of them.
    model: Option<String>,
    used_percent: f64,
    left_percent: f64,
    resets_at: Option<String>,
    /// When nothing is left if it goes on like this. `None` when it lasts until the reset, or nobody can tell.
    runs_out_at: Option<DateTime<Utc>>,
    /// `today` when it follows from today's use, `average` from the whole time since the last reset.
    pace: Option<&'static str>,
}

/// Notes how much of each plan is used now. Later that tells how fast it went.
fn note_plans(store: &Store, pools: &[PoolQuota]) -> Result<()> {
    for pool in pools {
        let shared = pool.subscriptions.iter().flat_map(|of| of.windows.iter().map(|window| (of.name.as_str(), window)));
        let own = pool.windows.iter().filter(|_| pool.subscriptions.is_empty()).map(|window| ("", window));
        for (name, window) in own.chain(shared) {
            store.note_plan_reading(&reading_of(pool, name, &window.id), window.used_percent, Utc::now())?;
        }
    }
    Ok(())
}

/// What the readings of one limit are kept under.
fn reading_of(pool: &PoolQuota, subscription: &str, limit: &str) -> String {
    format!("{}/{subscription}/{limit}", pool.pool)
}

type Readings = BTreeMap<String, Vec<(i64, f64)>>;

/// The readings of one limit. Earlier versions kept them under its name, which two limits could share: those count
/// only where the name is this one's alone.
fn history(
    readings: &Readings,
    pool: &PoolQuota,
    subscription: &str,
    window: &QuotaWindowSummary,
    among: &[QuotaWindowSummary],
) -> Vec<(i64, f64)> {
    let now = readings.get(&reading_of(pool, subscription, &window.id)).map_or(&[][..], Vec::as_slice);
    let alone = window.label != window.id && among.iter().filter(|other| other.label == window.label).count() == 1;
    let before = alone.then(|| readings.get(&reading_of(pool, subscription, &window.label))).flatten();
    let until = now.first().map_or(i64::MAX, |first| first.0);
    before.into_iter().flatten().filter(|reading| reading.0 < until).chain(now).copied().collect()
}

/// What to call a plan that isn't one of the providers here, unless the person gave it a name.
fn name_of(pool: &str) -> String {
    let known = match pool {
        "anthropic" => "Anthropic",
        "antigravity" => "Antigravity",
        "claude" => "Claude",
        "codex" => "Codex",
        "cursor" => "Cursor",
        "grok" => "Grok",
        "muse" => "Muse",
        "openai" => "OpenAI",
        _ => {
            let capital = |word: &str| word.chars().take(1).flat_map(char::to_uppercase).chain(word.chars().skip(1)).collect::<String>();
            return pool.split(['-', '_', ' ']).filter(|word| !word.is_empty()).map(capital).collect::<Vec<_>>().join(" ");
        }
    };
    known.into()
}

struct Forecast {
    readings: Readings,
    /// What NB Code itself counted this month, for the providers that need it.
    counted: BTreeMap<String, PlanSpent>,
    midnight: DateTime<Utc>,
    now: DateTime<Utc>,
}

impl Forecast {
    fn windows(&self, pool: &PoolQuota, subscription: &str, windows: &[QuotaWindowSummary]) -> Vec<PlanWindow> {
        windows.iter().map(|window| self.window(pool, subscription, window, windows)).collect()
    }

    fn window(&self, pool: &PoolQuota, subscription: &str, window: &QuotaWindowSummary, among: &[QuotaWindowSummary]) -> PlanWindow {
        let now = self.now;
        let resets = window.resets_at_utc.as_deref().and_then(|at| at.parse::<DateTime<Utc>>().ok());
        let began = resets.map(|at| at - chrono::TimeDelta::minutes(window.duration_minutes as i64));
        // Within a few hours today's use says less than the use since the last reset.
        let today = (window.duration_minutes >= 1440)
            .then(|| history(&self.readings, pool, subscription, window, among))
            .and_then(|readings| used_per_hour(&readings, self.midnight, began, now));
        let ends = match today {
            // A few percent say nothing about the rest of a week.
            Some(rate) => (rate > 0.0 && window.used_percent >= 10.0)
                .then(|| now + chrono::TimeDelta::seconds((window.left_percent / rate * 3600.0).min(1e9) as i64)),
            None => window.projected_depletion_secs.map(|secs| now + chrono::TimeDelta::seconds(secs)),
        };
        // Old figures forecast nothing.
        let knows = !["stale", "signed_out", "error"].contains(&pool.status.as_str())
            && resets.is_some()
            && (today.is_some() || window.pace_ratio.is_some());
        PlanWindow {
            id: window.id.clone(),
            label: window.label.clone(),
            model: window.model.clone(),
            used_percent: window.used_percent,
            left_percent: window.left_percent,
            resets_at: window.resets_at_utc.clone(),
            runs_out_at: ends.filter(|at| knows && resets.is_some_and(|resets| *at < resets)),
            pace: knows.then_some(if today.is_some() { "today" } else { "average" }),
        }
    }

    fn pool(&self, pool: &PoolQuota, name: Option<String>) -> PlanRow {
        // The one with the most left, whose limits are the hub's.
        let first = pool.subscriptions.first().map_or("", |of| &of.name);
        let reported = pool.left_percent.is_some()
            || pool.hours.is_some()
            || (pool.note.is_some() && pool.error.is_none())
            || pool.subscriptions.iter().any(|of| !of.windows.is_empty());
        let status = match pool.status.as_str() {
            said @ ("stale" | "error" | "signed_out" | "not_reported" | "exhausted") => said,
            _ if reported => "ok",
            _ => "not_reported",
        };
        let subscriptions = pool.subscriptions.iter().map(|of| PlanAccount {
            name: of.name.clone(),
            on: of.on,
            windows: self.windows(pool, &of.name, &of.windows),
            disabled_reason: of.disabled_reason.clone(),
            resets_at: of.resets_at.clone(),
            error: of.error.clone(),
            stale: of.stale,
        });
        let hours = pool.hours.as_ref().map(|hours| PlanHours {
            left: hours.left,
            total: hours.total,
            used_percent: pool.left_percent.map(|left| (100.0 - left).clamp(0.0, 100.0)),
            active_count: hours.active_count,
            resets_at: pool.resets_at_utc.clone(),
        });
        PlanRow {
            name: Some(name.unwrap_or_else(|| name_of(&pool.pool))),
            kind: if pool.hours.is_some() { "hours" } else { "plan" },
            status: status.into(),
            observed_at: pool.observed_at.clone(),
            error: pool.error.clone(),
            note: pool.note.clone(),
            windows: self.windows(pool, first, &pool.windows),
            missing: pool.missing.clone(),
            subscriptions: subscriptions.collect(),
            with_some_left: pool.healthy_accounts,
            hours,
            id: pool.pool.clone(),
            ..Default::default()
        }
    }

    /// One row for each subscription, balance and provider that is turned on, and one for the computers of your own.
    /// `labels` has the person's own names for plans that are no provider here.
    fn rows(
        &self,
        status: &ClusterAndSubStatus,
        balances: &[ProviderBalance],
        providers: &[ProviderInstanceConfig],
        labels: &BTreeMap<String, String>,
    ) -> Vec<PlanRow> {
        let name = |id: &str| {
            let provider = providers.iter().find(|p| p.id == id).map(|p| &p.display_name);
            provider.or_else(|| labels.get(id)).filter(|name| !name.trim().is_empty()).cloned()
        };
        let mut rows: Vec<PlanRow> =
            status.pools.iter().filter(|pool| pool.pool != ACCOUNT_PROGRAM).map(|pool| self.pool(pool, name(&pool.pool))).collect();

        for balance in balances {
            let shown = PlanBalance {
                remaining_usd: balance.available,
                currency: balance.currency.clone(),
                low: ["low", "critical", "exhausted"].contains(&balance.status.as_str()),
            };
            if let Some(row) = rows.iter_mut().find(|row| row.id == balance.provider_id) {
                row.balance = Some(shown);
                continue;
            }
            let told = balance.spending.clone().map(|spending| PlanSpent { spending, counted_here: false, partial: false });
            let is_known = balance.available.is_some() || told.is_some();
            let spent = told.or_else(|| self.counted.get(&balance.provider_id).cloned());
            // A figure that did not come again is the one from before.
            let taken = balance.observed_at.parse::<DateTime<Utc>>().ok();
            let is_old = balance.error.is_some() || taken.is_some_and(|at| self.now - at > chrono::TimeDelta::minutes(2));
            let status = match is_known {
                true if balance.status == "exhausted" => "exhausted",
                true if is_old => "stale",
                false if spent.is_none() => "not_reported",
                _ => "ok",
            };
            rows.push(PlanRow {
                id: balance.provider_id.clone(),
                name: Some(balance.display_name.clone()),
                kind: "balance",
                status: status.into(),
                observed_at: is_known.then(|| balance.observed_at.clone()),
                balance: Some(shown),
                error: balance.error.clone(),
                spent,
                ..Default::default()
            });
        }

        let is_local = |p: &ProviderInstanceConfig| p.id == "fleet-local" || p.provider_tier == "local";
        let online = status.local_nodes.iter().filter(|node| node.ok).count();
        // Settings start with the usual addresses, which say nothing while nobody uses them.
        if !status.local_nodes.is_empty() && (online > 0 || providers.iter().any(|p| p.enabled && is_local(p))) {
            let node = |node: &LocalNodeHealth| PlanNode {
                name: node.name.clone(),
                ok: node.ok,
                slots: node.slots,
                context_window: node.context_window.clone(),
            };
            rows.push(PlanRow {
                id: "fleet-local".into(),
                name: Some("Local Cluster".into()),
                kind: "local",
                status: if online > 0 { "ok" } else { "error" }.into(),
                observed_at: Some(self.now.to_rfc3339()),
                error: (online == 0).then(|| "No computer answers.".into()),
                local: Some(PlanLocal { online, total: status.local_nodes.len(), nodes: status.local_nodes.iter().map(node).collect() }),
                ..Default::default()
            });
        }

        // The orchestrators only choose among the others.
        for provider in providers.iter().filter(|p| p.enabled && !is_local(p) && p.provider_tier != "orchestrator") {
            if rows.iter().any(|row| row.id == provider.id) || status.pool_of(&provider.id).is_some() {
                continue;
            }
            rows.push(PlanRow {
                id: provider.id.clone(),
                name: Some(provider.display_name.clone()),
                kind: if provider.provider_tier == "open_router" { "balance" } else { "plan" },
                status: "not_reported".into(),
                ..Default::default()
            });
        }
        rows
    }
}

#[derive(Debug, Default, Deserialize)]
struct PlansQuery {
    /// `1` asks everyone again now.
    refresh: Option<String>,
}

/// What the subscriptions and balances say now. `refresh` asks them again instead of taking what is kept.
async fn live(state: &AppState, refresh: bool) -> (ClusterAndSubStatus, Vec<ProviderBalance>) {
    /// What a refresh brought. For a while it is newer than what the rest of the app has.
    static REFRESHED: Mutex<Option<(Instant, ClusterAndSubStatus)>> = Mutex::const_new(None);
    static BALANCES: Mutex<Option<(Instant, Vec<ProviderBalance>)>> = Mutex::const_new(None);
    const KEPT: Duration = Duration::from_secs(30);

    let providers = state.providers.read().expect("providers lock").clone();
    let status = async {
        if refresh {
            let fresh = fetch_status(&providers, true).await;
            *REFRESHED.lock().await = Some((Instant::now(), fresh.clone()));
            return fresh;
        }
        let kept = REFRESHED.lock().await.clone().filter(|(at, _)| at.elapsed() < KEPT);
        match kept {
            Some((_, status)) => status,
            None => crate::api::fetch_live_status_cached(state).await,
        }
    };
    let balances = async {
        // Held while asking, so that several pages ask once.
        let mut kept = BALANCES.lock().await;
        if let Some((at, balances)) = kept.as_ref()
            && !refresh
            && at.elapsed() < KEPT
        {
            return balances.clone();
        }
        let fresh = fetch_provider_balances(&providers).await;
        *kept = Some((Instant::now(), fresh.clone()));
        fresh
    };
    tokio::join!(status, balances)
}

/// Mistral tells what someone spent only with an admin key or a limit, which few people have.
fn counted_this_month(store: &Store, providers: &[ProviderInstanceConfig]) -> Result<BTreeMap<String, PlanSpent>> {
    let of_mistral = |p: &&ProviderInstanceConfig| p.base_url.as_deref().and_then(service_at).is_some_and(|(at, _)| at == Service::Mistral);
    let to = today();
    let count = |p: &ProviderInstanceConfig| {
        let which = Which { from: to.with_day(1).unwrap_or(to), to, provider_id: Some(p.id.clone()), ..Default::default() };
        let sum = store.usage_sum(&which)?;
        let spending = Spending { amount: sum.price_usd, currency: "USD".into(), when: "this month".into(), ..Default::default() };
        Ok((p.id.clone(), PlanSpent { spending, counted_here: true, partial: sum.unpriced_tokens > 0 }))
    };
    providers.iter().filter(|p| p.enabled).filter(of_mistral).map(count).collect()
}

async fn plans(State(state): State<Arc<AppState>>, Query(query): Query<PlansQuery>) -> Result<Json<Value>, ApiError> {
    let (status, balances) = live(&state, query.refresh.as_deref() == Some("1")).await;
    note_plans(&state.store, &status.pools)?;
    let now = Utc::now();
    let midnight = today().and_time(NaiveTime::MIN).and_local_timezone(Local).earliest().map_or(now, |at| at.to_utc());
    let providers = state.providers.read().expect("providers lock").clone();
    let counted = counted_this_month(&state.store, &providers)?;
    let forecast = Forecast { readings: state.store.plan_readings(midnight)?, counted, midnight, now };
    let failed = status.pools.iter().find(|pool| pool.pool == ACCOUNT_PROGRAM).and_then(|pool| pool.error.clone());
    Ok(Json(json!({
        "plans": forecast.rows(&status, &balances, &providers, &load_user_settings().usage_labels),
        // Why the accounts behind a server of your own could not be asked.
        "error": failed,
        "observed_at": now.to_rfc3339(),
    })))
}

/// How many percent of a plan went in an hour today. `readings` start with the last one from before today, and `began`
/// is when the window that runs now did: what is older belongs to the one before it. Only that starts a new count,
/// since a plan that reports a little less than before was not reset.
fn used_per_hour(readings: &[(i64, f64)], midnight: DateTime<Utc>, began: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Option<f64> {
    let began = began.map_or(i64::MIN, |at| at.timestamp());
    let mut readings: Vec<(i64, f64)> = readings.iter().copied().filter(|reading| reading.0 >= began).collect();
    // A window that began today had nothing used when it did.
    if began >= midnight.timestamp() && readings.first().is_none_or(|first| first.0 > began) {
        readings.insert(0, (began, 0.0));
    }
    let start = midnight.timestamp().max(began);
    let (first, mut most) = *readings.first()?;
    // One reading says nothing, and neither do a few minutes.
    if readings.len() < 2 && first > start || now.timestamp() - first.max(start) < 3600 {
        return None;
    }
    let used: f64 = readings
        .windows(2)
        .map(|pair| {
            let (before, (after, has)) = (pair[0].0, pair[1]);
            let used = (has - most).max(0.0);
            most = most.max(has);
            used * (after - before.max(start)).max(0) as f64 / (after - before).max(1) as f64
        })
        .sum();
    Some(used / ((now.timestamp() - first.max(start)) as f64 / 3600.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nb_core::usage_log::Sum;
    use nb_providers::Subscription;
    use nb_providers::usage::parse_account_pools;

    #[test]
    fn a_title_cannot_become_a_formula_in_the_export() {
        let line = |thread: &str, unpriced: i64| UsageLine {
            day: "2026-12-22".into(),
            project: "Shop, \"new\"".into(),
            thread: thread.into(),
            provider_id: "openrouter".into(),
            model: "a/b".into(),
            paid_by: "key".into(),
            sum: Sum {
                replies: 2,
                tokens_in: 10,
                tokens_out: 5,
                worked_ms: 90_000,
                price_usd: 0.5,
                unpriced_tokens: unpriced,
                ..Default::default()
            },
        };
        let text = csv(&[line("=HYPERLINK(1)", 0), line("Fix it", 15)], &json!({ "openrouter": "OpenRouter" }));
        let rows: Vec<&str> = text.split("\r\n").collect();
        assert_eq!(rows[1], r#"2026-12-22,"Shop, ""new""","'=HYPERLINK(1)","OpenRouter","a/b",API key,2,10,0,0,5,1.5,0.500000"#);
        assert!(rows[2].ends_with(",1.5,"), "a price that is not known is left empty: {}", rows[2]);
        assert_eq!(rows[0].split(',').count(), 13);
    }

    #[tokio::test]
    async fn long_reads_are_not_done_where_everyone_is_answered() {
        use futures::FutureExt;
        let (state, _, _) = crate::orchestrator::tests::make_test_state();
        let state = || State(state.clone());
        // The only thread for long work is taken, so what is done there can't be over by the first look.
        let others = tokio::runtime::Builder::new_multi_thread().worker_threads(1).max_blocking_threads(1).build().unwrap();
        let (go_on, held) = std::sync::mpsc::channel::<()>();
        others.spawn_blocking(move || held.recv());
        let there = others.enter();
        assert!(report(state(), Query(UsageQuery::default())).now_or_never().is_none());
        assert!(export(state(), Query(UsageQuery::default())).now_or_never().is_none());
        assert!(price_table(state()).now_or_never().is_none());
        assert!(fill_in_prices(&state().0).now_or_never().is_none());
        assert!(crate::api::training_now(&state().0).now_or_never().is_none());
        drop((there, go_on));
        others.shutdown_background();
    }

    #[test]
    fn todays_pace_counts_only_today() {
        let midnight = DateTime::from_timestamp(1_000_000, 0).unwrap();
        let at = |hours: i64| midnight.timestamp() + hours * 3600;
        let now = DateTime::from_timestamp(at(10), 0).unwrap();
        let rate = |readings: &[(i64, f64)]| used_per_hour(readings, midnight, None, now);
        assert_eq!(rate(&[(at(-2), 40.0), (at(8), 60.0)]), Some(1.6), "the part of the evening before is left out");
        assert_eq!(rate(&[(at(-2), 85.0), (at(2), 78.0), (at(10), 85.0)]), Some(0.0), "a dip is no reset, and coming back is no use");
        // The reset time moved on to a week after three o'clock, so a new window began then.
        let after_reset = |readings: &[(i64, f64)]| used_per_hour(readings, midnight, DateTime::from_timestamp(at(3), 0), now);
        assert_eq!(after_reset(&[(at(-2), 90.0), (at(5), 10.0), (at(10), 20.0)]), Some(20.0 / 7.0));
        assert_eq!(rate(&[(at(-2), 40.0)]), Some(0.0), "nothing used today");
        assert_eq!(rate(&[(at(9), 40.0)]), None, "one reading of today says nothing");
        assert_eq!(rate(&[]), None);
    }

    #[test]
    fn every_limit_of_every_subscription_has_readings_of_its_own() {
        let window = |label: &str, used_percent| QuotaWindowSummary {
            id: if label == "Weekly" { "seven_day".into() } else { "seven_day_fable".into() },
            label: label.into(),
            used_percent,
            ..Default::default()
        };
        let of = |name: &str, used| Subscription {
            name: name.into(),
            on: true,
            left_percent: None,
            disabled_reason: None,
            resets_at: None,
            error: None,
            stale: false,
            windows: vec![window("Weekly", used), window("Weekly (Fable)", used + 1.0)],
        };
        let subscriptions = vec![of("a@example.com", 10.0), of("b@example.com", 20.0)];
        let hub = PoolQuota { pool: "hub".into(), windows: subscriptions[0].windows.clone(), subscriptions, ..Default::default() };
        let own = PoolQuota { pool: "codex".into(), windows: vec![window("Weekly", 30.0)], ..Default::default() };
        let store = Store::open_in_memory().unwrap();
        note_plans(&store, &[hub, own]).unwrap();
        let kept = store.plan_readings(Utc::now() - chrono::TimeDelta::hours(1)).unwrap();
        let kept: Vec<(&str, Vec<f64>)> =
            kept.iter().map(|(limit, readings)| (limit.as_str(), readings.iter().map(|r| r.1).collect())).collect();
        let expected = [
            ("codex//seven_day", vec![30.0]),
            ("hub/a@example.com/seven_day", vec![10.0]),
            ("hub/a@example.com/seven_day_fable", vec![11.0]),
            ("hub/b@example.com/seven_day", vec![20.0]),
            ("hub/b@example.com/seven_day_fable", vec![21.0]),
        ];
        assert_eq!(kept, expected);
    }

    fn provider(id: &str, name: &str, tier: &str) -> ProviderInstanceConfig {
        serde_json::from_value(json!({
            "id": id, "display_name": name, "driver": "open_ai_compat", "enabled": true, "is_open_weight": false,
            "provider_tier": tier, "default_model": "m", "allowed_models": []
        }))
        .unwrap()
    }

    fn forecast(readings: Readings, now: DateTime<Utc>) -> Forecast {
        Forecast { readings, counted: BTreeMap::new(), midnight: now - chrono::TimeDelta::hours(10), now }
    }

    #[test]
    fn antigravitys_four_limits_never_share_readings_or_a_forecast() {
        let now = Utc::now();
        let week = (now + chrono::TimeDelta::days(3)).to_rfc3339();
        let window = |id: &str, used: f64| json!({ "id": id, "usedPercent": used, "resetsAt": week });
        let windows = [window("gemini-weekly", 60.0), window("3p-weekly", 20.0), window("gemini-5h", 30.0), window("3p-5h", 40.0)];
        let pools = parse_account_pools(&json!({ "directProviders": { "antigravity": { "windows": windows } } }), now);
        let store = Store::open_in_memory().unwrap();
        // What an earlier version kept, where both weeks could be "Weekly".
        store.note_plan_reading("antigravity//Weekly", 1.0, now - chrono::TimeDelta::hours(20)).unwrap();
        store.note_plan_reading("antigravity//Weekly (Claude/GPT)", 12.0, now - chrono::TimeDelta::hours(20)).unwrap();
        note_plans(&store, &pools).unwrap();
        let readings = store.plan_readings(now - chrono::TimeDelta::hours(10)).unwrap();
        let used = |id: &str| {
            let window = pools[0].windows.iter().find(|w| w.id == id).unwrap();
            history(&readings, &pools[0], "", window, &pools[0].windows).iter().map(|r| r.1).collect::<Vec<_>>()
        };
        assert_eq!(used("gemini-weekly"), [60.0], "which of the two it was nobody knows");
        assert_eq!(used("3p-weekly"), [12.0, 20.0], "this name was its own");
        assert_eq!((used("gemini-5h"), used("3p-5h")), (vec![30.0], vec![40.0]));
    }

    #[test]
    fn a_fresh_week_does_not_run_out_tonight() {
        let now = Utc::now();
        let week = (now + chrono::TimeDelta::days(7) - chrono::TimeDelta::hours(2)).to_rfc3339();
        let windows = [json!({ "id": "seven_day", "usedPercent": 3, "resetsAt": week })];
        let pools = parse_account_pools(&json!({ "directProviders": { "claude": { "windows": windows } } }), now);
        // The week before ended at 97%.
        let readings =
            Readings::from([("claude//seven_day".into(), vec![(now.timestamp() - 9 * 3600, 97.0), (now.timestamp() - 60, 3.0)])]);
        let window = &forecast(readings, now).pool(&pools[0], None).windows[0];
        assert_eq!(window.runs_out_at, None);
    }

    #[test]
    fn every_provider_has_a_row_that_says_what_is_known() {
        let now = Utc::now();
        let back = (now + chrono::TimeDelta::days(2)).to_rfc3339();
        let report = json!({
            "compute-hours": { "hours_left": 1531, "hours_total": 2917, "active_count": 58 },
            "directProviders": {
                "grok": { "windows": [{ "id": "grok", "usedPercent": 10 }] },
                "extra-hub": { "windows": [{ "id": "extra-hub", "usedPercent": 10 }] },
            },
            "accounts": [
                { "hub": "codex-team", "email": "a@example.com", "windows": [{ "id": "primary", "usedPercent": 40, "resetsAt": back }] },
                { "hub": "codex-team", "email": "b@example.com", "enabled": false, "disabled_reason": "used up", "resetsAt": back },
            ],
        });
        let status = ClusterAndSubStatus {
            pools: parse_account_pools(&report, now),
            local_nodes: vec![LocalNodeHealth {
                name: "Tower".into(),
                endpoint: "http://192.0.2.1:8090".into(),
                ok: true,
                slots: 2,
                context_window: "128K".into(),
                detail: String::new(),
            }],
            ..Default::default()
        };
        let balance = ProviderBalance {
            provider_id: "near".into(),
            display_name: "NEAR".into(),
            currency: "USD".into(),
            available: Some(5.13),
            total_credits: None,
            total_usage: None,
            usage_daily: None,
            usage_weekly: None,
            limit: None,
            limit_remaining: None,
            is_free_tier: None,
            remaining_percent: None,
            status: "low".into(),
            source: "compat".into(),
            observed_at: now.to_rfc3339(),
            error: None,
            spending: None,
        };
        let providers = [
            provider("near", "NEAR", "open_router"),
            provider("cursor", "Cursor", "frontier"),
            provider("codex", "Codex", "frontier"),
            provider("frontier-orchestrator", "Orchestrator", "orchestrator"),
            provider("fleet-local", "Local", "local"),
        ];
        let labels = BTreeMap::from([("compute-hours".to_string(), "Cloud machines".to_string())]);
        let rows = json!(forecast(Readings::new(), now).rows(&status, &[balance], &providers, &labels));
        let ids: Vec<&str> = rows.as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect();
        // Codex is the hub's, and the orchestrator has nothing of its own.
        assert_eq!(ids, ["codex-team", "extra-hub", "grok", "compute-hours", "near", "fleet-local", "cursor"]);
        assert_eq!((&rows[1]["name"], &rows[2]["name"]), (&json!("Extra Hub"), &json!("Grok")));
        assert_eq!(rows[0]["name"], "Codex Team");
        let [hub, rented, near, local, cursor] = [0, 3, 4, 5, 6].map(|at| &rows[at]);
        let off = &hub["subscriptions"][1];
        assert_eq!((&off["on"], &off["disabled_reason"], &off["resets_at"]), (&json!(false), &json!("used up"), &json!(back)));
        assert_eq!((&rented["kind"], &rented["name"], &rented["status"]), (&json!("hours"), &json!("Cloud machines"), &json!("ok")));
        assert_eq!((&rented["hours"]["left"], &rented["hours"]["active_count"]), (&json!(1531.0), &json!(58)));
        assert_eq!(
            (&near["name"], &near["balance"]["remaining_usd"], &near["balance"]["low"]),
            (&json!("NEAR"), &json!(5.13), &json!(true))
        );
        assert_eq!((&local["local"]["online"], &local["local"]["total"]), (&json!(1), &json!(1)));
        assert!(!rows.to_string().contains("192.0.2.1"), "addresses stay here");
        assert_eq!((&cursor["kind"], &cursor["status"]), (&json!("plan"), &json!("not_reported")));
    }

    #[test]
    fn what_mistral_cost_is_its_own_figure_or_named_as_ours() {
        let now = Utc::now();
        let mut of_mistral = provider("m", "Mistral", "open_router");
        of_mistral.base_url = Some("https://api.mistral.ai/v1".into());
        let balance = |usage: Option<f64>, minutes: i64| ProviderBalance {
            provider_id: "m".into(),
            display_name: "Mistral".into(),
            currency: "EUR".into(),
            available: None,
            total_credits: None,
            total_usage: usage,
            usage_daily: None,
            usage_weekly: None,
            limit: None,
            limit_remaining: None,
            is_free_tier: None,
            remaining_percent: None,
            status: "unknown".into(),
            source: "mistral".into(),
            observed_at: (now - chrono::TimeDelta::minutes(minutes)).to_rfc3339(),
            error: (usage.is_none() || minutes > 0).then(|| "It could not be reached.".into()),
            spending: usage.map(|amount| Spending { amount, currency: "EUR".into(), ..Default::default() }),
        };
        let mut forecast = forecast(Readings::new(), now);
        let of_ours = Spending { amount: 3.2, currency: "USD".into(), ..Default::default() };
        let ours = PlanSpent { spending: of_ours, counted_here: true, partial: true };
        forecast.counted.insert("m".into(), ours.clone());
        let row = |balance| {
            let status = ClusterAndSubStatus::default();
            forecast.rows(&status, &[balance], std::slice::from_ref(&of_mistral), &BTreeMap::new()).remove(0)
        };
        let told = row(balance(Some(12.5), 0));
        let spent = told.spent.unwrap();
        assert_eq!((spent.spending.amount, spent.spending.currency.as_str(), spent.counted_here), (12.5, "EUR", false));
        assert_eq!((told.status.as_str(), told.observed_at.is_some()), ("ok", true));
        let refused = row(balance(None, 0));
        assert_eq!((refused.spent, refused.status.as_str(), refused.observed_at), (Some(ours), "ok", None));
        assert!(refused.error.is_some(), "and why it is not Mistral's");
        let old = row(balance(Some(12.5), 90));
        assert_eq!((old.status.as_str(), old.observed_at.is_some(), old.spent.unwrap().counted_here), ("stale", true, false));
    }

    #[test]
    fn only_the_replies_of_this_month_count() {
        use nb_core::usage_log::Used;
        let store = Store::open_in_memory().unwrap();
        let mut of_mistral = provider("m", "Mistral", "open_router");
        of_mistral.base_url = Some("https://api.mistral.ai/v1".into());
        let used = |provider: &str, price_usd: Option<f64>| Used {
            turn_id: nb_core::new_id("turn"),
            provider_id: provider.into(),
            model: "mistral-large-latest".into(),
            paid_by: "key",
            tokens: prices::Tokens { read: 1000, written: 10, ..Default::default() },
            price_usd,
            ..Default::default()
        };
        let now = Utc::now();
        for (used, at) in [
            (used("m", Some(1.5)), now),
            (used("m", None), now),
            (used("other", Some(9.0)), now),
            (used("m", Some(7.0)), now - chrono::TimeDelta::days(40)),
        ] {
            store.add_usage(&used, at).unwrap();
        }
        let counted = counted_this_month(&store, &[of_mistral, provider("other", "Other", "open_router")]).unwrap();
        assert_eq!(counted.len(), 1);
        assert_eq!((counted["m"].spending.amount, counted["m"].partial, counted["m"].counted_here), (1.5, true, true));
    }

    #[tokio::test]
    async fn replies_of_deepseek_without_a_price_cost_what_their_hour_does() {
        use nb_core::usage_log::Used;
        // The clock and the file with the prices come from the environment, which other tests share. So this runs in programs
        // of its own: one where the clock changes in summer, and one where an hour begins in the middle of others.
        let Some(home) = std::env::var_os("NB_TEST_ALONE") else {
            let runs = ["America/Los_Angeles", "Asia/Kolkata"].map(|zone| async move {
                let home = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("prices-home")));
                std::fs::create_dir_all(&*home).unwrap();
                let mut alone = tokio::process::Command::new(std::env::current_exe().unwrap());
                let name = "usage_api::tests::replies_of_deepseek_without_a_price_cost_what_their_hour_does";
                alone.args(["--exact", name, "--nocapture"]).env("TZ", zone).env("NB_CODE_HOME", &*home).env("NB_TEST_ALONE", &*home);
                let done = alone.output().await.unwrap();
                let said = String::from_utf8_lossy(&done.stdout);
                assert!(done.status.success() && said.contains("1 passed"), "{zone}: {said}{}", String::from_utf8_lossy(&done.stderr));
            });
            futures::future::join_all(runs).await;
            return;
        };
        assert_eq!(nb_core::nb_home_dir(), std::path::PathBuf::from(home));
        let (state, ..) = crate::orchestrator::tests::make_test_state();
        let (mut direct, mut reseller) = (provider("deepseek", "DeepSeek", "open_router"), provider("router", "Router", "open_router"));
        direct.base_url = Some("https://api.deepseek.com/v1".into());
        reseller.base_url = Some("https://openrouter.ai/api/v1".into());
        *state.providers.write().unwrap() = vec![direct, reseller];
        let model = "deepseek-v4-pro";
        let is_half = std::env::var("TZ").unwrap() == "Asia/Kolkata";
        let times = [
            // Tuesdays in winter and in summer. The busy hours begin at one, and end at four.
            ("2026-12-29T00:10:00Z", false),
            ("2026-12-29T01:10:00Z", true),
            ("2026-12-29T03:20:00Z", true),
            ("2026-12-29T04:40:00Z", false),
            ("2026-07-07T00:10:00Z", false),
            ("2026-07-07T01:10:00Z", true),
            // In an hour that is busy from its middle on.
            ("2026-07-07T00:40:00Z", is_half),
            // A Sunday.
            ("2026-12-27T01:10:00Z", false),
        ];
        let tokens = prices::Tokens { read: 100_000, written: 1000, ..Default::default() };
        for id in ["deepseek", "router"] {
            for (at, _) in times {
                let used = Used {
                    turn_id: nb_core::new_id("turn"),
                    thread_id: Some(id.into()),
                    provider_id: id.into(),
                    model: model.into(),
                    paid_by: "key",
                    tokens,
                    ..Default::default()
                };
                state.store.add_usage(&used, at.parse().unwrap()).unwrap();
            }
        }
        let paid = |id: &str| state.store.paid(Some(id)).unwrap().1;
        let is = |id: &str, expected: f64| assert!((paid(id) - expected).abs() < 1e-9, "{id}: {} instead of {expected}", paid(id));
        let costs = |id: &str| {
            let provider = state.find_provider(id).unwrap();
            let address = provider.base_url.clone().unwrap();
            price_book().price(&provider, &address, model, 0, &[]).unwrap().0.of(tokens)
        };
        let (usual, resold) = (costs("deepseek"), costs("router"));
        let count = times.len() as f64;
        let busy = times.iter().filter(|(_, is_busy)| *is_busy).count() as f64;

        fill_in_prices(&state).await.unwrap();
        assert!(state.store.unpriced_models().unwrap().is_empty());
        is("deepseek", (count + busy) * usual);
        is("router", count * resold);

        // A price of the person's own, and back to the published one.
        let set = |price| {
            let req = SetPrice { provider_id: "deepseek".into(), model: model.into(), price };
            async { set_price(State(state.clone()), Json(req)).await.unwrap_or_else(|_| panic!("a table")).0 }
        };
        let own = Price { input: 1.0, out: 0.0, read: None, write: None };
        set(Some(own)).await;
        is("deepseek", count * 0.1);
        let table = set(None).await;
        is("deepseek", (count + busy) * usual);
        let rows = table["rows"].as_array().unwrap().iter();
        let mut rows: Vec<_> =
            rows.map(|row| (row["provider_id"].as_str().unwrap(), row["off_peak"] == true, row["price"].is_object())).collect();
        rows.sort();
        assert_eq!(rows, [("deepseek", true, true), ("router", false, true)]);
    }

    #[test]
    fn with_nothing_set_only_the_providers_here_have_rows() {
        let providers = [provider("cursor", "Cursor", "frontier"), provider("mine", "My provider", "open_router")];
        let rows = json!(forecast(Readings::new(), Utc::now()).rows(&Default::default(), &[], &providers, &BTreeMap::new()));
        let said = |row: &Value| [&row["id"], &row["name"], &row["status"], &row["error"]].map(Value::clone);
        let rows: Vec<_> = rows.as_array().unwrap().iter().map(said).collect();
        let expected = [("cursor", "Cursor"), ("mine", "My provider")];
        assert_eq!(rows, expected.map(|(id, name)| [json!(id), json!(name), json!("not_reported"), Value::Null]));
    }

    #[test]
    fn a_limit_for_some_models_only_says_for_which() {
        let window = |label: &str, model: Option<&str>| QuotaWindowSummary {
            label: label.into(),
            model: model.map(String::from),
            ..Default::default()
        };
        let now = Utc::now();
        let windows = [window("Weekly", None), window("Weekly", Some("Claude/GPT"))];
        let shown = json!(forecast(Readings::new(), now).windows(&PoolQuota::default(), "", &windows));
        assert_eq!(shown[0]["model"], Value::Null);
        assert_eq!(shown[1]["model"], "Claude/GPT", "two weeks of one provider can't be told apart without it");
    }

    #[tokio::test]
    async fn a_price_list_that_does_not_come_changes_nothing() {
        let before = price_book().as_of().to_string();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/api.json", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, Router::new().route("/api.json", get(|| async { "<html>busy</html>" }))).await });
        let error = format!("{:#}", fetch_prices(&url).await.unwrap_err());
        assert!(error.contains("isn't a price list"), "{error}");
        assert!(fetch_prices("http://127.0.0.1:1/api.json").await.is_err());
        assert_eq!(price_book().as_of(), before);
    }

    #[test]
    fn a_range_is_never_backwards_or_endless() {
        let days = |query: UsageQuery| (query.which(), today());
        let (which, now) = days(UsageQuery { days: Some(7), ..Default::default() });
        assert_eq!((which.to, (which.to - which.from).num_days()), (now, 6));
        let (which, _) = days(UsageQuery { days: Some(0), ..Default::default() });
        assert_eq!(which.from, which.to);
        let (which, _) = days(UsageQuery { from: Some(now + Days::new(9)), ..Default::default() });
        assert_eq!(which.from, which.to);
    }
}
