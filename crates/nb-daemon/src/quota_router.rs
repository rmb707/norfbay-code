//! What each subscription has left right now, and which one the next piece of work should run on.

use crate::orchestrator::AppState;
use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Local, Utc};
use nb_core::{ModelGovernanceConfig, ProviderInstanceConfig, load_user_settings};
use nb_providers::switchyard::first_model_with_quota;
use nb_providers::usage::{USED_UP_PERCENT, bucket_covers};
use nb_providers::{ClusterAndSubStatus, Subscription, candidate_models_for};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Asks NB Code to choose.
pub const AUTO: &str = "auto";

/// Percent. With less, a long task may not get to its end.
const LOW: f64 = 15.0;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HeadroomWindow {
    pub label: String,
    /// The models it is for, when it isn't for all of them.
    pub model: Option<String>,
    pub remaining_pct: f64,
    pub reset_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProviderHeadroom {
    pub provider_id: String,
    pub name: String,
    pub tier: String,
    pub signed_in: bool,
    /// `available`, `low`, `exhausted` or `unknown`.
    pub status: &'static str,
    /// Of the limit that ends the work first. `None` when the provider doesn't say.
    pub remaining_pct: Option<f64>,
    /// When that limit begins anew.
    pub reset_at: Option<String>,
    pub windows: Vec<HeadroomWindow>,
    pub recommended_model: Option<String>,
    /// Every account of a hub, only so that the page can show what all of them have left. Work goes by the figures above,
    /// which are those of the best one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subscriptions: Vec<Subscription>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct HeadroomReport {
    pub providers: Vec<ProviderHeadroom>,
    /// The subscriptions that can be used, the best one first and those with nothing left last. One that costs money for
    /// each request is not among them: only the person decides about that.
    pub recommended_order: Vec<String>,
}

/// What is known of the providers besides their limits.
#[derive(Default)]
pub struct Accounts {
    /// `None` when a provider doesn't say.
    pub signed_in: HashMap<String, Option<bool>>,
    /// Those whose program isn't on this computer.
    pub not_installed: HashSet<String>,
    /// Those whose requests each cost money.
    pub paid_by_key: HashSet<String>,
}

/// Every frontier provider that is switched on and installed, in the order of its recommendation.
pub fn rank_frontier_providers(
    providers: &[ProviderInstanceConfig],
    limits: &ClusterAndSubStatus,
    accounts: &Accounts,
    gov: &ModelGovernanceConfig,
    now: DateTime<Utc>,
) -> HeadroomReport {
    let preference = |id: &str| gov.frontier_orchestrator_priority.iter().position(|preferred| preferred == id).unwrap_or(usize::MAX);
    let class = |of: &ProviderHeadroom| match of.status {
        "available" => 0,
        // Most of those that don't say have plenty.
        "unknown" => 1,
        "low" => 2,
        _ => 3,
    };
    let mut all: Vec<ProviderHeadroom> = providers
        .iter()
        .filter(|provider| provider.enabled && provider.provider_tier == "frontier" && !accounts.not_installed.contains(&provider.id))
        .map(|provider| headroom_of(provider, limits, accounts, gov, now))
        .collect();
    all.sort_by(|a, b| {
        let left = |of: &ProviderHeadroom| of.remaining_pct.unwrap_or(0.0);
        (class(a).cmp(&class(b)))
            .then_with(|| left(b).total_cmp(&left(a)))
            .then_with(|| preference(&a.provider_id).cmp(&preference(&b.provider_id)))
            .then_with(|| a.provider_id.cmp(&b.provider_id))
    });
    let can_be_used = |of: &&ProviderHeadroom| of.signed_in && !accounts.paid_by_key.contains(&of.provider_id);
    let recommended_order = all.iter().filter(can_be_used).map(|of| of.provider_id.clone()).collect();
    HeadroomReport { providers: all, recommended_order }
}

fn headroom_of(
    provider: &ProviderInstanceConfig,
    limits: &ClusterAndSubStatus,
    accounts: &Accounts,
    gov: &ModelGovernanceConfig,
    now: DateTime<Utc>,
) -> ProviderHeadroom {
    // Only its own limits. Those of another account with a similar name would make a healthy one look empty.
    let pool = limits.pools.iter().find(|pool| pool.pool == provider.id);
    let (windows, tightest) = pool.map_or((&[][..], None), |pool| pool.best_account(now));
    let remaining_pct = pool.and_then(|pool| pool.left_now(now));
    let status = match remaining_pct {
        _ if pool.is_some_and(|pool| pool.is_used_up(now)) => "exhausted",
        None => "unknown",
        Some(left) if left < LOW => "low",
        Some(_) => "available",
    };
    let counting = windows.iter().filter(|window| window.still_counts(now));
    ProviderHeadroom {
        provider_id: provider.id.clone(),
        name: provider.display_name.clone(),
        tier: provider.provider_tier.clone(),
        signed_in: accounts.signed_in.get(&provider.id).copied().flatten() != Some(false),
        status,
        remaining_pct,
        reset_at: tightest.map_or_else(|| pool.and_then(|pool| pool.resets_at_utc.clone()), |window| window.resets_at_utc.clone()),
        windows: counting
            .map(|window| HeadroomWindow {
                label: window.label.clone(),
                model: window.model.clone(),
                remaining_pct: window.left_percent,
                reset_at: window.resets_at_utc.clone(),
            })
            .collect(),
        recommended_model: first_model_with_quota(provider, gov, pool, now),
        subscriptions: pool.map(|pool| pool.subscriptions.clone()).unwrap_or_default(),
    }
}

/// The provider and the model for a piece of work. Without a provider, or with `auto`, it is the subscription with the most
/// left that isn't in `exclude`. One that is named is taken as it is, and when it can't be used the error says what can:
/// another one instead could cost more, or be a much weaker model, and nobody would know.
pub fn pick_best_route(
    requested_provider: Option<&str>,
    requested_model: Option<&str>,
    exclude: &[&str],
    report: &HeadroomReport,
    providers: &[ProviderInstanceConfig],
    gov: &ModelGovernanceConfig,
) -> Result<(String, String), String> {
    let given = |value: Option<&str>| value.map(str::trim).filter(|value| !value.is_empty() && *value != AUTO).map(String::from);
    let (wanted, model) = (given(requested_provider), given(requested_model));
    let Some(id) = wanted else {
        let usable = report.recommended_order.iter().filter(|id| !exclude.contains(&id.as_str()));
        let usable = usable.filter_map(|id| report.providers.iter().find(|of| of.provider_id == **id && of.status != "exhausted"));
        let mut routes = usable.filter_map(|of| {
            let Some(model) = &model else { return Some((of.provider_id.clone(), of.recommended_model.clone()?)) };
            let provider = providers.iter().find(|provider| provider.id == of.provider_id)?;
            let is_used_up = of.windows.iter().any(|window| {
                window.remaining_pct <= USED_UP_PERCENT && window.model.as_deref().is_some_and(|bucket| bucket_covers(bucket, model))
            });
            let offers_it = gov.is_model_enabled(&provider.id, model) && candidate_models_for(provider).contains(model);
            (offers_it && !is_used_up).then(|| (of.provider_id.clone(), model.clone()))
        });
        return routes.next().ok_or_else(|| {
            let what = model.map_or_else(String::new, |model| format!(" for the model `{model}`"));
            format!("No subscription has anything left{what} right now. {}", what_there_is(report, exclude))
        });
    };

    let Some(provider) = providers.iter().find(|provider| provider.id == id) else {
        return Err(format!("There is no provider `{id}`. {}", what_there_is(report, exclude)));
    };
    if !provider.enabled {
        return Err(format!(
            "{} (`{id}`) is switched off. The person can switch it on in Settings → Providers. {}",
            provider.display_name,
            what_there_is(report, exclude)
        ));
    }
    let is_on = |model: &String| gov.is_model_enabled(&id, model);
    let switched_on: Vec<String> = candidate_models_for(provider).into_iter().filter(is_on).collect();
    match model {
        Some(model) if is_on(&model) => Ok((id, model)),
        Some(model) => Err(format!(
            "The model `{model}` of {} is switched off. The person can switch it on in Settings → Models. Switched on there: {}.",
            provider.display_name,
            if switched_on.is_empty() { "none".into() } else { code_list(&switched_on) }
        )),
        None => match switched_on.into_iter().next() {
            Some(model) => Ok((id, model)),
            None => Err(format!("No model of {} is switched on. {}", provider.display_name, what_there_is(report, exclude))),
        },
    }
}

fn code_list(names: &[String]) -> String {
    names.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ")
}

fn what_there_is(report: &HeadroomReport, exclude: &[&str]) -> String {
    let all: Vec<String> = report
        .providers
        .iter()
        .map(|of| {
            let left = match (of.signed_in, of.remaining_pct) {
                (false, _) => "signed out".into(),
                _ if exclude.contains(&of.provider_id.as_str()) => "just refused".into(),
                _ if !report.recommended_order.contains(&of.provider_id) => "costs money for each request".into(),
                (_, None) if of.status == "exhausted" => "used up".into(),
                (_, None) => "doesn't say what is left".into(),
                (_, Some(left)) => format!("{left:.0}% left"),
            };
            let again = of.reset_at.as_deref().filter(|_| of.signed_in && matches!(of.status, "exhausted" | "low"));
            let again = again.and_then(|at| at.parse::<DateTime<Utc>>().ok());
            let again =
                again.map_or_else(String::new, |at| format!(", more on {}", at.with_timezone(&Local).format("%b %-d at %-I:%M %p")));
            format!("{} (`{}`): {left}{again}", of.name, of.provider_id)
        })
        .collect();
    if all.is_empty() {
        return "No subscription is set up. Add one in Settings → Providers.".into();
    }
    format!("There is {}. `{AUTO}` takes the one with the most left.", all.join("; "))
}

/// What every subscription has left. The limits are as fresh as the page shows them.
pub async fn current_headroom(state: &AppState) -> HeadroomReport {
    let providers = state.providers.read().expect("providers lock").clone();
    let frontier: Vec<_> = providers.iter().filter(|provider| provider.enabled && provider.provider_tier == "frontier").collect();
    let paid = futures::future::join_all(frontier.iter().map(|provider| nb_providers::paid_by(provider)));
    let (limits, signed_in, paid) =
        tokio::join!(crate::api::fetch_live_status_cached(state), crate::setup::signed_in_agents(&providers), paid);
    let paid_by_key = frontier.iter().zip(paid).filter(|(_, by)| *by == "key").map(|(provider, _)| provider.id.clone()).collect();
    // Nobody can sign in there, so it doesn't say that it is signed out.
    let is_missing = |provider: &&&ProviderInstanceConfig| provider.driver.cli().is_some() && provider.find_program().is_err();
    let not_installed = frontier.iter().filter(is_missing).map(|provider| provider.id.clone()).collect();
    let accounts = Accounts { signed_in, not_installed, paid_by_key };
    rank_frontier_providers(&providers, &limits, &accounts, &load_user_settings().model_governance, Utc::now())
}

/// `GET /api/usage/headroom`
pub async fn headroom_handler(State(state): State<Arc<AppState>>) -> Json<HeadroomReport> {
    Json(current_headroom(&state).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use nb_providers::{PoolQuota, QuotaWindowSummary};
    use serde_json::json;

    fn provider(id: &str, model: &str, enabled: bool) -> ProviderInstanceConfig {
        serde_json::from_value(json!({
            "id": id, "display_name": id.to_uppercase(), "driver": "cursor_cli", "enabled": enabled, "is_open_weight": false,
            "provider_tier": if id == "fleet-local" { "local" } else { "frontier" }, "default_model": model, "allowed_models": [model],
        }))
        .unwrap()
    }

    fn providers() -> Vec<ProviderInstanceConfig> {
        vec![
            provider("fleet-local", "local-coder", true),
            provider("one", "model-one", true),
            provider("two", "model-two", true),
            provider("three", "model-three", true),
            provider("off", "model-off", false),
        ]
    }

    fn window(label: &str, model: Option<&str>, left_percent: f64, resets_in_hours: i64) -> QuotaWindowSummary {
        QuotaWindowSummary {
            label: label.into(),
            model: model.map(String::from),
            left_percent,
            resets_at_utc: Some((now() + TimeDelta::hours(resets_in_hours)).to_rfc3339()),
            ..Default::default()
        }
    }

    fn now() -> DateTime<Utc> {
        "2026-12-24T12:00:00Z".parse().unwrap()
    }

    fn limits(pools: Vec<(&str, Vec<QuotaWindowSummary>)>) -> ClusterAndSubStatus {
        let pools = pools.into_iter().map(|(pool, windows)| PoolQuota { pool: pool.into(), windows, ..Default::default() }).collect();
        ClusterAndSubStatus { pools, ..Default::default() }
    }

    fn week(left: f64) -> Vec<QuotaWindowSummary> {
        vec![window("Weekly", None, left, 48)]
    }

    fn rank(limits: &ClusterAndSubStatus, accounts: &Accounts, gov: &ModelGovernanceConfig) -> HeadroomReport {
        rank_frontier_providers(&providers(), limits, accounts, gov, now())
    }

    fn pick(provider: Option<&str>, model: Option<&str>, exclude: &[&str], report: &HeadroomReport) -> Result<(String, String), String> {
        pick_best_route(provider, model, exclude, report, &providers(), &ModelGovernanceConfig::default())
    }

    fn route(provider: &str, model: &str) -> Result<(String, String), String> {
        Ok((provider.into(), model.into()))
    }

    #[test]
    fn one_that_is_not_installed_is_never_picked() {
        let accounts = Accounts { not_installed: HashSet::from(["one".into()]), ..Default::default() };
        let report = rank(&limits(vec![("two", week(5.0))]), &accounts, &ModelGovernanceConfig::default());
        assert_eq!(report.recommended_order, ["three", "two"]);
        assert_eq!(pick(None, None, &["three"], &report), route("two", "model-two"), "little is left there, but it is there");
    }

    #[test]
    fn the_most_left_comes_first_and_the_used_up_last() {
        let gov = ModelGovernanceConfig::default();
        let report = rank(&limits(vec![("one", week(2.0)), ("two", week(40.0)), ("three", week(94.0))]), &Accounts::default(), &gov);
        assert_eq!(report.recommended_order, ["three", "two", "one"]);
        let shown: Vec<_> = report.providers.iter().map(|of| (of.status, of.remaining_pct)).collect();
        assert_eq!(shown, [("available", Some(94.0)), ("available", Some(40.0)), ("exhausted", Some(2.0))]);
        assert!(!report.providers.iter().any(|of| of.provider_id == "off" || of.provider_id == "fleet-local"));
    }

    #[test]
    fn a_hub_names_all_its_accounts_and_still_goes_by_the_best_one() {
        let account = |name: &str, left| json!({ "name": name, "on": true, "left_percent": left, "windows": week(left) });
        let mut limits = limits(vec![("one", week(87.0)), ("two", week(60.0))]);
        limits.pools[0].subscriptions = serde_json::from_value(json!([account("a", 87.0), account("b", 0.0)])).unwrap();
        let report = rank(&limits, &Accounts::default(), &ModelGovernanceConfig::default());
        let hub = &report.providers[0];
        assert_eq!((hub.provider_id.as_str(), hub.status, hub.remaining_pct), ("one", "available", Some(87.0)));
        assert_eq!(report.recommended_order, ["one", "two", "three"]);
        let said = serde_json::to_value(&report).unwrap();
        let names: Vec<_> = said["providers"][0]["subscriptions"].as_array().unwrap().iter().map(|one| &one["name"]).collect();
        assert_eq!(names, ["a", "b"]);
        assert!(said["providers"][1].get("subscriptions").is_none());
    }

    #[test]
    fn who_does_not_say_is_not_used_up() {
        let gov = ModelGovernanceConfig::default();
        let report = rank(&limits(vec![("one", week(8.0)), ("three", week(50.0))]), &Accounts::default(), &gov);
        assert_eq!(report.recommended_order, ["three", "two", "one"], "unknown is better than nearly nothing");
        assert_eq!((report.providers[1].status, report.providers[1].remaining_pct), ("unknown", None));
        // The limits of an account with a similar name are not its own.
        let other = rank(&limits(vec![("tw", week(0.0)), ("two-hub", week(0.0))]), &Accounts::default(), &gov);
        assert!(other.providers.iter().all(|of| of.status == "unknown"), "{other:?}");
        // What was used up before a reset is not after it.
        let reset = rank(&limits(vec![("one", vec![window("5-hour", None, 0.0, -1)])]), &Accounts::default(), &gov);
        assert!(reset.providers.iter().all(|of| of.status == "unknown"), "{reset:?}");
    }

    #[test]
    fn equals_go_by_the_persons_order_and_the_shortest_limit_decides() {
        let gov = ModelGovernanceConfig { frontier_orchestrator_priority: vec!["two".into(), "three".into()], ..Default::default() };
        let same = limits(vec![("one", week(60.0)), ("two", week(60.0)), ("three", week(60.0))]);
        assert_eq!(rank(&same, &Accounts::default(), &gov).recommended_order, ["two", "three", "one"]);
        let five_hours = vec![window("Weekly", None, 90.0, 48), window("5-hour", None, 0.0, 3)];
        let report = rank(&limits(vec![("one", week(20.0)), ("two", five_hours), ("three", week(30.0))]), &Accounts::default(), &gov);
        assert_eq!(report.recommended_order, ["three", "one", "two"]);
        let two = &report.providers[2];
        assert_eq!((two.status, two.remaining_pct, two.windows.len()), ("exhausted", Some(0.0), 2));
        assert_eq!(two.reset_at, Some((now() + TimeDelta::hours(3)).to_rfc3339()));
    }

    #[test]
    fn signed_out_and_paid_ones_are_shown_and_never_chosen() {
        let accounts = Accounts {
            signed_in: HashMap::from([("three".to_string(), Some(false)), ("one".to_string(), None)]),
            paid_by_key: HashSet::from(["two".to_string()]),
            ..Default::default()
        };
        let report = rank(&limits(vec![("one", week(20.0)), ("three", week(99.0))]), &accounts, &ModelGovernanceConfig::default());
        assert_eq!((report.providers.len(), report.recommended_order.as_slice()), (3, &["one".to_string()][..]));
        assert_eq!(pick(Some("auto"), None, &[], &report), route("one", "model-one"));
        let nothing = pick(Some("auto"), None, &["one"], &report).unwrap_err();
        for part in ["(`three`): signed out", "(`two`): costs money for each request", "(`one`): just refused"] {
            assert!(nothing.contains(part), "{nothing}");
        }
        assert_eq!(pick(Some("two"), None, &[], &report), route("two", "model-two"), "the person or the agent named it");
    }

    #[test]
    fn auto_takes_the_subscription_with_the_most_left() {
        let gov = ModelGovernanceConfig::default();
        let report = rank(&limits(vec![("one", week(30.0)), ("two", week(80.0)), ("three", week(1.0))]), &Accounts::default(), &gov);
        assert_eq!(pick(Some("auto"), None, &[], &report), route("two", "model-two"));
        assert_eq!(pick(None, Some("auto"), &[], &report), route("two", "model-two"));
        assert_eq!(pick(Some("auto"), None, &["two"], &report), route("one", "model-one"));
        assert_eq!(pick(Some("auto"), Some("model-one"), &[], &report), route("one", "model-one"));
        assert!(pick(Some("auto"), None, &["one", "two"], &report).unwrap_err().contains("No subscription has anything left"));
        assert!(pick(Some("auto"), Some("model-three"), &[], &report).unwrap_err().contains("for the model `model-three`"));
    }

    #[test]
    fn a_provider_that_cannot_be_used_is_an_error_and_never_another_one() {
        let report = rank(&limits(vec![("one", week(30.0)), ("two", week(80.0))]), &Accounts::default(), &Default::default());
        let unknown = pick(Some("nonexistent-provider"), None, &[], &report).unwrap_err();
        assert!(unknown.contains("no provider `nonexistent-provider`") && unknown.contains("TWO (`two`): 80% left"), "{unknown}");
        assert!(!unknown.contains("fleet-local"), "{unknown}");
        let off = pick(Some("off"), None, &[], &report).unwrap_err();
        assert!(off.contains("OFF (`off`) is switched off"), "{off}");
        // Named, it runs there even when little is left: the numbers can be old.
        assert_eq!(pick(Some("three"), Some("another"), &[], &report), route("three", "another"));
    }

    #[test]
    fn a_model_that_is_switched_off_is_not_swapped_in_silence() {
        let gov = ModelGovernanceConfig { disabled_models: vec!["one::model-one".into()], ..Default::default() };
        let report = rank(&limits(vec![("one", week(90.0)), ("two", week(80.0))]), &Accounts::default(), &gov);
        let pick = |provider, model| pick_best_route(Some(provider), model, &[], &report, &providers(), &gov);
        assert_eq!(pick("auto", None), route("two", "model-two"), "nothing of the first one is switched on");
        assert!(pick("one", Some("model-one")).unwrap_err().contains("is switched off"));
        assert!(pick("one", None).unwrap_err().contains("No model of ONE is switched on"));
    }

    #[test]
    fn a_limit_for_some_models_leaves_the_others() {
        let mut all = providers();
        all[1].allowed_models = vec!["model-one".into(), "claude-x".into()];
        all[1].default_model = "claude-x".into();
        let of_one = vec![window("Weekly", None, 70.0, 48), window("Weekly (Claude/GPT)", Some("Claude/GPT"), 0.0, 48)];
        let gov = ModelGovernanceConfig::default();
        let report = rank_frontier_providers(&all, &limits(vec![("one", of_one)]), &Accounts::default(), &gov, now());
        let one = report.providers.iter().find(|of| of.provider_id == "one").unwrap();
        assert_eq!((one.status, one.remaining_pct, one.recommended_model.as_deref()), ("available", Some(70.0), Some("model-one")));
        assert!(pick_best_route(None, Some("claude-x"), &[], &report, &all, &gov).is_err());
    }

    #[test]
    fn it_is_told_in_the_agreed_form() {
        let report = rank(&limits(vec![("one", week(94.0))]), &Accounts::default(), &ModelGovernanceConfig::default());
        let first = &serde_json::to_value(&report).unwrap()["providers"][0];
        let reset = (now() + TimeDelta::hours(48)).to_rfc3339();
        let expected = json!({
            "provider_id": "one", "name": "ONE", "tier": "frontier", "signed_in": true, "status": "available",
            "remaining_pct": 94.0, "reset_at": reset, "recommended_model": "model-one",
            "windows": [{ "label": "Weekly", "model": null, "remaining_pct": 94.0, "reset_at": reset }],
        });
        assert_eq!(first, &expected);
    }
}
