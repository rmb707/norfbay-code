//! What is left of a Kimi Code plan and of a GLM Coding Plan, as their makers say it for the key.
//!
//! Neither describes its answer anywhere, and both changed it before. So only what is understood counts, and a limit that
//! isn't in the answer is named as missing: an open week next to a month nobody mentions is not an open plan.

use crate::cli_bridges::{claude_address, own_server};
use crate::makers::{Refusal, UNREADABLE, ask, glm_quota_url};
use crate::openai_compat::resolve_runtime_api_key;
use crate::usage::{PoolQuota, QuotaWindowSummary, compute_window_pace, format_pacific_reset, num, pool_from_windows};
use chrono::{DateTime, TimeDelta, Utc};
use nb_core::makers::{Service, glm_plan_problem, service_at};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// These figures move slowly, and the makers count every question.
const FRESH: Duration = Duration::from_secs(300);

const HOURS: u64 = 300;
const WEEK: u64 = 10_080;
const MONTH: u64 = 43_200;

/// By provider, address and key: another key is another plan.
static KEPT: LazyLock<Mutex<HashMap<String, (Instant, Duration, PoolQuota)>>> = LazyLock::new(Mutex::default);

/// The plans among these providers. An answer is kept for a while, and so is none, unless it has to be `fresh`.
pub(crate) async fn probe_plan_limits(providers: &[ProviderInstanceConfig], fresh: bool) -> Vec<PoolQuota> {
    let plans = providers.iter().filter(|p| p.enabled).filter_map(plan_of);
    futures::future::join_all(plans.map(|(provider, service, url, key)| async move {
        let account = format!("{} {url} {}", provider.id, key.as_deref().unwrap_or_default());
        let kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner).get(&account).cloned();
        if let Some((.., pool)) = kept.filter(|(at, good_for, _)| !fresh && at.elapsed() < *good_for) {
            return pool;
        }
        let said = match key {
            Ok(key) => ask(&url, &key).await,
            Err(refusal) => Err(refusal),
        };
        let now = Utc::now();
        let pool = pool_of(&provider.id, service, said, now);
        KEPT.lock().unwrap_or_else(PoisonError::into_inner).insert(account, (Instant::now(), good_for(&pool, now), pool.clone()));
        pool
    }))
    .await
}

/// The limits of a plan at this moment, for one that just refused: none when its maker doesn't say. `None` for a provider
/// without such a plan.
pub async fn plan_now(provider: &ProviderInstanceConfig) -> Option<Vec<QuotaWindowSummary>> {
    Some(probe_plan_limits(std::slice::from_ref(provider), true).await.pop()?.windows)
}

/// How long an answer counts: until the first of its limits starts over, and not long when it says nothing.
fn good_for(pool: &PoolQuota, now: DateTime<Utc>) -> Duration {
    let resets = pool.windows.iter().filter_map(|w| DateTime::parse_from_rfc3339(w.resets_at_utc.as_deref()?).ok());
    let first = resets.filter_map(|at| (at.to_utc() - now).to_std().ok()).filter(|until| !until.is_zero()).min();
    let usual = if pool.error.is_some() { Duration::from_secs(60) } else { FRESH };
    first.map_or(usual, |until| until.min(usual))
}

/// Where to ask about a provider's plan, with the key that goes there.
fn plan_of(provider: &ProviderInstanceConfig) -> Option<(&ProviderInstanceConfig, Service, String, Result<String, Refusal>)> {
    let is_claude = provider.driver == ProviderDriverKind::ClaudeCli;
    let address = if is_claude { claude_address(provider)? } else { provider.base_url.clone()? };
    if !matches!(service_at(&address)?.0, Service::KimiCode | Service::GlmPlan) || glm_plan_problem(&provider.driver, &address).is_some() {
        return None;
    }
    // Its own settings can send Claude Code somewhere else, and the key is for there.
    let (address, key) = match is_claude.then(|| own_server(provider)) {
        Some(Ok((address, key))) => (address, key.ok_or(Refusal::Key)),
        // The plan is there all the same, and what it has left is unknown.
        Some(Err(_)) => (address, Err(Refusal::Other("Its key could not be read".into()))),
        None => (address, resolve_runtime_api_key(provider).ok_or(Refusal::Key)),
    };
    let (service, host) = service_at(&address)?;
    let url = match service {
        Service::KimiCode => format!("https://{host}/coding/v1/usages"),
        Service::GlmPlan if is_claude => glm_quota_url(host),
        _ => return None,
    };
    Some((provider, service, url, key))
}

