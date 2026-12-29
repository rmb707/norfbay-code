//! Moves what somebody set up in T3 Code into NB Code's own settings, once. After that NB Code never looks there again,
//! so T3 Code can be changed or deleted. Its own files stay as they are.

use crate::domain::{ProviderDriverKind, ProviderInstanceConfig};
use crate::settings::{PersistedUserSettings, edit_user_settings, merge_providers_with_settings, save_user_settings};
use anyhow::{Context, Result};
use serde_json::{Map, Value, json};
use std::path::Path;

/// How a provider in the saved settings pointed to a key that stayed with T3 Code.
const KEY_IN_T3: &str = "t3_settings:";

/// For somebody new: from now on nothing comes over by itself, only when they ask for it.
pub fn only_when_asked() -> Result<()> {
    let mut settings = edit_user_settings();
    if settings.left_t3 {
        return Ok(());
    }
    settings.left_t3 = true;
    settings.t3_not_asked = true;
    save_user_settings(&settings)
}

/// Does nothing the second time, unless the person asks for it. While the keychain is locked, nothing is changed and the
/// next start tries again. A key that isn't there any more doesn't keep the others: the person is asked for it when it
/// is needed. Returns how many providers came over.
pub fn bring_providers(userdata: &Path, asked: bool) -> Result<usize> {
    let mut settings = edit_user_settings();
    if settings.left_t3 && !asked {
        return Ok(0);
    }
    let settings_file = userdata.join("settings.json");
    let raw = match std::fs::read_to_string(&settings_file) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && asked => "{}".into(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e).with_context(|| format!("{} could not be read", settings_file.display())),
    };
    let t3: Value = serde_json::from_str(&raw).with_context(|| format!("{} is damaged", settings_file.display()))?;
    let installed = crate::t3_import::installed_providers();
    let brought = move_into(&mut settings, &t3, &installed, &Keys { read: &crate::keychain::read, save: &crate::keychain::write })?;
    settings.left_t3 = true;
    settings.t3_not_asked = false;
    save_user_settings(&settings)?;
    Ok(brought)
}

/// Where secrets are read and saved.
struct Keys<'a> {
    read: &'a dyn Fn(&str, Option<&str>) -> Result<Option<String>>,
    save: &'a dyn Fn(&str, &str, &str) -> Result<()>,
}

fn move_into(settings: &mut PersistedUserSettings, t3: &Value, installed: &[ProviderInstanceConfig], keys: &Keys) -> Result<usize> {
    for provider in &mut settings.custom_providers {
        let Some(id) = provider.api_key_ref.as_deref().and_then(|key| key.strip_prefix(KEY_IN_T3)) else { continue };
        provider.api_key_ref = keep_api_key(t3, id, &provider.id, keys)?;
    }
    // Saved in the settings once, but its address and key were still read from T3 Code at every start.
    for provider in &mut settings.custom_providers {
        let is_cli = matches!(provider.driver, ProviderDriverKind::ClaudeCli | ProviderDriverKind::CodexCli);
        if is_cli && provider.base_url.is_none() && provider.api_key_ref.is_none() && provider.extra_body.is_none() {
            keep_server(t3, provider, keys)?;
        }
    }

    let theirs = crate::t3_import::t3_providers(t3);
    let fleet = crate::fleet();
    let wanted = |provider: &ProviderInstanceConfig| {
        theirs.iter().any(|t| t.id == provider.id)
            && !fleet.is_local_alias(&provider.id)
            && !settings.custom_providers.iter().any(|own| own.id == provider.id)
            // One that is found on this computer needs nothing from T3 Code, except the way to a server of its own.
            && (goes_to_own_server(t3, provider) || !installed.iter().any(|found| found.id == provider.id))
    };
    let mut brought: Vec<ProviderInstanceConfig> =
        merge_providers_with_settings(theirs.clone(), settings).into_iter().filter(wanted).collect();
    for provider in &mut brought {
        match provider.driver {
            ProviderDriverKind::ClaudeCli | ProviderDriverKind::CodexCli => keep_server(t3, provider, keys)?,
            _ => {
                if provider.api_key_ref.take().is_some() {
                    provider.api_key_ref = keep_api_key(t3, &provider.id, &provider.id, keys)?;
                }
                if provider.driver == ProviderDriverKind::OpenAiCompat {
                    provider.home_path = None;
                }
            }
        }
    }
    let count = brought.len();
    settings.custom_providers.extend(brought);
    Ok(count)
}

