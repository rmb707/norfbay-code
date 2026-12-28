//! Questions about a key to the maker it belongs to.

use crate::cli_bridges::claude_address;
use chrono::{DateTime, Local};
use nb_core::ProviderInstanceConfig;
use nb_core::makers::{Service, service_at};
use regex::{Regex, RegexBuilder};
use reqwest::{Client, redirect};
use serde_json::Value;
use std::sync::LazyLock;
use std::time::Duration;

/// Why a maker said nothing about a key. Neither has the key in it, nor what the maker wrote.
#[derive(Debug, PartialEq)]
pub(crate) enum Refusal {
    Key,
    Other(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Key => f.write_str("It did not accept the key. Enter it again in Settings → Providers."),
            Self::Other(why) => write!(f, "{why}."),
        }
    }
}

/// Asks with a key. The address is one NB Code made itself, and a redirect would take the key somewhere else.
pub(crate) async fn ask(url: &str, key: &str) -> Result<Value, Refusal> {
    static CLIENT: LazyLock<Client> = LazyLock::new(|| {
        let client = Client::builder().redirect(redirect::Policy::none()).timeout(Duration::from_secs(10));
        client.build().expect("a client without a proxy or certificate of its own")
    });
    let other = |what: String| Refusal::Other(what);
    #[cfg(debug_assertions)]
    let url = &stand_in(url, std::env::var("NB_TEST_MAKERS").ok());
    // Mistral's guides name the second header, and its description of the API the first.
    let response =
        CLIENT.get(url).bearer_auth(key).header("x-api-key", key).send().await.map_err(|_| other("It could not be reached".into()))?;
    let status = response.status();
    if [401, 403].contains(&status.as_u16()) {
        return Err(Refusal::Key);
    }
    if !status.is_success() {
        return Err(other(format!("It answered with error {}", status.as_u16())));
    }
    let said: Value = response.json().await.map_err(|_| other(UNREADABLE.into()))?;
    // Z.ai says no with a normal status.
    match said["code"].as_i64() {
        Some(1000..=1004) => Err(Refusal::Key),
        _ if said["success"] == false || said["status"] == false => Err(other("It gave no answer about this key".into())),
        _ => Ok(said),
    }
}

/// Where a browser check has a stand-in for all makers: on this computer, with the maker's host as the first folder. The
/// app that people install is built without this, so nothing there can send their keys to another place.
#[cfg(debug_assertions)]
fn stand_in(url: &str, at: Option<String>) -> String {
    match at.filter(|at| at.starts_with("http://127.0.0.1:")).zip(url.strip_prefix("https://")) {
        Some((at, rest)) => format!("{at}/{rest}"),
        None => url.into(),
    }
}

pub(crate) const UNREADABLE: &str = "It answered in a way NB Code doesn't know";

/// The host of the plan, for a Claude Code that is sent to a GLM Coding Plan.
pub(crate) fn glm_plan_host(provider: &ProviderInstanceConfig) -> Option<&'static str> {
    match service_at(&claude_address(provider)?)? {
        (Service::GlmPlan, host) => Some(host),
        _ => None,
    }
}

pub(crate) fn glm_quota_url(host: &str) -> String {
    format!("https://{host}/api/monitor/usage/quota/limit")
}

const STOPPED: &str = " stopped here: ";

/// Whether an error is one of `used_up`, which needs no more explaining.
pub(crate) fn is_explained(error: &str) -> bool {
    error.contains(STOPPED)
}