fn pool_of(id: &str, service: Service, said: Result<Value, Refusal>, now: DateTime<Utc>) -> PoolQuota {
    let nothing = |status: &str, error: String| PoolQuota {
        pool: id.into(),
        status: status.into(),
        error: Some(error),
        observed_at: Some(now.to_rfc3339()),
        ..Default::default()
    };
    let said = match said {
        Ok(said) => said,
        Err(refusal) => return nothing(if refusal == Refusal::Key { "signed_out" } else { "error" }, refusal.to_string()),
    };
    let (found, others, expected) = match service {
        Service::KimiCode => kimi(&said, now),
        _ => glm(&said, now),
    };
    let mut missing: Vec<String> =
        expected.iter().filter(|minutes| !found.iter().any(|w| w.duration_minutes == **minutes)).map(|m| label(*m).into()).collect();
    missing.extend(others.unknown.then(|| "Another limit".to_string()));
    let read = !found.is_empty() || others.tools.is_some();
    let mut pool = pool_from_windows(id.into(), found, None, None, None, false);
    // It holds up some tools, but no message.
    pool.windows.extend(others.tools);
    if !read {
        pool = nothing("not_reported", format!("{UNREADABLE}."));
    }
    PoolQuota { missing, observed_at: Some(now.to_rfc3339()), ..pool }
}

fn label(minutes: u64) -> &'static str {
    match minutes {
        HOURS => "5-hour",
        WEEK => "Weekly",
        _ => "Monthly",
    }
}

/// What an answer has besides the limits of the plan itself.
#[derive(Default)]
struct Others {
    tools: Option<QuotaWindowSummary>,
    /// There is a limit nobody knows how to read.
    unknown: bool,
}