fn goes_to_own_server(t3: &Value, provider: &ProviderInstanceConfig) -> bool {
    matches!(provider.driver, ProviderDriverKind::ClaudeCli | ProviderDriverKind::CodexCli)
        && (provider.home_path.is_some() || !environment(t3, &provider.id).is_empty())
}

fn instance<'a>(t3: &'a Value, id: &str) -> &'a Value {
    &t3["providerInstances"][id]
}

fn environment<'a>(t3: &'a Value, id: &str) -> &'a [Value] {
    instance(t3, id)["environment"].as_array().map_or(&[], Vec::as_slice)
}

fn keep_api_key(t3: &Value, t3_id: &str, id: &str, keys: &Keys) -> Result<Option<String>> {
    let entry = instance(t3, t3_id);
    let key = [&entry["settings"]["apiKey"], &entry["config"]["apiKey"]].into_iter().find(|key| !key.is_null());
    let Some(key) = key else { return Ok(None) };
    let secret = [key.as_str(), key["value"].as_str()].into_iter().flatten().find(|key| !is_blank(key)).map(String::from);
    let secret = match secret {
        Some(secret) => secret,
        None if key.is_object() => {
            match secret_of(t3, key, keys).with_context(|| format!("the key of {id} could not be read from the keychain"))? {
                Some(secret) => secret,
                None => return Ok(Some(place_of(id))),
            }
        }
        None => return Ok(None),
    };
    keep_secret(id, id, secret.trim(), keys).map(Some)
}

/// The address and the key go where the settings of NB Code show them, other variables beside them.
fn keep_server(t3: &Value, provider: &mut ProviderInstanceConfig, keys: &Keys) -> Result<()> {
    let (address_name, key_name) = if provider.driver == ProviderDriverKind::ClaudeCli {
        ("ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN".to_string())
    } else {
        ("OPENAI_BASE_URL", codex_server(provider.home_path.as_deref()).and_then(|server| server.key_name).unwrap_or_default())
    };
    let mut others = Map::new();
    for item in environment(t3, &provider.id) {
        let Some(name) = item["name"].as_str() else { continue };
        let plain = [item["value"].as_str(), item["value"]["value"].as_str()].into_iter().flatten().find(|value| !is_blank(value));
        let hidden = item["secret"].is_object() || item["valueRedacted"] == true || item["sensitive"] == true;
        let value = match plain {
            Some(value) => Some(value.to_string()),
            None => secret_of(t3, &item["secret"], keys)
                .with_context(|| format!("{name} of {} could not be read from the keychain", provider.display_name))?,
        };
        let Some(value) = value else {
            // T3 Code can also keep it where only it can read it. Pointing to where it belongs has the person asked for it.
            // Without that, the agent would go to their server with its login at the maker.
            if hidden && name == key_name {
                provider.api_key_ref = Some(place_of(&provider.id));
            }
            continue;
        };
        if name == address_name {
            provider.base_url = Some(value);
        } else if name == key_name {
            provider.api_key_ref = Some(keep_secret(&provider.id, &provider.id, &value, keys)?);
        } else if hidden {
            others.insert(name.into(), json!({ "secret": keep_secret(&format!("{}.{name}", provider.id), &provider.id, &value, keys)? }));
        } else {
            others.insert(name.into(), value.into());
        }
    }
    if !others.is_empty() {
        provider.extra_body = Some(json!({ "env": others }));
    }
    Ok(())
}

fn keep_secret(name: &str, account: &str, secret: &str, keys: &Keys) -> Result<String> {
    (keys.save)(&format!("dev.nbcode.provider.{name}"), account, secret)?;
    Ok(place_of(name))
}

fn place_of(name: &str) -> String {
    format!("keychain:dev.nbcode.provider.{name}")
}

/// Empty, or the stars that stand for a hidden key.
fn is_blank(value: &str) -> bool {
    value.trim().chars().all(|c| matches!(c, '*' | 'x' | '.'))
}

/// A secret that T3 Code keeps in the macOS Keychain, as one field of a JSON text. An error when the keychain is locked.
fn secret_of(t3: &Value, secret: &Value, keys: &Keys) -> Result<Option<String>> {
    let place = &t3["secretProviders"][secret["provider"].as_str().unwrap_or_default()];
    let config = &place["config"];
    let (true, Some(service)) = (place["kind"] == "mac_keychain_json_token", config["service"].as_str()) else { return Ok(None) };
    let saved = (keys.read)(service, secret["reference"].as_str())?;
    Ok(saved.and_then(|saved| token_in(&saved, config["encoding"] == "base64-json")))
}

