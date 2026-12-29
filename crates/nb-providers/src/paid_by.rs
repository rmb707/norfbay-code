//! Who pays for a provider's requests: an API key costs money each time, a plan is paid already, and a
//! model on this computer is free.
use crate::cli_bridges::has_own_server;
use crate::cli_status::ask;
use nb_core::makers::Service;
use nb_core::{ProviderDriverKind, ProviderInstanceConfig};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Someone may sign in another way in the meantime.
const FRESH: Duration = Duration::from_secs(30 * 60);

static KNOWN: LazyLock<Mutex<HashMap<String, (Instant, &'static str)>>> = LazyLock::new(Mutex::default);

fn remember(provider_id: &str, paid_by: &'static str) {
    KNOWN.lock().unwrap_or_else(|e| e.into_inner()).insert(provider_id.into(), (Instant::now(), paid_by));
}

/// `key`, `plan` or `local`.
pub async fn paid_by(provider: &ProviderInstanceConfig) -> &'static str {
    if nb_core::infer_provider_tier(provider) == "local" {
        return "local";
    }
    if provider.driver == ProviderDriverKind::AcpAgent {
        // An agent doesn't say how its account pays. With a key saved for it, each request costs.
        let has_key = nb_core::agents::added_agent(&provider.id).is_some_and(|agent| !agent.secrets.is_empty());
        return if has_key { "key" } else { "plan" };
    }
    if provider.driver.cli().is_none() {
        let service = provider.base_url.as_deref().and_then(nb_core::makers::service_at);
        return if service.is_some_and(|(service, _)| service == Service::KimiCode) { "plan" } else { "key" };
    }
    // Only these two also work with a key. What the user's own server pays for them, nobody but the user knows.
    if has_own_server(provider) || !matches!(provider.driver, ProviderDriverKind::ClaudeCli | ProviderDriverKind::CodexCli) {
        return "plan";
    }
    let known = KNOWN.lock().unwrap_or_else(|e| e.into_inner()).get(&provider.id).copied();
    let Some((when, paid_by)) = known else { return ask_cli(provider).await };
    if when.elapsed() > FRESH {
        remember(&provider.id, paid_by);
        let provider = provider.clone();
        tokio::spawn(async move { ask_cli(&provider).await });
    }
    paid_by
}

async fn ask_cli(provider: &ProviderInstanceConfig) -> &'static str {
    let args = if provider.driver == ProviderDriverKind::ClaudeCli { ["auth", "status"] } else { ["login", "status"] };
    let said = ask(provider, &args).await.map(|answer| answer.printed + &answer.notes).unwrap_or_default();
    let paid_by = if says_key(&said) { "key" } else { "plan" };
    remember(&provider.id, paid_by);
    paid_by
}

/// Claude Code prints `"authMethod": "api_key"`; Codex "API key configured", or "Logged in using an API key".
fn says_key(said: &str) -> bool {
    let said = said.to_lowercase();
    said.contains("\"api_key\"") || said.contains("api key configured") || said.contains("using an api key")
}

#[cfg(test)]
// Most of these run a shell script in place of the real tool.
#[cfg_attr(not(unix), allow(unused_imports, dead_code))]
mod tests {
    use super::*;
    use crate::cli_bridges::tests::Fake;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_key_costs_and_a_plan_does_not() {
        for (driver, said, expected) in [
            (ProviderDriverKind::ClaudeCli, r#"{ "loggedIn": true, "authMethod": "api_key", "apiKeySource": "ANTHROPIC_API_KEY" }"#, "key"),
            (ProviderDriverKind::ClaudeCli, r#"{ "loggedIn": true, "authMethod": "claude.ai", "subscriptionType": "max" }"#, "plan"),
            (ProviderDriverKind::CodexCli, "API key configured - sk-p***ab", "key"),
            (ProviderDriverKind::CodexCli, "Logged in using an API key - sk-p***ab", "key"),
            (ProviderDriverKind::CodexCli, "Logged in using ChatGPT", "plan"),
            (ProviderDriverKind::CursorCli, "", "plan"),
        ] {
            let mut fake = Fake::new(driver, &format!("echo '{said}'"));
            fake.provider.id = nb_core::new_id("fake");
            assert_eq!(paid_by(&fake.provider).await, expected, "{said}");
            assert_eq!(paid_by(&fake.provider).await, expected);
            assert!(fake.saw("args").matches("status").count() <= 1, "asked once");
        }
        let mut own_server = Fake::new(ProviderDriverKind::ClaudeCli, "echo '\"api_key\"'");
        own_server.provider.id = "team-hub".into();
        assert_eq!(paid_by(&own_server.provider).await, "plan");
        let mut kimi = own_server.provider.clone();
        (kimi.id, kimi.driver) = ("kimi".into(), ProviderDriverKind::OpenAiCompat);
        for (address, expected) in [("https://api.kimi.ai/coding/v1", "plan"), ("https://api.moonshot.ai/v1", "key")] {
            kimi.base_url = Some(address.into());
            assert_eq!(paid_by(&kimi).await, expected, "{address}");
        }
    }
}
