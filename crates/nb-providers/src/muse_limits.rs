//! What is left of a Muse plan, as Muse Code itself reports it (`muse usage --json`).
use crate::cli_bridges::has_own_server;
use crate::cli_status::ask;
use crate::usage::{PoolQuota, compute_window_pace, format_pacific_reset, pool_from_windows};
use anyhow::Context;
use chrono::{DateTime, Utc};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig};
use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// Muse asks its maker for the limits, which is no place to knock every few seconds.
const FRESH: Duration = Duration::from_secs(300);

fn parse_json_output(printed: &str) -> anyhow::Result<Value> {
    let trimmed = printed.trim();
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return Ok(value);
    }
    for line in trimmed.lines().rev() {
        let candidate = line.trim();
        if candidate.starts_with('{')
            && candidate.ends_with('}')
            && let Ok(value) = serde_json::from_str::<Value>(candidate)
        {
            return Ok(value);
        }
    }
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}'))
        && end > start
        && let Ok(value) = serde_json::from_str::<Value>(&trimmed[start..=end])
    {
        return Ok(value);
    }
    anyhow::bail!("Muse Code printed something that isn't its usage")
}

/// The limits of the Muse account in use here. An answer is kept for a while, and so is none.
pub(crate) async fn probe_muse_limits(providers: &[ProviderInstanceConfig]) -> Option<PoolQuota> {
    static KEPT: Mutex<Option<(PathBuf, Instant, Option<PoolQuota>)>> = Mutex::const_new(None);
    let provider = providers.iter().find(|p| p.enabled && p.driver == ProviderDriverKind::MuseCli && !has_own_server(p))?;
    let program = provider.find_program().ok()?;
    let mut kept = KEPT.lock().await;
    if let Some((asked, at, pool)) = kept.as_ref()
        && *asked == program
        && at.elapsed() < FRESH
    {
        return pool.clone();
    }
    let pool = match tokio::time::timeout(Duration::from_secs(15), ask(provider, &["usage", "--json"])).await {
        Ok(Ok(answer)) => answer
            .success()
            .and_then(|printed| parse_json_output(&printed).context("Muse Code printed something that isn't its usage"))
            .map(|answer: Value| pool_of(&provider.id, &answer, Utc::now()))
            .unwrap_or_else(|error| {
                tracing::debug!("Muse Code did not tell its limits: {error:#}");
                None
            }),
        Ok(Err(error)) => {
            tracing::debug!("Muse Code did not tell its limits: {error:#}");
            None
        }
        Err(_) => None,
    };
    *kept = Some((program, Instant::now(), pool.clone()));
    pool
}

/// The snapshot itself, wherever in the answer it sits: `usage --json` carries
/// it under `allowance`, and the service carries it under `subs_usage`.
fn snapshot(answer: &Value) -> Option<&Value> {
    let holds = |value: &Value| value.get("window").is_some() || value.get("weekly").is_some();
    if holds(answer) {
        return Some(answer);
    }
    ["allowance", "subs_usage", "subscription", "usage"].into_iter().find_map(|key| answer.get(key).filter(|value| holds(value)))
}

/// A window's figures, whichever spelling Muse used: `usage --json` speaks
/// camelCase (`usedPercent`, `resetsAtMs`), the service snake_case.
fn figures(window: &Value) -> (Option<f64>, Option<&Value>, Option<u64>) {
    let used = window["usedPercent"].as_f64().or_else(|| window["used_percent"].as_f64());
    let reset = ["resetsAtMs", "resets_at", "resetsAt"].into_iter().find_map(|key| {
        let value = &window[key];
        (!value.is_null()).then_some(value)
    });
    let minutes = window["windowDurationMins"].as_u64().or_else(|| window["window_duration_mins"].as_u64());
    (used, reset, minutes)
}