fn token_in(saved: &str, encoded: bool) -> Option<String> {
    use base64::Engine;
    let text = if encoded {
        String::from_utf8(base64::engine::general_purpose::STANDARD.decode(saved.split_whitespace().collect::<String>()).ok()?).ok()?
    } else {
        saved.into()
    };
    let token = serde_json::from_str::<Value>(&text).ok()?["token"].as_str()?.to_string();
    (!token.is_empty() && token.len() <= 16384).then_some(token)
}

/// The server that the `config.toml` in a home of Codex sends it to.
#[derive(Debug, PartialEq)]
pub struct CodexServer {
    pub base_url: String,
    /// The variable in which Codex looks for the key.
    pub key_name: Option<String>,
}

pub fn codex_server(home: Option<&str>) -> Option<CodexServer> {
    let home = home?;
    let home = match home.strip_prefix("~/") {
        Some(rest) => std::env::home_dir()?.join(rest),
        None => home.into(),
    };
    let config: toml::Value = toml::from_str(&std::fs::read_to_string(home.join("config.toml")).ok()?).ok()?;
    let server = config.get("model_providers")?.get(config.get("model_provider")?.as_str()?)?;
    let text = |name: &str| server.get(name).and_then(|value| value.as_str()).map(String::from);
    Some(CodexServer { base_url: text("base_url")?, key_name: text("env_key") })
}