type Found = (Vec<QuotaWindowSummary>, Others, &'static [u64]);

fn window(minutes: u64, used: f64, reset: Option<DateTime<Utc>>, now: DateTime<Utc>) -> QuotaWindowSummary {
    // A reset that is further away than the limit is long belongs to something else.
    let reset = reset.filter(|at| *at - now <= TimeDelta::minutes((minutes + minutes / 10) as i64));
    let id = match minutes {
        HOURS => "5h",
        WEEK => "weekly",
        _ => "monthly",
    };
    let pacific = reset.map(format_pacific_reset);
    compute_window_pace(now, id, label(minutes), None, used, 100.0 - used, minutes, reset.map(|at| at.to_rfc3339()), pacific)
}

fn time_of(value: &Value) -> Option<DateTime<Utc>> {
    if let Some(text) = value.as_str() {
        return DateTime::parse_from_rfc3339(text).ok().map(|at| at.to_utc());
    }
    DateTime::from_timestamp_millis(value.as_i64()?)
}

fn kimi(said: &Value, now: DateTime<Utc>) -> Found {
    let mut others = Others::default();
    let mut read: Vec<(u64, f64, Option<DateTime<Utc>>)> = Vec::new();

    // Shares of each limit, as the newer answer has them.
    for (name, about) in said["usages"].as_object().into_iter().flatten() {
        let minutes = match name.as_str() {
            "limit_5h" => HOURS,
            "limit_7d" => WEEK,
            "limit_month_total" => MONTH,
            // How the month was used, not a limit of its own.
            "limit_month_code" => continue,
            _ => {
                others.unknown = true;
                continue;
            }
        };
        if let Some(share) = num(about.get("used_ratio")).filter(|share| (0.0..=1.0).contains(share)) {
            read.push((minutes, share * 100.0, time_of(&about["reset_time"])));
        }
    }

    // Counts, as the older one has them: the week by itself, and the others with their length.
    let counts = |about: &Value| {
        let limit = num(about.get("limit")).filter(|limit| *limit > 0.0)?;
        let used = num(about.get("used")).or_else(|| Some(limit - num(about.get("remaining"))?)).filter(|used| *used >= 0.0)?;
        let reset = ["resetTime", "resetAt", "reset_time", "reset_at"].iter().find_map(|key| time_of(&about[*key]));
        Some(((used / limit * 100.0).min(100.0), reset))
    };
    read.extend(counts(&said["usage"]).map(|(used, reset)| (WEEK, used, reset)));
    for limit in said["limits"].as_array().into_iter().flatten() {
        let length = limit["window"]["duration"].as_u64().unwrap_or_default();
        let minutes = match limit["window"]["timeUnit"].as_str() {
            Some("TIME_UNIT_MINUTE") => length,
            Some("TIME_UNIT_HOUR") => length.saturating_mul(60),
            Some("TIME_UNIT_DAY") => length.saturating_mul(1_440),
            _ => 0,
        };
        let minutes = if (40_320..=44_640).contains(&minutes) { MONTH } else { minutes };
        if ![HOURS, WEEK, MONTH].contains(&minutes) {
            others.unknown = true;
        } else if let Some((used, reset)) = counts(&limit["detail"]) {
            read.push((minutes, used, reset));
        }
    }

    let expected = &[HOURS, WEEK, MONTH];
    let fullest = |minutes: &u64| {
        // Both answers can come at once, and then the less hopeful one counts.
        read.iter().filter(|(length, ..)| length == minutes).max_by(|a, b| a.1.total_cmp(&b.1))
    };
    let windows = expected.iter().filter_map(fullest).map(|(minutes, used, reset)| window(*minutes, *used, *reset, now)).collect();
    (windows, others, expected)
}

fn glm(said: &Value, now: DateTime<Utc>) -> Found {
    let mut others = Others::default();
    let mut windows: Vec<QuotaWindowSummary> = Vec::new();
    for limit in said["data"]["limits"].as_array().into_iter().flatten() {
        let used = num(limit.get("percentage")).filter(|used| *used >= 0.0).map(|used| used.min(100.0));
        let reset = time_of(&limit["nextResetTime"]);
        let minutes = match (limit["type"].as_str(), limit["unit"].as_u64(), limit["number"].as_u64()) {
            (Some("TOKENS_LIMIT"), Some(3), Some(5)) => HOURS,
            (Some("TOKENS_LIMIT"), Some(6), Some(1)) => WEEK,
            (Some("TIME_LIMIT"), Some(5), Some(1)) => {
                others.tools = used.map(|used| QuotaWindowSummary {
                    id: "tool_calls".into(),
                    label: "Monthly tool calls".into(),
                    model: Some("tool calls".into()),
                    ..window(MONTH, used, reset, now)
                });
                continue;
            }
            _ => {
                others.unknown = true;
                continue;
            }
        };
        windows.extend(used.map(|used| window(minutes, used, reset, now)));
    }
    windows.sort_by_key(|window| window.duration_minutes);
    (windows, others, &[HOURS, WEEK])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: &str = "2026-12-28T12:00:00Z";

    fn read(service: Service, said: Value) -> PoolQuota {
        pool_of("plan", service, Ok(said), NOW.parse().unwrap())
    }

    fn left(pool: &PoolQuota) -> Vec<(&str, f64)> {
        pool.windows.iter().map(|window| (window.label.as_str(), window.left_percent.round())).collect()
    }

    #[test]
    fn the_older_answer_of_kimi_has_no_month_and_says_so() {
        let pool = read(
            Service::KimiCode,
            json!({
                "usage": { "limit": "2048", "used": "512", "remaining": "1536", "resetTime": "2026-12-31T15:23:13.716839300Z" },
                "limits": [{ "window": { "duration": 300, "timeUnit": "TIME_UNIT_MINUTE" },
                    "detail": { "limit": "200", "remaining": 50, "resetTime": "2026-12-28T13:33:02Z" } }],
            }),
        );
        assert_eq!(left(&pool), [("5-hour", 25.0), ("Weekly", 75.0)]);
        assert_eq!((pool.left_percent, pool.status.as_str()), (Some(75.0), "healthy"));
        assert_eq!(pool.missing, ["Monthly"]);
    }

    #[test]
    fn a_used_up_month_of_kimi_goes_before_an_open_week() {
        let month = json!({ "used_ratio": 1.0, "reset_time": "2027-01-17T00:00:00Z" });
        let pool = read(
            Service::KimiCode,
            json!({ "usages": {
                "limit_5h": { "used_ratio": 1, "reset_time": "2026-12-28T14:00:00Z" },
                "limit_7d": { "used_ratio": 0.2, "reset_time": "2026-12-31T00:00:00Z" },
                "limit_month_total": month,
                "limit_month_code": { "used_ratio": 0.9 },
            } }),
        );
        assert_eq!(left(&pool), [("5-hour", 0.0), ("Weekly", 80.0), ("Monthly", 0.0)]);
        assert_eq!((pool.status.as_str(), pool.left_percent, pool.window_label.as_deref()), ("exhausted", Some(0.0), Some("Monthly")));
        assert!(pool.resets_at_utc.unwrap().starts_with("2027-01-17"), "the five hours alone don't bring it back");
        assert!(pool.missing.is_empty());
    }

    #[test]
    fn of_two_answers_of_kimi_the_less_hopeful_one_counts() {
        let pool = read(
            Service::KimiCode,
            json!({ "usage": { "limit": 100, "used": 90 }, "usages": { "limit_7d": { "used_ratio": 0.1 }, "limit_year": {} } }),
        );
        assert_eq!(left(&pool), [("Weekly", 10.0)]);
        assert_eq!(pool.missing, ["5-hour", "Monthly", "Another limit"]);
    }

    #[test]
    fn glm_counts_its_tool_calls_apart() {
        let tokens = |unit: u64, number: u64, used: f64, reset: &str| {
            let at = reset.parse::<DateTime<Utc>>().unwrap().timestamp_millis();
            json!({ "type": "TOKENS_LIMIT", "unit": unit, "number": number, "percentage": used, "nextResetTime": at })
        };
        let tools = json!({ "type": "TIME_LIMIT", "unit": 5, "number": 1, "usage": 1000, "currentValue": 1000, "percentage": 100 });
        let limits = json!([tools, tokens(6, 1, 40.0, "2027-01-02T00:00:00Z"), tokens(3, 5, 12.0, "2026-12-28T15:00:00Z")]);
        let pool = read(Service::GlmPlan, json!({ "code": 200, "success": true, "data": { "limits": limits, "level": "pro" } }));
        assert_eq!(left(&pool), [("5-hour", 88.0), ("Weekly", 60.0), ("Monthly tool calls", 0.0)]);
        assert_eq!((pool.status.as_str(), pool.left_percent), ("healthy", Some(60.0)));
        assert!(pool.missing.is_empty() && pool.resets_at_utc.unwrap().starts_with("2027-01-02"));

        let pool = read(Service::GlmPlan, json!({ "data": { "limits": [tools] } }));
        assert_eq!((pool.left_percent, pool.left_now(NOW.parse().unwrap()), pool.is_used_up(NOW.parse().unwrap())), (None, None, false));
        assert_eq!(pool.missing, ["5-hour", "Weekly"]);
    }

    #[test]
    fn what_is_not_understood_is_unknown_and_neither_full_nor_empty() {
        for (service, said) in [
            (Service::KimiCode, json!({})),
            (Service::KimiCode, json!([1, 2])),
            (Service::KimiCode, json!({ "usage": { "limit": 0, "used": 0 }, "limits": "none" })),
            (Service::KimiCode, json!({ "usage": { "limit": 100 } })),
            (
                Service::KimiCode,
                json!({ "usages": { "limit_5h": { "used_ratio": 35 }, "limit_7d": { "used_ratio": -1 }, "limit_month_total": null } }),
            ),
            (Service::GlmPlan, json!({ "data": { "limits": [] } })),
            (Service::GlmPlan, json!({ "data": { "limits": [{ "type": "TOKENS_LIMIT", "unit": 3, "number": 5 }] } })),
            (Service::GlmPlan, json!({ "data": { "limits": [{ "type": "CREDITS", "unit": 9, "number": 1, "percentage": 100 }] } })),
        ] {
            let pool = read(service, said.clone());
            assert_eq!((pool.left_percent, pool.status.as_str(), pool.windows.len()), (None, "not_reported", 0), "{said}");
            assert!(pool.missing.len() >= 2 && pool.error.is_some(), "{said}");
        }
    }

    #[test]
    fn a_reset_that_cannot_be_right_is_left_out() {
        let of = |reset: Value| read(Service::KimiCode, json!({ "usages": { "limit_5h": { "used_ratio": 0.5, "reset_time": reset } } }));
        assert_eq!(of(json!("2027-03-01T00:00:00Z")).windows[0].resets_at_utc, None);
        assert_eq!(of(json!("soon")).windows[0].resets_at_utc, None);
        assert!(of(json!("2026-12-28T16:59:00Z")).windows[0].resets_at_utc.is_some());
    }

    #[test]
    fn an_answer_counts_only_until_the_first_limit_is_back() {
        let of = |hours: &str| {
            let week = json!({ "used_ratio": 0.2, "reset_time": "2026-12-31T00:00:00Z" });
            read(Service::KimiCode, json!({ "usages": { "limit_5h": { "used_ratio": 1, "reset_time": hours }, "limit_7d": week } }))
        };
        let now = NOW.parse().unwrap();
        assert_eq!(good_for(&of("2026-12-28T12:01:30Z"), now), Duration::from_secs(90));
        assert_eq!(good_for(&of("2026-12-28T14:00:00Z"), now), FRESH);
        assert_eq!(good_for(&of("2026-12-28T11:59:00Z"), now), FRESH, "that one is over");
        let silent = pool_of("plan", Service::KimiCode, Err(Refusal::Other("It could not be reached".into())), now);
        assert!(good_for(&silent, now) < FRESH);
    }

    #[test]
    fn a_refused_key_and_a_silent_maker_are_not_the_same() {
        let of = |why| pool_of("plan", Service::KimiCode, Err(why), NOW.parse().unwrap());
        assert_eq!(of(Refusal::Key).status, "signed_out");
        let silent = of(Refusal::Other("It could not be reached".into()));
        assert_eq!((silent.status.as_str(), silent.error.as_deref()), ("error", Some("It could not be reached.")));
    }

    #[test]
    fn a_key_goes_only_to_the_plan_it_belongs_to() {
        let asked = |driver: &str, address: &str| {
            let provider: ProviderInstanceConfig = serde_json::from_value(json!({
                "id": "mine", "display_name": "Mine", "driver": driver, "enabled": true, "is_open_weight": false,
                "base_url": address, "api_key_ref": "env:PATH", "default_model": "", "allowed_models": [],
            }))
            .unwrap();
            plan_of(&provider).map(|(_, _, url, key)| (url, key.is_ok()))
        };
        let at = |url: &str| Some((url.to_string(), true));
        assert_eq!(asked("open_ai_compat", "https://api.kimi.com/coding/v1"), at("https://api.kimi.com/coding/v1/usages"));
        assert_eq!(asked("open_ai_compat", "https://api.kimi.ai/coding/v1/"), at("https://api.kimi.ai/coding/v1/usages"));
        assert_eq!(
            asked("claude_cli", "https://open.bigmodel.cn/api/anthropic"),
            at("https://open.bigmodel.cn/api/monitor/usage/quota/limit")
        );
        for (driver, address) in [
            ("open_ai_compat", "http://api.kimi.ai/coding/v1"),
            ("open_ai_compat", "https://api.kimi.ai.example.com/coding/v1"),
            ("open_ai_compat", "https://example.com/coding/v1"),
            ("open_ai_compat", "https://api.moonshot.ai/v1"),
            ("open_ai_compat", "https://api.z.ai/api/paas/v4"),
            ("claude_cli", "https://api.z.ai:444/api/anthropic"),
        ] {
            assert_eq!(asked(driver, address), None, "{address}");
        }
        // Nor to the plan of the form when Claude Code is sent somewhere else.
        let mut sent_away: ProviderInstanceConfig = serde_json::from_value(json!({
            "id": "mine", "display_name": "Mine", "driver": "claude_cli", "enabled": true, "is_open_weight": false,
            "base_url": "https://api.z.ai/api/anthropic", "default_model": "", "allowed_models": [],
        }))
        .unwrap();
        assert!(plan_of(&sent_away).is_some());
        sent_away.extra_body = Some(json!({ "env": { "ANTHROPIC_BASE_URL": "https://mine.example", "ANTHROPIC_AUTH_TOKEN": "x" } }));
        assert!(plan_of(&sent_away).is_none());
    }
}
