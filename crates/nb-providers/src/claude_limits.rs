//! What is left of a Claude plan, as Claude Code itself reports it.
use crate::cli_bridges::has_own_server;
use crate::cli_process::CliProcess;
use crate::cli_status::command;
use crate::usage::{PoolQuota, compute_window_pace, format_pacific_reset, pool_from_windows};
use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// Claude Code asks its maker for the limits, which is no place to knock every few seconds.
const FRESH: Duration = Duration::from_secs(300);

/// The limits of the Claude account in use here. An answer is kept for a while, and so is none.
pub(crate) async fn probe_claude_limits(providers: &[ProviderInstanceConfig]) -> Option<PoolQuota> {
    static KEPT: Mutex<Option<(PathBuf, Instant, Option<PoolQuota>)>> = Mutex::const_new(None);
    let provider = providers.iter().find(|p| p.enabled && p.driver == ProviderDriverKind::ClaudeCli && !has_own_server(p))?;
    let program = provider.find_program().ok()?;
    let mut kept = KEPT.lock().await;
    if let Some((asked, at, pool)) = kept.as_ref()
        && *asked == program
        && at.elapsed() < FRESH
    {
        return pool.clone();
    }
    let pool = match tokio::time::timeout(Duration::from_secs(10), ask(provider)).await {
        Ok(Ok(answer)) => pool_of(&provider.id, &answer["rate_limits"], Utc::now()),
        Ok(Err(error)) => {
            tracing::debug!("Claude Code did not tell its limits: {error:#}");
            None
        }
        Err(_) => None,
    };
    *kept = Some((program, Instant::now(), pool.clone()));
    pool
}

async fn ask(provider: &ProviderInstanceConfig) -> Result<Value> {
    let mut cmd = command(provider)?;
    cmd.args(["--print", "--verbose", "--input-format", "stream-json", "--output-format", "stream-json"]);
    // Nobody is starting a session, so nothing of the user's should run.
    cmd.args(["--strict-mcp-config", "--no-session-persistence", "--settings", r#"{"disableAllHooks":true}"#]);
    let mut cli = CliProcess::start(&mut cmd)?;
    for (id, subtype) in [("hello", "initialize"), ("limits", "get_usage")] {
        cli.send(format!("{}\n", json!({ "type": "control_request", "request_id": id, "request": { "subtype": subtype } })));
    }
    while let Some(event) = cli.next().await? {
        if event["type"] == "control_response" && event["response"]["request_id"] == "limits" {
            cli.stop().await;
            return Ok(event["response"]["response"].clone());
        }
    }
    bail!("{}", cli.last_notes().await)
}

fn pool_of(provider_id: &str, limits: &Value, now: DateTime<Utc>) -> Option<PoolQuota> {
    let whole = [("five_hour", "5-hour", 300, None), ("seven_day", "Weekly", 10_080, None)];
    let whole = whole.map(|(id, label, minutes, model)| (id.to_string(), label.to_string(), minutes, model, &limits[id]));
    // Some models have a weekly limit of their own beside the one of the plan.
    let scoped = limits["model_scoped"].as_array().into_iter().flatten().filter_map(|limit| {
        let model = limit["display_name"].as_str()?;
        Some((format!("seven_day_{model}"), format!("Weekly ({model})"), 10_080, Some(model.to_string()), limit))
    });
    let mut windows = Vec::new();
    for (id, label, minutes, model, limit) in whole.into_iter().chain(scoped) {
        let Some(used) = limit["utilization"].as_f64() else { continue };
        let resets = limit["resets_at"].as_str().and_then(|at| DateTime::parse_from_rfc3339(at).ok()).map(|at| at.to_utc());
        let (utc, pacific) = (resets.map(|at| at.to_rfc3339()), resets.map(format_pacific_reset));
        windows.push(compute_window_pace(now, &id, &label, model, used, 100.0 - used, minutes, utc, pacific));
    }
    let used_up = ["five_hour", "seven_day"].iter().any(|id| limits[id]["utilization"].as_f64().is_some_and(|used| used >= 100.0));
    (!windows.is_empty()).then(|| pool_from_windows(provider_id.to_string(), windows, None, None, None, used_up))
}

#[cfg(test)]
// Most of these run a shell script in place of the real tool.
#[cfg_attr(not(unix), allow(unused_imports, dead_code))]
mod tests {
    use super::*;
    use crate::cli_bridges::tests::Fake;

    #[cfg(unix)]
    /// As Claude Code 2.1 answers it.
    #[tokio::test]
    async fn limits_come_with_what_is_left_and_when_they_reset() {
        let resets = (Utc::now() + chrono::TimeDelta::hours(2)).to_rfc3339();
        let answer = json!({ "type": "control_response", "response": { "subtype": "success", "request_id": "limits", "response": {
            "subscription_type": "max", "rate_limits_available": true, "rate_limits": {
                "five_hour": { "utilization": 25, "resets_at": resets }, "seven_day": { "utilization": 40.5, "resets_at": null },
                "model_scoped": [{ "display_name": "Fable", "utilization": 90, "resets_at": null }], "extra_usage": null } } } });
        let hello = json!({ "type": "control_response", "response": { "subtype": "success", "request_id": "hello", "response": {} } });
        let fake = Fake::new(ProviderDriverKind::ClaudeCli, &format!("echo '{hello}'\necho '{answer}'\nsleep 5"));
        let said = ask(&fake.provider).await.unwrap();
        let pool = pool_of("claude", &said["rate_limits"], Utc::now()).unwrap();
        let seen: Vec<(&str, f64)> = pool.windows.iter().map(|w| (w.label.as_str(), w.left_percent)).collect();
        assert_eq!(seen, [("5-hour", 75.0), ("Weekly", 59.5), ("Weekly (Fable)", 10.0)]);
        assert!(pool.windows[0].resets_at_utc.is_some() && pool.windows[1].resets_at_utc.is_none(), "an unknown reset stays unknown");
        assert_eq!((pool.pool.as_str(), pool.status.as_str()), ("claude", "healthy"));
        assert!(pool_of("claude", &Value::Null, Utc::now()).is_none(), "a key has no limits of this kind");
    }
}
