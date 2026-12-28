//! Questions about a key to the maker it belongs to.

use nb_core::ProviderInstanceConfig;
use nb_core::makers::{Service, service_at};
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

/// Asks with a key. The address is one NB Code made itself, and a redirect would take the key somewhere else.
pub(crate) async fn ask(url: &str, key: &str) -> Result<Value, Refusal> {
    static CLIENT: LazyLock<Client> = LazyLock::new(|| {
        let client = Client::builder().redirect(redirect::Policy::none()).timeout(Duration::from_secs(10));
        client.build().expect("a client without a proxy or certificate of its own")
    });
    let other = |what: String| Refusal::Other(what);
    let response = CLIENT.get(url).bearer_auth(key).send().await.map_err(|_| other("It could not be reached".into()))?;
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

pub(crate) const UNREADABLE: &str = "It answered in a way NB Code doesn't know";

/// The host of the plan, for a provider that is a GLM Coding Plan.
pub(crate) fn glm_plan_host(provider: &ProviderInstanceConfig) -> Option<&'static str> {
    match service_at(provider.base_url.as_deref()?)? {
        (Service::GlmPlan, host) => Some(host),
        _ => None,
    }
}

pub(crate) fn glm_quota_url(host: &str) -> String {
    format!("https://{host}/api/monitor/usage/quota/limit")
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
}