fn resets(at: &Value) -> Option<DateTime<Utc>> {
    if let Some(text) = at.as_str() {
        return DateTime::parse_from_rfc3339(text).ok().map(|at| at.to_utc());
    }
    let number = at.as_i64()?;
    // Seconds, unless there are far too many of them for that.
    let (seconds, rest) = if number > 10_000_000_000 { (number / 1000, (number % 1000) as u32 * 1_000_000) } else { (number, 0) };
    DateTime::from_timestamp(seconds, rest)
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

fn pool_of(provider_id: &str, answer: &Value, now: DateTime<Utc>) -> Option<PoolQuota> {
    let Some(usage) = snapshot(answer) else {
        if answer["reason"].as_str() == Some("server_sent_no_usage") {
            return Some(PoolQuota {
                pool: provider_id.to_string(),
                status: "healthy".into(),
                note: Some("Fresh window — no use yet".into()),
                ..Default::default()
            });
        }
        return None;
    };
    let mut windows = Vec::new();
    let short = &usage["window"];
    let (used, reset, minutes) = figures(short);
    if let Some(used) = used {
        // The CLI says how much is used and when it comes back, not how long the
        // window is; like its peers, that window runs five hours.
        let minutes = minutes.unwrap_or(300);
        let at = reset.and_then(resets);
        let (utc, pacific) = (at.map(|at| at.to_rfc3339()), at.map(format_pacific_reset));
        windows.push(compute_window_pace(now, "window", &span(minutes), None, used, 100.0 - used, minutes, utc, pacific));
    }
    let weekly = &usage["weekly"];
    let (used, reset, _) = figures(weekly);
    if let Some(used) = used {
        let at = reset.and_then(resets);
        let (utc, pacific) = (at.map(|at| at.to_rfc3339()), at.map(format_pacific_reset));
        windows.push(compute_window_pace(now, "weekly", "Weekly", None, used, 100.0 - used, 10_080, utc, pacific));
    }
    let used_up = windows.iter().any(|window| window.used_percent >= 100.0);
    (!windows.is_empty()).then(|| pool_from_windows(provider_id.to_string(), windows, None, None, None, used_up))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn limits_come_with_their_span_and_what_is_left() {
        let now = Utc::now();
        let resets = (now + chrono::TimeDelta::hours(2)).to_rfc3339();
        let answer = json!({ "tier": "max",
            "window": { "used_percent": 25.0, "window_duration_mins": 300, "resets_at": resets },
            "weekly": { "used_percent": 40.0, "resets_at": null } });
        let pool = pool_of("muse", &answer, now).unwrap();
        let seen: Vec<(&str, f64)> = pool.windows.iter().map(|w| (w.label.as_str(), w.left_percent)).collect();
        assert_eq!(seen, [("5-hour", 75.0), ("Weekly", 60.0)]);
        assert_eq!((pool.pool.as_str(), pool.left_percent, pool.status.as_str()), ("muse", Some(60.0), "healthy"));
        assert!(pool.windows[0].resets_at_utc.is_some() && pool.windows[1].resets_at_utc.is_none(), "an unknown reset stays unknown");
    }

    #[test]
    fn a_nested_snapshot_and_epoch_resets_still_read() {
        let now = Utc::now();
        let at = (now.timestamp() + 3600) * 1000;
        let answer = json!({ "subs_usage": { "window": { "used_percent": 100.0, "window_duration_mins": 300, "resets_at": at },
            "weekly": { "used_percent": 10.0, "resets_at": now.timestamp() + 7200 } } });
        let pool = pool_of("muse", &answer, now).unwrap();
        assert_eq!(pool.status, "exhausted");
        assert!(pool.windows.iter().all(|window| window.resets_at_utc.is_some()));
    }

    #[test]
    fn the_cli_own_answer_reads() {
        // Exactly what `muse usage --json` printed on 2026-12-24.
        let now = DateTime::from_timestamp_millis(1_798_108_165_794).unwrap();
        let answer = json!({ "schemaVersion": 1,
            "allowance": { "tier": "Muse Code Power Usage",
                "window": { "usedPercent": 74, "resetsAtMs": 1_798_117_574_000_i64 },
                "weekly": { "usedPercent": 28, "resetsAtMs": 1_798_416_000_000_i64 },
                "asOfMs": 1_798_108_165_794_i64, "source": "mint" },
            "reason": null, "hint": null });
        let pool = pool_of("muse", &answer, now).expect("the CLI answer is a pool");
        let seen: Vec<(&str, f64)> = pool.windows.iter().map(|w| (w.label.as_str(), w.left_percent)).collect();
        assert_eq!(seen, [("5-hour", 26.0), ("Weekly", 72.0)]);
        assert!(pool.windows.iter().all(|window| window.resets_at_utc.is_some()));
    }

    #[test]
    fn no_snapshot_is_no_pool() {
        assert!(pool_of("muse", &json!({ "tier": "max" }), Utc::now()).is_none());
        assert!(pool_of("muse", &json!({ "window": null, "weekly": null }), Utc::now()).is_none());
    }

    #[test]
    fn fresh_window_and_updater_banner_parse_cleanly() {
        let printed = "Muse Code updated 1.5.1 -> 1.5.5\n{\"schemaVersion\":1,\"allowance\":null,\"reason\":\"server_sent_no_usage\"}\n";
        let value = parse_json_output(printed).expect("strips updater banner");
        let pool = pool_of("muse", &value, Utc::now()).expect("fresh window is healthy");
        assert_eq!(pool.status, "healthy");
        assert!(pool.error.is_none());
        assert_eq!(pool.note.as_deref(), Some("Fresh window — no use yet"));
        assert!(parse_json_output("Muse Code updated only, no json").is_err());
    }
}