/// What to tell someone whose limit or credit at one of these makers is used up: which one, and when it is back if the
/// answer says so. `None` for any other refusal. Most send it as 402, some as 429, which otherwise only means "slower".
pub(crate) fn used_up(address: &str, name: &str, status: Option<u16>, said: &str) -> Option<String> {
    static CODE: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(?:"(?:code|type)"\s*:\s*"?|\[)(1\d{3}|23\d\d)\b"#));
    static OF_MISTRAL: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"(organization|workspace|user group|user|api key) spending limit of ([\d.,]+ ?[a-z]{3})\b"));
    static OF_GLM: LazyLock<Regex> = LazyLock::new(|| pattern(r"limit reached for (\d+) (hour|day|week|month)"));

    let (service, _) = service_at(address)?;
    let code: u32 = CODE.captures(said).and_then(|found| found[1].parse().ok()).unwrap_or_default();
    let what = match (service, code) {
        (Service::Mistral, 2302) => {
            return Some(format!("{name}{STOPPED}the last payment failed, which you can settle under Billing in its console."));
        }
        (Service::Mistral, 2300) => "your monthly spending cap".to_string(),
        (Service::Mistral, 2303) => "the API budget of your plan".into(),
        (Service::Mistral, 2308) => "the credit on your account".into(),
        (Service::Mistral, 2309..=2313) => match OF_MISTRAL.captures(said) {
            Some(found) => format!("the {} spending limit of {}", found[1].to_lowercase().replace("api", "API"), &found[2]),
            None => "a spending limit".into(),
        },
        (Service::Mistral, 2314) => {
            return Some(format!("{name}{STOPPED}your plan includes no use of the API, only a subscription or credit does."));
        }
        (Service::Glm | Service::GlmPlan, 1113) => "the credit on your account".into(),
        (Service::Glm | Service::GlmPlan, 1309) => return Some(format!("{name}{STOPPED}your plan has expired.")),
        (Service::Glm | Service::GlmPlan, 1308) => match OF_GLM.captures(said) {
            Some(found) => format!("the {}-{} limit", &found[1], found[2].to_lowercase()),
            None => "a limit of your plan".into(),
        },
        (Service::Glm | Service::GlmPlan, 1310) => "the weekly or monthly limit".into(),
        (Service::Glm | Service::GlmPlan, 1316..=1321) => "a limit of your plan".into(),
        (Service::Kimi, _) if status == Some(402) || said.contains("exceeded_current_quota_error") => "the credit on your account".into(),
        (Service::DeepSeek, _) if status == Some(402) => "the credit on your account".into(),
        _ if status == Some(402) => "a limit of your account".into(),
        _ => return None,
    };
    let back = back_at(said).map_or(String::new(), |at| format!(" and resets {at}"));
    Some(format!("{name}{STOPPED}{what} is used up{back}."))
}

/// When a limit is back, as an answer says it. A time without a zone stays as it is written.
fn back_at(said: &str) -> Option<String> {
    static STAMP: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"\bresets?\b[^\d\n]{0,20}(\d{4}-\d\d-\d\d[T ]\d\d:\d\d(?::\d\d)?)((?:\.\d+)?(?:Z|[+-]\d\d:\d\d))?"));
    static WORDS: LazyLock<Regex> = LazyLock::new(|| pattern(r"\bresets?\s+((?:at|on|in)\s+\w[\w:,+/ -]{1,48}\w)"));
    if let Some(found) = STAMP.captures(said) {
        let Some(zone) = found.get(2) else { return Some(format!("at {} (it names no time zone)", &found[1])) };
        let at = DateTime::parse_from_rfc3339(&format!("{}{}", &found[1], zone.as_str())).ok()?;
        return Some(at.with_timezone(&Local).format("%b %-d at %-I:%M %p").to_string());
    }
    WORDS.captures(said).map(|found| found[1].to_string())
}