/// The address Codex goes to by the `config.toml` in this folder. The profile chosen there goes before the rest.
pub fn codex_goes_to(home: &Path) -> Option<String> {
    let config: toml::Value = toml::from_str(&std::fs::read_to_string(home.join("config.toml")).ok()?).ok()?;
    let profile = config.get("profile").and_then(|name| config.get("profiles")?.get(name.as_str()?));
    let server = profile.and_then(|profile| profile.get("model_provider")).or_else(|| config.get("model_provider"))?;
    Some(config.get("model_providers")?.get(server.as_str()?)?.get("base_url")?.as_str()?.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn no_keychain(_: &str, _: Option<&str>) -> Result<Option<String>> {
        Ok(None)
    }

    #[test]
    fn hubs_come_over_with_their_keys_and_nothing_points_back() {
        let home = std::env::temp_dir().join(crate::new_id("codex-home"));
        std::fs::create_dir_all(&home).unwrap();
        let config = "model_provider = \"mine\"\n[model_providers.mine]\nbase_url = \"https://hub.example/v1\"\nenv_key = \"HUB_KEY\"\n";
        std::fs::write(home.join("config.toml"), config).unwrap();
        let t3 = json!({ "providerInstances": {
            "claude-second": { "driver": "claudeAgent", "enabled": true, "config": { "homePath": "/tmp/hub" }, "environment": [
                { "name": "ANTHROPIC_BASE_URL", "value": "https://hub.example" },
                { "name": "ANTHROPIC_AUTH_TOKEN", "value": "k1", "sensitive": true },
                { "name": "API_TIMEOUT_MS", "value": "9" },
                { "name": "OTHER_KEY", "value": "k2", "sensitive": true } ] },
            "codex-second": { "driver": "codex", "enabled": true, "config": { "homePath": home }, "environment": [{ "name": "HUB_KEY", "value": "k3" }] },
            "router": { "driver": "fleet", "enabled": true, "config": { "baseUrl": "https://r.example/v1", "apiKey": "k4" } },
            "claude-work": { "driver": "claudeAgent", "enabled": true, "environment": [
                { "name": "ANTHROPIC_BASE_URL", "value": "https://work.example" }, { "name": "ANTHROPIC_AUTH_TOKEN", "value": "k5" } ] },
            "claude-code": { "driver": "claudeAgent", "enabled": true },
            "off": { "driver": "codex", "enabled": false },
        } });
        let mut settings = PersistedUserSettings::default();
        let mut old = crate::t3_import::t3_providers(&t3).into_iter().find(|p| p.id == "router").unwrap();
        old.id = "saved-before".into();
        settings.custom_providers.push(old);
        let mut edited = crate::t3_import::t3_providers(&t3).into_iter().find(|p| p.id == "claude-work").unwrap();
        (edited.base_url, edited.api_key_ref) = (None, None);
        settings.custom_providers.push(edited);
        let kept = RefCell::new(Vec::new());
        let save = |service: &str, _: &str, secret: &str| {
            kept.borrow_mut().push(format!("{service}={secret}"));
            Ok(())
        };
        let mut found = settings.custom_providers[0].clone();
        found.id = "claude-code".into();

        assert_eq!(move_into(&mut settings, &t3, &[found.clone()], &Keys { read: &no_keychain, save: &save }).unwrap(), 3);
        let of = |id: &str| settings.custom_providers.iter().find(|p| p.id == id).unwrap();
        let claude = of("claude-second");
        assert_eq!(claude.base_url.as_deref(), Some("https://hub.example"));
        assert_eq!(claude.api_key_ref.as_deref(), Some("keychain:dev.nbcode.provider.claude-second"));
        let env = &claude.extra_body.as_ref().unwrap()["env"];
        assert_eq!(
            *env,
            json!({ "API_TIMEOUT_MS": "9", "OTHER_KEY": { "secret": "keychain:dev.nbcode.provider.claude-second.OTHER_KEY" } })
        );
        assert_eq!(of("codex-second").api_key_ref.as_deref(), Some("keychain:dev.nbcode.provider.codex-second"));
        assert_eq!(of("claude-work").base_url.as_deref(), Some("https://work.example"), "one that was saved in the settings before");
        for secret in
            ["claude-work=k5", "claude-second=k1", "claude-second.OTHER_KEY=k2", "codex-second=k3", "router=k4", "saved-before=k4"]
        {
            assert!(kept.borrow().contains(&format!("dev.nbcode.provider.{secret}")), "{secret} is missing");
        }
        let written = serde_json::to_string(&settings).unwrap();
        assert!(!written.contains("t3_settings") && !["\"k1\"", "\"k2\"", "\"k3\"", "\"k4\""].iter().any(|key| written.contains(key)));

        assert_eq!(
            move_into(&mut settings, &t3, &[found], &Keys { read: &no_keychain, save: &save }).unwrap(),
            0,
            "a second time adds nothing"
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_locked_keychain_stops_the_move_and_a_missing_key_does_not() {
        let key = json!({ "provider": "mac", "reference": "x" });
        let t3 = json!({
            "secretProviders": { "mac": { "kind": "mac_keychain_json_token", "config": { "service": "t3" } } },
            "providerInstances": {
                "claude-second": { "driver": "claudeAgent", "enabled": true, "environment": [{ "name": "ANTHROPIC_AUTH_TOKEN", "value": "", "secret": key }] },
                "router": { "driver": "fleet", "enabled": true, "config": { "baseUrl": "https://r.example/v1", "apiKey": key } },
                "other": { "driver": "fleet", "enabled": true, "config": { "baseUrl": "https://o.example/v1", "apiKey": "k" } },
            },
        });
        let moved = |read: &dyn Fn(&str, Option<&str>) -> Result<Option<String>>| {
            let mut settings = PersistedUserSettings::default();
            move_into(&mut settings, &t3, &[], &Keys { read, save: &|_, _, _| Ok(()) }).map(|_| settings.custom_providers)
        };
        let error = format!("{:#}", moved(&|_, _| anyhow::bail!("it is locked")).unwrap_err());
        assert!(error.contains("could not be read from the keychain: it is locked"), "{error}");
        let came = moved(&no_keychain).unwrap();
        for id in ["claude-second", "router", "other"] {
            let of = came.iter().find(|provider| provider.id == id).unwrap();
            assert_eq!(of.api_key_ref, Some(format!("keychain:dev.nbcode.provider.{id}")));
        }
    }

    #[test]
    fn a_key_that_t3_hides_is_asked_for_instead_of_left_out() {
        let t3 = json!({ "providerInstances": { "work-hub": { "driver": "claudeAgent", "enabled": true, "environment": [
            { "name": "ANTHROPIC_BASE_URL", "value": "https://hub.example" },
            { "name": "ANTHROPIC_AUTH_TOKEN", "value": "", "sensitive": true, "valueRedacted": true } ] } } });
        let mut settings = PersistedUserSettings::default();
        let keys = Keys { read: &no_keychain, save: &|_, _, _| panic!("there is nothing to save") };
        assert_eq!(move_into(&mut settings, &t3, &[], &keys).unwrap(), 1);
        assert_eq!(settings.custom_providers[0].api_key_ref.as_deref(), Some("keychain:dev.nbcode.provider.work-hub"));
    }

    #[test]
    fn homes_are_whole_paths_and_an_empty_one_is_none() {
        let home = |path: &str| {
            let t3 = json!({ "providerInstances": { "claude-work": { "driver": "claudeAgent", "enabled": true, "config": { "homePath": path } } } });
            crate::t3_import::t3_providers(&t3)[0].home_path.clone()
        };
        let whole = std::env::home_dir().unwrap().join(".claude-work").display().to_string();
        assert_eq!(home("~/.claude-work"), Some(whole));
        assert_eq!(home("/srv/claude"), Some("/srv/claude".into()));
        assert_eq!(home(" "), None);
    }
}
