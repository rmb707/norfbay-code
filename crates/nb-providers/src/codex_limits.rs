//! What is left of a Codex plan, as Codex itself reports it.

use crate::cli_bridges::has_own_server;
use crate::codex_server::CodexServer;
use crate::usage::{PoolQuota, compute_window_pace, format_pacific_reset, pool_from_windows};
use anyhow::Result;
use chrono::{DateTime, Utc};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig};
use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// Codex asks its maker for the limits, which is no place to knock every few seconds.
const FRESH: Duration = Duration::from_secs(180);

/// The limits of the Codex account in use here. An answer is kept for a while, and so is none.
pub(crate) async fn probe_codex_limits(providers: &[ProviderInstanceConfig]) -> Option<PoolQuota> {
    static KEPT: Mutex<Option<(PathBuf, Instant, Option<PoolQuota>)>> = Mutex::const_new(None);
    let provider = providers.iter().find(|p| p.enabled && p.driver == ProviderDriverKind::CodexCli && !has_own_server(p))?;
    let program = provider.find_program().ok()?;
    // Held while asking, so that Codex is asked once and a slow answer never replaces a newer one.
    let mut kept = KEPT.lock().await;
    if let Some((asked, at, pool)) = kept.as_ref()
        && *asked == program
        && at.elapsed() < FRESH
    {
        return pool.clone();
    }
    let answer = tokio::time::timeout(Duration::from_secs(10), ask(provider)).await;
    let pool = match answer {
        Ok(Ok(answer)) => pool_of(&provider.id, &answer, Utc::now()),
        Ok(Err(error)) => {
            tracing::debug!("Codex did not tell its limits: {error:#}");
            None
        }
        Err(_) => None,
    };
    *kept = Some((program, Instant::now(), pool.clone()));
    pool
}

async fn ask(provider: &ProviderInstanceConfig) -> Result<Value> {
    let mut server = CodexServer::start(provider, &std::env::temp_dir(), false, &[], None, None).await?;
    let limits = server.call("account/rateLimits/read", Value::Null).await;
    server.stop().await;
    limits
}

fn pool_of(provider_id: &str, answer: &Value, now: DateTime<Utc>) -> Option<PoolQuota> {
    let main = &answer["rateLimits"];
    // Some models have a limit of their own beside the one of the plan.
    let others = answer["rateLimitsByLimitId"].as_object().into_iter().flatten();
    let others = others.filter(|(id, _)| main["limitId"] != id.as_str());
    let named = others.map(|(id, limit)| (limit, Some(limit["limitName"].as_str().unwrap_or(id).to_string())));
    let mut windows = Vec::new();
    for (limit, model) in std::iter::once((main, None)).chain(named) {
        for kind in ["primary", "secondary"] {
            let window = &limit[kind];
            let (Some(used), Some(minutes)) = (window["usedPercent"].as_f64(), window["windowDurationMins"].as_u64()) else { continue };
            let resets = window["resetsAt"].as_i64().and_then(|at| DateTime::from_timestamp(at, 0));
            let mut label = span(minutes);
            if let Some(model) = &model {
                label = format!("{label} ({model})");
            }
            let id = format!("{}-{kind}", limit["limitId"].as_str().unwrap_or(provider_id));
            let (utc, pacific) = (resets.map(|at| at.to_rfc3339()), resets.map(format_pacific_reset));
            windows.push(compute_window_pace(now, &id, &label, model.clone(), used, 100.0 - used, minutes, utc, pacific));
        }
    }
    let used_up = main["rateLimitReachedType"].is_string();
    (!windows.is_empty()).then(|| pool_from_windows(provider_id.to_string(), windows, None, None, None, used_up))
}

fn span(minutes: u64) -> String {
    match minutes {
        10_080 => "Weekly".into(),
        1_440 => "Daily".into(),
        40_320..=44_640 => "Monthly".into(),
        _ if minutes.is_multiple_of(1_440) => format!("{}-day", minutes / 1_440),
        _ if minutes.is_multiple_of(60) => format!("{}-hour", minutes / 60),
        _ => format!("{minutes}-minute"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn limits_come_with_their_span_and_what_is_left() {
        let now = Utc::now();
        let limit = |id: &str, name: Value, used: i64| {
            json!({ "limitId": id, "limitName": name, "rateLimitReachedType": null,
                "primary": { "usedPercent": used, "windowDurationMins": 300, "resetsAt": now.timestamp() + 3600 },
                "secondary": { "usedPercent": 40, "windowDurationMins": 10080, "resetsAt": null } })
        };
        let main = limit("codex", Value::Null, 25);
        let answer = json!({ "rateLimits": main, "rateLimitsByLimitId": { "codex": main, "codex_mini": limit("codex_mini", json!("Codex Mini"), 90) } });
        let pool = pool_of("codex", &answer, now).unwrap();
        let seen: Vec<(&str, f64)> = pool.windows.iter().map(|w| (w.label.as_str(), w.left_percent)).collect();
        assert_eq!(seen, [("5-hour", 75.0), ("Weekly", 60.0), ("5-hour (Codex Mini)", 10.0), ("Weekly (Codex Mini)", 60.0)]);
        assert_eq!((pool.pool.as_str(), pool.left_percent, pool.status.as_str()), ("codex", Some(60.0), "healthy"));
        assert!(pool.windows[0].resets_at_utc.is_some() && pool.windows[1].resets_at_utc.is_none(), "an unknown reset stays unknown");
    }

    #[test]
    fn a_plan_that_is_used_up_says_so_and_no_limits_are_no_pool() {
        let used_up = json!({ "rateLimits": { "rateLimitReachedType": "rate_limit_reached",
            "primary": { "usedPercent": 100, "windowDurationMins": 300, "resetsAt": null },
            "secondary": { "usedPercent": 40, "windowDurationMins": 10080, "resetsAt": null } } });
        assert_eq!(pool_of("codex", &used_up, Utc::now()).unwrap().status, "exhausted");
        let none = json!({ "rateLimits": { "primary": null, "secondary": null, "credits": { "hasCredits": true, "unlimited": true } } });
        assert!(pool_of("codex", &none, Utc::now()).is_none());
    }
}