fn pattern(text: &str) -> Regex {
    RegexBuilder::new(text).case_insensitive(true).build().expect("a pattern that was tested")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::{answer, server};

    #[tokio::test]
    async fn a_refusal_says_neither_the_key_nor_what_the_maker_wrote() {
        let key = "sk-not-a-real-key";
        let other = |text: &str| Err(Refusal::Other(text.into()));
        for (status, headers, body, expected) in [
            (200, "", r#"{"code":200,"success":true,"data":{}}"#, Ok(serde_json::json!({ "code": 200, "success": true, "data": {} }))),
            (200, "", r#"{"code":1001,"msg":"sk-not-a-real-key","success":false}"#, Err(Refusal::Key)),
            (200, "", r#"{"code":500,"msg":"sk-not-a-real-key","success":false}"#, other("It gave no answer about this key")),
            (401, "", "sk-not-a-real-key", Err(Refusal::Key)),
            (500, "", "sk-not-a-real-key", other("It answered with error 500")),
            (200, "", "<html>", other(UNREADABLE)),
            (302, "Location: http://127.0.0.1:9/\r\n", "", other("It answered with error 302")),
        ] {
            let (url, _asked) = server(vec![answer(status, headers, body)]).await;
            assert_eq!(ask(&url, key).await, expected, "{status} {body}");
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_stand_in_is_on_this_computer() {
        let at = |at: &str| stand_in("https://api.z.ai/api/x", Some(at.into()));
        assert_eq!(at("http://127.0.0.1:7411"), "http://127.0.0.1:7411/api.z.ai/api/x");
        assert_eq!(at("https://example.com"), "https://api.z.ai/api/x");
        assert_eq!(stand_in("https://api.z.ai/api/x", None), "https://api.z.ai/api/x");
    }

    #[test]
    fn a_used_up_limit_is_named_with_its_reset_in_one_sentence() {
        let stamp = "2027-01-01T00:00:00Z";
        let local = DateTime::parse_from_rfc3339(stamp).unwrap().with_timezone(&Local).format("%b %-d at %-I:%M %p");
        let mistral = |code: u32, text: &str| format!(r#"{{"message":"{text}","type":"billing","code":"{code}"}}"#);
        for (address, status, said, expected) in [
            (
                "https://api.mistral.ai/v1/chat/completions",
                402,
                mistral(2310, &format!("Workspace spending limit of 50 EUR reached. It resets at {stamp}.")),
                format!("the workspace spending limit of 50 EUR is used up and resets {local}."),
            ),
            ("https://api.mistral.ai/v1", 402, mistral(2313, "API key spending limit of 5.50 USD reached."), "the API key spending limit of 5.50 USD is used up.".into()),
            ("https://api.mistral.ai/v1", 402, mistral(2300, "Customer monthly spending limit reached."), "your monthly spending cap is used up.".into()),
            ("https://api.mistral.ai/v1", 402, mistral(2308, "Out of credits."), "the credit on your account is used up.".into()),
            ("https://api.mistral.ai/v1", 402, "Payment required".into(), "a limit of your account is used up.".into()),
            (
                "https://api.z.ai/api/anthropic",
                429,
                r#"API Error: 429 {"type":"error","error":{"code":"1308","message":"Usage limit reached for 5 hour. Your limit will reset at 2026-12-29 10:00:00"}}"#.into(),
                "the 5-hour limit is used up and resets at 2026-12-29 10:00:00 (it names no time zone).".into(),
            ),
            ("https://api.z.ai/api/paas/v4", 429, r#"{"error":{"code":"1113","message":"Insufficient balance"}}"#.into(), "the credit on your account is used up.".into()),
            (
                "https://api.moonshot.cn/v1",
                429,
                r#"{"error":{"message":"Account balance is insufficient","type":"exceeded_current_quota_error"}}"#.into(),
                "the credit on your account is used up.".into(),
            ),
            ("https://api.kimi.ai/coding/v1", 402, "It resets in 3 hours.".into(), "a limit of your account is used up and resets in 3 hours.".into()),
            ("https://api.deepseek.com/v1", 402, r#"{"error":{"message":"Insufficient Balance"}}"#.into(), "the credit on your account is used up.".into()),
        ] {
            assert_eq!(used_up(address, "Mine", Some(status), &said), Some(format!("Mine stopped here: {expected}")), "{said}");
        }
        for (address, status, said) in [
            ("https://api.mistral.ai/v1", 429, "Requests rate limit exceeded"),
            ("https://api.z.ai/api/paas/v4", 429, r#"{"error":{"code":"1302","message":"Rate limit reached for requests"}}"#),
            ("https://api.moonshot.ai/v1", 429, r#"{"error":{"type":"rate_limit_reached_error"}}"#),
            ("https://example.com/v1", 402, "Payment required"),
        ] {
            assert_eq!(used_up(address, "Mine", Some(status), said), None, "{said}");
        }
    }
}
